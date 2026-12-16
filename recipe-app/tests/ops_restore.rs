use image::{DynamicImage, ImageFormat, Rgb};
use serde_json::{json, Value};
use std::{
    io::Cursor,
    net::{SocketAddr, TcpListener},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

#[path = "support/mcp.rs"]
mod mcp;

const TOKEN: &str = "ops-restore-test-secret";

struct RunningApp {
    child: Child,
    address: SocketAddr,
}

impl RunningApp {
    async fn start(directory: &Path) -> Self {
        std::fs::create_dir_all(directory).unwrap();
        let address = unused_address();
        let config = directory.join("config.toml");
        std::fs::write(
            &config,
            format!(
                "bind_addr = {:?}\ndatabase_path = {:?}\ncontent_dir = {:?}\n",
                address.to_string(),
                directory.join("recipes.sqlite3").display().to_string(),
                directory.join("content").display().to_string(),
            ),
        )
        .unwrap();
        let pool = recipe_app::database::connect(&directory.join("recipes.sqlite3"))
            .await
            .unwrap();
        recipe_app::database::migrate(&pool).await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM api_tokens")
            .fetch_one(&pool)
            .await
            .unwrap();
        if count == 0 {
            recipe_app::configure_tokens(&pool, &[format!("ops:{TOKEN}")])
                .await
                .unwrap();
        }
        pool.close().await;
        let child = Command::new(env!("CARGO_BIN_EXE_recipe-app"))
            .env("APP_CONFIG_FILE", config)
            .env_remove("APP__BIND_ADDR")
            .env_remove("APP__DATABASE_PATH")
            .env_remove("APP__CONTENT_DIR")
            .env_remove("APP__API_TOKENS")
            .env("APP__BACKUP_TOKEN", "integration-backup-secret")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start actual recipe-app binary");
        let app = Self { child, address };
        app.wait_healthy().await;
        app
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.address)
    }

    async fn wait_healthy(&self) {
        let client = reqwest::Client::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Ok(response) = client
                .get(format!("{}/health", self.base_url()))
                .send()
                .await
            {
                if response.status().is_success() {
                    return;
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
        panic!("recipe-app did not become healthy");
    }

    fn stop(mut self) {
        self.child.kill().expect("stop source recipe-app");
        self.child.wait().expect("wait for source recipe-app");
    }
}

impl Drop for RunningApp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn unused_address() -> SocketAddr {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.local_addr().unwrap()
}

fn jpeg(color: [u8; 3]) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image::RgbImage::from_pixel(9, 7, Rgb(color)))
        .write_to(&mut bytes, ImageFormat::Jpeg)
        .unwrap();
    bytes.into_inner()
}

