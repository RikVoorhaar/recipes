use recipe_app::database;
use sha2::{Digest, Sha384};
use sqlx::{
    sqlite::SqliteConnectOptions, ConnectOptions, Connection, Row, SqliteConnection, SqlitePool,
};
use tempfile::TempDir;

#[tokio::test]
async fn upgrade_populated_main_schema_keeps_defining_ingredients_and_revision_history() {
    let temp = TempDir::new().unwrap();
    let migrations = temp.path().join("migrations");
    std::fs::create_dir(&migrations).unwrap();
    for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name().to_string_lossy().starts_with("0011_") {
            continue;
        }
        std::fs::copy(entry.path(), migrations.join(entry.file_name())).unwrap();
    }
    let db = temp.path().join("main.sqlite");
    let pool = database::connect(&db).await.unwrap();
    sqlx::migrate::Migrator::new(migrations.as_path())
        .await
        .unwrap()
        .run(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO recipes(id,current_revision_id,deleted) VALUES('rcp_existing','rev_current',0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body,defining_ingredients) VALUES ('rev_first','rcp_existing','2020-01-01T00:00:00Z','cook','Soup','',1,'[]','water',NULL), ('rev_current','rcp_existing','2021-01-01T00:00:00Z','cook','Soup','',1,'[]','water','[]')")
        .execute(&pool).await.unwrap();
    database::migrate(&pool).await.unwrap();
    let (added, defining, history): (Option<String>, Option<String>, i64) = sqlx::query_as("SELECT p.added_at, v.defining_ingredients, (SELECT count(*) FROM recipe_revisions WHERE recipe_id=p.id) FROM recipes p JOIN recipe_revisions v ON v.id=p.current_revision_id WHERE p.id='rcp_existing'")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(added, None);
    assert_eq!(defining.as_deref(), Some("[]"));
    assert_eq!(history, 2);
    let original: String = sqlx::query_scalar(
        "SELECT MIN(created_at) FROM recipe_revisions WHERE recipe_id='rcp_existing'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(original, "2020-01-01T00:00:00Z");
}

async fn apply_stage_two_schema(connection: &mut SqliteConnection) {
    let migrations = [
        (
            1_i64,
            "bootstrap",
            include_str!("../migrations/0001_bootstrap.sql"),
        ),
        (
            2_i64,
            "recipes",
            include_str!("../migrations/0002_recipes.sql"),
        ),
    ];
    sqlx::raw_sql(
        "CREATE TABLE _sqlx_migrations (version BIGINT PRIMARY KEY, description TEXT NOT NULL, installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP, success BOOLEAN NOT NULL, checksum BLOB NOT NULL, execution_time BIGINT NOT NULL)",
    )
    .execute(&mut *connection)
    .await
    .unwrap();
    for (version, description, sql) in migrations {
        sqlx::raw_sql(sql).execute(&mut *connection).await.unwrap();
        sqlx::query("INSERT INTO _sqlx_migrations(version,description,success,checksum,execution_time) VALUES(?,?,1,?,0)")
            .bind(version)
            .bind(description)
            .bind(Sha384::digest(sql.as_bytes()).to_vec())
            .execute(&mut *connection)
            .await
            .unwrap();
    }
}

// Capture every value, including NULLs and blobs, in deterministic order. This
// intentionally includes SQLx's migration records, not just application data.
type Snapshot = Vec<(String, Vec<String>, Vec<String>)>;

async fn snapshot(pool: &SqlitePool, legacy: Option<&Snapshot>) -> Snapshot {
    let tables: Vec<String> = match legacy {
        Some(legacy) => legacy.iter().map(|(table, _, _)| table.clone()).collect(),
        None => sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .fetch_all(pool)
        .await
        .unwrap(),
    };
    let mut result = Vec::new();
    for table in tables {
        let quoted_table = format!("\"{}\"", table.replace('"', "\"\""));
        let mut columns: Vec<String> = match legacy {
            Some(legacy) => legacy
                .iter()
                .find(|(name, _, _)| name == &table)
                .unwrap()
                .1
                .clone(),
            None => sqlx::query(&format!("PRAGMA table_info({quoted_table})"))
                .fetch_all(pool)
                .await
                .unwrap()
                .iter()
                .map(|column| column.get("name"))
                .collect(),
        };
        // Migration 12 deliberately removes the obsolete creation revision.
        if table == "draft_cover_candidates" {
            columns.retain(|name| name != "draft_revision");
        }
        let expression = columns
            .iter()
            .map(|name| format!("quote(\"{}\")", name.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" || '|' || ");
        let filter = if table == "_sqlx_migrations" {
            " WHERE version <= 8"
        } else {
            ""
        };
        let rows: Vec<String> = sqlx::query_scalar(&format!(
            "SELECT {expression} FROM {quoted_table}{filter} ORDER BY 1"
        ))
        .fetch_all(pool)
        .await
        .unwrap();
        result.push((table, columns, rows));
    }
    result
}

#[tokio::test]
async fn current_sqlx_database_reopens_without_changing_data_or_migration_history() {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("sqlx-current.sqlite3");
    let migrations = directory.path().join("legacy-migrations");
    std::fs::create_dir(&migrations).unwrap();
    // Freeze the pre-Diesel migration set: future migrations must not be
    // applied when constructing the legacy database.
    for (name, contents) in [
        (
            "0001_bootstrap.sql",
            include_str!("../migrations/0001_bootstrap.sql"),
        ),
        (
            "0002_recipes.sql",
            include_str!("../migrations/0002_recipes.sql"),
        ),
        (
            "0003_derived_ingredients.sql",
            include_str!("../migrations/0003_derived_ingredients.sql"),
        ),
        (
            "0004_ingredient_resolution_provenance.sql",
            include_str!("../migrations/0004_ingredient_resolution_provenance.sql"),
        ),
        (
            "0005_images.sql",
            include_str!("../migrations/0005_images.sql"),
        ),
        (
            "0006_drafts.sql",
            include_str!("../migrations/0006_drafts.sql"),
        ),
        (
            "0007_draft_cover_candidates.sql",
            include_str!("../migrations/0007_draft_cover_candidates.sql"),
        ),
        (
            "0008_token_identity.sql",
            include_str!("../migrations/0008_token_identity.sql"),
        ),
    ] {
        std::fs::write(migrations.join(name), contents).unwrap();
    }
    let pool = SqlitePool::connect_with(
        SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .foreign_keys(true),
    )
    .await
    .unwrap();
    sqlx::migrate::Migrator::new(migrations.as_path())
        .await
        .unwrap()
        .run(&pool)
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO app_metadata VALUES('book','legacy');
         INSERT INTO api_tokens(token_hash,label,id,created_at,last_used_at,revoked) VALUES('hash','owner','token-id','created','used',0);
         INSERT INTO recipes VALUES('recipe','revision-2',0);
         INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,source_url,notes,body,deleted,image_ref) VALUES
           ('revision-1','recipe','earlier','owner','Old','description',2,'[]',NULL,NULL,'@garlic{1}',0,NULL),
           ('revision-2','recipe','later','owner','New','description',3,'[\"tag\"]','https://example.test','notes','@garlic{2}',0,'cover');
         INSERT INTO ingredients VALUES('ingredient','garlic','garlic',NULL,0);
         INSERT INTO ingredient_aliases VALUES('allium','Allium','ingredient');
         INSERT INTO ingredient_history(ingredient_id,action,name,details,created_at,author_label) VALUES('ingredient','create','garlic','{}','earlier','owner');
         INSERT INTO ingredient_occurrences VALUES('revision-2',0,'garlic','garlic','ingredient');
         INSERT INTO ingredient_resolution_provenance VALUES('revision-2',0,'garlic','ingredient');
         INSERT INTO recipe_drafts VALUES('draft','token-id',2,'recipe','revision-2','{\"title\":\"draft\"}','earlier','later');
         INSERT INTO draft_cover_candidates VALUES('candidate','draft','token-id',2,'later');
         INSERT INTO private_image_refs VALUES('candidate');",
    )
    .execute(&pool)
    .await
    .unwrap();
    let before = snapshot(&pool, None).await;
    pool.close().await;

    let reopened = database::connect(&path).await.unwrap();
    database::migrate(&reopened).await.unwrap();
    assert_eq!(snapshot(&reopened, Some(&before)).await, before);
    let references: Vec<String> = sqlx::query_scalar(
        "SELECT reference_json FROM recipe_revisions WHERE recipe_id='recipe' ORDER BY id",
    )
    .fetch_all(&reopened)
    .await
    .unwrap();
    assert_eq!(references, vec!["[]", "[]"]);
    let added: Option<String> =
        sqlx::query_scalar("SELECT added_at FROM recipes WHERE id='recipe'")
            .fetch_one(&reopened)
            .await
            .unwrap();
    assert_eq!(added, None);
    let derived: String = sqlx::query_scalar("SELECT COALESCE(p.added_at, (SELECT MIN(created_at) FROM recipe_revisions WHERE recipe_id=p.id)) FROM recipes p WHERE p.id='recipe'")
        .fetch_one(&reopened).await.unwrap();
    assert_eq!(derived, "earlier");
    let applied: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations WHERE version=9 AND success=1")
            .fetch_one(&reopened)
            .await
            .unwrap();
    assert_eq!(applied, 1);
}

