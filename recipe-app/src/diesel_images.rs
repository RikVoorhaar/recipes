//! Diesel lookups and guards for opaque image references.
use diesel::prelude::*;

use crate::schema::{draft_cover_candidates, private_image_refs, recipe_drafts, recipe_revisions};
use crate::{database, ApiError};

pub(crate) async fn is_private(
    pool: &sqlx::SqlitePool,
    reference: String,
) -> Result<bool, ApiError> {
    database::diesel_read(pool, move |conn| {
        Ok(private_image_refs::table
            .filter(private_image_refs::image_ref.eq(reference))
            .select(private_image_refs::image_ref)
            .first::<String>(conn)
            .optional()?
            .is_some())
    })
    .await
}

pub(crate) async fn is_published(
    pool: &sqlx::SqlitePool,
    reference: String,
) -> Result<bool, ApiError> {
    database::diesel_read(pool, move |conn| {
        Ok(recipe_revisions::table
            .filter(recipe_revisions::image_ref.eq(reference))
            .select(recipe_revisions::id)
            .first::<String>(conn)
            .optional()?
            .is_some())
    })
    .await
}

/// Durably guard a generated image before it reaches shared storage.
pub(crate) async fn guard_private(
    pool: &sqlx::SqlitePool,
    reference: String,
) -> Result<(), ApiError> {
    database::diesel_call(pool, move |conn| {
        diesel::insert_into(private_image_refs::table)
            .values(private_image_refs::image_ref.eq(reference))
            .execute(conn)?;
        Ok(())
    })
    .await
}

pub(crate) async fn draft_revision(
    pool: &sqlx::SqlitePool,
    owner: String,
    id: String,
) -> Result<Option<i64>, ApiError> {
    database::diesel_read(pool, move |conn| {
        Ok(recipe_drafts::table
            .filter(recipe_drafts::id.eq(id))
            .filter(recipe_drafts::owner_token_id.eq(owner))
            .select(recipe_drafts::revision)
            .first::<i64>(conn)
            .optional()?)
    })
    .await
}

pub(crate) async fn draft_cover_candidate(
    pool: &sqlx::SqlitePool,
    reference: String,
    draft_id: String,
) -> Result<Option<(String, i64)>, ApiError> {
    database::diesel_read(pool, move |conn| {
        Ok(draft_cover_candidates::table
            .filter(draft_cover_candidates::image_ref.eq(reference))
            .filter(draft_cover_candidates::draft_id.eq(draft_id))
            .select((
                draft_cover_candidates::owner_token_id,
                draft_cover_candidates::draft_revision,
            ))
            .first::<(String, i64)>(conn)
            .optional()?)
    })
    .await
}
