use sqlx::{
    migrate::Migrator,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
    SqlitePool,
};
use std::{error::Error, path::Path, time::Duration};

/// Whether a Diesel connection may write. Only the readable-book export opens a
/// read-only connection; ordinary reads still open read-write connections so
/// they can share the same open path as writes on the same database.
#[derive(Clone, Copy)]
pub(crate) enum Access {
    ReadWrite,
    ReadOnly,
}

impl Access {
    fn mode(self) -> &'static str {
        match self {
            Self::ReadWrite => "rw",
            Self::ReadOnly => "ro",
        }
    }
}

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
    MIGRATOR.run(pool).await?;
    backfill_slugs(pool)
        .await
        .map_err(sqlx::migrate::MigrateError::Execute)
}

/// Give every recipe without a slug the default slug for its title. Idempotent.
/// Unlike ordinary publishing, a collision never fails here: the later recipe
/// (live recipes before soft-deleted ones, then by date added) gets `-2`, `-3`,
/// ... so that existing data always migrates.
pub async fn backfill_slugs(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let missing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM recipes WHERE slug IS NULL")
        .fetch_one(pool)
        .await?;
    if missing == 0 {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    let mut taken: std::collections::HashSet<String> =
        sqlx::query_scalar("SELECT slug FROM recipes WHERE slug IS NOT NULL")
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .collect();
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT p.id, r.title FROM recipes p JOIN recipe_revisions r ON r.id = p.current_revision_id
         WHERE p.slug IS NULL
         ORDER BY p.deleted, COALESCE(p.added_at, (SELECT MIN(created_at) FROM recipe_revisions WHERE recipe_id = p.id)), p.id",
    )
    .fetch_all(&mut *tx)
    .await?;
    for (id, title) in rows {
        let mut base = crate::slug::slugify(&title);
        if base.is_empty() || crate::slug::validate_slug(&base).is_err() {
            base = "recipe".to_owned();
        }
        let mut slug = base.clone();
        let mut n = 2;
        while taken.contains(&slug) {
            slug = format!("{base}-{n}");
            n += 1;
        }
        sqlx::query("UPDATE recipes SET slug = ? WHERE id = ?")
            .bind(&slug)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        taken.insert(slug);
    }
    tx.commit().await
}

/// True for an anonymous SQLite in-memory pool. SQLite `:memory:` databases are
/// private to one connection, so Diesel (which opens its own connection) cannot
/// reach them. This reads the pool's connection options directly instead of
/// asking the database on every request.
pub(crate) fn is_memory(pool: &SqlitePool) -> bool {
    pool.connect_options().get_filename() == Path::new(":memory:")
}

/// Resolve the main database filename through the existing async pool so Diesel
/// can open a separate connection to the same file.
pub(crate) async fn sqlite_path(pool: &SqlitePool) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT file FROM pragma_database_list WHERE name = 'main'")
        .fetch_one(pool)
        .await
}

/// Open a Diesel connection with the same safety pragmas as the async pool.
pub(crate) fn open(
    path: &str,
    access: Access,
) -> Result<diesel::SqliteConnection, Box<dyn Error + Send + Sync>> {
    use diesel::{connection::SimpleConnection, Connection};
    // Refuse to create a new empty file if the database was removed or renamed
    // after the SQLx pool opened it. URI escaping also preserves filenames
    // containing SQLite URI metacharacters.
    let mut url = reqwest::Url::from_file_path(path).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid SQLite database path",
        )
    })?;
    url.set_query(Some(&format!("mode={}", access.mode())));
    let mut conn = diesel::SqliteConnection::establish(url.as_str())?;
    conn.batch_execute("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")?;
    Ok(conn)
}

/// Run synchronous Diesel work away from the async executor. Each invocation
/// uses a separate SQLite connection to the same file as the SQLx pool during
/// the incremental conversion. A transaction must stay entirely inside `f`.
pub(crate) async fn diesel_call<T, F>(pool: &SqlitePool, f: F) -> Result<T, crate::ApiError>
where
    T: Send + 'static,
    F: FnOnce(&mut diesel::SqliteConnection) -> Result<T, crate::ApiError> + Send + 'static,
{
    diesel_work(pool, false, Access::ReadWrite, f).await
}

