//! Current and historical recipe reads for Durable Object SQLite.
use recipe_core::{ImageReference, RecipeDocument};
use serde::Deserialize;
use worker::{Error, Result, SqlStorage};

const COLUMNS: &str = "r.id,r.recipe_id,r.created_at,r.author_label,r.title,r.description,r.servings,r.tags,r.defining_ingredients,r.source_url,r.reference_json,r.notes,r.body,r.deleted,r.image_ref";

#[derive(Deserialize)]
pub(crate) struct RevisionRow {
    pub(crate) id: String,
    pub(crate) recipe_id: String,
    pub(crate) created_at: String,
    pub(crate) author_label: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) servings: i64,
    pub(crate) tags: String,
    pub(crate) defining_ingredients: Option<String>,
    pub(crate) source_url: Option<String>,
    pub(crate) reference_json: String,
    pub(crate) notes: Option<String>,
    pub(crate) body: String,
    pub(crate) deleted: i64,
    pub(crate) image_ref: Option<String>,
}

impl RevisionRow {
    pub(crate) fn document(self) -> Result<RecipeDocument> {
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

/// A current public recipe together with its publication date.
#[derive(Debug)]
pub struct PublicRecipe {
    pub recipe: RecipeDocument,
    pub added: String,
}

#[derive(Deserialize)]
struct PublicRow {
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
    added: String,
}

impl PublicRow {
    fn revision(self) -> RevisionRow {
        RevisionRow {
            id: self.id,
            recipe_id: self.recipe_id,
            created_at: self.created_at,
            author_label: self.author_label,
            title: self.title,
            description: self.description,
            servings: self.servings,
            tags: self.tags,
            defining_ingredients: self.defining_ingredients,
            source_url: self.source_url,
            reference_json: self.reference_json,
            notes: self.notes,
            body: self.body,
            deleted: self.deleted,
            image_ref: self.image_ref,
        }
    }
}

/// Current non-deleted recipes. `newest` orders by publication date, otherwise
/// by case-insensitive title with identity as a stable tie-breaker.
pub fn public_list(sql: &SqlStorage, newest: bool) -> Result<Vec<PublicRecipe>> {
    let order = if newest {
        "added DESC, r.title COLLATE NOCASE, p.id"
    } else {
        "r.title COLLATE NOCASE, p.id"
    };
    let rows: Vec<PublicRow> = sql.exec(
        &format!(
            "SELECT {COLUMNS}, COALESCE(p.added_at,(SELECT MIN(created_at) FROM recipe_revisions WHERE recipe_id=p.id)) AS added FROM recipe_revisions r JOIN recipes p ON p.current_revision_id=r.id WHERE p.deleted=0 ORDER BY {order}"
        ),
        None,
    )?.to_array()?;
    rows.into_iter()
        .map(|row| {
            let added = row.added.clone();
            Ok(PublicRecipe {
                added,
                recipe: row.revision().document()?,
            })
        })
        .collect::<Result<Vec<_>>>()
}

pub fn public_get(sql: &SqlStorage, id: &str) -> Result<Option<PublicRecipe>> {
    let rows: Vec<PublicRow> = sql.exec(
        &format!(
            "SELECT {COLUMNS}, COALESCE(p.added_at,(SELECT MIN(created_at) FROM recipe_revisions WHERE recipe_id=p.id)) AS added FROM recipe_revisions r JOIN recipes p ON p.current_revision_id=r.id WHERE p.id=? AND p.deleted=0 AND r.deleted=0"
        ),
        vec![id.into()],
    )?.to_array()?;
    rows.into_iter()
        .next()
        .map(|row| {
            let added = row.added.clone();
            Ok(PublicRecipe {
                added,
                recipe: row.revision().document()?,
            })
        })
        .transpose()
}

pub(crate) fn list_all(sql: &SqlStorage) -> Result<Vec<RevisionRow>> {
    let rows: Vec<RevisionRow> = sql.exec(
        &format!("SELECT {COLUMNS} FROM recipes p JOIN recipe_revisions r ON r.id=p.current_revision_id ORDER BY r.title COLLATE NOCASE"),
        None,
    )?.to_array()?;
    Ok(rows)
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
