use std::{fs, io, io::Read, path::PathBuf};

/// Backend-independent access to immutable image objects.
pub trait ImageStorage: Send + Sync {
    fn put(&self, key: &str, bytes: &[u8]) -> io::Result<()>;
    fn get(&self, key: &str) -> io::Result<Vec<u8>>;
    fn get_limited(&self, key: &str, limit: usize) -> io::Result<Vec<u8>> {
        let bytes = self.get(key)?;
        if bytes.len() > limit {
            return Err(io::Error::other("image exceeds read limit"));
        }
        Ok(bytes)
    }
    fn exists(&self, key: &str) -> io::Result<bool>;
    /// Only maintenance tooling may call this; recipe writes never delete assets.
    fn delete(&self, key: &str) -> io::Result<()>;
    /// Optional location for disposable derived files, separate from image keys.
    fn derived_cache_dir(&self) -> Option<PathBuf> {
        None
    }
}

#[derive(Clone)]
pub struct FileImageStorage {
    root: PathBuf,
}

impl FileImageStorage {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn path(&self, key: &str) -> io::Result<PathBuf> {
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
        Ok(self.root.join(key))
    }
}

impl ImageStorage for FileImageStorage {
    fn derived_cache_dir(&self) -> Option<PathBuf> {
        Some(self.root.join(".cache"))
    }

    fn put(&self, key: &str, bytes: &[u8]) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        let path = self.path(key)?;
        let temporary = path.with_extension("uploading");
        fs::write(&temporary, bytes)?;
        fs::rename(temporary, path)
    }

    fn get(&self, key: &str) -> io::Result<Vec<u8>> {
        fs::read(self.path(key)?)
    }

    fn get_limited(&self, key: &str, limit: usize) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        fs::File::open(self.path(key)?)?
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > limit {
            return Err(io::Error::other("image exceeds read limit"));
        }
        Ok(bytes)
    }

    fn exists(&self, key: &str) -> io::Result<bool> {
        Ok(self.path(key)?.is_file())
    }

    fn delete(&self, key: &str) -> io::Result<()> {
        match fs::remove_file(self.path(key)?) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}
