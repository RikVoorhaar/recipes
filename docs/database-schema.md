# SQLite schema and migration authoring

The checked-in Diesel schema is `recipe-app/src/schema.rs`. The existing
`recipe-app/migrations/*.sql` files and SQLx migration ledger remain the source
of truth for creating and upgrading databases. **Do not edit an applied
migration**, delete `_sqlx_migrations`, or run Diesel's migration runner against
an application database. SQLx validates the existing migration checksums.

Backfills that SQL cannot express run as Rust right after the SQLx migrations in
`database::migrate` (recipe slugs, migration 14, via `database::backfill_slugs`),
and must be idempotent.

Run `make schema-check` after schema changes. It applies all SQLx migrations to
an empty in-memory SQLite database and compares table names, primary keys,
column order, types and nullability with the Diesel declarations. It does not
verify indexes, CHECK constraints, foreign-key actions, defaults, triggers,
backfills, or existing data. Review and test those separately, including an
upgrade from a populated database.

## Drafting a migration

1. Start with a disposable database at the previous migration level. Never use
   production data for migration drafting. Update `schema.rs` to express the
   desired table/column change.
2. Optionally install Diesel CLI 2.2.12 with
   `cargo install diesel_cli --version 2.2.12 --locked --no-default-features --features sqlite-bundled`.
   From the repository root, use a scratch migrations directory and run
   `diesel migration generate --database-url /path/to/scratch.sqlite --migration-dir /path/to/scratch-migrations --diff-schema draft`.
   This produces a *draft*, not an application migration. Diesel creates
   timestamped `up.sql`/`down.sql` directories; the application instead expects
   a new numbered SQLx `.sql` migration in `recipe-app/migrations/`.
3. Review or write the SQL manually, including indexes, defaults, constraints,
   foreign keys and data backfills. Add a new SQLx migration; never modify the
   old ones. Test both a fresh database and an upgrade with representative data.
4. Run `make schema-check`, update the generated-schema patch if necessary,
   and run `make ci`.

Diesel CLI's `--diff-schema` does support SQLite, but its output is not safe to
apply unreviewed. Against the unchanged current schema, CLI 2.2.12 proposes
dropping and re-adding several columns because SQLite reports `INTEGER` while
the Diesel mappings intentionally use `BigInt` to preserve 64-bit values. It
also proposes replacing the rowid primary key. Such operations can destroy
data or fail on constrained columns. The diff cannot capture all constraints,
indexes, defaults or backfills and does not support primary-key changes.

`recipe-app/schema.patch` records the deliberate differences from Diesel
CLI's SQLite introspection. `diesel print-schema --database-url
/path/to/scratch.sqlite` applies that patch through `diesel.toml`; exclude
SQLx's private migration ledger from generated application tables. Check the
result rather than blindly replacing the schema or patch.

The offline backup utility `scripts/ops.py` uses SQLite's backup API, not an
ORM-specific format; it must continue to preserve the migration ledger and all
tables. Readable-book import/export is a separate format and is not a full
backup of tokens, drafts, or revision history. Run the backup restore and
readable-book round-trip tests when changing persistence.

During the data-access transition, Diesel and SQLx use separate connections to
the same WAL database. A transaction must stay on one connection; never split
an atomic operation between the two libraries. Diesel's synchronous work runs
on bounded blocking workers with separate reader and writer budgets (ten
workers each), foreign keys enabled and the same busy timeout. The reader budget
keeps authentication and other reads available while writers wait on a SQLite
lock; it does not imply read-only access, and reads normally open a read-write
connection. Named Diesel fields cover all file-backed writes (publication,
drafts, tokens, images, ingredient aliases and merges, derived-data rebuilds)
and the revision, image and token lookups on the normal read path. SQLx still
owns migration history, in-memory test databases, SQLite maintenance pragmas,
and aggregate or dynamic search queries where raw SQL with `COLLATE NOCASE`,
`json_each` or variable filters is clearer. SQLite `:memory:` databases are
private to one connection, so they use the SQLx implementations. The
readable-book export takes a reader permit, opens a Diesel connection in
read-only mode and keeps one read transaction while image bytes are captured.
