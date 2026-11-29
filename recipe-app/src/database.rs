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
        let mut conn = diesel::SqliteConnection::establish(&path).map_err(crate::internal_error)?;
        conn.batch_execute("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")
            .map_err(crate::internal_error)?;
        f(&mut conn)
    })
    .await
    .map_err(crate::internal_error)?
}
