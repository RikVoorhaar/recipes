//! Diesel token lookup and best-effort activity recording.
use diesel::prelude::*;

use crate::schema::api_tokens;
use crate::{database, internal_error, ApiError, TokenRow};

pub(crate) async fn active_tokens(pool: &sqlx::SqlitePool) -> Result<Vec<TokenRow>, ApiError> {
    database::diesel_read(pool, |conn| {
        api_tokens::table
            .filter(api_tokens::revoked.eq(0))
            .select((api_tokens::token_hash, api_tokens::label, api_tokens::id))
            .load::<(String, String, Option<String>)>(conn)?
            .into_iter()
            .map(|(token_hash, label, id)| {
                Ok(TokenRow {
                    token_hash,
                    label,
                    id: id.ok_or_else(|| internal_error("token has no identity"))?,
                })
            })
            .collect()
    })
    .await
}

pub(crate) async fn is_active(
    pool: &sqlx::SqlitePool,
    id: String,
    hash: String,
) -> Result<bool, ApiError> {
    database::diesel_read(pool, move |conn| {
        Ok(api_tokens::table
            .filter(api_tokens::id.eq(id))
            .filter(api_tokens::token_hash.eq(hash))
            .filter(api_tokens::revoked.eq(0))
            .select(api_tokens::token_hash)
            .first::<String>(conn)
            .optional()?
            .is_some())
    })
    .await
}

pub(crate) async fn record_activity(
    pool: &sqlx::SqlitePool,
    id: String,
    hash: String,
    timestamp: String,
) -> Result<(), ApiError> {
    database::diesel_call(pool, move |conn| {
        diesel::update(
            api_tokens::table
                .filter(api_tokens::id.eq(id))
                .filter(api_tokens::token_hash.eq(hash))
                .filter(api_tokens::revoked.eq(0))
                .filter(
                    api_tokens::last_used_at
                        .is_null()
                        .or(api_tokens::last_used_at.lt(&timestamp)),
                ),
        )
        .set(api_tokens::last_used_at.eq(&timestamp))
        .execute(conn)?;
        Ok(())
    })
    .await
}
