//! Owner-scoped draft reads and guarded deletion for Durable Object SQLite.
use recipe_core::drafts::{DraftDocument, DraftWrite};
use serde::Deserialize;
use std::{cell::RefCell, rc::Rc};
use worker::{durable::Storage, Error, Result, SqlStorage, SqlStorageValue};

#[derive(Deserialize)]
struct DraftRow {
    id: String,
    revision: i64,
    base_recipe_id: Option<String>,
    base_revision_id: Option<String>,
    document: String,
    updated_at: String,
}

impl DraftRow {
    fn document(self) -> Result<DraftDocument> {
        Ok(DraftDocument {
            id: self.id,
            revision: self.revision,
            base_recipe_id: self.base_recipe_id,
            base_revision: self.base_revision_id,
            document: serde_json::from_str(&self.document)
                .map_err(|error| Error::RustError(error.to_string()))?,
            updated_at: self.updated_at,
        })
    }
}

pub fn get(sql: &SqlStorage, owner: &str, id: &str) -> Result<Option<DraftDocument>> {
    let rows: Vec<DraftRow> = sql
        .exec(
            "SELECT id,revision,base_recipe_id,base_revision_id,document,updated_at FROM recipe_drafts WHERE id=? AND owner_token_id=?",
            vec![id.into(), owner.into()],
        )?
        .to_array()?;
    rows.into_iter().next().map(DraftRow::document).transpose()
}

pub fn list(sql: &SqlStorage, owner: &str) -> Result<Vec<DraftDocument>> {
    let rows: Vec<DraftRow> = sql
        .exec(
            "SELECT id,revision,base_recipe_id,base_revision_id,document,updated_at FROM recipe_drafts WHERE owner_token_id=? ORDER BY updated_at,id",
            vec![owner.into()],
        )?
        .to_array()?;
    rows.into_iter().map(DraftRow::document).collect()
}

/// Delete only the caller's exact revision; false represents a conflict.
/// The API layer must reject nonpositive revisions as invalid requests first.
pub fn discard(sql: &SqlStorage, owner: &str, id: &str, revision: i64) -> Result<bool> {
    let revision = worker::SqlStorageValue::try_from_i64(revision)?;
    let result = sql.exec(
        "DELETE FROM recipe_drafts WHERE id=? AND owner_token_id=? AND revision=?",
        vec![id.into(), owner.into(), revision],
    )?;
    Ok(result.rows_written() > 0)
}

