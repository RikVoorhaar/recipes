//! Typed Diesel operations. Transactional work is kept on one connection.
use diesel::prelude::*;
use std::collections::HashSet;

use crate::schema::{
    api_tokens, app_metadata, draft_cover_candidates, ingredient_aliases, ingredient_categories,
    ingredient_history, ingredient_occurrences, ingredient_resolution_provenance, ingredients,
    private_image_refs, recipe_drafts, recipe_revisions, recipes,
};
use crate::{
    check_ingredient_updates, database, internal_error, match_publish_updates, new_id, now,
    require_categories, ApiError, IngredientUpdate, IngredientUpdateError, PublishedIngredient,
    RecipeWrite,
};

#[derive(Insertable)]
#[diesel(table_name = ingredient_aliases)]
struct NewAlias<'a> {
    normalized_alias: &'a str,
    alias: &'a str,
    ingredient_id: &'a str,
}

#[derive(Insertable)]
#[diesel(table_name = ingredient_history)]
struct NewHistory<'a> {
    ingredient_id: &'a str,
    action: &'a str,
    name: &'a str,
    details: &'a str,
    created_at: &'a str,
    author_label: &'a str,
}

fn write_history(
    conn: &mut SqliteConnection,
    ingredient_id: &str,
    action: &str,
    name: &str,
    details: &str,
    author: &str,
) -> Result<(), ApiError> {
    diesel::insert_into(ingredient_history::table)
        .values(&NewHistory {
            ingredient_id,
            action,
            name,
            details,
            created_at: &now(),
            author_label: author,
        })
        .execute(conn)?;
    Ok(())
}

#[derive(Insertable)]
#[diesel(table_name = recipe_revisions)]
struct NewRevision<'a> {
    id: &'a str,
    recipe_id: &'a str,
    created_at: &'a str,
    author_label: &'a str,
    title: &'a str,
    description: &'a str,
    servings: i64,
    tags: &'a str,
    defining_ingredients: Option<&'a str>,
    cuisine: Option<&'a str>,
    source_url: Option<&'a str>,
    reference_json: &'a str,
    notes: Option<&'a str>,
    body: &'a str,
    deleted: i32,
    image_ref: Option<&'a str>,
}

#[derive(Insertable)]
#[diesel(table_name = recipes)]
struct NewRecipe<'a> {
    id: &'a str,
    current_revision_id: &'a str,
    slug: &'a str,
}

#[derive(Insertable)]
#[diesel(table_name = api_tokens)]
struct NewToken<'a> {
    token_hash: &'a str,
    label: &'a str,
    id: &'a str,
    created_at: &'a str,
}

pub(crate) async fn insert_configured_token(
    pool: &sqlx::SqlitePool,
    label: String,
    hash: String,
    id: String,
    created: String,
) -> Result<(), ApiError> {
    database::diesel_call(pool, move |conn| {
        diesel::insert_into(api_tokens::table)
            .values(&NewToken {
                token_hash: &hash,
                label: &label,
                id: &id,
                created_at: &created,
            })
            .execute(conn)?;
        Ok(())
    })
    .await
}

pub(crate) async fn list_tokens(
    pool: &sqlx::SqlitePool,
) -> Result<Vec<crate::token::TokenInfo>, ApiError> {
    database::diesel_read(pool, |conn| {
        let rows = api_tokens::table
            .order((api_tokens::label, api_tokens::id))
            .select((
                api_tokens::id,
                api_tokens::label,
                api_tokens::created_at,
                api_tokens::last_used_at,
                api_tokens::revoked,
            ))
            .load::<(Option<String>, String, Option<String>, Option<String>, i32)>(conn)?;
        rows.into_iter()
            .map(|(id, label, created_at, last_used_at, revoked)| {
                Ok(crate::token::TokenInfo {
                    id: id.ok_or_else(|| internal_error("token has no identity"))?,
                    label,
                    created_at: created_at
                        .ok_or_else(|| internal_error("token has no creation time"))?,
                    last_used_at,
                    revoked: revoked != 0,
                })
            })
            .collect()
    })
    .await
}

pub(crate) enum TokenChange {
    Create {
        label: String,
        hash: String,
        id: String,
        created: String,
    },
    RotateId {
        id: String,
        hash: String,
    },
    RevokeId {
        id: String,
    },
    RotateLabel {
        label: String,
        hash: String,
    },
    RevokeLabel {
        label: String,
    },
}

