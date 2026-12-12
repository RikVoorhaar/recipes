//! R2 implementation of the application's asynchronous image store.
use crate::{validate_key, ImageStorage};
use std::io;
use worker::{send::SendFuture, send::SendWrapper, Bucket};

/// Object keys are kept in a dedicated namespace, separate from backups and
/// derived files. Worker isolates are single-threaded; workers-rs wrappers
/// allow its JavaScript handles and futures to be used by Axum's Send APIs.
pub struct R2ImageStorage {
    bucket: SendWrapper<Bucket>,
}

impl R2ImageStorage {
    pub fn new(bucket: Bucket) -> Self {
        Self {
            bucket: SendWrapper::new(bucket),
        }
    }

    fn key(key: &str) -> io::Result<String> {
        validate_key(key)?;
        Ok(format!("images/{key}"))
    }
}

fn storage_error(_: worker::Error) -> io::Error {
    io::Error::other("image storage operation failed")
}

#[async_trait::async_trait]
impl ImageStorage for R2ImageStorage {
    async fn put(&self, key: &str, bytes: &[u8]) -> io::Result<()> {
        let key = Self::key(key)?;
        SendFuture::new(async {
            self.bucket
                .put(key, bytes.to_vec())
                .execute()
                .await
                .map_err(storage_error)?;
            Ok(())
        })
        .await
    }

    async fn get(&self, key: &str) -> io::Result<Vec<u8>> {
        let key = Self::key(key)?;
        SendFuture::new(async {
            let object = self
                .bucket
                .get(key)
                .execute()
                .await
                .map_err(storage_error)?
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
            let body = object
                .body()
                .ok_or_else(|| io::Error::other("image storage returned no body"))?;
            body.bytes().await.map_err(storage_error)
        })
        .await
    }

    async fn exists(&self, key: &str) -> io::Result<bool> {
        let key = Self::key(key)?;
        SendFuture::new(async {
            Ok(self
                .bucket
                .head(key)
                .await
                .map_err(storage_error)?
                .is_some())
        })
        .await
    }

    async fn delete(&self, key: &str) -> io::Result<()> {
        let key = Self::key(key)?;
        SendFuture::new(async { self.bucket.delete(key).await.map_err(storage_error) }).await
    }
}
