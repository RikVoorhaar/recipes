//! Authenticated, single-flight readable-book export.
use crate::{book_archive, book_snapshot, RecipeService};
use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use http_body::{Frame, SizeHint};
use sha2::{Digest, Sha256};
use std::{
    pin::Pin,
    task::{Context, Poll},
};
use subtle::ConstantTimeEq;

const MAX_ARCHIVE_BYTES: usize = 256 * 1024 * 1024;

struct GuardedBody {
    bytes: Bytes,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl http_body::Body for GuardedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        if self.bytes.is_empty() {
            return Poll::Ready(None);
        }
        let length = self.bytes.len().min(64 * 1024);
        Poll::Ready(Some(Ok(Frame::data(self.bytes.split_to(length)))))
    }

    fn is_end_stream(&self) -> bool {
        self.bytes.is_empty()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.bytes.len() as u64)
    }
}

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
        let snapshot = book_snapshot::capture(&state.pool, state.images).await?;
        if snapshot
            .files
            .values()
            .try_fold(0usize, |n, b| n.checked_add(b.len()))
            .is_none_or(|n| n > MAX_ARCHIVE_BYTES)
        {
            return Err(std::io::Error::other("backup snapshot too large").into());
        }
        let bytes = tokio::task::spawn_blocking(
            move || -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
                let dir = tempfile::tempdir()?;
                let tree = dir.path().join("book");
                book_archive::write_tree(&tree, snapshot)?;
                let mut archive = tar::Builder::new(Vec::new());
                archive.append_dir_all(".", tree)?;
                Ok(archive.into_inner()?)
            },
        )
        .await??;
        if bytes.len() > MAX_ARCHIVE_BYTES {
            return Err(std::io::Error::other("backup archive too large").into());
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>((bytes, permit))
    });
    match tokio::time::timeout(std::time::Duration::from_secs(120), task).await {
        Ok(Ok(Ok((bytes, permit)))) => {
            let body = Body::new(GuardedBody {
                bytes: bytes.into(),
                _permit: permit,
            });
            (
                [
                    (header::CONTENT_TYPE, "application/x-tar"),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                body,
            )
                .into_response()
        }
        Err(_) => {
            tracing::error!("backup export timed out");
            StatusCode::GATEWAY_TIMEOUT.into_response()
        }
        _ => {
            tracing::error!("backup export failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