pub(crate) async fn change_token(
    pool: &sqlx::SqlitePool,
    change: TokenChange,
) -> Result<(), ApiError> {
    database::diesel_call(pool, move |conn| {
        conn.immediate_transaction(|conn| {
            match change {
                TokenChange::Create {
                    label,
                    hash,
                    id,
                    created,
                } => {
                    let count = api_tokens::table
                        .filter(api_tokens::label.eq(&label))
                        .count()
                        .get_result::<i64>(conn)?;
                    if count != 0 {
                        return Err(ApiError::new("invalid_request", "label already exists"));
                    }
                    diesel::insert_into(api_tokens::table)
                        .values(&NewToken {
                            token_hash: &hash,
                            label: &label,
                            id: &id,
                            created_at: &created,
                        })
                        .execute(conn)?;
                }
                TokenChange::RotateId { id, hash } => {
                    let count = diesel::update(
                        api_tokens::table
                            .filter(api_tokens::id.eq(id))
                            .filter(api_tokens::revoked.eq(0)),
                    )
                    .set(api_tokens::token_hash.eq(hash))
                    .execute(conn)?;
                    if count != 1 {
                        return Err(ApiError::new(
                            "invalid_request",
                            "active token ID not found",
                        ));
                    }
                }
                TokenChange::RevokeId { id } => {
                    let count = diesel::update(
                        api_tokens::table
                            .filter(api_tokens::id.eq(id))
                            .filter(api_tokens::revoked.eq(0)),
                    )
                    .set(api_tokens::revoked.eq(1))
                    .execute(conn)?;
                    if count != 1 {
                        return Err(ApiError::new(
                            "invalid_request",
                            "active token ID not found",
                        ));
                    }
                }
                TokenChange::RotateLabel { label, hash } => {
                    let count = api_tokens::table
                        .filter(api_tokens::label.eq(&label))
                        .count()
                        .get_result::<i64>(conn)?;
                    if count != 1 {
                        return Err(ApiError::new(
                            "invalid_request",
                            "active token label not found or ambiguous",
                        ));
                    }
                    let count = diesel::update(
                        api_tokens::table
                            .filter(api_tokens::label.eq(label))
                            .filter(api_tokens::revoked.eq(0)),
                    )
                    .set(api_tokens::token_hash.eq(hash))
                    .execute(conn)?;
                    if count != 1 {
                        return Err(ApiError::new(
                            "invalid_request",
                            "active token label not found or ambiguous",
                        ));
                    }
                }
                TokenChange::RevokeLabel { label } => {
                    let count = api_tokens::table
                        .filter(api_tokens::label.eq(&label))
                        .count()
                        .get_result::<i64>(conn)?;
                    if count != 1 {
                        return Err(ApiError::new(
                            "invalid_request",
                            "active token label not found or ambiguous",
                        ));
                    }
                    let count = diesel::update(
                        api_tokens::table
                            .filter(api_tokens::label.eq(label))
                            .filter(api_tokens::revoked.eq(0)),
                    )
                    .set(api_tokens::revoked.eq(1))
                    .execute(conn)?;
                    if count != 1 {
                        return Err(ApiError::new(
                            "invalid_request",
                            "active token label not found or ambiguous",
                        ));
                    }
                }
            }
            Ok(())
        })
    })
    .await
}

#[allow(clippy::too_many_arguments)]
fn insert_revision(
    conn: &mut SqliteConnection,
    recipe_id: &str,
    revision_id: &str,
    created_at: &str,
    author: &str,
    write: &RecipeWrite,
    deleted: bool,
    image_ref: Option<&str>,
) -> Result<(), ApiError> {
    let tags = serde_json::to_string(&write.tags).map_err(internal_error)?;
    let defining = write
        .defining_ingredients
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(internal_error)?;
    let cuisine = crate::cuisine::encode(write.cuisine.as_ref())?;
    let references = serde_json::to_string(&write.references).map_err(internal_error)?;
    diesel::insert_into(recipe_revisions::table)
        .values(&NewRevision {
            id: revision_id,
            recipe_id,
            created_at,
            author_label: author,
            title: &write.title,
            description: &write.description,
            servings: i64::from(write.servings),
            tags: &tags,
            defining_ingredients: defining.as_deref(),
            cuisine: cuisine.as_deref(),
            source_url: write.source_url.as_deref(),
            reference_json: &references,
            notes: write.notes.as_deref(),
            body: &write.body,
            deleted: i32::from(deleted),
            image_ref,
        })
        .execute(conn)?;
    Ok(())
}

