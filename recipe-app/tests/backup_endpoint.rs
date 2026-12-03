use recipe_app::{app_with_backup_token, database, storage::FileImageStorage};
use sha2::{Digest, Sha256};
use std::{io::Read, sync::Arc};

#[tokio::test]
async fn authenticated_backup_is_importable_and_excludes_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let pool = database::connect(&dir.path().join("book.sqlite"))
        .await
        .unwrap();
    database::migrate(&pool).await.unwrap();
    sqlx::query("INSERT INTO api_tokens(token_hash,label,id,created_at) VALUES('secret-token-hash','private-label','private-owner','now')")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO recipe_drafts(id,owner_token_id,revision,document,created_at,updated_at) VALUES('draft_secret','private-owner',1,'private-draft-content','now','now')")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO recipes(id,current_revision_id) VALUES('rcp_1234567890','rev')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body,image_ref) VALUES('rev','rcp_1234567890','2024-01-02T03:04:05Z','cook','Soup','',1,'[]','water','img_public')")
        .execute(&pool).await.unwrap();
    std::fs::write(dir.path().join("img_public"), b"public-image").unwrap();
    let app = app_with_backup_token(
        pool,
        Arc::new(FileImageStorage::new(dir.path())),
        None,
        vec![],
        None,
        Some("backup-secret".into()),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/backup", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    assert_eq!(client.head(&url).send().await.unwrap().status(), 405);
    assert_eq!(client.get(&url).send().await.unwrap().status(), 401);
    assert_eq!(
        client
            .get(&url)
            .bearer_auth("wrong")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let response = client
        .get(&url)
        .bearer_auth("backup-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let length = response.headers()["content-length"]
        .to_str()
        .unwrap()
        .to_owned();
    let digest = response.headers()["x-backup-sha256"]
        .to_str()
        .unwrap()
        .to_owned();
    let bytes = response.bytes().await.unwrap();
    assert_eq!(length.parse::<usize>().unwrap(), bytes.len());
    assert_eq!(digest, format!("{:x}", Sha256::digest(&bytes)));
    assert!(!bytes
        .windows(b"secret-token-hash".len())
        .any(|w| w == b"secret-token-hash"));
    assert!(!bytes
        .windows(b"private-draft-content".len())
        .any(|w| w == b"private-draft-content"));
    let archive_path = dir.path().join("archive.tar");
    std::fs::write(&archive_path, &bytes).unwrap();
    let headers_path = dir.path().join("headers");
    std::fs::write(
        &headers_path,
        format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nX-Backup-Sha256: {digest}\r\n\r\n"),
    )
    .unwrap();
    let checkout = dir.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    let status = std::process::Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../scripts/apply_book_archive.py"
        ))
        .arg(&checkout)
        .arg(&archive_path)
        .arg(&headers_path)
        .status()
        .unwrap();
    assert!(status.success());
    let extract = dir.path().join("extracted");
    std::fs::create_dir(&extract).unwrap();
    tar::Archive::new(bytes.as_ref()).unpack(&extract).unwrap();
    let (_, files) = recipe_app::book_archive::read_tree(&extract).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(extract.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["exported_at"], "");
    assert_eq!(manifest["app_version"], "");
    assert_eq!(manifest["format_version"], 3);
    assert_eq!(files["images/soup--rcp_12345678.jpg"], b"public-image");
    let mut recipe = String::new();
    std::fs::File::open(extract.join("recipes/soup--rcp_12345678.cook"))
        .unwrap()
        .read_to_string(&mut recipe)
        .unwrap();
    assert!(recipe.contains("water"));
    assert!(recipe.contains("2024-01-02T03:04:05.000000000Z"));
    server.abort();
}

#[tokio::test]
async fn backup_rejects_oversized_historical_timestamp_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let pool = database::connect(&dir.path().join("book.sqlite"))
        .await
        .unwrap();
    database::migrate(&pool).await.unwrap();
    sqlx::query("INSERT INTO recipes(id,current_revision_id) VALUES('rcp_1234567890','current')")
        .execute(&pool)
        .await
        .unwrap();
    let oversized = "0".repeat(64 * 1024 * 1024 + 1);
    sqlx::query("INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body) VALUES('old','rcp_1234567890',?,'cook','Soup','',1,'[]','water')")
        .bind(&oversized)
        .execute(&pool)
        .await
        .unwrap();
    drop(oversized);
    sqlx::query("INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body) VALUES('current','rcp_1234567890','2024-01-02T03:04:05Z','cook','Soup','',1,'[]','water')")
        .execute(&pool)
        .await
        .unwrap();

    let images = Arc::new(FileImageStorage::new(dir.path()));
    let error = match recipe_app::book_snapshot::capture_bounded(&pool, images.clone()).await {
        Ok(_) => panic!("oversized fallback should exceed the resource limit"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("book row bytes exceed resource limit"),
        "unexpected error: {error}"
    );

    let app = app_with_backup_token(
        pool,
        images,
        None,
        vec![],
        None,
        Some("backup-secret".into()),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/backup", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let response = reqwest::Client::new()
        .get(url)
        .bearer_auth("backup-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 500);
    server.abort();
}
