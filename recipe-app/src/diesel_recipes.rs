//! Typed revision reads shared by the normal recipe read path.
use diesel::prelude::*;

use crate::schema::{recipe_revisions, recipes};
use crate::{database, ApiError, RevisionRow};

#[derive(Queryable, Selectable)]
#[diesel(table_name = recipe_revisions)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
struct RevisionRecord {
    id: String,
    recipe_id: String,
    created_at: String,
    author_label: String,
    title: String,
    description: String,
    servings: i64,
    tags: String,
    source_url: Option<String>,
    notes: Option<String>,
    body: String,
    deleted: i32,
    image_ref: Option<String>,
    reference_json: String,
    defining_ingredients: Option<String>,
}

impl From<RevisionRecord> for RevisionRow {
    fn from(record: RevisionRecord) -> Self {
        Self {
            id: record.id,
            recipe_id: record.recipe_id,
            created_at: record.created_at,
            author_label: record.author_label,
            title: record.title,
            description: record.description,
            servings: record.servings,
            tags: record.tags,
            defining_ingredients: record.defining_ingredients,
            source_url: record.source_url,
            reference_json: record.reference_json,
            notes: record.notes,
            body: record.body,
            deleted: i64::from(record.deleted),
            image_ref: record.image_ref,
        }
    }
}

/// Load the current revision on an existing connection, for callers that
/// already hold a transaction.
pub(crate) fn fetch_current_on(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<RevisionRow, ApiError> {
    recipes::table
        .inner_join(
            recipe_revisions::table.on(recipe_revisions::id.eq(recipes::current_revision_id)),
        )
        .filter(recipes::id.eq(id))
        .select(RevisionRecord::as_select())
        .first::<RevisionRecord>(conn)
        .optional()?
        .map(Into::into)
        .ok_or_else(|| ApiError::new("not_found", "Recipe not found"))
}

pub(crate) async fn fetch_current(
    pool: &sqlx::SqlitePool,
    id: String,
) -> Result<RevisionRow, ApiError> {
    database::diesel_read(pool, move |conn| fetch_current_on(conn, &id)).await
}

pub(crate) async fn fetch_revision(
    pool: &sqlx::SqlitePool,
    id: String,
    revision: String,
) -> Result<RevisionRow, ApiError> {
    database::diesel_read(pool, move |conn| {
        recipe_revisions::table
            .filter(recipe_revisions::recipe_id.eq(id))
            .filter(recipe_revisions::id.eq(revision))
            .select(RevisionRecord::as_select())
            .first::<RevisionRecord>(conn)
            .optional()?
            .map(Into::into)
            .ok_or_else(|| ApiError::new("not_found", "Recipe revision not found"))
    })
    .await
}

pub(crate) async fn list_revisions(
    pool: &sqlx::SqlitePool,
    id: String,
) -> Result<Vec<RevisionRow>, ApiError> {
    database::diesel_read(pool, move |conn| {
        recipe_revisions::table
            .filter(recipe_revisions::recipe_id.eq(id))
            .order((recipe_revisions::created_at, recipe_revisions::id))
            .select(RevisionRecord::as_select())
            .load::<RevisionRecord>(conn)
            .map(|rows| rows.into_iter().map(Into::into).collect())
            .map_err(ApiError::from)
    })
    .await
}

pub(crate) async fn current_revision(
    pool: &sqlx::SqlitePool,
    id: String,
) -> Result<Option<String>, ApiError> {
    database::diesel_read(pool, move |conn| {
        Ok(recipes::table
            .filter(recipes::id.eq(id))
            .select(recipes::current_revision_id)
            .first::<String>(conn)
            .optional()?)
    })
    .await
}
