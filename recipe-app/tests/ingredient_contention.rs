#[path = "support/mcp.rs"]
mod mcp;
#[allow(dead_code)]
mod support;

use serde_json::json;
use std::{path::Path, process::Command, time::Duration};

async fn wait_for_file(path: &Path) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for process synchronization");
}

#[tokio::test]
#[ignore]
async fn hold_other_process_writer() {
    let db = std::env::var_os("CONTENTION_DB").unwrap();
    let dir = std::path::PathBuf::from(std::env::var_os("CONTENTION_DIR").unwrap());
    let pool = recipe_app::database::connect(Path::new(&db)).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE ingredients SET name = name")
        .execute(&mut *tx)
        .await
        .unwrap();
    std::fs::write(dir.join("locked"), "").unwrap();
    wait_for_file(&dir.join("release")).await;
    tx.commit().await.unwrap();
}

/// Proves that a Diesel write on its own connection waits on SQLite's busy
/// handler for a lock held elsewhere, rather than merely queueing behind the
/// in-process writer semaphore.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn diesel_write_waits_for_a_sqlite_lock_and_completes_after_commit() {
    use diesel::{connection::SimpleConnection, Connection, RunQueryDsl};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("diesel-lock.sqlite");
    let pool = recipe_app::database::connect(&path).await.unwrap();
    recipe_app::database::migrate(&pool).await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO app_metadata(key,value) VALUES('holder','x')")
        .execute(&mut *tx)
        .await
        .unwrap();

    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
    let writer_path = path.clone();
    let writer = tokio::task::spawn_blocking(move || {
        let mut conn = diesel::SqliteConnection::establish(writer_path.to_str().unwrap()).unwrap();
        conn.batch_execute("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")
            .unwrap();
        started_tx.send(()).ok();
        diesel::sql_query("INSERT INTO app_metadata(key,value) VALUES('writer','done')")
            .execute(&mut conn)
            .unwrap();
        done_tx.send(()).ok();
    });
    tokio::time::timeout(Duration::from_secs(5), started_rx)
        .await
        .expect("Diesel writer did not start")
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut done_rx)
            .await
            .is_err(),
        "Diesel write completed without waiting for the SQLite writer lock"
    );
    tx.commit().await.unwrap();
    tokio::time::timeout(Duration::from_secs(6), &mut done_rx)
        .await
        .expect("Diesel write did not resume after the lock was released")
        .unwrap();
    writer.await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_metadata WHERE key='writer'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn ingredient_alias_waits_for_another_process_writer() {
    let app = support::TestApp::start().await;
    let client = app.client();
    let base = app.url("");
    let draft = mcp::tool(
        &client,
        &base,
        "test-secret",
        "save_draft",
        json!({
            "document":{"title":"Contention soup","servings":2,"body":"@tomato{1%g}"}
        }),
    )
    .await;
    mcp::tool(
        &client,
        &base,
        "test-secret",
        "publish_draft",
        json!({
            "id":draft["id"],"expected_revision":draft["revision"]
        }),
    )
    .await;
    let ingredients = mcp::tool(&client, &base, "test-secret", "list_ingredients", json!({})).await;
    let id = ingredients[0]["id"].as_str().unwrap().to_owned();

    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "hold_other_process_writer", "--ignored"])
        .env("CONTENTION_DB", app.database_path())
        .env("CONTENTION_DIR", dir.path())
        .spawn()
        .unwrap();
    wait_for_file(&dir.path().join("locked")).await;
    let visible = tokio::time::timeout(
        Duration::from_secs(2),
        mcp::tool(
            &client,
            &base,
            "test-secret",
            "get_ingredient",
            json!({"id":id}),
        ),
    )
    .await
    .expect("reader blocked by writer");
    assert_eq!(visible["name"], "tomato");
    let request_id = id.clone();
    let mut request = tokio::spawn(async move {
        mcp::call(
            &client,
            &base,
            "test-secret",
            "add_ingredient_alias",
            json!({"id":request_id,"alias":"pomodoro"}),
        )
        .await
    });
    // The Diesel connection is distinct from the SQLx pool, so a handler
    // installed on pool connections cannot observe it. The external writer
    // remains held while the request has time to reach the transaction.
    let blocked = tokio::time::timeout(Duration::from_millis(300), &mut request).await;
    std::fs::write(dir.path().join("release"), "").unwrap();
    assert!(child.wait().unwrap().success());
    assert!(
        blocked.is_err(),
        "mutation completed while the writer held the lock"
    );
    let result = tokio::time::timeout(Duration::from_secs(6), &mut request)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(result["isError"], true, "{result}");
    let detail = mcp::tool(
        &app.client(),
        &app.url(""),
        "test-secret",
        "get_ingredient",
        json!({"id":id}),
    )
    .await;
    assert_eq!(detail["aliases"], json!(["pomodoro"]));
}