#[derive(Insertable)]
#[diesel(table_name = ingredients)]
struct NewIngredient<'a> {
    id: &'a str,
    name: &'a str,
    normalized_name: &'a str,
}

#[derive(Insertable)]
#[diesel(table_name = ingredient_resolution_provenance)]
struct NewProvenance<'a> {
    revision_id: &'a str,
    ordinal: i64,
    normalized_wording: &'a str,
    ingredient_id: &'a str,
}

#[derive(Insertable)]
#[diesel(table_name = ingredient_occurrences)]
struct NewOccurrence<'a> {
    revision_id: &'a str,
    ordinal: i64,
    wording: &'a str,
    normalized_wording: &'a str,
    ingredient_id: &'a str,
}

fn derive_revision(
    conn: &mut SqliteConnection,
    revision: &str,
    body: &str,
    author: &str,
) -> Result<(), ApiError> {
    for (ordinal, wording) in crate::ingredient_names(body).iter().enumerate() {
        let normalized = crate::normalize(wording);
        let canonical = ingredients::table
            .filter(ingredients::normalized_name.eq(&normalized))
            .select((ingredients::id, ingredients::redirect_to))
            .first::<(String, Option<String>)>(conn)
            .optional()?
            .map(|(id, redirect)| redirect.unwrap_or(id));
        let alias = if canonical.is_none() {
            ingredient_aliases::table
                .filter(ingredient_aliases::normalized_alias.eq(&normalized))
                .select(ingredient_aliases::ingredient_id)
                .first::<String>(conn)
                .optional()?
        } else {
            None
        };
        let id = match canonical.or(alias) {
            Some(id) => id,
            None => {
                let id = new_id("ing");
                diesel::insert_into(ingredients::table)
                    .values(&NewIngredient {
                        id: &id,
                        name: wording.trim(),
                        normalized_name: &normalized,
                    })
                    .execute(conn)?;
                write_history(conn, &id, "created", wording.trim(), "{}", author)?;
                id
            }
        };
        diesel::insert_into(ingredient_resolution_provenance::table)
            .values(&NewProvenance {
                revision_id: revision,
                ordinal: ordinal as i64,
                normalized_wording: &normalized,
                ingredient_id: &id,
            })
            .execute(conn)?;
        diesel::insert_into(ingredient_occurrences::table)
            .values(&NewOccurrence {
                revision_id: revision,
                ordinal: ordinal as i64,
                wording,
                normalized_wording: &normalized,
                ingredient_id: &id,
            })
            .execute(conn)?;
    }
    Ok(())
}

pub(crate) struct StateRevision {
    pub recipe_id: String,
    pub base: String,
    pub revision_id: String,
    pub source_revision_id: String,
    pub created_at: String,
    pub author: String,
    pub write: RecipeWrite,
    pub deleted: bool,
    pub image_ref: Option<String>,
    pub require_live: bool,
    pub release_private_image: bool,
}

