//! Revision-preserving delete, restore and historical restore operations.
use crate::{publication, recipes};
use recipe_core::{validation, RecipeDocument, RecipeWrite};
use serde::Deserialize;
use std::{cell::RefCell, rc::Rc};
use worker::{durable::Storage, Error, SqlStorage};

#[derive(Debug)]
pub enum HistoryError {
    NotFound,
    ImageNotFound,
    Conflict { current_revision: Option<String> },
    Internal(String),
}

impl From<Error> for HistoryError {
    fn from(error: Error) -> Self {
        Self::Internal(error.to_string())
    }
}

pub struct StateChange {
    pub recipe_id: String,
    pub base_revision: String,
    /// Omit to use the current revision; provide one to restore history.
    pub source_revision: Option<String>,
    pub new_revision: String,
    pub deleted: bool,
    pub author: String,
    pub timestamp: String,
}

#[derive(Deserialize)]
struct Count {
    count: i64,
}

#[derive(Deserialize)]
struct Current {
    current_revision_id: String,
}

/// Append an immutable state revision and copy its ingredient provenance.
pub async fn change(
    storage: &Storage,
    request: StateChange,
) -> std::result::Result<RecipeDocument, HistoryError> {
    apply(storage, request, None).await
}

/// Attach or detach an image only on a live recipe. External attachments must
/// not use private image refs; trusted cover promotion can release its guard.
pub async fn change_image(
    storage: &Storage,
    request: StateChange,
    image: Option<String>,
    promote_private: bool,
) -> std::result::Result<RecipeDocument, HistoryError> {
    apply(storage, request, Some((image, promote_private))).await
}

async fn apply(
    storage: &Storage,
    request: StateChange,
    image_change: Option<(Option<String>, bool)>,
) -> std::result::Result<RecipeDocument, HistoryError> {
    let sql = storage.sql();
    let outcome = Rc::new(RefCell::new(None));
    let captured = outcome.clone();
    let transaction = storage
        .transaction(move |_| async move {
            let result = change_inner(&sql, request, image_change);
            let failed = result.is_err();
            *captured.borrow_mut() = Some(result);
            if failed {
                return Err(Error::RustError("recipe state change failed".into()));
            }
            Ok(())
        })
        .await;
    let result = outcome.borrow_mut().take();
    match (transaction, result) {
        (Ok(()), Some(Ok(document))) => Ok(document),
        (_, Some(Err(error))) => Err(error),
        (Err(error), _) => Err(error.into()),
        _ => Err(HistoryError::Internal(
            "state transaction returned no result".into(),
        )),
    }
}

fn change_inner(
    sql: &SqlStorage,
    request: StateChange,
    image_change: Option<(Option<String>, bool)>,
) -> std::result::Result<RecipeDocument, HistoryError> {
    let source = match request.source_revision.as_deref() {
        Some(revision) => recipes::get_revision(sql, &request.recipe_id, revision)?,
        None => recipes::get(sql, &request.recipe_id)?,
    }
    .ok_or(HistoryError::NotFound)?;
    let source_id = source
        .revision
        .clone()
        .ok_or_else(|| HistoryError::Internal("revision has no identity".into()))?;
    let image = match &image_change {
        Some((image, false)) => {
            if let Some(reference) = image {
                let rows: Vec<Count> = sql
                    .exec(
                        "SELECT count(*) AS count FROM private_image_refs WHERE image_ref=?",
                        vec![reference.as_str().into()],
                    )?
                    .to_array()?;
                if rows.first().is_some_and(|row| row.count != 0) {
                    return Err(HistoryError::ImageNotFound);
                }
            }
            image.clone()
        }
        Some((image, true)) => image.clone(),
        None => source.image.as_ref().map(|image| image.r#ref.clone()),
    };
    let body = source.body.clone();
    let write: RecipeWrite = serde_json::from_value(
        serde_json::to_value(source).map_err(|error| HistoryError::Internal(error.to_string()))?,
    )
    .map_err(|error| HistoryError::Internal(error.to_string()))?;
    let query = if image_change.is_some() {
        "UPDATE recipes SET current_revision_id=?,deleted=? WHERE id=? AND current_revision_id=? AND deleted=0"
    } else {
        "UPDATE recipes SET current_revision_id=?,deleted=? WHERE id=? AND current_revision_id=?"
    };
    let updated = sql.exec(
        query,
        vec![
            request.new_revision.as_str().into(),
            i64::from(request.deleted).into(),
            request.recipe_id.as_str().into(),
            request.base_revision.as_str().into(),
        ],
    )?;
    if updated.rows_written() == 0 {
        let current: Vec<Current> = sql
            .exec(
                "SELECT current_revision_id FROM recipes WHERE id=?",
                vec![request.recipe_id.as_str().into()],
            )?
            .to_array()?;
        return Err(HistoryError::Conflict {
            current_revision: current
                .into_iter()
                .next()
                .map(|row| row.current_revision_id),
        });
    }
    publication::insert_revision(
        sql,
        &request.recipe_id,
        &request.new_revision,
        &request.timestamp,
        &request.author,
        &write,
        request.deleted,
        image.as_deref(),
    )
    .map_err(|error| HistoryError::Internal(format!("{error:?}")))?;
    if let Some((Some(reference), true)) = &image_change {
        sql.exec(
            "DELETE FROM private_image_refs WHERE image_ref=?",
            vec![reference.as_str().into()],
        )?;
    }
    let rows: Vec<Count> = sql
        .exec(
            "SELECT count(*) AS count FROM ingredient_occurrences WHERE revision_id=?",
            vec![source_id.as_str().into()],
        )?
        .to_array()?;
    if rows.first().is_none_or(|row| row.count == 0)
        && !validation::ingredient_names(&body).is_empty()
    {
        publication::derive_ingredients(
            sql,
            &request.new_revision,
            &body,
            &request.author,
            &request.timestamp,
        )
        .map_err(|error| HistoryError::Internal(format!("{error:?}")))?;
    } else {
        sql.exec("INSERT INTO ingredient_resolution_provenance(revision_id,ordinal,normalized_wording,ingredient_id) SELECT ?,o.ordinal,o.normalized_wording,COALESCE(p.ingredient_id,o.ingredient_id) FROM ingredient_occurrences o LEFT JOIN ingredient_resolution_provenance p ON p.revision_id=o.revision_id AND p.ordinal=o.ordinal WHERE o.revision_id=?",vec![request.new_revision.as_str().into(),source_id.as_str().into()])?;
        sql.exec("INSERT INTO ingredient_occurrences(revision_id,ordinal,wording,normalized_wording,ingredient_id) SELECT ?,o.ordinal,o.wording,o.normalized_wording,COALESCE(p.ingredient_id,o.ingredient_id) FROM ingredient_occurrences o LEFT JOIN ingredient_resolution_provenance p ON p.revision_id=o.revision_id AND p.ordinal=o.ordinal WHERE o.revision_id=?",vec![request.new_revision.as_str().into(),source_id.as_str().into()])?;
    }
    recipes::get_revision(sql, &request.recipe_id, &request.new_revision)?
        .ok_or_else(|| HistoryError::Internal("new revision missing".into()))
}
