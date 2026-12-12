//! Owner-scoped draft reads and guarded deletion for Durable Object SQLite.
use recipe_core::drafts::DraftDocument;
use serde::Deserialize;
use worker::{Error, Result, SqlStorage};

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
