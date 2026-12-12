//! Current and historical recipe reads for Durable Object SQLite.
use recipe_core::{ImageReference, RecipeDocument};
use serde::Deserialize;
use worker::{Error, Result, SqlStorage};

const COLUMNS: &str = "r.id,r.recipe_id,r.created_at,r.author_label,r.title,r.description,r.servings,r.tags,r.defining_ingredients,r.source_url,r.reference_json,r.notes,r.body,r.deleted,r.image_ref";

#[derive(Deserialize)]
struct RevisionRow {
    id: String,
    recipe_id: String,
    created_at: String,
    author_label: String,
    title: String,
    description: String,
    servings: i64,
    tags: String,
    defining_ingredients: Option<String>,
    source_url: Option<String>,
    reference_json: String,
    notes: Option<String>,
    body: String,
    deleted: i64,
    image_ref: Option<String>,
}

impl RevisionRow {
    fn document(self) -> Result<RecipeDocument> {
        let decode_error = |error: serde_json::Error| Error::RustError(error.to_string());
        Ok(RecipeDocument {
            id: Some(self.recipe_id),
            revision: Some(self.id),
            revision_created_at: Some(self.created_at),
            title: self.title,
            description: self.description,
            servings: self.servings as u32,
            tags: serde_json::from_str(&self.tags).unwrap_or_default(),
            defining_ingredients: self
                .defining_ingredients
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(decode_error)?,
            source_url: self.source_url,
            references: serde_json::from_str(&self.reference_json).map_err(decode_error)?,
            notes: self.notes,
            body: self.body,
            deleted: self.deleted != 0,
            image: self.image_ref.map(|reference| ImageReference {
                url: format!("/images/{reference}"),
                r#ref: reference,
            }),
            author_label: Some(self.author_label),
        })
    }
}

/// Return the current revision, including deleted recipes, as the native MCP does.
pub fn get(sql: &SqlStorage, id: &str) -> Result<Option<RecipeDocument>> {
    let rows: Vec<RevisionRow> = sql.exec(
        &format!("SELECT {COLUMNS} FROM recipes p JOIN recipe_revisions r ON r.id=p.current_revision_id WHERE p.id=?"),
        vec![id.into()],
    )?.to_array()?;
    rows.into_iter()
        .next()
        .map(RevisionRow::document)
        .transpose()
}

pub fn list(sql: &SqlStorage) -> Result<Vec<RecipeDocument>> {
    let rows: Vec<RevisionRow> = sql.exec(
        &format!("SELECT {COLUMNS} FROM recipe_revisions r JOIN recipes p ON p.current_revision_id=r.id WHERE p.deleted=0 ORDER BY r.title COLLATE NOCASE"),
        None,
    )?.to_array()?;
    rows.into_iter().map(RevisionRow::document).collect()
}

pub fn get_revision(sql: &SqlStorage, id: &str, revision: &str) -> Result<Option<RecipeDocument>> {
    let rows: Vec<RevisionRow> = sql
        .exec(
            &format!("SELECT {COLUMNS} FROM recipe_revisions r WHERE r.recipe_id=? AND r.id=?"),
            vec![id.into(), revision.into()],
        )?
        .to_array()?;
    rows.into_iter()
        .next()
        .map(RevisionRow::document)
        .transpose()
}

/// An empty result means the recipe has no revisions and maps to not found.
pub fn list_revisions(sql: &SqlStorage, id: &str) -> Result<Vec<RecipeDocument>> {
    let rows: Vec<RevisionRow> = sql.exec(
        &format!("SELECT {COLUMNS} FROM recipe_revisions r WHERE r.recipe_id=? ORDER BY r.created_at,r.id"),
        vec![id.into()],
    )?.to_array()?;
    rows.into_iter().map(RevisionRow::document).collect()
}
