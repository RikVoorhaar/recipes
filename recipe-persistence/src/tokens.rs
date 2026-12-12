//! Bearer-token persistence for a SQLite-backed Durable Object.
use recipe_core::authentication::{matching_token, token_hash};
use serde::Deserialize;
use worker::{Error, Result, SqlStorage};

#[derive(Deserialize)]
struct TokenRow {
    token_hash: String,
    label: String,
    id: Option<String>,
}

/// Authenticated token identity. Recheck `is_active` before later operations
/// if external I/O has occurred since authentication.
pub struct Caller {
    pub label: String,
    pub token_id: String,
    pub token_hash: String,
}

pub fn authorize(sql: &SqlStorage, secret: &str, timestamp: &str) -> Result<Option<Caller>> {
    let rows: Vec<TokenRow> = sql
        .exec(
            "SELECT token_hash, label, id FROM api_tokens WHERE revoked=0",
            None,
        )?
        .to_array()?;
    // Fail closed on a malformed active identity, as the native backend does.
    if rows.iter().any(|row| row.id.is_none()) {
        return Err(Error::RustError("token has no identity".into()));
    }
    let candidate = token_hash(secret);
    let caller = matching_token(&candidate, rows, |row| &row.token_hash).map(|row| Caller {
        label: row.label,
        token_id: row.id.expect("checked above"),
        token_hash: candidate,
    });
    if let Some(caller) = &caller {
        // Activity is never allowed to turn an otherwise valid login into a
        // failure.
        let _ = record_activity(sql, caller, timestamp);
    }
    Ok(caller)
}

#[derive(Deserialize)]
struct Active {
    active: i64,
}

pub fn is_active(sql: &SqlStorage, caller: &Caller) -> Result<bool> {
    let rows: Vec<Active> = sql
        .exec(
            "SELECT EXISTS(SELECT 1 FROM api_tokens WHERE id=? AND token_hash=? AND revoked=0) AS active",
            vec![caller.token_id.as_str().into(), caller.token_hash.as_str().into()],
        )?
        .to_array()?;
    Ok(rows.first().is_some_and(|row| row.active == 1))
}

/// Best-effort bookkeeping; guard against rotation and older timestamps.
pub fn record_activity(sql: &SqlStorage, caller: &Caller, timestamp: &str) -> Result<()> {
    sql.exec(
        "UPDATE api_tokens SET last_used_at=? WHERE id=? AND token_hash=? AND revoked=0 AND (last_used_at IS NULL OR last_used_at < ?)",
        vec![timestamp.into(), caller.token_id.as_str().into(), caller.token_hash.as_str().into(), timestamp.into()],
    )?;
    Ok(())
}