#[tokio::test]
async fn migration_preserves_tokens_drafts_candidates_and_orphaned_drafts() {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("legacy.sqlite3");
    let mut connection = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .connect()
        .await
        .unwrap();
    apply_stage_two_schema(&mut connection).await;
    for (version, description, sql) in [
        (
            3_i64,
            "derived_ingredients",
            include_str!("../migrations/0003_derived_ingredients.sql"),
        ),
        (
            4,
            "ingredient_resolution_provenance",
            include_str!("../migrations/0004_ingredient_resolution_provenance.sql"),
        ),
        (5, "images", include_str!("../migrations/0005_images.sql")),
        (6, "drafts", include_str!("../migrations/0006_drafts.sql")),
        (
            7,
            "draft_cover_candidates",
            include_str!("../migrations/0007_draft_cover_candidates.sql"),
        ),
    ] {
        sqlx::raw_sql(sql).execute(&mut connection).await.unwrap();
        sqlx::query("INSERT INTO _sqlx_migrations(version,description,success,checksum,execution_time) VALUES(?,?,1,?,0)")
            .bind(version).bind(description).bind(Sha384::digest(sql.as_bytes()).to_vec())
            .execute(&mut connection).await.unwrap();
    }
    sqlx::raw_sql(
        "INSERT INTO api_tokens VALUES('02811e4a991a586c7538db3f3e087c2d25b3a503cdb755f29e550114af13731b','owner');
        INSERT INTO api_tokens VALUES('c2f225c53e902e19125a5881958950fb9469c5b15006d20049c4f2bde2b112e3','owner');
        INSERT INTO recipe_drafts VALUES('d1','02811e4a991a586c7538db3f3e087c2d25b3a503cdb755f29e550114af13731b',2,NULL,NULL,'{}','yesterday','today');
        INSERT INTO recipe_drafts VALUES('d3','c2f225c53e902e19125a5881958950fb9469c5b15006d20049c4f2bde2b112e3',1,NULL,NULL,'{}','yesterday','today');
        INSERT INTO recipe_drafts VALUES('d2','orphan-hash',1,NULL,NULL,'{}','yesterday','today');
        INSERT INTO draft_cover_candidates VALUES('image','d1','02811e4a991a586c7538db3f3e087c2d25b3a503cdb755f29e550114af13731b',1,'today');
        INSERT INTO private_image_refs VALUES('image');",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    connection.close().await.unwrap();
    let pool = database::connect(&path).await.unwrap();
    database::migrate(&pool).await.unwrap();
    let row: (String, String, String, i64) = sqlx::query_as(
        "SELECT t.token_hash,d.owner_token_id,c.owner_token_id,t.revoked FROM api_tokens t JOIN recipe_drafts d ON d.owner_token_id=t.id JOIN draft_cover_candidates c ON c.draft_id=d.id WHERE t.label='owner'")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(
        row.0,
        "02811e4a991a586c7538db3f3e087c2d25b3a503cdb755f29e550114af13731b"
    );
    assert_eq!(row.1, row.2);
    assert_eq!(row.3, 0);
    let revoked: i64 = sqlx::query_scalar("SELECT t.revoked FROM api_tokens t JOIN recipe_drafts d ON d.owner_token_id=t.id WHERE d.id='d2'")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(revoked, 1);
    let second_id: String =
        sqlx::query_scalar("SELECT owner_token_id FROM recipe_drafts WHERE id='d3'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_ne!(row.1, second_id);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = recipe_app::app(pool.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    let ping = |secret: &str| {
        client
            .post(&url)
            .bearer_auth(secret)
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
    };
    assert_eq!(ping("legacy-first").send().await.unwrap().status(), 200);
    assert_eq!(ping("legacy-second").send().await.unwrap().status(), 200);
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_recipe-app"))
            .env("APP__DATABASE_PATH", &path)
            .env("APP__CONTENT_DIR", directory.path().join("content"))
            .args(args)
            .output()
            .unwrap()
    };
    let listing = run(&["token", "list"]);
    let listing = String::from_utf8(listing.stdout).unwrap();
    assert!(listing.contains(&row.1) && listing.contains(&second_id));
    assert!(!run(&["token", "rotate", "--label", "owner"])
        .status
        .success());
    let rotated = run(&["token", "rotate", "--id", &row.1]);
    assert!(rotated.status.success());
    let replacement = String::from_utf8(rotated.stdout).unwrap();
    assert!(replacement.starts_with("rcp_"));
    assert!(run(&["token", "revoke", "--id", &second_id])
        .status
        .success());
    assert_eq!(ping("legacy-first").send().await.unwrap().status(), 401);
    assert_eq!(ping("legacy-second").send().await.unwrap().status(), 401);
    assert_eq!(ping(replacement.trim()).send().await.unwrap().status(), 200);
    let owners: Vec<(String, String, i64)> = sqlx::query_as("SELECT d.id,t.id,t.revoked FROM recipe_drafts d JOIN api_tokens t ON t.id=d.owner_token_id WHERE d.id IN ('d1','d3') ORDER BY d.id")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(
        owners,
        vec![("d1".into(), row.1, 0), ("d3".into(), second_id, 1)]
    );
    sqlx::query("DELETE FROM recipe_drafts WHERE id='d1'")
        .execute(&pool)
        .await
        .unwrap();
    let remaining: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM draft_cover_candidates WHERE image_ref='image'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(remaining, 0);
    let guarded: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM private_image_refs WHERE image_ref='image'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(guarded, 1);
    let violations: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(violations.is_empty());
}

