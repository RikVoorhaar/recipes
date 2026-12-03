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
    io::{self, Write},
    pin::Pin,
    sync::{Arc, Mutex},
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
    state: Arc<Mutex<Delivery>>,
}

struct Delivery {
    bytes: Bytes,
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    expired: bool,
    waker: Option<std::task::Waker>,
}

impl http_body::Body for GuardedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let mut state = self.state.lock().unwrap();
        if state.expired {
            return Poll::Ready(Some(Err(axum::Error::new(io::Error::new(
                io::ErrorKind::TimedOut,
                "backup delivery timed out",
            )))));
        }
        if state.bytes.is_empty() {
            return Poll::Ready(None);
        }
        state.waker = Some(cx.waker().clone());
        let length = state.bytes.len().min(64 * 1024);
        Poll::Ready(Some(Ok(Frame::data(state.bytes.split_to(length)))))
    }

    fn is_end_stream(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.bytes.is_empty() && !state.expired
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.state.lock().unwrap().bytes.len() as u64)
    }
}

fn guarded_body(
    bytes: Vec<u8>,
    permit: tokio::sync::OwnedSemaphorePermit,
    deadline: std::time::Duration,
) -> Body {
    let state = Arc::new(Mutex::new(Delivery {
        bytes: bytes.into(),
        permit: Some(permit),
        expired: false,
        waker: None,
    }));
    let weak = Arc::downgrade(&state);
    tokio::spawn(async move {
        tokio::time::sleep(deadline).await;
        if let Some(state) = weak.upgrade() {
            let mut state = state.lock().unwrap();
            state.expired = true;
            state.bytes = Bytes::new();
            state.permit.take();
            if let Some(waker) = state.waker.take() {
                waker.wake();
            }
        }
    });
    Body::new(GuardedBody { state })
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
            let length = bytes.len().to_string();
            let digest = format!("{:x}", Sha256::digest(&bytes));
            let body = guarded_body(bytes, permit, std::time::Duration::from_secs(120));
            (
                [
                    (header::CONTENT_TYPE, "application/x-tar".to_owned()),
                    (header::CACHE_CONTROL, "no-store".to_owned()),
                    (header::CONTENT_LENGTH, length),
                    (header::HeaderName::from_static("x-backup-sha256"), digest),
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

#[cfg(test)]
mod tests {
    use super::*;
    use http_body::Body as _;
    use std::time::Duration;

    #[tokio::test]
    async fn stalled_delivery_expires_and_releases_budget_even_without_polling() {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));
        let permit = semaphore.clone().try_acquire_owned().unwrap();
        let mut body = guarded_body(vec![1; 8 * 1024 * 1024], permit, Duration::from_millis(20));
        assert!(semaphore.clone().try_acquire_owned().is_err());
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if semaphore.available_permits() == 1 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let frame = futures_util::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await;
        assert!(frame.unwrap().is_err());
    }

    #[tokio::test]
    async fn dropping_delivery_immediately_releases_budget() {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));
        let permit = semaphore.clone().try_acquire_owned().unwrap();
        let body = guarded_body(vec![1; 1024 * 1024], permit, Duration::from_secs(120));
        drop(body);
        assert!(semaphore.try_acquire_owned().is_ok());
    }
}
