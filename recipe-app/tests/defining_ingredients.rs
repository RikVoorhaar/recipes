#[path = "support/mcp.rs"]
mod mcp;
#[allow(dead_code)]
mod support;

use recipe_app::{book_archive, book_snapshot, database, storage::FileImageStorage};
use serde_json::{json, Value};

async fn tool(app: &support::TestApp, name: &str, args: Value) -> Value {
    mcp::tool(&app.client(), &app.url(""), "test-secret", name, args).await
}

async fn publish(app: &support::TestApp, document: Value) -> Value {
    let draft = tool(app, "save_draft", json!({"document":document})).await;
    tool(
        app,
        "publish_draft",
        json!({"id":draft["id"],"expected_revision":draft["revision"]}),
    )
    .await["recipe"]
        .clone()
}

#[tokio::test]
async fn defining_choices_filter_main_dishes_and_survive_revisions_and_archive() {
    let app = support::TestApp::start().await;
    let recipe = publish(&app, json!({
        "title":"Chicken lentil pot","servings":2,"tags":["main dish","quick"],
        "body":"Cook @chicken thigh{200%g} with @lentils{100%g} and @salt{2%g}.",
        "defining_ingredients":[{"ingredient":"chicken thigh","category":"Chicken"},{"ingredient":"lentils","category":"Lentils"}]
    })).await;
    let initial = recipe["revision"].clone();
    let id = recipe["id"].clone();
    publish(&app, json!({"title":"Chicken breast dinner","servings":1,"tags":["main dish"],"body":"@chicken breast{200%g}",
        "defining_ingredients":[{"ingredient":"chicken breast","category":"Chicken"}]})).await;
    publish(&app, json!({"title":"Side chicken","servings":1,"tags":["side dish"],"body":"@chicken breast{20%g}",
        "defining_ingredients":[{"ingredient":"chicken breast","category":"Chicken"}]})).await;
    publish(&app, json!({"title":"Salt dinner","servings":1,"tags":["main dish"],"body":"@salt{1%g}","defining_ingredients":[]})).await;
    let page = app
        .get("/recipes?tag=main%20dish&category=chicken&quick=true")
        .await
        .text()
        .await
        .unwrap();
    assert!(page.contains("Chicken lentil pot"));
    assert!(!page.contains("Side chicken"));
    assert!(!page.contains("Salt dinner"));
    assert!(!page.contains("Chicken breast dinner"));
    assert!(page.contains("category=lentils&amp;quick=true"));
    let combined = app
        .get("/recipes?tag=main%20dish&category=chicken&quick=true&q=lentil&sort=added")
        .await
        .text()
        .await
        .unwrap();
    assert!(combined.contains("Chicken lentil pot"));
    assert!(combined.contains("name=\"category\" value=\"chicken\""));
    assert!(combined.contains("name=\"quick\" value=\"true\""));
    assert!(combined.contains("name=\"q\" value=\"lentil\""));
    assert!(combined.contains("value=\"added\" aria-pressed=\"true\""));
    assert!(combined.contains("category=lentils&amp;quick=true&amp;q=lentil&amp;sort=added"));
    let tag_route = app
        .get("/tags/main%20dish?tag=side%20dish&category=chicken&quick=true&q=lentil&sort=added")
        .await
        .text()
        .await
        .unwrap();
    assert!(tag_route.contains("Chicken lentil pot"));
    assert!(tag_route.contains("name=\"tag\" value=\"main dish\""));
    assert!(tag_route.contains("name=\"category\" value=\"chicken\""));
    assert!(tag_route.contains("name=\"quick\" value=\"true\""));
    assert!(tag_route.contains("value=\"added\" aria-pressed=\"true\""));
    let grouped = app
        .get("/recipes?tag=main%20dish&category=chicken")
        .await
        .text()
        .await
        .unwrap();
    assert!(grouped.contains("Chicken lentil pot"));
    assert!(grouped.contains("Chicken breast dinner"));
    assert!(!app
        .get("/recipes?tag=side%20dish")
        .await
        .text()
        .await
        .unwrap()
        .contains("Defining ingredient</span>"));

    let draft = tool(
        &app,
        "save_draft",
        json!({"recipe_id":id,"document":{"defining_ingredients":[]}}),
    )
    .await;
    let updated = tool(
        &app,
        "publish_draft",
        json!({"id":draft["id"],"expected_revision":draft["revision"]}),
    )
    .await["recipe"]
        .clone();
    assert_eq!(updated["defining_ingredients"], json!([]));
    let restored = tool(
        &app,
        "restore_revision",
        json!({"id":id,"revision":initial,"base_revision":updated["revision"]}),
    )
    .await;
    assert_eq!(
        restored["defining_ingredients"].as_array().unwrap().len(),
        2
    );

    let tmp = tempfile::tempdir().unwrap();
    let snapshot = book_snapshot::capture(
        app.pool(),
        std::sync::Arc::new(FileImageStorage::new(app.content_dir())),
    )
    .await
    .unwrap();
    let tree = tmp.path().join("tree");
    book_archive::write_tree(&tree, snapshot).unwrap();
    let db = tmp.path().join("restored.sqlite");
    book_archive::import_tree(&tree, &db, &tmp.path().join("content"))
        .await
        .unwrap();
    let pool = database::connect(&db).await.unwrap();
    let value: Option<String> = sqlx::query_scalar("SELECT v.defining_ingredients FROM recipes r JOIN recipe_revisions v ON v.id=r.current_revision_id WHERE r.id=?")
        .bind(id.as_str().unwrap()).fetch_one(&pool).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(value.as_deref().unwrap()).unwrap(),
        restored["defining_ingredients"]
    );
}

#[tokio::test]
async fn defining_ingredients_must_appear_in_body() {
    let app = support::TestApp::start().await;
    let draft = tool(&app, "save_draft", json!({"document":{"title":"Dinner","servings":1,"body":"@rice{100%g}","defining_ingredients":[{"ingredient":"chicken","category":"Chicken"}]}})).await;
    let response = mcp::call(
        &app.client(),
        &app.url(""),
        "test-secret",
        "publish_draft",
        json!({"id":draft["id"],"expected_revision":draft["revision"]}),
    )
    .await;
    assert_eq!(response["isError"], true);
}