#[tokio::test]
async fn populated_stage_two_database_migrates_and_backfills_ingredient_data() {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("stage-two.sqlite3");
    let mut connection = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .connect()
        .await
        .unwrap();
    apply_stage_two_schema(&mut connection).await;
    sqlx::query(
        "INSERT INTO recipes(id,current_revision_id,deleted) VALUES('recipe-old','revision-old',0)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query("INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,source_url,body,deleted) VALUES('revision-old','recipe-old','2025-01-01T12:00:00Z','old-agent','Old recipe','kept',2,'[\"family\"]','https://example.org/legacy','@Straße{100%g}',0)")
        .execute(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();

    let pool = database::connect(&path).await.unwrap();
    database::migrate(&pool).await.unwrap();
    recipe_app::rebuild_derived(&pool).await.unwrap();

    let current: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM recipe_revisions WHERE id='revision-old' AND title='Old recipe'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let linked: (String, String) = sqlx::query_as(
        "SELECT o.wording,i.name FROM ingredient_occurrences o JOIN ingredients i ON i.id=o.ingredient_id WHERE o.revision_id='revision-old'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let provenance: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ingredient_resolution_provenance WHERE revision_id='revision-old'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let credit: (Option<String>, String) = sqlx::query_as(
        "SELECT source_url,reference_json FROM recipe_revisions WHERE id='revision-old'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        credit,
        (Some("https://example.org/legacy".into()), "[]".into())
    );
    assert_eq!(current, 1);
    assert_eq!(linked, ("Straße".into(), "Straße".into()));
    assert_eq!(provenance, 1);
}

#[tokio::test]
async fn populated_stage_three_database_migration_keeps_saved_alias_resolution() {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("stage-three.sqlite3");
    let mut connection = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .connect()
        .await
        .unwrap();
    apply_stage_two_schema(&mut connection).await;
    let stage_three = include_str!("../migrations/0003_derived_ingredients.sql");
    sqlx::raw_sql(stage_three)
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("INSERT INTO _sqlx_migrations(version,description,success,checksum,execution_time) VALUES(3,'derived_ingredients',1,?,0)")
        .bind(Sha384::digest(stage_three.as_bytes()).to_vec())
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO recipes(id,current_revision_id,deleted) VALUES('recipe-v3','revision-v3',0)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query("INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body,deleted) VALUES('revision-v3','recipe-v3','2025-01-01T12:00:00Z','old-agent','Old alias recipe','',2,'[]','@allium sativum{1}',0)")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("INSERT INTO ingredients(id,name,normalized_name) VALUES('ingredient-garlic','garlic','garlic')")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("INSERT INTO ingredient_occurrences(revision_id,ordinal,wording,normalized_wording,ingredient_id) VALUES('revision-v3',0,'allium sativum','allium sativum','ingredient-garlic')")
        .execute(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();

    let pool = database::connect(&path).await.unwrap();
    database::migrate(&pool).await.unwrap();
    recipe_app::rebuild_derived(&pool).await.unwrap();
    let linked: String = sqlx::query_scalar(
        "SELECT ingredient_id FROM ingredient_occurrences WHERE revision_id='revision-v3'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let provenance: String = sqlx::query_scalar(
        "SELECT ingredient_id FROM ingredient_resolution_provenance WHERE revision_id='revision-v3'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(linked, "ingredient-garlic");
    assert_eq!(provenance, "ingredient-garlic");
}

#[tokio::test]
async fn upgrade_defaults_existing_ingredients_to_not_countable() {
    let temp = TempDir::new().unwrap();
    let migrations = temp.path().join("migrations");
    std::fs::create_dir(&migrations).unwrap();
    for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name().to_string_lossy().starts_with("0013_") {
            continue;
        }
        std::fs::copy(entry.path(), migrations.join(entry.file_name())).unwrap();
    }
    let pool = database::connect(&temp.path().join("main.sqlite"))
        .await
        .unwrap();
    sqlx::migrate::Migrator::new(migrations.as_path())
        .await
        .unwrap()
        .run(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO ingredients(id,name,normalized_name) VALUES('ing_onion','onion','onion')",
    )
    .execute(&pool)
    .await
    .unwrap();
    database::migrate(&pool).await.unwrap();
    let countable: i64 =
        sqlx::query_scalar("SELECT countable FROM ingredients WHERE id='ing_onion'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(countable, 0);
}

#[tokio::test]
async fn slug_migration_backfills_titles_and_suffixes_only_collisions() {
    let temp = TempDir::new().unwrap();
    let migrations = temp.path().join("migrations");
    std::fs::create_dir(&migrations).unwrap();
    for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name().to_string_lossy().starts_with("0014_") {
            continue;
        }
        std::fs::copy(entry.path(), migrations.join(entry.file_name())).unwrap();
    }
    let pool = database::connect(&temp.path().join("slugs.sqlite"))
        .await
        .unwrap();
    sqlx::migrate::Migrator::new(migrations.as_path())
        .await
        .unwrap()
        .run(&pool)
        .await
        .unwrap();
    // (id, title, added_at, deleted); three recipes collide on "creme-brulee",
    // and an older soft-deleted recipe collides with a live one on "soup".
    let recipes = [
        ("rcp_0", "Soup", "2019-01-01T00:00:00Z", 1),
        ("rcp_a", "Crème brûlée", "2020-01-01T00:00:00Z", 0),
        ("rcp_b", "Creme Brulee!", "2020-02-01T00:00:00Z", 0),
        ("rcp_c", "Soup", "2020-03-01T00:00:00Z", 0),
        ("rcp_d", "creme brulee", "2020-04-01T00:00:00Z", 1),
        ("rcp_e", "🍰", "2020-05-01T00:00:00Z", 0),
        ("rcp_f", "Appeltaart", "2020-06-01T00:00:00Z", 0),
    ];
    for (id, title, added, deleted) in recipes {
        let revision = format!("rev_{id}");
        sqlx::query("INSERT INTO recipes(id,current_revision_id,deleted,added_at) VALUES(?,?,?,?)")
            .bind(id)
            .bind(&revision)
            .bind(deleted)
            .bind(added)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body,deleted) VALUES (?,?,?,'cook',?,'',1,'[]','water',?)")
            .bind(&revision)
            .bind(id)
            .bind(added)
            .bind(title)
            .bind(deleted)
            .execute(&pool)
            .await
            .unwrap();
    }
    database::migrate(&pool).await.unwrap();
    let slugs: Vec<(String, String)> = sqlx::query_as("SELECT id, slug FROM recipes ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    let expected = [
        ("rcp_0", "soup-2"),
        ("rcp_a", "creme-brulee"),
        ("rcp_b", "creme-brulee-2"),
        ("rcp_c", "soup"),
        ("rcp_d", "creme-brulee-3"),
        ("rcp_e", "recipe"),
        ("rcp_f", "appeltaart"),
    ];
    assert_eq!(
        slugs,
        expected.map(|(id, slug)| (id.to_owned(), slug.to_owned()))
    );
    // Re-running is a no-op, and live slugs are unique by index.
    database::migrate(&pool).await.unwrap();
    let again: Vec<(String, String)> = sqlx::query_as("SELECT id, slug FROM recipes ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(again, slugs);
    assert!(
        sqlx::query("UPDATE recipes SET slug='soup' WHERE id='rcp_a'")
            .execute(&pool)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn cuisine_migration_moves_known_tags_of_current_revisions() {
    let temp = TempDir::new().unwrap();
    let migrations = temp.path().join("migrations");
    std::fs::create_dir(&migrations).unwrap();
    for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name().to_string_lossy().starts_with("0016_") {
            continue;
        }
        std::fs::copy(entry.path(), migrations.join(entry.file_name())).unwrap();
    }
    let pool = database::connect(&temp.path().join("cuisine.sqlite"))
        .await
        .unwrap();
    sqlx::migrate::Migrator::new(migrations.as_path())
        .await
        .unwrap()
        .run(&pool)
        .await
        .unwrap();
    for (id, current, tags) in [
        ("rcp_a", "rev_a2", r#"["Main dish","Dutch"]"#),
        ("rcp_a", "rev_a1", r#"["Main dish","Dutch"]"#),
        ("rcp_b", "rev_b", r#"["south african","Quick","Main dish"]"#),
        ("rcp_c", "rev_c", r#"["Bread","baking"]"#),
        ("rcp_d", "rev_d", "[]"),
        ("rcp_e", "rev_e", r#"["Thai"]"#),
    ] {
        sqlx::query("INSERT OR IGNORE INTO recipes(id,current_revision_id,slug) VALUES(?,?,?)")
            .bind(id)
            .bind(current)
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body) VALUES(?,?,'2026-01-01T00:00:00Z','cook','Dish','',1,?,'water')")
            .bind(current)
            .bind(id)
            .bind(tags)
            .execute(&pool)
            .await
            .unwrap();
    }
    database::migrate(&pool).await.unwrap();
    let rows: Vec<(String, String, Option<String>)> =
        sqlx::query_as("SELECT id, tags, cuisine FROM recipe_revisions ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    let expected = [
        ("rev_a1", r#"["Main dish","Dutch"]"#, None),
        (
            "rev_a2",
            r#"["Main dish"]"#,
            Some(r#"{"name":"Dutch","country":"nl"}"#),
        ),
        (
            "rev_b",
            r#"["Quick","Main dish"]"#,
            Some(r#"{"name":"South African","country":"za"}"#),
        ),
        ("rev_c", r#"["Bread","baking"]"#, None),
        ("rev_d", "[]", None),
        ("rev_e", "[]", Some(r#"{"name":"Thai","country":"th"}"#)),
    ];
    assert_eq!(
        rows,
        expected.map(|(id, tags, cuisine)| (
            id.to_owned(),
            tags.to_owned(),
            cuisine.map(str::to_owned)
        ))
    );
}
