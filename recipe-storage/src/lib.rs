use std::{io, path::PathBuf};

#[cfg(target_arch = "wasm32")]
pub mod r2;

fn validate_key(key: &str) -> io::Result<()> {
    if key.is_empty()
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid image key",
        ));
    }
    Ok(())
}

/// Asynchronous backend-independent access to immutable image objects.
#[async_trait::async_trait]
pub trait ImageStorage: Send + Sync {
    async fn put(&self, key: &str, bytes: &[u8]) -> io::Result<()>;
    async fn get(&self, key: &str) -> io::Result<Vec<u8>>;
    async fn exists(&self, key: &str) -> io::Result<bool>;
    /// Only maintenance tooling may call this; recipe writes never delete assets.
    async fn delete(&self, key: &str) -> io::Result<()>;
    /// Optional location for disposable derived files, separate from image keys.
    fn derived_cache_dir(&self) -> Option<PathBuf> {
        None
    }
}

#[derive(Clone)]
#[cfg(not(target_arch = "wasm32"))]
pub struct FileImageStorage {
    root: PathBuf,
}

#[cfg(not(target_arch = "wasm32"))]
impl FileImageStorage {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn path(&self, key: &str) -> io::Result<PathBuf> {
        validate_key(key)?;
        Ok(self.root.join(key))
    }
}

#[async_trait::async_trait]
#[cfg(not(target_arch = "wasm32"))]
impl ImageStorage for FileImageStorage {
    fn derived_cache_dir(&self) -> Option<PathBuf> {
        Some(self.root.join(".cache"))
    }

    async fn put(&self, key: &str, bytes: &[u8]) -> io::Result<()> {
        tokio::fs::create_dir_all(&self.root).await?;
        let path = self.path(key)?;
        let temporary = path.with_extension("uploading");
        tokio::fs::write(&temporary, bytes).await?;
        tokio::fs::rename(temporary, path).await
    }

    async fn get(&self, key: &str) -> io::Result<Vec<u8>> {
        tokio::fs::read(self.path(key)?).await
    }

    async fn exists(&self, key: &str) -> io::Result<bool> {
        Ok(tokio::fs::metadata(self.path(key)?)
            .await
            .is_ok_and(|metadata| metadata.is_file()))
    }

    async fn delete(&self, key: &str) -> io::Result<()> {
        match tokio::fs::remove_file(self.path(key)?).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}
