//! One-time full import of an existing SQLite book into the Worker database.
//!
//! The native backup/export tooling generates INSERT-only chunks. The Worker
//! verifies each chunk's digest and applies it in one transaction, so a failed
//! transfer leaves the previous chunk boundary intact and can be resumed.
use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use recipe_core::authentication::{matching_token, token_hash};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use worker::{Env, SqlStorage};

#[derive(Serialize, Deserialize)]
struct ImportState {
    chunks: usize,
    next: usize,
    tables: BTreeMap<String, i64>,
}

#[derive(Deserialize)]
struct Manifest {
    chunks: usize,
    tables: BTreeMap<String, i64>,
}

#[derive(Deserialize)]
struct Count {
    count: i64,
}

fn authorized(headers: &HeaderMap, env: &Env) -> bool {
    let Ok(tokens) = env.var("IMPORT_TOKEN") else {
        return false;
    };
    let expected = token_hash(&tokens.to_string());
    if tokens.to_string().is_empty() {
        return false;
    }
    let Some(provided) = headers
        .get("x-import-token")
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    matching_token(&token_hash(provided), [expected], |expected: &String| {
        expected.as_str()
    })
    .is_some()
}

fn state(sql: &SqlStorage) -> Result<Option<ImportState>, worker::Error> {
    #[derive(Deserialize)]
    struct Row {
        value: String,
    }
    let rows: Vec<Row> = sql
        .exec(
            "SELECT value FROM app_metadata WHERE key='worker_import_state'",
            None,
        )?
        .to_array()?;
    rows.into_iter()
        .next()
        .map(|row| {
            serde_json::from_str(&row.value)
                .map_err(|_| worker::Error::RustError("invalid import state".into()))
        })
        .transpose()
}

fn write_state(sql: &SqlStorage, state: &ImportState) -> Result<(), worker::Error> {
    sql.exec(
        "INSERT INTO app_metadata(key,value) VALUES('worker_import_state',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        vec![serde_json::to_string(state).map_err(|error| worker::Error::RustError(error.to_string()))?.into()],
    )?;
    Ok(())
}

fn count(sql: &SqlStorage, table: &str) -> Result<i64, worker::Error> {
    if !table
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err(worker::Error::RustError("invalid table name".into()));
    }
    let rows: Vec<Count> = sql
        .exec(&format!("SELECT count(*) AS count FROM \"{table}\""), None)?
        .to_array()?;
    Ok(rows.first().map_or(0, |row| row.count))
}

fn fail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