async fn install_fixture_and_attach(
    client: &reqwest::Client,
    base: &str,
    content_dir: &Path,
    recipe: &Value,
    reference: &str,
    bytes: Vec<u8>,
) -> (Value, Vec<u8>) {
    use recipe_app::storage::{FileImageStorage, ImageStorage};
    FileImageStorage::new(content_dir)
        .put(reference, &bytes)
        .unwrap();
    let attached = mcp::tool(
        client,
        base,
        TOKEN,
        "attach_image",
        json!({"id": recipe["id"], "base_revision":recipe["revision"],"image_ref":reference}),
    )
    .await;
    let raw = client
        .get(format!("{base}/images/{reference}"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap()
        .to_vec();
    assert_eq!(attached["image"]["ref"], reference);
    (attached, raw)
}

#[tokio::test]
async fn documented_backup_restore_recovers_actual_app_history_and_image_bytes() {
    let root = TempDir::new().unwrap();
    let live = root.path().join("live");
    let backup = root.path().join("backup");
    let restored = root.path().join("restored");
    let source_app = RunningApp::start(&live).await;
    let client = reqwest::Client::new();
    let base = source_app.base_url();

    let draft = mcp::tool(
        &client,
        &base,
        TOKEN,
        "save_draft",
        json!({
            "document":{"title":"Backup test soup","servings":2,"body":"@salt{1%g}"}
        }),
    )
    .await;
    let created = mcp::tool(
        &client,
        &base,
        TOKEN,
        "publish_draft",
        json!({
            "id":draft["id"],"expected_revision":draft["revision"]
        }),
    )
    .await;
    let recipe = created["recipe"].clone();
    let (historical, old_image_bytes) = install_fixture_and_attach(
        &client,
        &base,
        &live.join("content"),
        &recipe,
        "img_old",
        jpeg([210, 20, 30]),
    )
    .await;
    let (current, current_image_bytes) = install_fixture_and_attach(
        &client,
        &base,
        &live.join("content"),
        &historical,
        "img_new",
        jpeg([20, 30, 210]),
    )
    .await;
    assert_ne!(old_image_bytes, current_image_bytes);

    let revisions = mcp::tool(
        &client,
        &base,
        TOKEN,
        "list_revisions",
        json!({"id":recipe["id"]}),
    )
    .await;
    assert_eq!(revisions.as_array().unwrap().len(), 3);
    assert_eq!(revisions[1]["image"]["ref"], historical["image"]["ref"]);
    assert_eq!(revisions[2]["image"]["ref"], current["image"]["ref"]);

    // Exercise the cutover with a real legacy CLI export of this populated
    // running database, not a hand-written approximation of its manifest.
    let checkout = root.path().join("data");
    let remote = root.path().join("data.git");
    run(Command::new("git")
        .args(["init", "--bare", "--initial-branch=main"])
        .arg(&remote));
    run(Command::new("git")
        .args(["init", "--initial-branch=main"])
        .arg(&checkout));
    std::fs::create_dir(checkout.join("book")).unwrap();
    let legacy = checkout.join("book/current");
    run(Command::new(env!("CARGO_BIN_EXE_recipe-app"))
        .env("APP_CONFIG_FILE", live.join("config.toml"))
        .args(["export", "--dest"])
        .arg(&legacy));
    let (_, original_files) = recipe_app::book_archive::read_tree(&legacy).unwrap();
    assert!(original_files
        .values()
        .any(|bytes| bytes == &current_image_bytes));
    std::fs::write(legacy.join("unrelated.txt"), b"keep unrelated data").unwrap();
    run(Command::new("git")
        .arg("-C")
        .arg(&checkout)
        .args(["add", "."]));
    run(Command::new("git").arg("-C").arg(&checkout).args([
        "-c",
        "user.name=test",
        "-c",
        "user.email=test@localhost",
        "commit",
        "-m",
        "legacy",
    ]));
    run(Command::new("git")
        .arg("-C")
        .arg(&checkout)
        .args(["remote", "add", "origin"])
        .arg(&remote));
    run(Command::new("git")
        .arg("-C")
        .arg(&checkout)
        .args(["push", "origin", "main"]));
    let scripts = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../scripts");
    run(Command::new("python3")
        .arg(scripts.join("migrate_backup_index.py"))
        .arg(&checkout));
    run(Command::new("git")
        .arg("-C")
        .arg(&checkout)
        .args(["add", "book/current/.backup-files.json"]));
    run(Command::new("git").arg("-C").arg(&checkout).args([
        "-c",
        "user.name=test",
        "-c",
        "user.email=test@localhost",
        "commit",
        "-m",
        "adopt",
    ]));
    run(Command::new("git")
        .arg("-C")
        .arg(&checkout)
        .args(["push", "origin", "main"]));

    let response = client
        .get(format!("{base}/backup"))
        .bearer_auth("integration-backup-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let archive = root.path().join("endpoint.tar");
    let headers = root.path().join("endpoint.headers");
    save_response(response, &archive, &headers).await;
    run(Command::new("python3")
        .arg(scripts.join("apply_book_archive.py"))
        .arg(&checkout)
        .arg(&archive)
        .arg(&headers));
    assert_eq!(
        std::fs::read(legacy.join("unrelated.txt")).unwrap(),
        b"keep unrelated data"
    );
    let (_, legacy_files) = recipe_app::book_archive::read_tree(&legacy).unwrap();
    assert_eq!(
        legacy_files, original_files,
        "cutover changed exported book data"
    );
    run(Command::new("bash")
        .arg(scripts.join("push_book_backup.sh"))
        .current_dir(&checkout)
        .env("BRANCH", "main"));
    let head = git_head(&checkout);
    let response = client
        .get(format!("{base}/backup"))
        .bearer_auth("integration-backup-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    save_response(response, &archive, &headers).await;
    run(Command::new("python3")
        .arg(scripts.join("apply_book_archive.py"))
        .arg(&checkout)
        .arg(&archive)
        .arg(&headers));
    run(Command::new("bash")
        .arg(scripts.join("push_book_backup.sh"))
        .current_dir(&checkout)
        .env("BRANCH", "main"));
    assert_eq!(
        git_head(&checkout),
        head,
        "unchanged endpoint backup must not commit"
    );

    source_app.stop();
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../scripts/ops.py");
    let output = Command::new("python3")
        .arg(&script)
        .args(["backup", "--database"])
        .arg(live.join("recipes.sqlite3"))
        .arg("--content")
        .arg(live.join("content"))
        .arg("--output")
        .arg(&backup)
        .output()
        .expect("run documented backup CLI");
    assert!(
        output.status.success(),
        "backup failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = Command::new("python3")
        .arg(&script)
        .args(["restore", "--backup"])
        .arg(&backup)
        .arg("--destination")
        .arg(&restored)
        .output()
        .expect("run documented restore CLI");
    assert!(
        output.status.success(),
        "restore failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let restored_app = RunningApp::start(&restored).await;
    let restored_base = restored_app.base_url();
    let restored_current = mcp::tool(
        &client,
        &restored_base,
        TOKEN,
        "get_recipe",
        json!({"id":recipe["id"]}),
    )
    .await;
    assert_eq!(restored_current["revision"], current["revision"]);
    assert_eq!(restored_current["image"]["ref"], current["image"]["ref"]);
    let restored_revisions = mcp::tool(
        &client,
        &restored_base,
        TOKEN,
        "list_revisions",
        json!({"id":recipe["id"]}),
    )
    .await;
    assert_eq!(restored_revisions, revisions);
    let old_reference = historical["image"]["ref"].as_str().unwrap();
    let new_reference = current["image"]["ref"].as_str().unwrap();
    for (reference, expected) in [
        (old_reference, old_image_bytes),
        (new_reference, current_image_bytes),
    ] {
        let actual = client
            .get(format!("{restored_base}/images/{reference}"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(actual.as_ref(), expected);
    }
}

async fn save_response(response: reqwest::Response, archive: &Path, headers: &Path) {
    let raw = format!(
        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nx-backup-sha256: {}\r\n\r\n",
        response.headers()["content-length"].to_str().unwrap(),
        response.headers()["x-backup-sha256"].to_str().unwrap()
    );
    std::fs::write(headers, raw).unwrap();
    std::fs::write(archive, response.bytes().await.unwrap()).unwrap();
}

fn run(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_head(checkout: &Path) -> Vec<u8> {
    let output = Command::new("git")
        .arg("-C")
        .arg(checkout)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(output.status.success());
    output.stdout
}