/// Use the separate bounded reader budget so writers waiting on a SQLite lock
/// cannot exhaust the workers needed for authentication and other reads.
///
/// The budget only selects a worker pool: reads here still open a read-write
/// connection because some helpers run next to, or inside, write paths. Only
/// [`diesel_export`] opens the database read-only.
pub(crate) async fn diesel_read<T, F>(pool: &SqlitePool, f: F) -> Result<T, crate::ApiError>
where
    T: Send + 'static,
    F: FnOnce(&mut diesel::SqliteConnection) -> Result<T, crate::ApiError> + Send + 'static,
{
    diesel_work(pool, true, Access::ReadWrite, f).await
}

/// Capture an export through the reader budget on a read-only connection. The
/// caller keeps one read transaction open inside `f` while it copies rows.
pub(crate) async fn diesel_export<T, F>(
    pool: &SqlitePool,
    f: F,
) -> Result<T, Box<dyn Error + Send + Sync>>
where
    T: Send + 'static,
    F: FnOnce(&mut diesel::SqliteConnection) -> Result<T, Box<dyn Error + Send + Sync>>
        + Send
        + 'static,
{
    let permit = permit(true).await?;
    let path = sqlite_path(pool).await?;
    if path.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "book export requires a file-backed database",
        )
        .into());
    }
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut conn = open(&path, Access::ReadOnly)?;
        f(&mut conn)
    })
    .await?
}

/// Acquire one of the ten workers in the reader or writer budget.
async fn permit(
    reader_budget: bool,
) -> Result<tokio::sync::OwnedSemaphorePermit, Box<dyn Error + Send + Sync>> {
    use std::sync::{Arc, OnceLock};
    static WORKERS: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    static READERS: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    let budget = if reader_budget { &READERS } else { &WORKERS };
    Ok(budget
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(10)))
        .clone()
        .acquire_owned()
        .await?)
}

async fn diesel_work<T, F>(
    pool: &SqlitePool,
    reader_budget: bool,
    access: Access,
    f: F,
) -> Result<T, crate::ApiError>
where
    T: Send + 'static,
    F: FnOnce(&mut diesel::SqliteConnection) -> Result<T, crate::ApiError> + Send + 'static,
{
    let permit = permit(reader_budget).await.map_err(crate::internal_error)?;
    let path = sqlite_path(pool).await.map_err(crate::internal_error)?;
    if path.is_empty() {
        return Err(crate::internal_error(
            "Diesel persistence requires a file-backed SQLite database",
        ));
    }
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut conn = open(&path, access).map_err(crate::internal_error)?;
        f(&mut conn)
    })
    .await
    .map_err(crate::internal_error)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use diesel::connection::SimpleConnection;
    use std::sync::{Arc, Condvar, Mutex};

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

    #[tokio::test]
    async fn diesel_readers_are_not_starved_by_waiting_writers() {
        let dir = tempfile::tempdir().unwrap();
        let pool = connect(&dir.path().join("readers.sqlite")).await.unwrap();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (ready, mut entered) = tokio::sync::mpsc::unbounded_channel();
        let mut workers = Vec::new();
        for _ in 0..10 {
            let pool = pool.clone();
            let gate = gate.clone();
            let ready = ready.clone();
            workers.push(tokio::spawn(async move {
                diesel_call(&pool, move |_| {
                    ready.send(()).unwrap();
                    let (lock, condition) = &*gate;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = condition.wait(released).unwrap();
                    }
                    Ok(())
                })
                .await
            }));
        }
        let all_entered = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            for _ in 0..10 {
                entered.recv().await.unwrap();
            }
        })
        .await;
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            diesel_read(&pool, |conn| {
                conn.batch_execute("SELECT 1")
                    .map_err(crate::internal_error)
            }),
        )
        .await;
        let (lock, condition) = &*gate;
        *lock.lock().unwrap() = true;
        condition.notify_all();
        for worker in workers {
            worker.await.unwrap().unwrap();
        }
        all_entered.expect("writers never reached their worker limit");
        read.expect("reader was starved by writers").unwrap();
    }
}