/// Handle start/chunk/finish requests. Chunk bodies are raw JSON string arrays.
pub async fn handle(
    State(state): State<crate::service::RecipeService>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let method = parts.method;
    let headers = parts.headers;
    let body = match axum::body::to_bytes(body, 10 * 1024 * 1024).await {
        Ok(body) => body,
        Err(_) => return fail(StatusCode::PAYLOAD_TOO_LARGE, "import request is too large"),
    };
    let env = state.env();
    if !authorized(&headers, env) {
        return fail(StatusCode::UNAUTHORIZED, "invalid import token");
    }
    let storage = state.state.storage();
    let sql = storage.sql();
    match method {
        axum::http::Method::GET => match state_or_error(&sql) {
            Ok(Some(state)) => Json(json!({
                "started": true,
                "next": state.next,
                "chunks": state.chunks,
            }))
            .into_response(),
            Ok(None) => Json(json!({"started": false})).into_response(),
            Err(error) => internal(error),
        },
        axum::http::Method::POST if headers.contains_key("x-import-index") => {
            let Some(index) = headers
                .get("x-import-index")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<usize>().ok())
            else {
                return fail(StatusCode::BAD_REQUEST, "missing import index");
            };
            let Some(expected) = headers
                .get("x-import-hash")
                .and_then(|value| value.to_str().ok())
            else {
                return fail(StatusCode::BAD_REQUEST, "missing chunk digest");
            };
            let actual = format!("{:x}", Sha256::digest(&body));
            if !matching_token(expected, [actual], |value: &String| value.as_str()).is_some() {
                return fail(StatusCode::BAD_REQUEST, "chunk digest mismatch");
            }
            let current = match state_or_error(&sql) {
                Ok(Some(state)) => state,
                Ok(None) => return fail(StatusCode::CONFLICT, "import was not started"),
                Err(error) => return internal(error),
            };
            if current.next == index + 1 {
                // A lost response may have retried an already-committed chunk.
                return Json(json!({"next": current.next, "replayed": true})).into_response();
            }
            if current.next != index || index >= current.chunks {
                return fail(StatusCode::CONFLICT, "unexpected import chunk");
            }
            let statements: Vec<String> = match serde_json::from_slice(&body) {
                Ok(statements) => statements,
                Err(_) => return fail(StatusCode::BAD_REQUEST, "chunk is not a string array"),
            };
            if statements.is_empty() || statements.len() > 10_000 {
                return fail(StatusCode::BAD_REQUEST, "invalid chunk size");
            }
            // This is a guard against accidental DDL, not an SQL sandbox: the
            // import token is an administrative credential and SQLite executes
            // multiple statements in one string.
            if statements.iter().any(|statement| {
                let statement = statement.trim_start();
                !statement
                    .get(..6)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("INSERT"))
            }) {
                return fail(StatusCode::BAD_REQUEST, "chunks may only insert rows");
            }
            if let Err(error) = apply(&storage, &statements, &current).await {
                return internal(error);
            }
            Json(json!({"next": current.next + 1})).into_response()
        }
        axum::http::Method::POST if body.starts_with(b"{") => {
            let manifest: Manifest = match serde_json::from_slice(&body) {
                Ok(manifest) => manifest,
                Err(_) => return fail(StatusCode::BAD_REQUEST, "invalid import manifest"),
            };
            if manifest.chunks == 0 || manifest.tables.is_empty() {
                return fail(StatusCode::BAD_REQUEST, "invalid import manifest");
            }
            for table in manifest.tables.keys() {
                if let Err(error) = count(&sql, table) {
                    return fail(StatusCode::BAD_REQUEST, &error.to_string());
                }
            }
            let existing: i64 = [
                "app_metadata",
                "api_tokens",
                "recipes",
                "recipe_revisions",
                "ingredients",
                "ingredient_aliases",
                "ingredient_history",
                "ingredient_occurrences",
                "ingredient_resolution_provenance",
                "recipe_drafts",
                "draft_cover_candidates",
                "private_image_refs",
            ]
            .into_iter()
            .map(|table| count(&sql, table).unwrap_or(0))
            .sum();
            if existing != 0 {
                return fail(StatusCode::CONFLICT, "import requires an empty book");
            }
            if let Ok(Some(_)) = state_or_error(&sql) {
                return fail(StatusCode::CONFLICT, "import already started");
            }
            let state = ImportState {
                chunks: manifest.chunks,
                next: 0,
                tables: manifest.tables,
            };
            if let Err(error) = write_state(&sql, &state) {
                return internal(error);
            }
            Json(json!({"started": true})).into_response()
        }
        axum::http::Method::PUT => {
            let Some(current) = (match state_or_error(&sql) {
                Ok(current) => current,
                Err(error) => return internal(error),
            }) else {
                return fail(StatusCode::CONFLICT, "import was not started");
            };
            if current.next != current.chunks {
                return fail(StatusCode::CONFLICT, "import is incomplete");
            }
            let mut mismatches = Vec::new();
            for (table, expected) in &current.tables {
                match count(&sql, table) {
                    Ok(actual) if actual == *expected => {}
                    Ok(actual) => mismatches
                        .push(json!({"table": table, "expected": expected, "actual": actual})),
                    Err(error) => return internal(error),
                }
            }
            if !mismatches.is_empty() {
                return (
                    StatusCode::CONFLICT,
                    Json(
                        json!({"error": "imported row counts do not match", "tables": mismatches}),
                    ),
                )
                    .into_response();
            }
            if count(&sql, "api_tokens").unwrap_or(0) == 0 {
                return fail(StatusCode::CONFLICT, "imported book has no tokens");
            }
            #[derive(Deserialize)]
            struct ImageRef {
                image_ref: String,
            }
            let refs: Vec<ImageRef> = match sql
                .exec(
                    "SELECT image_ref FROM recipe_revisions WHERE image_ref IS NOT NULL UNION SELECT image_ref FROM draft_cover_candidates",
                    None,
                )
                .and_then(|cursor| cursor.to_array())
            {
                Ok(refs) => refs,
                Err(error) => return internal(error),
            };
            for image in refs {
                match state.image_exists(&image.image_ref).await {
                    Ok(true) => {}
                    Ok(false) => {
                        return fail(
                            StatusCode::CONFLICT,
                            "imported book is missing image objects",
                        )
                    }
                    Err(error) => {
                        worker::console_error!("worker import image check failed: {error:?}");
                        return fail(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "the import request could not be completed",
                        );
                    }
                }
            }
            let _ = sql.exec(
                "INSERT INTO app_metadata(key,value) VALUES('worker_import_complete','1') ON CONFLICT(key) DO UPDATE SET value='1'",
                None,
            );
            let _ = sql.exec(
                "DELETE FROM app_metadata WHERE key='worker_import_state'",
                None,
            );
            Json(json!({"complete": true})).into_response()
        }
        _ => fail(StatusCode::METHOD_NOT_ALLOWED, "unsupported import request"),
    }
}

