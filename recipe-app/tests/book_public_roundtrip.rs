#[path = "support/mcp.rs"]
mod mcp;
#[allow(dead_code)]
mod support;

use recipe_app::{book_archive, book_snapshot, database, storage::FileImageStorage};
use serde_json::{json, Value};
use std::{io::Cursor, sync::Arc};

async fn call(base: &str, name: &str, arguments: Value) -> Value {
    mcp::tool(
        &reqwest::Client::new(),
        base,
        "test-secret",
        name,
        arguments,
    )
    .await
}

async fn publish(base: &str, document: Value) -> Value {
    let draft = call(base, "save_draft", json!({"document": document})).await;
    call(
        base,
        "publish_draft",
        json!({"id":draft["id"],"expected_revision":draft["revision"]}),
    )
    .await["recipe"]
        .clone()
}

#[tokio::test]
async fn public_and_mcp_outputs_survive_readable_book_roundtrip() {
    let source = support::TestApp::start().await;
    let base = source.url("");
    let seed = publish(&base, json!({"title":"Tomato soup","description":"A warming lunch","servings":2,"tags":["soup"],"cuisine":{"name":"Italian","country":"it"},"source_url":"https://example.org/legacy","references":[{"name":"Grandma’s notebook"},{"name":"Web","url":"https://example.org/web"}],"body":"Cook @tomato{200%g} with @salt{2%g}."})).await;
    sqlx::query("UPDATE recipe_revisions SET created_at='2020-01-02T00:00:00Z' WHERE id=?")
        .bind(seed["revision"].as_str().unwrap())
        .execute(source.pool())
        .await
        .unwrap();
    let ingredients = call(&base, "list_ingredients", json!({})).await;
    let tomato = ingredients
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == "tomato")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let added = mcp::call(
        &source.client(),
        &base,
        "test-secret",
        "add_ingredient_alias",
        json!({"id":tomato,"alias":"pomodoro"}),
    )
    .await;
    assert_ne!(added["isError"], true);
    let draft = call(&base, "save_draft", json!({"recipe_id":seed["id"],"document":{"body":"Cook @pomodoro{200%g} with @salt{2%g}."}})).await;
    let recipe = call(
        &base,
        "publish_draft",
        json!({"id":draft["id"],"expected_revision":draft["revision"]}),
    )
    .await["recipe"]
        .clone();
    let removed = mcp::call(
        &source.client(),
        &base,
        "test-secret",
        "remove_ingredient_alias",
        json!({"id":tomato,"alias":"pomodoro"}),
    )
    .await;
    assert_ne!(removed["isError"], true);
    let mut jpeg = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(16, 16)
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    source.install_image_fixture("img_roundtrip", jpeg.get_ref());
    let attached = call(
        &base,
        "attach_image",
        json!({"id":recipe["id"],"base_revision":recipe["revision"],"image_ref":"img_roundtrip"}),
    )
    .await;
    let id = attached["id"].as_str().unwrap();
    let slug = attached["slug"].as_str().unwrap();
    let old = publish(
        &base,
        json!({"title":"Retired soup","servings":1,"body":"Heat water."}),
    )
    .await;
    sqlx::query("UPDATE recipe_revisions SET created_at='2019-01-02T00:00:00Z' WHERE id=?")
        .bind(old["revision"].as_str().unwrap())
        .execute(source.pool())
        .await
        .unwrap();
    call(
        &base,
        "delete_recipe",
        json!({"id":old["id"],"base_revision":old["revision"]}),
    )
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("book");
    let snapshot = book_snapshot::capture(
        source.pool(),
        std::sync::Arc::new(FileImageStorage::new(source.content_dir())),
    )
    .await
    .unwrap();
    let recipe_file = snapshot
        .files
        .iter()
        .find(|(path, _)| path.starts_with("recipes/") && !path.starts_with("recipes/deleted/"))
        .unwrap();
    let exported = std::str::from_utf8(recipe_file.1).unwrap();
    let (front, body) = exported
        .strip_prefix("---\n")
        .unwrap()
        .split_once("\n---\n")
        .unwrap();
    assert!(front.contains("Grandma’s notebook"));
    assert!(front.contains("cuisine:\n  name: Italian\n  country: it"));
    let metadata: serde_yaml::Value = serde_yaml::from_str(front).unwrap();
    assert_eq!(
        metadata["added_at"].as_str(),
        Some("2020-01-02T00:00:00.000000000Z")
    );
    assert!(!body.contains("Grandma’s notebook"));
    book_archive::write_tree(&tree, snapshot).unwrap();
    let db = tmp.path().join("restored.sqlite");
    let content = tmp.path().join("content");
    book_archive::import_tree(&tree, &db, &content)
        .await
        .unwrap();
    let target = database::connect(&db).await.unwrap();
    let restored_times: (String, String, i64) = sqlx::query_as("SELECT p.added_at, v.created_at, (SELECT COUNT(*) FROM recipe_revisions WHERE recipe_id=p.id) FROM recipes p JOIN recipe_revisions v ON v.id=p.current_revision_id WHERE p.id=?")
        .bind(id).fetch_one(&target).await.unwrap();
    assert_eq!(restored_times.0, "2020-01-02T00:00:00.000000000Z");
    assert_eq!(
        restored_times.1,
        attached["revision_created_at"].as_str().unwrap()
    );
    assert_eq!(restored_times.2, 1);
    let resnapshot = book_snapshot::capture(&target, Arc::new(FileImageStorage::new(&content)))
        .await
        .unwrap();
    assert_eq!(book_archive::read_tree(&tree).unwrap().1, resnapshot.files);
    recipe_app::configure_tokens(&target, &["integration:test-secret".into()])
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app =
        recipe_app::app_with_storage(target.clone(), Arc::new(FileImageStorage::new(&content)));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let restored = format!("http://{addr}");
    let client = reqwest::Client::new();
    for path in [
        "/".to_owned(),
        "/recipes?tag=soup".to_owned(),
        "/recipes?cuisine=italian".to_owned(),
        "/ingredients".to_owned(),
        format!("/recipes/{id}"),
        format!("/recipes/{id}?servings=4"),
        format!("/recipes/{id}.pdf?servings=4"),
        "/images/img_roundtrip".to_owned(),
    ] {
        let a = client.get(format!("{base}{path}")).send().await.unwrap();
        let b = client
            .get(format!("{restored}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(a.status(), 200, "{path}");
        assert_eq!(a.status(), b.status(), "{path}");
        let bytes = a.bytes().await.unwrap();
        let target_bytes = b.bytes().await.unwrap();
        if path.starts_with(&format!("/recipes/{id}")) && !path.contains(".pdf") {
            let source_html = String::from_utf8_lossy(&bytes);
            let target_html = String::from_utf8_lossy(&target_bytes);
            let normalize_revision = |html: &str| {
                let (before, rest) = html.split_once(" · Revision ").unwrap();
                let (_, after) = rest.split_once("</p>").unwrap();
                format!("{before}</p>{after}")
            };
            assert_eq!(
                normalize_revision(&source_html),
                normalize_revision(&target_html),
                "{path}"
            );
        } else {
            assert_eq!(bytes, target_bytes, "{path}");
        }
        if path.ends_with("?servings=4") && !path.contains(".pdf") {
            assert!(String::from_utf8_lossy(&bytes).contains("400 g"));
        }
        if path == "/ingredients" {
            let html = String::from_utf8_lossy(&bytes);
            assert!(html.contains("tomato") && html.contains(slug));
        }
        if path.contains(".pdf") {
            assert!(bytes.starts_with(b"%PDF-"));
        }
        if path.starts_with("/images/") {
            assert_eq!(bytes.as_ref(), jpeg.get_ref());
        }
    }
    let roundtrip = call(&restored, "get_recipe", json!({"id":id})).await;
    assert_eq!(roundtrip["references"], recipe["references"]);
    assert_eq!(roundtrip["source_url"], "https://example.org/legacy");
    let query = json!({"query":{"ingredients":tomato}});
    let source_search = call(&base, "search_recipes", query.clone()).await;
    assert_eq!(source_search.as_array().unwrap().len(), 1);
    assert_eq!(
        source_search,
        call(&restored, "search_recipes", query).await
    );
    let deleted_id = old["id"].as_str().unwrap();
    assert_eq!(
        client
            .get(format!("{restored}/recipes/{deleted_id}"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    let revision: String =
        sqlx::query_scalar("SELECT current_revision_id FROM recipes WHERE id=? AND deleted=1")
            .bind(deleted_id)
            .fetch_one(&target)
            .await
            .unwrap();
    let undeleted = call(
        &restored,
        "restore_recipe",
        json!({"id":deleted_id,"base_revision":revision}),
    )
    .await;
    assert_eq!(undeleted["deleted"], false);
    let restored_date: String = sqlx::query_scalar("SELECT added_at FROM recipes WHERE id=?")
        .bind(deleted_id)
        .fetch_one(&target)
        .await
        .unwrap();
    assert_eq!(restored_date, "2019-01-02T00:00:00.000000000Z");
    assert_eq!(
        client
            .get(format!("{restored}/recipes/{deleted_id}"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    server.abort();
    target.close().await;
}
