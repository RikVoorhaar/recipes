use sqlx::{
    migrate::Migrator,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
    SqlitePool,
};
use std::{error::Error, path::Path, time::Duration};

static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

pub async fn connect(path: &Path) -> Result<SqlitePool, Box<dyn Error + Send + Sync>> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        tokio::fs::create_dir_all(parent).await?;
    }
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5))
        .foreign_keys(true);
    let pool = if path == Path::new(":memory:") {
        // Each anonymous SQLite in-memory connection has its own database.
        SqlitePoolOptions::new().max_connections(1)
    } else {
        SqlitePoolOptions::new()
    };
    Ok(pool.connect_with(options).await?)
}

pub async fn migrate(pool: &SqlitePool) -> Result<(), sqlx::migrate::MigrateError> {
    MIGRATOR.run(pool).await
}

pub(crate) async fn is_memory(pool: &SqlitePool) -> Result<bool, crate::ApiError> {
    let path: String =
        sqlx::query_scalar("SELECT file FROM pragma_database_list WHERE name = 'main'")
            .fetch_one(pool)
            .await
            .map_err(crate::internal_error)?;
    Ok(path.is_empty())
}

/// Run synchronous Diesel work away from the async executor. Each invocation
/// uses a separate SQLite connection to the same file as the SQLx pool during
/// the incremental conversion. A transaction must stay entirely inside `f`.
pub(crate) async fn diesel_call<T, F>(pool: &SqlitePool, f: F) -> Result<T, crate::ApiError>
where
    T: Send + 'static,
    F: FnOnce(&mut diesel::SqliteConnection) -> Result<T, crate::ApiError> + Send + 'static,
{
    use diesel::{connection::SimpleConnection, Connection};
    use std::sync::{Arc, OnceLock};
    static WORKERS: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    let permit = WORKERS
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(10)))
        .clone()
        .acquire_owned()
        .await
        .map_err(crate::internal_error)?;
    let path: String =
        sqlx::query_scalar("SELECT file FROM pragma_database_list WHERE name = 'main'")
            .fetch_one(pool)
            .await
            .map_err(crate::internal_error)?;
    if path.is_empty() {
        return Err(crate::internal_error(
            "Diesel persistence requires a file-backed SQLite database",
        ));
    }
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        // Refuse to create a new empty file if the database was removed or
        // renamed after the SQLx pool opened it. URI escaping also preserves
        // filenames containing SQLite URI metacharacters.
        let mut url = reqwest::Url::from_file_path(&path)
            .map_err(|_| crate::internal_error("invalid SQLite database path"))?;
        url.set_query(Some("mode=rw"));
        let mut conn =
            diesel::SqliteConnection::establish(url.as_str()).map_err(crate::internal_error)?;
        conn.batch_execute("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")
            .map_err(crate::internal_error)?;
        f(&mut conn)
    })
    .await
    .map_err(crate::internal_error)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use diesel::connection::SimpleConnection;

    #[tokio::test]
    async fn diesel_opens_escaped_filename_and_wont_recreate_a_removed_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("name?#% with spaces.sqlite");
        let pool = connect(&path).await.unwrap();
        migrate(&pool).await.unwrap();
        diesel_call(&pool, |connection| {
            connection
                .batch_execute("INSERT INTO app_metadata(key,value) VALUES('k','v')")
                .map_err(crate::internal_error)
        })
        .await
        .unwrap();
        let value: String = sqlx::query_scalar("SELECT value FROM app_metadata WHERE key='k'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(value, "v");
        std::fs::remove_file(&path).unwrap();
        assert!(diesel_call(&pool, |_| Ok(())).await.is_err());
        assert!(!path.exists());
    }
}