fn state_or_error(sql: &SqlStorage) -> Result<Option<ImportState>, worker::Error> {
    state(sql)
}

/// Store one immutable image object during a guarded import.
pub async fn put_image(
    State(state): State<crate::service::RecipeService>,
    axum::extract::Path(reference): axum::extract::Path<String>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    if !authorized(&parts.headers, state.env()) {
        return fail(StatusCode::UNAUTHORIZED, "invalid import token");
    }
    let storage = state.state.storage();
    let sql = storage.sql();
    let in_progress = state_of(&sql).is_some();
    let body = match axum::body::to_bytes(body, 10 * 1024 * 1024).await {
        Ok(body) => body,
        Err(_) => return fail(StatusCode::PAYLOAD_TOO_LARGE, "image is too large"),
    };
    if !in_progress {
        return fail(StatusCode::CONFLICT, "no import is in progress");
    }
    if !(reference.starts_with("img_") || reference.starts_with("dimg_")) {
        return fail(StatusCode::BAD_REQUEST, "invalid image reference");
    }
    match state.store_image(&reference, &body).await {
        Ok(()) => Json(json!({"stored": reference})).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn apply(
    storage: &worker::durable::Storage,
    statements: &[String],
    current: &ImportState,
) -> Result<(), worker::Error> {
    let sql = storage.sql();
    let statements = statements.to_vec();
    let next = ImportState {
        chunks: current.chunks,
        next: current.next + 1,
        tables: current.tables.clone(),
    };
    let encoded = serde_json::to_string(&next)
        .map_err(|error| worker::Error::RustError(error.to_string()))?;
    storage
        .transaction(move |_| async move {
            for statement in statements {
                sql.exec(&statement, None)?;
            }
            // The pointer advances with the data, so a failed pointer write
            // cannot leave a chunk that looks unapplied.
            sql.exec(
                "INSERT INTO app_metadata(key,value) VALUES('worker_import_state',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                vec![encoded.into()],
            )?;
            Ok(())
        })
        .await
}

fn state_of(sql: &SqlStorage) -> Option<ImportState> {
    state(sql).ok().flatten()
}

fn internal(error: worker::Error) -> Response {
    worker::console_error!("worker import failed: {error}");
    fail(
        StatusCode::INTERNAL_SERVER_ERROR,
        "the import request could not be completed",
    )
}
