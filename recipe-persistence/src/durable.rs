//! SQLite-backed Durable Object migration support.
//!
//! The migration scripts and ledger are shared with the native SQLx database.
//! Applying and recording them together is essential: partial upgrades must
//! never be mistaken for an initialized book.
use crate::migrations::MIGRATIONS;
use serde::Deserialize;
use sha2::{Digest, Sha384};
use worker::{durable::Storage, Error, Result};

#[derive(Deserialize)]
struct Applied {
    version: i64,
    success: i64,
    checksum: String,
}

/// Validate SQLx's ledger and apply all pending migrations atomically.
///
/// Call this before serving database-backed requests. The callback has no
/// intervening I/O: Durable Object SQL cursors cannot safely cross an await.
/// A mismatch, dirty migration or unknown future version fails closed.
pub async fn migrate(storage: &Storage) -> Result<()> {
    let sql = storage.sql();
    storage
        .transaction(move |_| async move {
            sql.exec(
                "CREATE TABLE IF NOT EXISTS _sqlx_migrations (
                    version BIGINT PRIMARY KEY,
                    description TEXT NOT NULL,
                    installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
                    success BOOLEAN NOT NULL,
                    checksum BLOB NOT NULL,
                    execution_time BIGINT NOT NULL
                )",
                None,
            )?;
            let applied: Vec<Applied> = sql
                .exec(
                    "SELECT version, success, hex(checksum) AS checksum FROM _sqlx_migrations ORDER BY version",
                    None,
                )?
                .to_array()?;
            for row in &applied {
                let migration = MIGRATIONS
                    .iter()
                    .find(|migration| migration.version == row.version)
                    .ok_or_else(|| Error::RustError("database has an unknown migration".into()))?;
                let checksum = format!("{:X}", Sha384::digest(migration.sql.as_bytes()));
                if row.success != 1 || row.checksum != checksum {
                    return Err(Error::RustError("database migration ledger is invalid".into()));
                }
            }
            for migration in MIGRATIONS {
                if applied.iter().any(|row| row.version == migration.version) {
                    continue;
                }
                sql.exec(migration.sql, None)?;
                let checksum = Sha384::digest(migration.sql.as_bytes()).to_vec();
                sql.exec(
                    "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (?, ?, 1, ?, 0)",
                    vec![
                        migration.version.into(),
                        migration.description.into(),
                        checksum.into(),
                    ],
                )?;
            }
            Ok(())
        })
        .await
}
