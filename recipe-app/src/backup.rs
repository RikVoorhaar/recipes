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
    future::Future,
    io::{self, Write},
    pin::Pin,
    task::{Context, Poll},
};
use subtle::ConstantTimeEq;

const MAX_ARCHIVE_BYTES: usize = 256 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;

struct LimitedImages(std::sync::Arc<dyn crate::storage::ImageStorage>);

impl crate::storage::ImageStorage for LimitedImages {
    fn get(&self, key: &str) -> io::Result<Vec<u8>> {
        self.0.get_limited(key, MAX_IMAGE_BYTES)
    }
    fn put(&self, _: &str, _: &[u8]) -> io::Result<()> {
        Err(io::Error::other("read-only storage"))
    }
    fn exists(&self, _: &str) -> io::Result<bool> {
        Err(io::Error::other("read-only storage"))
    }
    fn delete(&self, _: &str) -> io::Result<()> {
        Err(io::Error::other("read-only storage"))
    }
}

struct LimitedWriter(Vec<u8>);

impl Write for LimitedWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > MAX_ARCHIVE_BYTES.saturating_sub(self.0.len()) {
            return Err(io::Error::other("backup archive too large"));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct GuardedBody {
    bytes: Bytes,
    _permit: tokio::sync::OwnedSemaphorePermit,
    deadline: Pin<Box<tokio::time::Sleep>>,
}

impl http_body::Body for GuardedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        if self.deadline.as_mut().poll(cx).is_ready() {
            self.bytes = Bytes::new();
            return Poll::Ready(Some(Err(axum::Error::new(io::Error::new(
                io::ErrorKind::TimedOut,
                "backup delivery timed out",
            )))));
        }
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
        let snapshot = book_snapshot::capture_bounded(
            &state.pool,
            std::sync::Arc::new(LimitedImages(state.images)),
        )
        .await?;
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
                book_archive::write_backup_tree(&tree, snapshot)?;
                let mut archive = tar::Builder::new(LimitedWriter(Vec::new()));
                archive.append_dir_all(".", tree)?;
                Ok(archive.into_inner()?.0)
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
                deadline: Box::pin(tokio::time::sleep(std::time::Duration::from_secs(120))),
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