#[derive(Debug)]
pub enum SaveError {
    InvalidRequest(&'static str),
    Conflict(&'static str),
    NotFound(&'static str),
    Internal(String),
}

impl From<Error> for SaveError {
    fn from(error: Error) -> Self {
        Self::Internal(error.to_string())
    }
}

#[derive(Deserialize)]
struct Count {
    count: i64,
}

/// Save one draft atomically. `generated_id` is used only when the request
/// doesn't specify an ID; callers generate it using the application's ID
/// generator. No external I/O may occur inside this transaction.
pub async fn save(
    storage: &Storage,
    owner: String,
    generated_id: String,
    mut write: DraftWrite,
    timestamp: String,
) -> std::result::Result<DraftDocument, SaveError> {
    if !write.document.is_object() {
        return Err(SaveError::InvalidRequest("document must be a JSON object"));
    }
    let id = write.id.take().unwrap_or(generated_id);
    let sql = storage.sql();
    let result = Rc::new(RefCell::new(None));
    let captured = result.clone();
    let transaction = storage
        .transaction(move |_| async move {
            let outcome = save_inner(&sql, &owner, &id, write, &timestamp);
            let failed = outcome.is_err();
            *captured.borrow_mut() = Some(outcome);
            if failed {
                return Err(Error::RustError("draft save failed".into()));
            }
            Ok(())
        })
        .await;
    let outcome = result.borrow_mut().take();
    match (transaction, outcome) {
        (Ok(()), Some(Ok(document))) => Ok(document),
        (_, Some(Err(error))) => Err(error),
        (Err(error), _) => Err(error.into()),
        _ => Err(SaveError::Internal(
            "draft transaction returned no result".into(),
        )),
    }
}

fn save_inner(
    sql: &SqlStorage,
    owner: &str,
    id: &str,
    mut write: DraftWrite,
    timestamp: &str,
) -> std::result::Result<DraftDocument, SaveError> {
    let existing = get(sql, owner, id)?;
    if let Some(expected) = write.expected_revision {
        if existing.as_ref().map(|row| row.revision) != Some(expected) {
            return Err(SaveError::Conflict("Draft not found or revision changed"));
        }
    } else {
        let (query, value) = match write.recipe_id.as_deref() {
            Some(recipe_id) => (
                "SELECT count(*) AS count FROM recipes WHERE id=?",
                recipe_id,
            ),
            None => (
                "SELECT count(*) AS count FROM api_tokens WHERE id=? AND revoked=0",
                owner,
            ),
        };
        let rows: Vec<Count> = sql.exec(query, vec![value.into()])?.to_array()?;
        if rows.first().is_none_or(|row| row.count == 0) {
            return Err(SaveError::NotFound(if write.recipe_id.is_some() {
                "Recipe not found"
            } else {
                "Token not found"
            }));
        }
    }
    let (revision, base_recipe_id, base_revision, document) = if let Some(existing) = existing {
        if write.expected_revision.is_none() {
            return Err(SaveError::InvalidRequest(
                "expected_revision is required to revise a draft",
            ));
        }
        let mut merged = existing
            .document
            .as_object()
            .cloned()
            .ok_or_else(|| SaveError::Internal("stored draft is not an object".into()))?;
        merged.append(write.document.as_object_mut().expect("checked above"));
        let revision = existing
            .revision
            .checked_add(1)
            .filter(|value| *value <= 9_007_199_254_740_991)
            .ok_or_else(|| SaveError::Internal("draft revision exceeds safe range".into()))?;
        (
            revision,
            existing.base_recipe_id,
            existing.base_revision,
            serde_json::Value::Object(merged),
        )
    } else {
        let (base_recipe, base_revision) = if let Some(recipe_id) = write.recipe_id.as_deref() {
            let current = crate::recipes::get(sql, recipe_id)?
                .ok_or(SaveError::NotFound("Recipe not found"))?;
            let revision = current
                .revision
                .clone()
                .ok_or_else(|| SaveError::Internal("revision has no identity".into()))?;
            let mut base = serde_json::to_value(current)
                .map_err(|error| SaveError::Internal(error.to_string()))?;
            if let (Some(target), Some(fields)) = (base.as_object_mut(), write.document.as_object())
            {
                target.extend(fields.clone());
            }
            write.document = base;
            (Some(recipe_id.to_owned()), Some(revision))
        } else {
            (None, None)
        };
        (1, base_recipe, base_revision, write.document)
    };
    let encoded =
        serde_json::to_string(&document).map_err(|error| SaveError::Internal(error.to_string()))?;
    let occupied: Vec<Count> = sql
        .exec(
            "SELECT count(*) AS count FROM recipe_drafts WHERE id=? AND owner_token_id<>?",
            vec![id.into(), owner.into()],
        )?
        .to_array()?;
    if occupied.first().is_some_and(|row| row.count != 0) {
        return Err(SaveError::Conflict("Draft ID is already in use"));
    }
    let revision_value = SqlStorageValue::try_from_i64(revision)?;
    let cursor = sql.exec(
        "INSERT INTO recipe_drafts(id,owner_token_id,revision,base_recipe_id,base_revision_id,document,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET revision=excluded.revision,document=excluded.document,updated_at=excluded.updated_at WHERE owner_token_id=excluded.owner_token_id AND revision=?",
        vec![id.into(),owner.into(),revision_value,base_recipe_id.clone().into(),base_revision.clone().into(),encoded.into(),timestamp.into(),timestamp.into(),SqlStorageValue::try_from_i64(revision-1)?],
    )?;
    if cursor.rows_written() == 0 {
        return Err(SaveError::Conflict("Draft ID is already in use"));
    }
    Ok(DraftDocument {
        id: id.into(),
        revision,
        base_recipe_id,
        base_revision,
        document,
        updated_at: timestamp.into(),
    })
}
