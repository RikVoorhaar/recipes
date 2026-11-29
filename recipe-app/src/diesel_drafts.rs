//! Diesel implementation of draft writes. The entire read/modify/write cycle
//! runs under a single SQLite writer reservation.
// Diesel's QueryableByName derive expands to `field: field` initializers, which
// Clippy reports against the derive input.
#![allow(clippy::redundant_field_names)]
use diesel::prelude::*;

use crate::schema::{
    api_tokens, draft_cover_candidates, private_image_refs, recipe_drafts, recipes,
};
use crate::{
    database, diesel_recipes, internal_error, new_id, now, ApiError, DraftDocument, DraftRow,
    DraftWrite,
};

type DraftValues = (String, i64, Option<String>, Option<String>, String, String);

fn document(values: DraftValues) -> Result<DraftDocument, ApiError> {
    DraftRow {
        id: values.0,
        revision: values.1,
        base_recipe_id: values.2,
        base_revision_id: values.3,
        document: values.4,
        updated_at: values.5,
    }
    .document()
}

pub(crate) async fn get(
    pool: &sqlx::SqlitePool,
    owner: String,
    id: String,
) -> Result<DraftDocument, ApiError> {
    database::diesel_read(pool, move |conn| {
        let row = recipe_drafts::table
            .filter(recipe_drafts::id.eq(id))
            .filter(recipe_drafts::owner_token_id.eq(owner))
            .select((
                recipe_drafts::id,
                recipe_drafts::revision,
                recipe_drafts::base_recipe_id,
                recipe_drafts::base_revision_id,
                recipe_drafts::document,
                recipe_drafts::updated_at,
            ))
            .first::<DraftValues>(conn)
            .optional()?
            .ok_or_else(|| ApiError::new("not_found", "Draft not found"))?;
        document(row)
    })
    .await
}

pub(crate) async fn list(
    pool: &sqlx::SqlitePool,
    owner: String,
) -> Result<Vec<DraftDocument>, ApiError> {
    database::diesel_read(pool, move |conn| {
        recipe_drafts::table
            .filter(recipe_drafts::owner_token_id.eq(owner))
            .order((recipe_drafts::updated_at, recipe_drafts::id))
            .select((
                recipe_drafts::id,
                recipe_drafts::revision,
                recipe_drafts::base_recipe_id,
                recipe_drafts::base_revision_id,
                recipe_drafts::document,
                recipe_drafts::updated_at,
            ))
            .load::<DraftValues>(conn)?
            .into_iter()
            .map(document)
            .collect()
    })
    .await
}

pub(crate) async fn discard(
    pool: &sqlx::SqlitePool,
    owner: String,
    id: String,
    expected: i64,
) -> Result<(), ApiError> {
    database::diesel_call(pool, move |conn| {
        let count = diesel::delete(
            recipe_drafts::table
                .filter(recipe_drafts::id.eq(id))
                .filter(recipe_drafts::owner_token_id.eq(owner))
                .filter(recipe_drafts::revision.eq(expected)),
        )
        .execute(conn)?;
        if count == 0 {
            return Err(ApiError::new(
                "conflict",
                "Draft not found or revision changed",
            ));
        }
        Ok(())
    })
    .await
}

#[derive(Insertable)]
#[diesel(table_name = draft_cover_candidates)]
struct NewCandidate<'a> {
    image_ref: &'a str,
    draft_id: &'a str,
    owner_token_id: &'a str,
    draft_revision: i64,
    created_at: &'a str,
}

pub(crate) async fn save_cover_binding(
    pool: &sqlx::SqlitePool,
    owner: String,
    id: String,
    expected: i64,
    image: String,
    candidate: bool,
) -> Result<(), ApiError> {
    database::diesel_call(pool, move |conn| {
        conn.immediate_transaction(|conn| {
            let revision = recipe_drafts::table
                .filter(recipe_drafts::id.eq(&id))
                .filter(recipe_drafts::owner_token_id.eq(&owner))
                .filter(recipe_drafts::revision.eq(expected))
                .select(recipe_drafts::revision)
                .first::<i64>(conn)
                .optional()?;
            if revision.is_none() {
                return Err(ApiError::new(
                    "conflict",
                    "The draft changed during cover generation",
                ));
            }
            if candidate {
                diesel::insert_into(draft_cover_candidates::table)
                    .values(&NewCandidate {
                        image_ref: &image,
                        draft_id: &id,
                        owner_token_id: &owner,
                        draft_revision: expected,
                        created_at: &now(),
                    })
                    .execute(conn)?;
            } else {
                diesel::insert_into(private_image_refs::table)
                    .values(private_image_refs::image_ref.eq(&image))
                    .execute(conn)?;
            }
            Ok(())
        })
    })
    .await
}

#[derive(Insertable)]
#[diesel(table_name = recipe_drafts)]
struct NewDraft<'a> {
    id: &'a str,
    owner_token_id: &'a str,
    revision: i64,
    base_recipe_id: Option<&'a str>,
    base_revision_id: Option<&'a str>,
    document: &'a str,
    created_at: &'a str,
    updated_at: &'a str,
}

