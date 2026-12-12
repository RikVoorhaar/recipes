//! Atomic publication of an owner-private draft in Durable Object SQLite.
use crate::drafts;
use cooklang::CooklangParser;
use recipe_core::{normalize, validation, RecipeWrite};
use serde::Deserialize;
use std::{cell::RefCell, rc::Rc};
use uuid::Uuid;
use worker::{durable::Storage, Error, SqlStorage, SqlStorageValue};

#[derive(Debug)]
pub enum PublishError {
    InvalidRequest(String),
    InvalidCooklang(validation::ValidationError),
    Conflict {
        message: &'static str,
        current_revision: Option<String>,
    },
    NotFound(&'static str),
    Internal(String),
}

impl From<Error> for PublishError {
    fn from(error: Error) -> Self {
        Self::Internal(error.to_string())
    }
}

pub struct PublishRequest {
    pub owner: String,
    pub author: String,
    pub draft_id: String,
    pub expected_revision: i64,
    pub selected_image: Option<String>,
    /// Generated outside the transaction using the application's ID generator.
    pub new_recipe_id: String,
    pub new_revision_id: String,
    pub timestamp: String,
}

pub struct Published {
    pub recipe_id: String,
    pub revision_id: String,
    pub warnings: Vec<String>,
}

#[derive(Deserialize)]
struct Current {
    current_revision_id: String,
    deleted: i64,
}

#[derive(Deserialize)]
struct ImageRow {
    image_ref: Option<String>,
}

#[derive(Deserialize)]
struct Count {
    count: i64,
}

#[derive(Deserialize)]
struct Ingredient {
    id: String,
    redirect_to: Option<String>,
}

#[derive(Deserialize)]
struct IngredientId {
    ingredient_id: String,
}

/// Publication performs all revision, candidate, privacy and derived-index
/// writes in one transaction. Validation and SQL are synchronous within it.
pub async fn publish(
    storage: &Storage,
    request: PublishRequest,
) -> std::result::Result<Published, PublishError> {
    if request.expected_revision <= 0 {
        return Err(PublishError::InvalidRequest(
            "expected_revision must be positive".into(),
        ));
    }
    let sql = storage.sql();
    let outcome = Rc::new(RefCell::new(None));
    let captured = outcome.clone();
    let transaction = storage
        .transaction(move |_| async move {
            let result = publish_inner(&sql, request);
            let failed = result.is_err();
            *captured.borrow_mut() = Some(result);
            if failed {
                return Err(Error::RustError("draft publication failed".into()));
            }
            Ok(())
        })
        .await;
    let result = outcome.borrow_mut().take();
    match (transaction, result) {
        (Ok(()), Some(Ok(published))) => Ok(published),
        (_, Some(Err(error))) => Err(error),
        (Err(error), _) => Err(error.into()),
        _ => Err(PublishError::Internal(
            "publication transaction returned no result".into(),
        )),
    }
}

fn publish_inner(
    sql: &SqlStorage,
    request: PublishRequest,
) -> std::result::Result<Published, PublishError> {
    let draft = drafts::get(sql, &request.owner, &request.draft_id)?
        .filter(|draft| draft.revision == request.expected_revision)
        .ok_or(PublishError::Conflict {
            message: "Draft not found or revision changed",
            current_revision: None,
        })?;
    let previous_image =
        if let (Some(recipe), Some(base)) = (&draft.base_recipe_id, &draft.base_revision) {
            let current: Vec<Current> = sql
                .exec(
                    "SELECT current_revision_id,deleted FROM recipes WHERE id=?",
                    vec![recipe.as_str().into()],
                )?
                .to_array()?;
            let current = current
                .into_iter()
                .next()
                .ok_or(PublishError::NotFound("Recipe not found"))?;
            if current.current_revision_id != *base || current.deleted != 0 {
                return Err(PublishError::Conflict {
                    message: "The recipe changed since this draft was started",
                    current_revision: Some(current.current_revision_id),
                });
            }
            let images: Vec<ImageRow> = sql
                .exec(
                    "SELECT image_ref FROM recipe_revisions WHERE recipe_id=? AND id=?",
                    vec![recipe.as_str().into(), base.as_str().into()],
                )?
                .to_array()?;
            images
                .into_iter()
                .next()
                .ok_or(PublishError::NotFound("Recipe revision not found"))?
                .image_ref
        } else {
            None
        };
    let write: RecipeWrite = serde_json::from_value(draft.document).map_err(|_| {
        PublishError::InvalidRequest(
            "Draft is incomplete; title, servings, and body are required".into(),
        )
    })?;
    validation::validate_write(&write)
        .map_err(|message| PublishError::InvalidRequest(message.into()))?;
    let warnings = validation::validate_body(&CooklangParser::extended(), &write.body)
        .map_err(PublishError::InvalidCooklang)?;
    if let Some(reference) = request.selected_image.as_deref() {
        let rows: Vec<Count> = sql.exec(
            "SELECT count(*) AS count FROM draft_cover_candidates WHERE image_ref=? AND draft_id=? AND owner_token_id=?",
            vec![reference.into(), request.draft_id.as_str().into(), request.owner.as_str().into()],
        )?.to_array()?;
        if !reference.starts_with("dimg_") || rows.first().is_none_or(|row| row.count == 0) {
            return Err(PublishError::NotFound("Draft cover candidate not found"));
        }
    }
    let recipe_id = if let (Some(recipe), Some(_)) = (draft.base_recipe_id, draft.base_revision) {
        sql.exec(
            "UPDATE recipes SET current_revision_id=? WHERE id=?",
            vec![
                request.new_revision_id.as_str().into(),
                recipe.as_str().into(),
            ],
        )?;
        recipe
    } else {
        sql.exec(
            "INSERT INTO recipes(id,current_revision_id) VALUES(?,?)",
            vec![
                request.new_recipe_id.as_str().into(),
                request.new_revision_id.as_str().into(),
            ],
        )?;
        request.new_recipe_id.clone()
    };
    let image = request.selected_image.clone().or(previous_image);
    insert_revision(
        sql,
        &recipe_id,
        &request.new_revision_id,
        &request.timestamp,
        &request.author,
        &write,
        false,
        image.as_deref(),
    )?;
    if let Some(reference) = request.selected_image.as_deref() {
        sql.exec(
            "DELETE FROM private_image_refs WHERE image_ref=?",
            vec![reference.into()],
        )?;
    }
    derive_ingredients(
        sql,
        &request.new_revision_id,
        &write.body,
        &request.author,
        &request.timestamp,
    )?;
    sql.exec(
        "DELETE FROM recipe_drafts WHERE id=? AND owner_token_id=? AND revision=?",
        vec![
            request.draft_id.as_str().into(),
            request.owner.as_str().into(),
            SqlStorageValue::try_from_i64(request.expected_revision)?,
        ],
    )?;
    Ok(Published {
        recipe_id,
        revision_id: request.new_revision_id,
        warnings,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_revision(
    sql: &SqlStorage,
    recipe_id: &str,
    revision_id: &str,
    timestamp: &str,
    author: &str,
    write: &RecipeWrite,
    deleted: bool,
    image: Option<&str>,
) -> std::result::Result<(), PublishError> {
    let tags = serde_json::to_string(&write.tags)
        .map_err(|error| PublishError::Internal(error.to_string()))?;
    let defining = write
        .defining_ingredients
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| PublishError::Internal(error.to_string()))?;
    let references = serde_json::to_string(&write.references)
        .map_err(|error| PublishError::Internal(error.to_string()))?;
    sql.exec(
        "INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,defining_ingredients,source_url,reference_json,notes,body,deleted,image_ref) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        vec![revision_id.into(),recipe_id.into(),timestamp.into(),author.into(),write.title.as_str().into(),write.description.as_str().into(),i64::from(write.servings).into(),tags.into(),defining.into(),write.source_url.clone().into(),references.into(),write.notes.clone().into(),write.body.as_str().into(),i64::from(deleted).into(),image.map(str::to_owned).into()],
    )?;
    Ok(())
}

pub(crate) fn derive_ingredients(
    sql: &SqlStorage,
    revision: &str,
    body: &str,
    author: &str,
    timestamp: &str,
) -> std::result::Result<(), PublishError> {
    for (ordinal, wording) in validation::ingredient_names(body).iter().enumerate() {
        let normalized = normalize(wording);
        let canonical: Vec<Ingredient> = sql
            .exec(
                "SELECT id,redirect_to FROM ingredients WHERE normalized_name=?",
                vec![normalized.as_str().into()],
            )?
            .to_array()?;
        let id = if let Some(row) = canonical.into_iter().next() {
            row.redirect_to.unwrap_or(row.id)
        } else {
            let aliases: Vec<IngredientId> = sql
                .exec(
                    "SELECT ingredient_id FROM ingredient_aliases WHERE normalized_alias=?",
                    vec![normalized.as_str().into()],
                )?
                .to_array()?;
            if let Some(row) = aliases.into_iter().next() {
                row.ingredient_id
            } else {
                let id = format!("ing_{}", Uuid::new_v4().simple());
                sql.exec(
                    "INSERT INTO ingredients(id,name,normalized_name) VALUES(?,?,?)",
                    vec![
                        id.as_str().into(),
                        wording.trim().into(),
                        normalized.as_str().into(),
                    ],
                )?;
                sql.exec("INSERT INTO ingredient_history(ingredient_id,action,name,details,created_at,author_label) VALUES(?,'created',?,'{}',?,?)", vec![id.as_str().into(),wording.trim().into(),timestamp.into(),author.into()])?;
                id
            }
        };
        let ordinal =
            i64::try_from(ordinal).map_err(|error| PublishError::Internal(error.to_string()))?;
        let ordinal = SqlStorageValue::try_from_i64(ordinal)?;
        sql.exec("INSERT INTO ingredient_resolution_provenance(revision_id,ordinal,normalized_wording,ingredient_id) VALUES(?,?,?,?)", vec![revision.into(),ordinal.clone(),normalized.as_str().into(),id.as_str().into()])?;
        sql.exec("INSERT INTO ingredient_occurrences(revision_id,ordinal,wording,normalized_wording,ingredient_id) VALUES(?,?,?,?,?)", vec![revision.into(),ordinal,wording.as_str().into(),normalized.as_str().into(),id.as_str().into()])?;
    }
    Ok(())
}