pub(crate) async fn append_state_revision(
    pool: &sqlx::SqlitePool,
    data: StateRevision,
) -> Result<bool, ApiError> {
    database::diesel_call(pool, move |conn| {
        conn.immediate_transaction(|conn| {
            let changed = if data.require_live {
                diesel::update(
                    recipes::table
                        .filter(recipes::id.eq(&data.recipe_id))
                        .filter(recipes::current_revision_id.eq(&data.base))
                        .filter(recipes::deleted.eq(0)),
                )
                .set(recipes::current_revision_id.eq(&data.revision_id))
                .execute(conn)?
            } else {
                diesel::update(
                    recipes::table
                        .filter(recipes::id.eq(&data.recipe_id))
                        .filter(recipes::current_revision_id.eq(&data.base)),
                )
                .set((
                    recipes::current_revision_id.eq(&data.revision_id),
                    recipes::deleted.eq(i32::from(data.deleted)),
                ))
                .execute(conn)?
            };
            if changed == 0 {
                return Ok(false);
            }
            insert_revision(conn, &data.recipe_id, &data.revision_id, &data.created_at,
                &data.author, &data.write, data.deleted, data.image_ref.as_deref())?;
            if data.release_private_image {
                if let Some(reference) = data.image_ref.as_deref() {
                    diesel::delete(
                        private_image_refs::table
                            .filter(private_image_refs::image_ref.eq(reference)),
                    )
                    .execute(conn)?;
                }
            }
            let count = ingredient_occurrences::table
                .filter(ingredient_occurrences::revision_id.eq(&data.source_revision_id))
                .count()
                .get_result::<i64>(conn)?;
            if count == 0 && !crate::ingredient_names(&data.write.body).is_empty() {
                derive_revision(conn, &data.revision_id, &data.write.body, &data.author)?;
            } else {
                use diesel::sql_types::Text;
                diesel::sql_query(
                    "INSERT INTO ingredient_resolution_provenance(revision_id,ordinal,normalized_wording,ingredient_id)
                     SELECT ?, o.ordinal, o.normalized_wording, COALESCE(p.ingredient_id,o.ingredient_id)
                     FROM ingredient_occurrences o LEFT JOIN ingredient_resolution_provenance p
                     ON p.revision_id=o.revision_id AND p.ordinal=o.ordinal WHERE o.revision_id=?",
                ).bind::<Text, _>(&data.revision_id).bind::<Text, _>(&data.source_revision_id).execute(conn)?;
                diesel::sql_query(
                    "INSERT INTO ingredient_occurrences(revision_id,ordinal,wording,normalized_wording,ingredient_id)
                     SELECT ?, o.ordinal, o.wording, o.normalized_wording, COALESCE(p.ingredient_id,o.ingredient_id)
                     FROM ingredient_occurrences o LEFT JOIN ingredient_resolution_provenance p
                     ON p.revision_id=o.revision_id AND p.ordinal=o.ordinal WHERE o.revision_id=?",
                ).bind::<Text, _>(&data.revision_id).bind::<Text, _>(&data.source_revision_id).execute(conn)?;
            }
            Ok(true)
        })
    })
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn publish_draft(
    pool: &sqlx::SqlitePool,
    owner: String,
    author: String,
    draft_id: String,
    expected: i64,
    selected_image: Option<String>,
    slug: String,
    cuisine: Option<crate::cuisine::Cuisine>,
    ingredient_updates: Vec<IngredientUpdate>,
) -> Result<(String, String), ApiError> {
    database::diesel_call(pool, move |conn| {
        conn.immediate_transaction(|conn| {
            let draft = recipe_drafts::table
                .filter(recipe_drafts::id.eq(&draft_id))
                .filter(recipe_drafts::owner_token_id.eq(&owner))
                .filter(recipe_drafts::revision.eq(expected))
                .select((
                    recipe_drafts::base_recipe_id,
                    recipe_drafts::base_revision_id,
                    recipe_drafts::document,
                ))
                .first::<(Option<String>, Option<String>, String)>(conn)
                .optional()?
                .ok_or_else(|| ApiError::new("conflict", "Draft not found or revision changed"))?;
            if let (Some(recipe), Some(base)) = (&draft.0, &draft.1) {
                let current = recipes::table
                    .filter(recipes::id.eq(recipe))
                    .select((recipes::current_revision_id, recipes::deleted))
                    .first::<(String, i32)>(conn)
                    .optional()?;
                match current {
                    Some((revision, 0)) if &revision == base => {}
                    Some((revision, _)) => {
                        return Err(crate::revision_conflict(
                            revision,
                            "The recipe changed since this draft was started",
                        ))
                    }
                    None => return Err(ApiError::new("not_found", "Recipe not found")),
                }
            }
            let value: serde_json::Value =
                serde_json::from_str(&draft.2).map_err(internal_error)?;
            let mut write: RecipeWrite = serde_json::from_value(value).map_err(|_| {
                ApiError::new(
                    "invalid_request",
                    "Draft is incomplete; title, servings, and body are required",
                )
            })?;
            crate::validate_write(&write)?;
            write.cuisine = cuisine;
            if let Some(reference) = selected_image.as_deref() {
                let candidate = draft_cover_candidates::table
                    .filter(draft_cover_candidates::image_ref.eq(reference))
                    .filter(draft_cover_candidates::draft_id.eq(&draft_id))
                    .filter(draft_cover_candidates::owner_token_id.eq(&owner))
                    .select(draft_cover_candidates::image_ref)
                    .first::<String>(conn)
                    .optional()?;
                if candidate.is_none() || !reference.starts_with("dimg_") {
                    return Err(ApiError::new(
                        "not_found",
                        "Draft cover candidate not found",
                    ));
                }
            }
            let revision = new_id("rev");
            let (recipe, image) = if let (Some(recipe), Some(base)) = (&draft.0, &draft.1) {
                let previous_image = recipe_revisions::table
                    .filter(recipe_revisions::recipe_id.eq(recipe))
                    .filter(recipe_revisions::id.eq(base))
                    .select(recipe_revisions::image_ref)
                    .first::<Option<String>>(conn)
                    .optional()?
                    .ok_or_else(|| ApiError::new("not_found", "Recipe revision not found"))?;
                diesel::update(recipes::table.filter(recipes::id.eq(recipe)))
                    .set((
                        recipes::current_revision_id.eq(&revision),
                        recipes::slug.eq(&slug),
                    ))
                    .execute(conn)?;
                (recipe.clone(), selected_image.clone().or(previous_image))
            } else {
                let recipe = new_id("rcp");
                diesel::insert_into(recipes::table)
                    .values(&NewRecipe {
                        id: &recipe,
                        current_revision_id: &revision,
                        slug: &slug,
                    })
                    .execute(conn)?;
                (recipe, selected_image.clone())
            };
            insert_revision(
                conn,
                &recipe,
                &revision,
                &now(),
                &author,
                &write,
                false,
                image.as_deref(),
            )?;
            if let Some(reference) = selected_image.as_deref() {
                diesel::delete(
                    private_image_refs::table.filter(private_image_refs::image_ref.eq(reference)),
                )
                .execute(conn)?;
            }
            derive_revision(conn, &revision, &write.body, &author)?;
            categorize_published(conn, &revision, &ingredient_updates, &author)?;
            diesel::delete(
                recipe_drafts::table
                    .filter(recipe_drafts::id.eq(&draft_id))
                    .filter(recipe_drafts::owner_token_id.eq(&owner))
                    .filter(recipe_drafts::revision.eq(expected)),
            )
            .execute(conn)?;
            Ok((recipe, revision))
        })
    })
    .await
}

impl From<diesel::result::Error> for ApiError {
    fn from(error: diesel::result::Error) -> Self {
        internal_error(error)
    }
}

pub(crate) async fn add_alias(
    pool: &sqlx::SqlitePool,
    ingredient_id: String,
    alias: String,
    normalized: String,
    author: String,
) -> Result<(), ApiError> {
    database::diesel_call(pool, move |conn| {
        conn.immediate_transaction(|conn| {
            let exists = ingredients::table
                .filter(ingredients::id.eq(&ingredient_id))
                .filter(ingredients::deleted.eq(0))
                .select(ingredients::id)
                .first::<String>(conn)
                .optional()?;
            if exists.is_none() {
                return Err(ApiError::new("not_found", "Ingredient not found"));
            }
            let canonical = ingredients::table
                .filter(ingredients::normalized_name.eq(&normalized))
                .select(ingredients::id)
                .first::<String>(conn)
                .optional()?;
            let existing_alias = ingredient_aliases::table
                .filter(ingredient_aliases::normalized_alias.eq(&normalized))
                .select(ingredient_aliases::ingredient_id)
                .first::<String>(conn)
                .optional()?;
            if canonical.is_some() || existing_alias.is_some() {
                return Err(ApiError::new(
                    "conflict",
                    "alias collides with a canonical name or existing alias",
                ));
            }
            diesel::insert_into(ingredient_aliases::table)
                .values(&NewAlias {
                    normalized_alias: &normalized,
                    alias: &alias,
                    ingredient_id: &ingredient_id,
                })
                .execute(conn)?;
            write_history(conn, &ingredient_id, "alias_added", &alias, "{}", &author)?;
            Ok(())
        })
    })
    .await
}

pub(crate) async fn remove_alias(
    pool: &sqlx::SqlitePool,
    ingredient_id: String,
    alias: String,
    normalized: String,
    author: String,
) -> Result<(), ApiError> {
    database::diesel_call(pool, move |conn| {
        conn.immediate_transaction(|conn| {
            let removed = diesel::delete(
                ingredient_aliases::table
                    .filter(ingredient_aliases::normalized_alias.eq(&normalized))
                    .filter(ingredient_aliases::ingredient_id.eq(&ingredient_id)),
            )
            .execute(conn)?;
            if removed == 0 {
                return Err(ApiError::new("not_found", "Alias not found"));
            }
            write_history(conn, &ingredient_id, "alias_removed", &alias, "{}", &author)
        })
    })
    .await
}

pub(crate) async fn rename_ingredient(
    pool: &sqlx::SqlitePool,
    ingredient_id: String,
    name: String,
    normalized: String,
    author: String,
) -> Result<(), ApiError> {
    database::diesel_call(pool, move |conn| {
        conn.immediate_transaction(|conn| {
            let canonical = ingredients::table
                .filter(ingredients::normalized_name.eq(&normalized))
                .filter(ingredients::id.ne(&ingredient_id))
                .select(ingredients::id)
                .first::<String>(conn)
                .optional()?;
            let alias = ingredient_aliases::table
                .filter(ingredient_aliases::normalized_alias.eq(&normalized))
                .select(ingredient_aliases::ingredient_id)
                .first::<String>(conn)
                .optional()?;
            if canonical.is_some() || alias.is_some() {
                return Err(ApiError::new(
                    "conflict",
                    "ingredient name is already in use",
                ));
            }
            let old = ingredients::table
                .filter(ingredients::id.eq(&ingredient_id))
                .filter(ingredients::deleted.eq(0))
                .select(ingredients::name)
                .first::<String>(conn)
                .optional()?
                .ok_or_else(|| ApiError::new("not_found", "Ingredient not found"))?;
            diesel::update(ingredients::table.filter(ingredients::id.eq(&ingredient_id)))
                .set((
                    ingredients::name.eq(&name),
                    ingredients::normalized_name.eq(&normalized),
                ))
                .execute(conn)?;
            let old_normalized = crate::normalize(&old);
            diesel::insert_into(ingredient_aliases::table)
                .values(&NewAlias {
                    normalized_alias: &old_normalized,
                    alias: &old,
                    ingredient_id: &ingredient_id,
                })
                .on_conflict(ingredient_aliases::normalized_alias)
                .do_update()
                .set((
                    ingredient_aliases::alias.eq(&old),
                    ingredient_aliases::ingredient_id.eq(&ingredient_id),
                ))
                .execute(conn)?;
            write_history(conn, &ingredient_id, "rename", &name, "{}", &author)
        })
    })
    .await
}

fn apply_ingredient_update(
    conn: &mut SqliteConnection,
    id: &str,
    name: &str,
    update: &IngredientUpdate,
    author: &str,
) -> Result<(), ApiError> {
    if let Some(countable) = update.countable {
        diesel::update(ingredients::table.filter(ingredients::id.eq(id)))
            .set(ingredients::countable.eq(i32::from(countable)))
            .execute(conn)?;
        let details = serde_json::json!({"countable": countable}).to_string();
        write_history(conn, id, "countable", name, &details, author)?;
    }
    if let Some(categories) = &update.categories {
        diesel::delete(
            ingredient_categories::table.filter(ingredient_categories::ingredient_id.eq(id)),
        )
        .execute(conn)?;
        for category in categories {
            diesel::insert_into(ingredient_categories::table)
                .values((
                    ingredient_categories::ingredient_id.eq(id),
                    ingredient_categories::category.eq(category),
                ))
                .execute(conn)?;
        }
        let details = serde_json::json!({"categories": categories}).to_string();
        write_history(conn, id, "categories", name, &details, author)?;
    }
    Ok(())
}

/// Save the ingredient settings given with a publish, then require a category
/// on every ingredient. Runs after the revision's ingredients are resolved.
fn categorize_published(
    conn: &mut SqliteConnection,
    revision: &str,
    updates: &[IngredientUpdate],
    author: &str,
) -> Result<(), ApiError> {
    let used: Vec<_> = ingredient_occurrences::table
        .inner_join(ingredients::table)
        .filter(ingredient_occurrences::revision_id.eq(revision))
        .order(ingredient_occurrences::ordinal)
        .select((
            ingredient_occurrences::normalized_wording,
            ingredients::id,
            ingredients::name,
        ))
        .load::<(String, String, String)>(conn)?
        .into_iter()
        .map(|(normalized_wording, id, name)| PublishedIngredient {
            normalized_wording,
            id,
            name,
        })
        .collect();
    for (item, update) in match_publish_updates(updates, &used)? {
        apply_ingredient_update(conn, &item.id, &item.name, update, author)?;
    }
    let categorized: HashSet<String> = ingredient_categories::table
        .filter(ingredient_categories::ingredient_id.eq_any(used.iter().map(|item| &item.id)))
        .select(ingredient_categories::ingredient_id)
        .load(conn)?
        .into_iter()
        .collect();
    let mut seen = HashSet::new();
    let missing = used
        .iter()
        .filter(|item| !categorized.contains(&item.id) && seen.insert(&item.id))
        .map(|item| item.name.clone())
        .collect();
    require_categories(missing)
}

/// Apply a batch of ingredient changes atomically. `errors` holds the items that
/// already failed parsing, so one response reports them with the unknown IDs.
pub(crate) async fn update_ingredients(
    pool: &sqlx::SqlitePool,
    updates: Vec<IngredientUpdate>,
    mut errors: Vec<IngredientUpdateError>,
    author: String,
) -> Result<Vec<IngredientUpdate>, ApiError> {
    database::diesel_call(pool, move |conn| {
        conn.immediate_transaction(|conn| {
            let mut names = Vec::new();
            for update in &updates {
                let name = ingredients::table
                    .filter(ingredients::id.eq(&update.ingredient))
                    .filter(ingredients::deleted.eq(0))
                    .select(ingredients::name)
                    .first::<String>(conn)
                    .optional()?;
                match name {
                    Some(name) => names.push(name),
                    None => errors.push(IngredientUpdateError::not_found(update)),
                }
            }
            check_ingredient_updates(errors)?;
            for (update, name) in updates.iter().zip(&names) {
                apply_ingredient_update(conn, &update.ingredient, name, update, &author)?;
            }
            Ok(updates)
        })
    })
    .await
}

pub(crate) async fn merge_ingredient(
    pool: &sqlx::SqlitePool,
    source_id: String,
    requested: String,
    normalized: String,
    author: String,
) -> Result<(), ApiError> {
    database::diesel_call(pool, move |conn| {
        conn.immediate_transaction(|conn| {
            let source = ingredients::table
                .filter(ingredients::id.eq(&source_id))
                .filter(ingredients::deleted.eq(0))
                .select(ingredients::name)
                .first::<String>(conn)
                .optional()?
                .ok_or_else(|| ApiError::new("not_found", "Source ingredient not found"))?;
            // Match the original UNION semantics: SQLite orders the result by
            // identity when more than one predicate resolves to an ingredient.
            let mut targets = ingredients::table
                .filter(
                    ingredients::deleted.eq(0).and(
                        ingredients::id
                            .eq(&requested)
                            .or(ingredients::normalized_name.eq(&normalized)),
                    ),
                )
                .select(ingredients::id)
                .load::<String>(conn)?;
            if let Some(target) = ingredient_aliases::table
                .filter(ingredient_aliases::normalized_alias.eq(&normalized))
                .select(ingredient_aliases::ingredient_id)
                .first::<String>(conn)
                .optional()?
            {
                targets.push(target);
            }
            targets.sort();
            let target = targets
                .into_iter()
                .next()
                .ok_or_else(|| ApiError::new("not_found", "Survivor ingredient not found"))?;
            if target == source_id {
                return Err(ApiError::new(
                    "invalid_request",
                    "source and survivor resolve to the same ingredient",
                ));
            }
            diesel::update(ingredients::table.filter(ingredients::redirect_to.eq(&source_id)))
                .set(ingredients::redirect_to.eq(&target))
                .execute(conn)?;
            diesel::update(
                ingredient_occurrences::table
                    .filter(ingredient_occurrences::ingredient_id.eq(&source_id)),
            )
            .set(ingredient_occurrences::ingredient_id.eq(&target))
            .execute(conn)?;
            diesel::update(
                ingredient_aliases::table.filter(ingredient_aliases::ingredient_id.eq(&source_id)),
            )
            .set(ingredient_aliases::ingredient_id.eq(&target))
            .execute(conn)?;
            diesel::update(
                ingredient_resolution_provenance::table
                    .filter(ingredient_resolution_provenance::ingredient_id.eq(&source_id)),
            )
            .set(ingredient_resolution_provenance::ingredient_id.eq(&target))
            .execute(conn)?;
            // The survivor keeps the union of both ingredients' categories.
            let source_categories = ingredient_categories::table
                .filter(ingredient_categories::ingredient_id.eq(&source_id))
                .select(ingredient_categories::category)
                .load::<String>(conn)?;
            for category in &source_categories {
                diesel::insert_or_ignore_into(ingredient_categories::table)
                    .values((
                        ingredient_categories::ingredient_id.eq(&target),
                        ingredient_categories::category.eq(category),
                    ))
                    .execute(conn)?;
            }
            diesel::delete(
                ingredient_categories::table
                    .filter(ingredient_categories::ingredient_id.eq(&source_id)),
            )
            .execute(conn)?;
            diesel::update(ingredients::table.filter(ingredients::id.eq(&source_id)))
                .set((
                    ingredients::deleted.eq(1),
                    ingredients::redirect_to.eq(&target),
                ))
                .execute(conn)?;
            write_history(
                conn,
                &source_id,
                "merged",
                &source,
                &serde_json::json!({"survivor": target}).to_string(),
                &author,
            )?;
            write_history(
                conn,
                &target,
                "merge_received",
                &source,
                &serde_json::json!({"source": source_id}).to_string(),
                &author,
            )
        })
    })
    .await
}

#[derive(Insertable)]
#[diesel(table_name = app_metadata)]
struct NewMetadata<'a> {
    key: &'a str,
    value: &'a str,
}