/// Decode a publishable draft before the write transaction so Cooklang parsing
/// can stay in the service layer while the transaction only does database work.
pub(crate) async fn publish_write(
    pool: &sqlx::SqlitePool,
    owner: String,
    id: String,
    expected: i64,
) -> Result<crate::RecipeWrite, ApiError> {
    database::diesel_read(pool, move |conn| {
        let draft = recipe_drafts::table
            .filter(recipe_drafts::id.eq(id))
            .filter(recipe_drafts::owner_token_id.eq(owner))
            .filter(recipe_drafts::revision.eq(expected))
            .select((
                recipe_drafts::base_recipe_id,
                recipe_drafts::base_revision_id,
                recipe_drafts::document,
            ))
            .first::<(Option<String>, Option<String>, String)>(conn)
            .optional()?
            .ok_or_else(|| ApiError::new("conflict", "Draft not found or revision changed"))?;
        // Keep the same conflict precedence as the write transaction below.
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
        let value: serde_json::Value = serde_json::from_str(&draft.2).map_err(internal_error)?;
        let write: crate::RecipeWrite = serde_json::from_value(value).map_err(|_| {
            ApiError::new(
                "invalid_request",
                "Draft is incomplete; title, servings, and body are required",
            )
        })?;
        crate::validate_write(&write)?;
        Ok(write)
    })
    .await
}

pub(crate) async fn save(
    pool: &sqlx::SqlitePool,
    owner: String,
    mut write: DraftWrite,
) -> Result<DraftDocument, ApiError> {
    if !write.document.is_object() {
        return Err(ApiError::new(
            "invalid_request",
            "document must be a JSON object",
        ));
    }
    let timestamp = now();
    let id = write.id.take().unwrap_or_else(|| new_id("drf"));
    database::diesel_call(pool, move |conn| {
        conn.immediate_transaction(|conn| {
            let existing = recipe_drafts::table
                .filter(recipe_drafts::id.eq(&id))
                .filter(recipe_drafts::owner_token_id.eq(&owner))
                .select((
                    recipe_drafts::revision,
                    recipe_drafts::base_recipe_id,
                    recipe_drafts::base_revision_id,
                    recipe_drafts::document,
                ))
                .first::<(i64, Option<String>, Option<String>, String)>(conn)
                .optional()?;
            if let Some(expected) = write.expected_revision {
                if existing.as_ref().map(|row| row.0) != Some(expected) {
                    return Err(ApiError::new(
                        "conflict",
                        "Draft not found or revision changed",
                    ));
                }
            } else {
                let found = if let Some(recipe_id) = write.recipe_id.as_deref() {
                    recipes::table
                        .filter(recipes::id.eq(recipe_id))
                        .select(recipes::id)
                        .first::<String>(conn)
                        .optional()?
                        .is_some()
                } else {
                    api_tokens::table
                        .filter(api_tokens::id.eq(&owner))
                        .filter(api_tokens::revoked.eq(0))
                        .select(api_tokens::token_hash)
                        .first::<String>(conn)
                        .optional()?
                        .is_some()
                };
                if !found {
                    let message = if write.recipe_id.is_some() {
                        "Recipe not found"
                    } else {
                        "Token not found"
                    };
                    return Err(ApiError::new("not_found", message));
                }
            }
            let (revision, base_recipe, base_revision, document) =
                if let Some((revision, base_recipe, base_revision, document)) = existing {
                    let expected = write.expected_revision.ok_or_else(|| {
                        ApiError::new(
                            "invalid_request",
                            "expected_revision is required to revise a draft",
                        )
                    })?;
                    if expected != revision {
                        return Err(ApiError::new("conflict", "The draft changed"));
                    }
                    let mut merged = serde_json::from_str::<
                        serde_json::Map<String, serde_json::Value>,
                    >(&document)
                    .map_err(internal_error)?;
                    if let Some(object) = write.document.as_object_mut() {
                        merged.append(object);
                    }
                    (
                        revision + 1,
                        base_recipe,
                        base_revision,
                        serde_json::Value::Object(merged),
                    )
                } else {
                    if write.expected_revision.is_some() {
                        return Err(ApiError::new("not_found", "Draft not found"));
                    }
                    let (base_recipe, base_revision) =
                        if let Some(recipe_id) = write.recipe_id.as_deref() {
                            let current = diesel_recipes::fetch_current_on(conn, recipe_id)?;
                            let base_revision = current.id.clone();
                            let mut base = serde_json::to_value(current.document()?)
                                .map_err(internal_error)?;
                            if let (Some(target), Some(fields)) =
                                (base.as_object_mut(), write.document.as_object())
                            {
                                target.extend(fields.clone());
                            }
                            write.document = base;
                            (Some(recipe_id.to_owned()), Some(base_revision))
                        } else {
                            (None, None)
                        };
                    (1, base_recipe, base_revision, write.document)
                };
            let encoded = serde_json::to_string(&document).map_err(internal_error)?;
            let occupied = recipe_drafts::table
                .filter(recipe_drafts::id.eq(&id))
                .select(recipe_drafts::owner_token_id)
                .first::<String>(conn)
                .optional()?;
            if let Some(existing_owner) = occupied {
                if existing_owner != owner {
                    return Err(ApiError::new("conflict", "Draft ID is already in use"));
                }
                diesel::update(recipe_drafts::table.filter(recipe_drafts::id.eq(&id)))
                    .set((
                        recipe_drafts::revision.eq(revision),
                        recipe_drafts::document.eq(&encoded),
                        recipe_drafts::updated_at.eq(&timestamp),
                    ))
                    .execute(conn)?;
            } else {
                diesel::insert_into(recipe_drafts::table)
                    .values(&NewDraft {
                        id: &id,
                        owner_token_id: &owner,
                        revision,
                        base_recipe_id: base_recipe.as_deref(),
                        base_revision_id: base_revision.as_deref(),
                        document: &encoded,
                        created_at: &timestamp,
                        updated_at: &timestamp,
                    })
                    .execute(conn)?;
            }
            Ok(DraftDocument {
                id,
                revision,
                base_recipe_id: base_recipe,
                base_revision,
                document,
                updated_at: timestamp,
            })
        })
    })
    .await
}
