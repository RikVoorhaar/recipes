//! Authenticated, single-flight readable-book export.
use crate::{book_archive, book_snapshot, RecipeService};
use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub(crate) async fn download(State(state): State<RecipeService>, headers: HeaderMap) -> Response {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let authorized = match (state.backup_token_hash, token) {
        (Some(expected), Some(token)) => {
            let actual: [u8; 32] = Sha256::digest(token.as_bytes()).into();
            bool::from(expected.ct_eq(&actual))
        }
        _ => false,
    };
    if !authorized {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Ok(permit) = state.backup_permit.clone().try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    // The spawned task keeps the permit if a client disconnects mid-export.
    let task = tokio::spawn(async move {
        let _permit = permit;
        let snapshot = book_snapshot::capture(&state.pool, state.images).await?;
        tokio::task::spawn_blocking(
            move || -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
                let dir = tempfile::tempdir()?;
                let tree = dir.path().join("book");
                book_archive::write_tree(&tree, snapshot)?;
                let mut archive = tar::Builder::new(Vec::new());
                archive.append_dir_all(".", tree)?;
                Ok(archive.into_inner()?)
            },
        )
        .await?
    });
    match task.await {
        Ok(Ok(bytes)) => (
            [
                (header::CONTENT_TYPE, "application/x-tar"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