pub(crate) async fn derived_ready(pool: &sqlx::SqlitePool) -> Result<Option<String>, ApiError> {
    database::diesel_read(pool, |conn| {
        Ok(app_metadata::table
            .filter(app_metadata::key.eq("derived_ingredient_provenance_v1"))
            .select(app_metadata::value)
            .first::<String>(conn)
            .optional()?)
    })
    .await
}

/// Rebuild occurrences from recorded resolutions. A resolution is preserved so
/// a rebuild never silently re-resolves an ingredient that an editor changed.
pub(crate) async fn rebuild_derived(pool: &sqlx::SqlitePool) -> Result<(), ApiError> {
    database::diesel_call(pool, |conn| {
        conn.immediate_transaction(|conn| {
            diesel::delete(ingredient_occurrences::table).execute(conn)?;
            let revisions = recipe_revisions::table
                .select((recipe_revisions::id, recipe_revisions::body))
                .order((recipe_revisions::created_at, recipe_revisions::id))
                .load::<(String, String)>(conn)?;
            for (revision, body) in revisions {
                for (ordinal, wording) in crate::ingredient_names(&body).iter().enumerate() {
                    let normalized = crate::normalize(wording);
                    let ordinal = ordinal as i64;
                    let resolved = ingredient_resolution_provenance::table
                        .filter(ingredient_resolution_provenance::revision_id.eq(&revision))
                        .filter(ingredient_resolution_provenance::ordinal.eq(ordinal))
                        .filter(
                            ingredient_resolution_provenance::normalized_wording.eq(&normalized),
                        )
                        .select(ingredient_resolution_provenance::ingredient_id)
                        .first::<String>(conn)
                        .optional()?;
                    let canonical = if resolved.is_none() {
                        ingredients::table
                            .filter(ingredients::normalized_name.eq(&normalized))
                            .select((ingredients::id, ingredients::redirect_to))
                            .first::<(String, Option<String>)>(conn)
                            .optional()?
                            .map(|(id, redirect)| redirect.unwrap_or(id))
                    } else {
                        None
                    };
                    let alias = if resolved.is_none() && canonical.is_none() {
                        ingredient_aliases::table
                            .filter(ingredient_aliases::normalized_alias.eq(&normalized))
                            .select(ingredient_aliases::ingredient_id)
                            .first::<String>(conn)
                            .optional()?
                    } else {
                        None
                    };
                    let id = if let Some(id) = resolved.or(canonical).or(alias) {
                        id
                    } else {
                        let id = new_id("ing");
                        diesel::insert_into(ingredients::table)
                            .values(&NewIngredient {
                                id: &id,
                                name: wording.trim(),
                                normalized_name: &normalized,
                            })
                            .execute(conn)?;
                        write_history(
                            conn,
                            &id,
                            "created",
                            wording.trim(),
                            "{}",
                            "derived-data-rebuild",
                        )?;
                        id
                    };
                    diesel::insert_into(ingredient_resolution_provenance::table)
                        .values(&NewProvenance {
                            revision_id: &revision,
                            ordinal,
                            normalized_wording: &normalized,
                            ingredient_id: &id,
                        })
                        .on_conflict((
                            ingredient_resolution_provenance::revision_id,
                            ingredient_resolution_provenance::ordinal,
                        ))
                        .do_update()
                        .set((
                            ingredient_resolution_provenance::normalized_wording.eq(&normalized),
                            ingredient_resolution_provenance::ingredient_id.eq(&id),
                        ))
                        .execute(conn)?;
                    diesel::insert_into(ingredient_occurrences::table)
                        .values(&NewOccurrence {
                            revision_id: &revision,
                            ordinal,
                            wording,
                            normalized_wording: &normalized,
                            ingredient_id: &id,
                        })
                        .execute(conn)?;
                }
            }
            diesel::insert_into(app_metadata::table)
                .values(&NewMetadata {
                    key: "derived_ingredient_provenance_v1",
                    value: "ready",
                })
                .on_conflict(app_metadata::key)
                .do_update()
                .set(app_metadata::value.eq("ready"))
                .execute(conn)?;
            Ok(())
        })
    })
    .await
}
