#[path = "support/mcp.rs"]
mod mcp;
#[allow(dead_code)]
mod support;

use serde_json::{json, Value};
use std::io::Cursor;

async fn create(app: &support::TestApp) -> Value {
    publish(
        app,
        json!({"title":"Butter noodles","description":"A simple supper","servings":2,
        "tags":["quick"],"body":"@butter{20%g}\n@pasta{200%g}"}),
    )
    .await
}

async fn publish(app: &support::TestApp, document: Value) -> Value {
    let client = app.client();
    let base = app.url("");
    let draft = mcp::tool(
        &client,
        &base,
        "test-secret",
        "save_draft",
        json!({"document":document}),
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
    .await
}

async fn scaled_ingredients(app: &support::TestApp, recipe: &Value, servings: u64) -> Value {
    mcp::tool(
        &app.client(),
        &app.url(""),
        "test-secret",
        "validate_recipe",
        json!({
            "title":recipe["title"], "servings":recipe["servings"],
            "body":recipe["body"], "target_servings":servings,
            "recipe_id":recipe["id"]
        }),
    )
    .await
}

async fn tool(app: &support::TestApp, name: &str, arguments: Value) -> Value {
    mcp::tool(&app.client(), &app.url(""), "test-secret", name, arguments).await
}

async fn call(app: &support::TestApp, token: &str, name: &str, arguments: Value) -> Value {
    mcp::call(&app.client(), &app.url(""), token, name, arguments).await
}

fn error(result: &Value) -> Value {
    assert_eq!(result["isError"], true, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn tag_route_retains_sort_and_filters_on_reload() {
    let app = support::TestApp::start().await;
    let apple = publish(&app, json!({"title":"Apple soup","servings":1,"tags":["soup","quick"],"body":"Heat @water{1%l}."})).await;
    let zebra = publish(&app, json!({"title":"Zebra soup","servings":1,"tags":["soup","quick"],"body":"Heat @water{1%l}."})).await;
    for (recipe, date) in [
        (&apple, "2020-01-01T00:00:00Z"),
        (&zebra, "2021-01-01T00:00:00Z"),
    ] {
        sqlx::query("UPDATE recipe_revisions SET created_at=? WHERE id=?")
            .bind(date)
            .bind(recipe["recipe"]["revision"].as_str().unwrap())
            .execute(app.pool())
            .await
            .unwrap();
    }
    let page = app
        .get("/tags/soup?sort=added&q=soup&quick=true")
        .await
        .text()
        .await
        .unwrap();
    // Equally good matches keep the chosen sort while searching.
    assert!(page.contains("name=\"sort\" value=\"added\""));
    assert!(page.find("Zebra soup").unwrap() < page.find("Apple soup").unwrap());
    assert!(page.contains("name=\"q\" value=\"soup\""));
    assert!(page.contains("name=\"quick\" value=\"true\""));
    assert!(page.contains("name=\"tag\" value=\"soup\""));
    let page = app
        .get("/tags/soup?sort=title&q=soup&quick=true")
        .await
        .text()
        .await
        .unwrap();
    assert!(page.contains("name=\"sort\" value=\"title\""));
    assert!(page.find("Apple soup").unwrap() < page.find("Zebra soup").unwrap());
}

#[tokio::test]
async fn browse_added_date_sort_and_revision_survive_edits_and_restore() {
    let app = support::TestApp::start().await;
    let first = publish(
        &app,
        json!({"title":"Zebra soup","servings":2,"tags":["soup"],"body":"Add @water{1%l}."}),
    )
    .await;
    let second = publish(
        &app,
        json!({"title":"Apple soup","servings":2,"tags":["soup"],"body":"Add @water{1%l}."}),
    )
    .await;
    let third = publish(
        &app,
        json!({"title":"Banana bread","servings":2,"tags":["baking"],"body":"Add @flour{1%g}."}),
    )
    .await;
    for (recipe, date) in [
        (&first, "2020-01-01T00:00:00Z"),
        (&second, "2021-01-01T00:00:00Z"),
        (&third, "2021-01-01T00:00:00Z"),
    ] {
        sqlx::query("UPDATE recipe_revisions SET created_at=? WHERE id=?")
            .bind(date)
            .bind(recipe["recipe"]["revision"].as_str().unwrap())
            .execute(app.pool())
            .await
            .unwrap();
    }
    let id = first["recipe"]["id"].as_str().unwrap();
    let draft = tool(
        &app,
        "save_draft",
        json!({"recipe_id":id,"document":{"description":"Edited"}}),
    )
    .await;
    let edited = tool(
        &app,
        "publish_draft",
        json!({"id":draft["id"],"expected_revision":draft["revision"]}),
    )
    .await;
    let revision = edited["recipe"]["revision"].as_str().unwrap();
    let page = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    assert!(page.contains("2020-01-01"));
    assert!(page.contains(&format!("Revision {}", &revision[..12])));

    let deleted = tool(
        &app,
        "delete_recipe",
        json!({"id":id,"base_revision":revision}),
    )
    .await;
    assert!(!app
        .get("/recipes")
        .await
        .text()
        .await
        .unwrap()
        .contains("Zebra soup"));
    tool(
        &app,
        "restore_recipe",
        json!({"id":id,"base_revision":deleted["revision"]}),
    )
    .await;
    let page = app.get("/recipes").await.text().await.unwrap();
    assert!(page.find("Apple soup").unwrap() < page.find("Banana bread").unwrap());
    assert!(page.find("Banana bread").unwrap() < page.find("Zebra soup").unwrap());
    let newest = app.get("/recipes?sort=added").await.text().await.unwrap();
    assert!(newest.contains("value=\"added\" aria-pressed=\"true\""));
    assert!(newest.find("Apple soup").unwrap() < newest.find("Banana bread").unwrap());
    assert!(newest.find("Banana bread").unwrap() < newest.find("Zebra soup").unwrap());
    assert!(newest.contains("tag=side%20dish&amp;sort=added"));
    let filtered = app
        .get("/recipes?sort=added&q=soup&tag=soup")
        .await
        .text()
        .await
        .unwrap();
    assert!(filtered.contains("Best match first"));
    assert!(filtered.contains("href=\"/recipes?sort=added\">Clear filters"));
    assert!(filtered.find("Apple soup").unwrap() < filtered.find("Zebra soup").unwrap());
    assert!(!filtered.contains("Banana bread"));
    let detail = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    assert!(detail.contains("2020-01-01"));
    // Imported nanoseconds and native millisecond timestamps must compare as
    // instants, rather than by their differently padded text representations.
    for (recipe, date) in [
        (&second, "2021-01-01T00:00:00.1Z"),
        (&third, "2021-01-01T00:00:00.100000001Z"),
    ] {
        sqlx::query("UPDATE recipes SET added_at=? WHERE id=?")
            .bind(date)
            .bind(recipe["recipe"]["id"].as_str().unwrap())
            .execute(app.pool())
            .await
            .unwrap();
    }
    let newest = app.get("/recipes?sort=added").await.text().await.unwrap();
    assert!(newest.find("Banana bread").unwrap() < newest.find("Apple soup").unwrap());
}

#[tokio::test]
async fn drafts_are_private_inert_revision_checked_and_publish_atomically() {
    let app = support::TestApp::start().await;
    app.configure_second_token().await;
    let draft = tool(
        &app,
        "save_draft",
        json!({"document":{"title":"Private partial"}}),
    )
    .await;
    let id = draft["id"].as_str().unwrap();
    assert_eq!(draft["revision"], 1);
    assert!(!app
        .get("/")
        .await
        .text()
        .await
        .unwrap()
        .contains("Private partial"));
    let other_list = mcp::tool(
        &app.client(),
        &app.url(""),
        "other-secret",
        "list_drafts",
        json!({}),
    )
    .await;
    assert!(other_list.as_array().unwrap().is_empty());
    let public_recipes = tool(&app, "list_recipes", json!({})).await;
    assert!(public_recipes.as_array().unwrap().is_empty());
    assert_eq!(app.revision_count().await, 0);
    assert_eq!(app.ingredient_count().await, 0);
    let tags = tool(&app, "list_tags", json!({})).await;
    assert!(tags.as_array().unwrap().is_empty());
    assert!(!app
        .get("/ingredients")
        .await
        .text()
        .await
        .unwrap()
        .contains("Private partial"));

    let other = call(&app, "other-secret", "get_draft", json!({"id":id})).await;
    assert_eq!(error(&other)["code"], "not_found");
    let listed = tool(&app, "list_drafts", json!({})).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    for method in ["save", "discard", "publish"] {
        let (name, args) = match method {
            "save" => (
                "save_draft",
                json!({"id":id,"expected_revision":1,"document":{"title":"stolen"}}),
            ),
            "discard" => ("discard_draft", json!({"id":id,"expected_revision":1})),
            _ => ("publish_draft", json!({"id":id,"expected_revision":1})),
        };
        let response = call(&app, "other-secret", name, args).await;
        assert!(matches!(
            error(&response)["code"].as_str(),
            Some("not_found" | "conflict")
        ));
    }

    let draft = tool(&app, "save_draft", json!({"id":id,"expected_revision":1,"document":{"title":"Draft noodles","servings":2,"body":"~rest{}","tags":["private"]}})).await;
    let revision = draft["revision"].as_i64().unwrap();
    let stale_save = call(
        &app,
        "test-secret",
        "save_draft",
        json!({"id":id,"expected_revision":1,"document":{"title":"Overwritten"}}),
    )
    .await;
    assert_eq!(error(&stale_save)["code"], "conflict");
    let invalid = call(
        &app,
        "test-secret",
        "publish_draft",
        json!({"id":id,"expected_revision":revision}),
    )
    .await;
    assert_eq!(error(&invalid)["code"], "cooklang_invalid");
    let retained = tool(&app, "get_draft", json!({"id":id})).await;
    assert_eq!(retained["revision"], revision);

    let fixed = tool(
        &app,
        "save_draft",
        json!({"id":id,"expected_revision":revision,"document":{"body":"Add @tomato{100%g}."}}),
    )
    .await;
    let private_search = tool(
        &app,
        "search_recipes",
        json!({"query":{"q":"Draft noodles","ingredients":"tomato"}}),
    )
    .await;
    assert!(private_search.as_array().unwrap().is_empty());
    let private_ingredient = tool(&app, "list_ingredients", json!({"q":"tomato"})).await;
    assert!(private_ingredient.as_array().unwrap().is_empty());
    assert!(!app
        .get("/ingredients")
        .await
        .text()
        .await
        .unwrap()
        .contains("tomato"));
    let (left, right) = tokio::join!(
        call(
            &app,
            "test-secret",
            "publish_draft",
            json!({"id":id,"expected_revision":fixed["revision"]})
        ),
        call(
            &app,
            "test-secret",
            "publish_draft",
            json!({"id":id,"expected_revision":fixed["revision"]})
        )
    );
    assert_ne!(left["isError"], right["isError"]);
    let failed = if left["isError"] == true { left } else { right };
    assert!(matches!(
        error(&failed)["code"].as_str(),
        Some("not_found" | "conflict")
    ));
    let published = tool(&app, "list_recipes", json!({})).await;
    assert_eq!(published.as_array().unwrap().len(), 1);
    assert_eq!(published[0]["title"], "Draft noodles");
    assert_eq!(app.revision_count().await, 1);
    assert_eq!(
        app.get("/")
            .await
            .text()
            .await
            .unwrap()
            .matches("Draft noodles")
            .count(),
        1
    );
    let discarded = tool(&app, "save_draft", json!({"document":{"title":"discard"}})).await;
    assert!(discarded["id"].is_string(), "discard draft: {discarded}");
    assert_eq!(discarded["revision"], 1);
    let discarded_id = discarded["id"].as_str().unwrap();
    assert_eq!(
        tool(&app, "get_draft", json!({"id":discarded_id})).await["id"],
        discarded_id
    );
    let response = call(
        &app,
        "test-secret",
        "discard_draft",
        json!({"id":discarded_id,"expected_revision":discarded["revision"]}),
    )
    .await;
    assert_ne!(response["isError"], true);

    let recipe_id = published[0]["id"].as_str().unwrap();
    let edit = tool(
        &app,
        "save_draft",
        json!({"recipe_id":recipe_id,"document":{"title":"Stale draft edit"}}),
    )
    .await;
    let newer_draft = tool(
        &app,
        "save_draft",
        json!({"recipe_id":recipe_id,"document":{
            "title":"Newer published edit","servings":2,"body":"@tomato{200%g}"
        }}),
    )
    .await;
    let newer = tool(
        &app,
        "publish_draft",
        json!({"id":newer_draft["id"],"expected_revision":newer_draft["revision"]}),
    )
    .await;
    let stale_publish = call(
        &app,
        "test-secret",
        "publish_draft",
        json!({"id":edit["id"],"expected_revision":edit["revision"]}),
    )
    .await;
    assert_eq!(error(&stale_publish)["code"], "conflict");
    let retained = tool(&app, "get_draft", json!({"id":edit["id"]})).await;
    assert_eq!(retained["revision"], edit["revision"]);
    let history = tool(&app, "list_revisions", json!({"id":recipe_id})).await;
    assert_eq!(history.as_array().unwrap().len(), 2);
    assert_eq!(newer["recipe"]["id"], recipe_id);
    assert_eq!(newer["recipe"]["title"], "Newer published edit");
}

#[tokio::test]
async fn publishing_an_edit_draft_preserves_recipe_identity_cover_and_history() {
    let app = support::TestApp::start().await;
    let initial = create(&app).await["recipe"].clone();
    let recipe_id = initial["id"].as_str().unwrap();
    let first_revision = initial["revision"].as_str().unwrap();
    let mut jpeg = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(12, 12, image::Rgb([120, 80, 40]))
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    app.install_image_fixture("img_edit_fixture", jpeg.get_ref());
    let attached = tool(
        &app,
        "attach_image",
        json!({"id":recipe_id,"base_revision":first_revision,"image_ref":"img_edit_fixture"}),
    )
    .await;
    let attached_revision = attached["revision"].as_str().unwrap();

    let draft = tool(
        &app,
        "save_draft",
        json!({
            "recipe_id":recipe_id,
            "document":{"title":"Drafted edit","description":"Text-only change","servings":3}
        }),
    )
    .await;
    let saved = tool(
        &app,
        "save_draft",
        json!({
            "id":draft["id"],"expected_revision":draft["revision"],
            "document":{"body":"Add @butter{30%g} and @pasta{300%g}."}
        }),
    )
    .await;
    let published = tool(
        &app,
        "publish_draft",
        json!({"id":draft["id"],"expected_revision":saved["revision"]}),
    )
    .await;

    let result = &published["recipe"];
    assert_eq!(result["id"], recipe_id);
    assert_eq!(result["title"], "Drafted edit");
    assert_eq!(result["image"]["ref"], "img_edit_fixture");
    assert_ne!(result["revision"], attached_revision);
    let history = tool(&app, "list_revisions", json!({"id":recipe_id})).await;
    assert_eq!(history.as_array().unwrap().len(), 3);
    let revisions: Vec<&str> = history
        .as_array()
        .unwrap()
        .iter()
        .map(|revision| revision["revision"].as_str().unwrap())
        .collect();
    assert!(revisions.contains(&first_revision));
    assert!(revisions.contains(&attached_revision));
    assert!(revisions.contains(&result["revision"].as_str().unwrap()));
    let prior = tool(
        &app,
        "get_revision",
        json!({"id":recipe_id,"revision":attached_revision}),
    )
    .await;
    assert_eq!(prior["image"]["ref"], "img_edit_fixture");
    assert_eq!(prior["title"], "Butter noodles");
}

#[tokio::test]
async fn edit_draft_publishes_over_pool_capacity_without_internal_errors() {
    let app = support::TestApp::start().await;
    const RECIPE_COUNT: usize = 12;
    let client = reqwest::Client::new();
    let mut publish_requests = Vec::new();
    for index in 0..RECIPE_COUNT {
        let created = publish(
            &app,
            json!({
                "title":format!("Contention recipe {index}"),
                "servings":2,
                "body":"Add @rice{100%g}."
            }),
        )
        .await;
        let recipe_id = created["recipe"]["id"].as_str().unwrap();
        let draft = tool(
            &app,
            "save_draft",
            json!({
                "recipe_id":recipe_id,
                "document":{"title":format!("Contention edit {index}")}
            }),
        )
        .await;
        publish_requests.push((
            draft["id"].as_str().unwrap().to_owned(),
            draft["revision"].as_i64().unwrap(),
        ));
    }
    // SQLx's default SQLite pool capacity is 10; these independent transactions
    // contend concurrently while each publishes an edit on a distinct recipe.
    let mut tasks = tokio::task::JoinSet::new();
    for (id, revision) in &publish_requests {
        let client = client.clone();
        let url = app.url("");
        let id = id.clone();
        let revision = *revision;
        tasks.spawn(async move {
            mcp::call(
                &client,
                &url,
                "test-secret",
                "publish_draft",
                json!({
                    "id":id,"expected_revision":revision
                }),
            )
            .await
        });
    }
    let (duplicate_id, duplicate_revision) = &publish_requests[0];
    for _ in 0..2 {
        let client = client.clone();
        let url = app.url("");
        let id = duplicate_id.clone();
        let revision = *duplicate_revision;
        tasks.spawn(async move {
            mcp::call(
                &client,
                &url,
                "test-secret",
                "publish_draft",
                json!({
                    "id":id,"expected_revision":revision
                }),
            )
            .await
        });
    }
    let mut results = Vec::new();
    while let Some(result) = tasks.join_next().await {
        results.push(result.unwrap());
    }
    assert_eq!(
        results
            .iter()
            .filter(|result| result["isError"] != true)
            .count(),
        RECIPE_COUNT
    );
    for result in results.iter().filter(|result| result["isError"] == true) {
        assert_eq!(error(result)["code"], "conflict");
    }
    assert_eq!(
        results
            .iter()
            .filter(|result| result["isError"] == true)
            .count(),
        2
    );
}

#[tokio::test]
async fn simultaneous_edit_draft_starts_over_pool_capacity_do_not_exhaust_connections() {
    let app = support::TestApp::start().await;
    let created = create(&app).await;
    let recipe_id = created["recipe"]["id"].as_str().unwrap().to_owned();
    let base_revision = created["recipe"]["revision"].as_str().unwrap().to_owned();
    let client = reqwest::Client::new();
    let mut tasks = tokio::task::JoinSet::new();
    // SQLx's default SQLite pool is 10 connections. Each request starts from the
    // same published revision but must persist an independent owner-private draft.
    for index in 0..12 {
        let client = client.clone();
        let url = app.url("");
        let recipe_id = recipe_id.clone();
        tasks.spawn(async move {
            tokio::time::timeout(
                std::time::Duration::from_secs(10),
                mcp::call(
                    &client,
                    &url,
                    "test-secret",
                    "save_draft",
                    json!({
                        "recipe_id":recipe_id,
                        "document":{"title":format!("Concurrent edit draft {index}")}
                    }),
                ),
            )
            .await
            .expect("draft start must not wait for a nested pool connection")
        });
    }
    let mut draft_ids = Vec::new();
    while let Some(result) = tasks.join_next().await {
        let response = result.unwrap();
        assert_ne!(response["isError"], true, "{response}");
        let draft: Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(draft["base_recipe_id"], recipe_id);
        assert_eq!(draft["base_revision"], base_revision);
        draft_ids.push(draft["id"].as_str().unwrap().to_owned());
    }
    draft_ids.sort();
    draft_ids.dedup();
    assert_eq!(draft_ids.len(), 12);
    let listed = tool(&app, "list_drafts", json!({})).await;
    assert_eq!(listed.as_array().unwrap().len(), 12);
}

#[tokio::test]
async fn public_pages_scaled_view_and_validation_are_read_only() {
    let app = support::TestApp::start().await;
    let created = create(&app).await;
    let recipe = &created["recipe"];
    let id = recipe["id"].as_str().unwrap();
    let before = app.revision_count().await;
    let ingredient_count = app.ingredient_count().await;

    let index = app.get("/").await;
    assert_eq!(index.status(), 200);
    let index = index.text().await.unwrap();
    assert!(index.contains("<title>Rik’s Cookbook</title>"));
    assert!(index.contains("<h1 class=\"collection-title\">All recipes</h1>"));
    assert!(!index.contains("<a href=\"/recipes\">Recipes</a>"));
    assert!(index.contains("placeholder=\"Search "));
    assert!(
        index.contains("class=\"site-brand\" href=\"/recipes\">Rik’s <span>Cookbook</span></a>")
    );
    assert!(!index.contains("wordmark"));
    assert!(index.contains("Butter noodles"));
    assert!(index.contains("No picture"));
    assert!(index.contains("<div class=\"card-image\"><div class=\"placeholder\""));
    assert!(index.contains("<div class=\"card-copy\"><h2 class=\"card-title\">"));
    assert!(!index.contains("card-kicker"));
    assert!(!index.contains("Hearth &amp; Table"));
    assert!(index.contains("href=\"/assets/site.css?v="));
    let selection_script = app.get("/assets/recipe-selection.js").await;
    assert_eq!(selection_script.status(), 200);
    let selection_script = selection_script.text().await.unwrap();
    {
        use sha2::{Digest, Sha256};
        assert!(index.contains(&format!(
            "/assets/recipe-selection.js?v={:x}",
            Sha256::digest(selection_script.as_bytes())
        )));
    }
    assert!(!index.contains("<style"));
    assert!(index.contains("href=\"/ingredients\""));
    let css = app.get("/assets/site.css").await;
    assert_eq!(css.status(), 200);
    assert!(css.headers()[reqwest::header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .starts_with("text/css"));
    let css = css.text().await.unwrap();
    {
        use sha2::{Digest, Sha256};
        assert!(index.contains(&format!(
            "/assets/site.css?v={:x}",
            Sha256::digest(css.as_bytes())
        )));
    }
    assert!(css.contains(":focus-visible"));
    assert!(css.contains(".recipe-card:focus-within"));
    assert!(css.contains(":focus-visible { outline: 3px solid var(--color-focus);"));
    assert!(css.contains("--color-focus: #216b62;"));
    assert!(css.contains("overflow: hidden"));
    assert!(css.contains(
        ".recipe-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(11.5rem, 1fr));"
    ));
    assert!(css.contains(".recipe-grid { grid-template-columns: repeat(2, minmax(0, 1fr));"));
    assert!(css.contains("--color-paper"));
    let font = app.get("/assets/Lora.ttf").await;
    assert_eq!(font.status(), 200);
    let display_font = app.get("/assets/BricolageGrotesque.woff2").await;
    assert_eq!(display_font.status(), 200);
    assert!(font.headers()[reqwest::header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .starts_with("font/ttf"));
    let detail = app.get(&format!("/recipes/{id}?servings=4")).await;
    assert_eq!(detail.status(), 200);
    let detail = detail.text().await.unwrap();
    assert!(detail.contains("name=\"viewport\""));
    assert!(detail.contains("<title>Butter noodles | Rik’s Cookbook</title>"));
    assert!(
        detail.contains("class=\"site-brand\" href=\"/recipes\">Rik’s <span>Cookbook</span></a>")
    );
    // The brand is the only link back to the index.
    assert_eq!(detail.matches(">Recipes</a>").count(), 0);
    // Printing is the only script on a recipe page.
    assert_eq!(detail.matches("<script src").count(), 1);
    assert!(detail.contains(">Print</a>"));
    assert!(detail.contains("value=\"4\""));
    assert!(detail.contains("gather-name\">pasta</span> <span class=\"gather-amount\">400 <span class=\"gather-unit\">g</span></span>"));
    assert!(detail.contains("action=\"/recipes/"));
    assert!(detail.contains("id=\"servings\""));
    assert_eq!(app.get("/tags/quick").await.status(), 200);
    let scaled = scaled_ingredients(&app, recipe, 4).await;
    assert_eq!(scaled["ingredients"][1]["quantity"], "400 g");

    let dry_run = mcp::tool(
        &app.client(),
        &app.url(""),
        "test-secret",
        "validate_recipe",
        json!({
            "title": "Preview",
            "servings": 2,
            "target_servings": 4,
            "body": "@butter{20%g}\n@pasta{200%g}\n@unregistered"
        }),
    )
    .await;
    assert!(
        dry_run["resolutions"].as_array().unwrap().last().unwrap()["would_create"]
            .as_bool()
            .unwrap()
    );
    assert_eq!(dry_run["print_fit"]["status"], "fits");
    assert_eq!(dry_run["print_fit"]["font_size_pt"], 11);
    let after = app.revision_count().await;
    assert_eq!(before, after);
    assert_eq!(ingredient_count, app.ingredient_count().await);
    let public_index = app.get("/").await.text().await.unwrap();
    assert!(!public_index.contains("revision"));
}

#[tokio::test]
async fn cookbook_branding_preserves_page_context_and_escapes_titles() {
    let app = support::TestApp::start().await;
    let created = publish(
        &app,
        json!({"title":"Soup & <bread>","servings":2,"body":"@bread{1%slice}"}),
    )
    .await;
    let id = created["recipe"]["id"].as_str().unwrap();
    for (url, title) in [
        ("/recipes".to_owned(), "Rik’s Cookbook"),
        ("/ingredients".to_owned(), "Ingredients | Rik’s Cookbook"),
        (
            format!("/recipes/{id}"),
            "Soup &amp; &lt;bread&gt; | Rik’s Cookbook",
        ),
    ] {
        let page = app.get(&url).await.text().await.unwrap();
        assert!(page.contains(&format!("<title>{title}</title>")));
        assert!(
            page.contains("class=\"site-brand\" href=\"/recipes\">Rik’s <span>Cookbook</span></a>")
        );
    }
}

#[tokio::test]
async fn ingredient_prologue_does_not_duplicate_rows_or_render_as_a_method_step() {
    let app = support::TestApp::start().await;
    let body = "@olive oil{15%ml}\n@onion{1}, diced\n@carrot{2}, sliced\n@celery stalk{2}, sliced\n@garlic clove{2}, minced\n@chicken thigh{600%g}, bone-in\n@chicken stock{1.5%l}\n@bay leaf{1}\n@thyme{2%sprig}\n@salt{1%tsp}\n@black pepper{0.5%tsp}\n@egg noodle{150%g}\n@parsley{10%g}, chopped\n\nHeat @olive oil{} in a large pot over medium heat. Add @onion{}, @carrot{}, and @celery stalk{}; cook until softened. Stir in @garlic clove{} briefly.\n\nAdd @chicken thigh{}, @chicken stock{}, @bay leaf{}, @thyme{}, @salt{}, and @black pepper{}. Bring to a boil, then reduce to a gentle simmer. Cover and cook until the chicken is tender and reaches 74°C at its thickest point.\n\nRemove the chicken. Add @egg noodle{} to the pot and cook until tender according to the package directions. Discard the chicken skin and bones, shred the meat, and return it to the pot. Remove the bay leaf and thyme stems, stir in @parsley{}, and adjust seasoning.";
    let created = publish(
        &app,
        json!({
            "title": "Chicken Soup",
            "description": "A comforting chicken soup with vegetables, noodles, and fresh parsley.",
            "servings": 4,
            "tags": ["soup", "chicken", "comfort food"],
            "body": body
        }),
    )
    .await;
    let id = created["recipe"]["id"].as_str().unwrap();
    let scaled = scaled_ingredients(&app, &created["recipe"], 8).await;
    let ingredients = scaled["ingredients"].as_array().unwrap();
    assert_eq!(
        ingredients.len(),
        13,
        "prologue quantities must not be duplicated"
    );
    assert_eq!(ingredients[0]["name"], "olive oil");
    assert_eq!(ingredients[0]["quantity"], "30 ml");
    assert_eq!(ingredients[1]["note"], "diced");
    assert_eq!(ingredients[5]["name"], "chicken thigh");
    assert_eq!(ingredients[5]["quantity"], "1.2 kg");
    assert_eq!(ingredients[5]["note"], "bone-in");
    let html = app
        .get(&format!("/recipes/{id}?servings=8"))
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("Heat <span class=\"ingredient-name\">olive oil</span> in a large pot"));
    assert_eq!(html.matches("<li id=\"step-").count(), 3);
    assert!(html.contains("<span class=\"gather-note\">diced</span>"));
    assert!(html.contains("<a href=\"#step-1\" aria-label=\"Step 1\" class=\"step-color-1\">1</a>"));
    assert!(!html.contains("olive oil onion, diced carrot, sliced"));

    let pdf = app
        .get(&format!("/recipes/{id}.pdf?servings=8"))
        .await
        .bytes()
        .await
        .unwrap();
    let document = lopdf::Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    let pdf_text = pdf_extract::extract_text_from_mem(&pdf)
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(pdf_text.contains("Heat olive oil in a large pot"));
    assert!(pdf_text.contains("diced"));
    assert!(!pdf_text.contains("olive oil onion, diced carrot, sliced"));
}

#[tokio::test]
async fn times_and_temperatures_are_bold_with_degree_signs_on_web_and_pdf() {
    let app = support::TestApp::start().await;
    let created = publish(
        &app,
        json!({
            "title": "Key numbers",
            "servings": 2,
            "body": "Marinate @chicken thigh{500%g} for at least 30 minutes, or overnight.\n\nRoast at 200°C for 10–12 minutes until 74°C in the thickest piece."
        }),
    )
    .await;
    let id = created["recipe"]["id"].as_str().unwrap();
    let html = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    for bold in [
        "<strong>at least 30 minutes</strong>",
        "<strong>overnight</strong>",
        "<strong>200\u{a0}°C</strong>",
        "<strong>10–12 minutes</strong>",
        "<strong>74\u{a0}°C</strong>",
    ] {
        assert!(html.contains(bold), "missing {bold}");
    }

    let pdf = app
        .get(&format!("/recipes/{id}.pdf"))
        .await
        .bytes()
        .await
        .unwrap();
    let text = pdf_extract::extract_text_from_mem(&pdf)
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(text.contains("200 °C"), "PDF lost the degree sign: {text}");
    assert!(text.contains("74 °C"), "PDF lost the degree sign: {text}");
    assert!(text.contains("10–12 minutes"));
    assert!(text.contains("at least 30 minutes"));
}

#[tokio::test]
async fn optional_ingredients_remain_distinct_when_scaled_and_printed() {
    let app = support::TestApp::start().await;
    let created = publish(
        &app,
        json!({
            "title": "Optional garnish",
            "servings": 2,
            "body": "Add @salt{2%g} and @butter{1%tbsp}; oil can be substituted.\n\nGarnish with @?salt{1%g} and @?parsley{5%g}.\n\nAdd @?pepper{} to taste."
        }),
    )
    .await;
    let recipe = &created["recipe"];
    let id = recipe["id"].as_str().unwrap();
    let scaled = scaled_ingredients(&app, recipe, 4).await;
    let ingredients = scaled["ingredients"].as_array().unwrap();
    assert_eq!(ingredients[0]["name"], "salt");
    assert_eq!(ingredients[0]["quantity"], "4 g");
    assert!(ingredients[0].get("optional").is_none());
    assert_eq!(ingredients[1]["name"], "butter");
    assert_eq!(ingredients[1]["quantity"], "2 tbsp");
    assert_eq!(ingredients[2]["name"], "salt");
    assert_eq!(ingredients[2]["quantity"], "2 g");
    assert_eq!(ingredients[2]["optional"], true);
    assert_eq!(ingredients[3]["quantity"], "10 g");
    assert_eq!(ingredients[3]["optional"], true);
    assert_eq!(ingredients[4]["optional"], true);

    let html = app
        .get(&format!("/recipes/{id}?servings=4"))
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("gather-name\">salt</span> <span class=\"gather-amount\">4 <span class=\"gather-unit\">g</span></span>"));
    assert!(html.contains("gather-name\">salt</span> <span class=\"gather-amount\">2 <span class=\"gather-unit\">g</span></span> <span class=\"gather-note\">optional</span>"));
    assert!(html.contains("gather-name\">butter</span>"));
    assert!(html.contains("oil can be substituted."));
    assert!(html.contains("gather-name\">parsley</span> <span class=\"gather-amount\">10 <span class=\"gather-unit\">g</span></span> <span class=\"gather-note\">optional</span>"));

    let pdf = app
        .get(&format!("/recipes/{id}.pdf?servings=4"))
        .await
        .bytes()
        .await
        .unwrap();
    let raw = pdf_extract::extract_text_from_mem(&pdf).unwrap();
    let ingredient_text = raw.split_once("Method").unwrap().0;
    assert!(
        ingredient_text
            .lines()
            .any(|line| line.contains("parsley") && line.contains("(optional)")),
        "{raw}"
    );
    let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(text.contains("salt 4 g"), "{text}");
    assert!(text.contains("salt (optional) 2 g"), "{text}");
    assert!(text.contains("parsley (optional) 10 g"), "{text}");
    assert!(text.contains("pepper (optional)"), "{text}");
    assert!(text.contains("oil can be substituted."), "{text}");
    // The extractor may insert a space between separately colored text runs.
    let normalized = text.replace("(optional) .", "(optional).");
    assert!(
        normalized.contains("Garnish with 2 g salt (optional) and 10 g parsley (optional)."),
        "{text}"
    );
    assert!(text.contains("Add pepper (optional) to taste."), "{text}");

    let registry = tool(&app, "list_ingredients", json!({})).await;
    let names = registry
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(names.contains(&"butter"), "{names:?}");
    assert!(!names.contains(&"butter or oil"), "{names:?}");
    assert!(!names.contains(&"oil"), "{names:?}");
    let butter = tool(
        &app,
        "search_recipes",
        json!({"query":{"ingredients":"butter"}}),
    )
    .await;
    assert!(
        butter.as_array().unwrap().iter().any(|r| r["id"] == id),
        "{butter}"
    );
    let oil = tool(
        &app,
        "search_recipes",
        json!({"query":{"ingredients":"oil"}}),
    )
    .await;
    assert!(oil.as_array().unwrap().is_empty(), "{oil}");
}

#[tokio::test]
async fn optional_declarations_and_references_do_not_hide_required_uses() {
    let app = support::TestApp::start().await;
    let created = publish(
        &app,
        json!({
            "title": "Mixed uses",
            "servings": 2,
            "body": "@?parsley{5%g}\n@salt{1%g}\n\nFinish with @&parsley{2%g}.\n\nAdd @parsley{} and @?salt{}."
        }),
    )
    .await;
    let recipe = &created["recipe"];
    let id = recipe["id"].as_str().unwrap();
    let scaled = scaled_ingredients(&app, recipe, 4).await;
    let ingredients = scaled["ingredients"].as_array().unwrap();
    assert!(ingredients
        .iter()
        .any(|i| i["name"] == "parsley" && i["optional"] == true && i["quantity"] == "10 g"));
    assert!(ingredients
        .iter()
        .any(|i| i["name"] == "parsley" && i.get("optional").is_none() && i["quantity"].is_null()));
    assert!(ingredients
        .iter()
        .any(|i| i["name"] == "salt" && i["optional"] == true && i["quantity"].is_null()));

    let html = app
        .get(&format!("/recipes/{id}?servings=4"))
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("gather-name\">parsley</span> <span class=\"gather-amount\">14 <span class=\"gather-unit\">g</span></span> <span class=\"gather-note\">optional</span>"), "{html}");
    assert!(
        html.contains("gather-name\">parsley</span> <span class=\"gather-amount\"></span>"),
        "{html}"
    );
    assert!(html.contains("gather-name\">salt</span> <span class=\"gather-amount\"></span> <span class=\"gather-note\">optional</span>"), "{html}");
}

#[tokio::test]
async fn method_highlights_cooklang_ingredients_but_not_plain_words_or_cookware() {
    let app = support::TestApp::start().await;
    let created = publish(
        &app,
        json!({
            "title": "Seasoning",
            "servings": 2,
            "body": "Stir @salt{2%g} into the #pan{}, then taste the salt & adjust."
        }),
    )
    .await;
    let id = created["recipe"]["id"].as_str().unwrap();
    let html = app
        .get(&format!("/recipes/{id}?servings=4"))
        .await
        .text()
        .await
        .unwrap();
    let salt = "<span class=\"ingredient-name\">4 g salt</span>";
    assert!(html.contains(
        "<span class=\"gather-name\">salt</span> <span class=\"gather-amount\">4 <span class=\"gather-unit\">g</span></span>"
    ));
    assert!(html.contains(&format!(
        "<p>Stir {salt} into the pan, then taste the salt &amp; adjust.</p>"
    )));
    assert_eq!(html.matches(salt).count(), 1);
    assert!(html.contains("<a href=\"#step-1\" aria-label=\"Step 1\" class=\"step-color-1\">1</a>"));
}

#[tokio::test]
async fn method_highlights_references_without_quantity() {
    let app = support::TestApp::start().await;
    let created = publish(
        &app,
        json!({
            "title": "Butter chicken",
            "servings": 2,
            "body": "Brown @chicken thigh|chicken{500%g} in @butter{20%g} with @salt{1%g}.\n\nAdd @&chicken thigh|chicken{} and @&butter{} to the pan, then season with @&salt{}."
        }),
    )
    .await;
    let id = created["recipe"]["id"].as_str().unwrap();
    let html = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    assert!(
        html.contains("<span class=\"ingredient-name\">chicken</span> and <span class=\"ingredient-name\">butter</span> to the pan"),
        "{html}"
    );
    assert!(
        html.contains("then season with <span class=\"ingredient-name\">salt</span>"),
        "{html}"
    );
}

#[tokio::test]
async fn print_gathering_tracks_unmeasured_references_and_spaces_highlights() {
    let app = support::TestApp::start().await;
    let body = "Whisk @egg{1} and @milk{100%ml}.\n\nAdd @&egg{} and @&milk{} to the pan.\n\nWhisk @flour{16%g}.";
    let created = publish(
        &app,
        json!({"title":"Gathered uses","servings":2,"body":body}),
    )
    .await;
    let id = created["recipe"]["id"].as_str().unwrap();
    let html = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    assert!(
        html.contains("href=\"#step-2\" aria-label=\"Step 2\""),
        "{html}"
    );
    assert_eq!(html.matches("class=\"gather-name\">egg").count(), 1);
    let pdf = app
        .get(&format!("/recipes/{id}.pdf"))
        .await
        .bytes()
        .await
        .unwrap();
    let text = pdf_extract::extract_text_from_mem(&pdf)
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let (ingredients, method) = text.split_once("Method").unwrap();
    assert!(ingredients.contains("egg 1 1 2"), "{text}");
    assert!(ingredients.contains("milk 100 ml 1 2"), "{text}");
    assert!(method.contains("Whisk 16 g flour"), "{text}");
    assert!(method.contains("Whisk 1 egg"), "{text}");
    assert!(method.contains("Add egg and milk to the pan."), "{text}");
}

#[tokio::test]
async fn ingredient_only_method_steps_are_preserved_and_numbered() {
    let app = support::TestApp::start().await;
    let created = publish(
        &app,
        json!({"title":"Ingredient step","servings":2,"body":"@salt{1%g}\n\n@pepper{2%g}\n\nMix @salt."}),
    ).await;
    let id = created["recipe"]["id"].as_str().unwrap();
    let html = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("href=\"#step-1\""), "{html}");
    assert!(html.contains("href=\"#step-2\""), "{html}");
    assert!(html.contains("href=\"#step-3\""), "{html}");
    let pdf = app
        .get(&format!("/recipes/{id}.pdf"))
        .await
        .bytes()
        .await
        .unwrap();
    let text = pdf_extract::extract_text_from_mem(&pdf).unwrap();
    let (_, method) = text.split_once("Method").unwrap();
    assert!(method.contains("2 g pepper"), "{text}");
    assert!(method.contains("1 g salt"), "{text}");
    assert!(method.contains("Mix salt"), "{text}");
}

#[tokio::test]
async fn unbreakable_ingredient_word_returns_fit_error() {
    let app = support::TestApp::start().await;
    let word = "W".repeat(300);
    let body = format!("Mix @{word}{{1%g}}.");
    let created = publish(
        &app,
        json!({"title":"Very long ingredient","servings":2,"body":body}),
    )
    .await;
    let id = created["recipe"]["id"].as_str().unwrap();
    let response = app.get(&format!("/recipes/{id}.pdf")).await;
    assert_eq!(response.status(), 422);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["code"], "print_does_not_fit");
    assert!(error["message"].as_str().unwrap().contains("too wide"));
    let response = app
        .client()
        .post(app.url("/recipes.pdf"))
        .form(&[("selected", id)])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 422);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["details"]["recipe_title"], "Very long ingredient");
}

#[tokio::test]
async fn exceptional_title_returns_a_clear_fit_error() {
    let app = support::TestApp::start().await;
    let title = "A remarkably long and elaborate recipe title that will not fit on a single printed line without becoming impossibly small";
    let created = publish(
        &app,
        json!({"title":title,"servings":2,"body":"Whisk @egg{1}."}),
    )
    .await;
    let id = created["recipe"]["id"].as_str().unwrap();
    let response = app.get(&format!("/recipes/{id}.pdf")).await;
    assert_eq!(response.status(), 422);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["code"], "print_does_not_fit");
    assert!(error["message"].as_str().unwrap().contains("title"));
    assert_eq!(error["details"]["minimum_title_font_size_pt"], 9);
    let response = app.get("/recipes.pdf").await;
    assert_eq!(response.status(), 422);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["details"]["recipe_title"], title);
    let response = app
        .client()
        .post(app.url("/recipes.pdf"))
        .form(&[("selected", id)])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 422);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["details"]["recipe_title"], title);
}

#[tokio::test]
async fn cooking_view_shows_scaled_allocations_and_links_to_named_steps() {
    let app = support::TestApp::start().await;
    let body = "== Toast the crumbs ==\nMelt @butter{20%g}. Add @breadcrumbs{60%g} and toast until crisp.\n\n== Empty the pan ==\nTransfer @&(=1)toasted crumbs{} onto a plate.\n\n== Finish with lemon ==\nMelt @&butter{10%g}. Stir in @lemon zest{2%g}, then toss with the toasted crumbs.";
    let created = publish(
        &app,
        json!({"title": "Lemon-butter crumbs", "servings": 2, "body": body}),
    )
    .await;
    let id = created["recipe"]["id"].as_str().unwrap();
    let html = app
        .get(&format!("/recipes/{id}?servings=4"))
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains(">Serves 4</p>"));
    assert!(html.contains(">butter</span> <span class=\"gather-amount\">60 <span class=\"gather-unit\">g</span></span>"));
    assert_eq!(html.matches("class=\"gather-name\">butter").count(), 1);
    assert!(html.contains(">40 g butter</span>"));
    assert!(html.contains(">20 g butter</span>"));
    assert!(html.contains("href=\"#step-1\" aria-label=\"Step 1: Toast the crumbs\""));
    assert!(html.contains("href=\"#step-3\" aria-label=\"Step 3: Finish with lemon\""));
    assert!(!html.contains("href=\"#step-2\""));
    assert!(html.contains("id=\"step-2\" tabindex=\"-1\" class=\"step-color-2\""));
    assert!(html.contains("Transfer toasted crumbs onto a plate."));
    assert!(!html.contains("class=\"gather-name\">toasted crumbs"));
    assert!(!html.contains("<a href=\"#method\">Method</a>"));
    assert!(html.contains("class=\"ingredients-details\" open"));
    assert!(html.contains("class=\"step-color-1\""));
    assert!(html.contains("class=\"step-color-3\""));
    let pdf = app
        .get(&format!("/recipes/{id}.pdf?servings=4"))
        .await
        .bytes()
        .await
        .unwrap();
    let text = pdf_extract::extract_text_from_mem(&pdf)
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let (ingredients, method) = text.split_once("Method").unwrap();
    let ingredients = ingredients.split_once("Ingredients").unwrap().1;
    assert_eq!(ingredients.matches("butter").count(), 1, "{text}");
    assert!(ingredients.contains("butter 60 g 1 3"), "{text}");
    assert!(method.contains("40 g butter"), "{text}");
    assert!(method.contains("20 g butter"), "{text}");
}

#[tokio::test]
async fn ingredient_only_recipes_and_distinct_measured_occurrences_are_preserved() {
    let app = support::TestApp::start().await;
    let ingredient_only = publish(
        &app,
        json!({"title":"Ingredient-only sauce","servings":2,
        "body":"@butter{20%g}\n@flour{100%g}\n@milk{200%ml}"}),
    )
    .await;
    let id = ingredient_only["recipe"]["id"].as_str().unwrap();
    let scaled = scaled_ingredients(&app, &ingredient_only["recipe"], 2).await;
    assert_eq!(scaled["ingredients"].as_array().unwrap().len(), 3);
    let html = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    assert!(!html.contains("<li id=\"step-"));

    let unspecified = publish(
        &app,
        json!({"title":"Unquantified ingredients","servings":2,"body":"@salt\n@pepper"}),
    )
    .await;
    let id = unspecified["recipe"]["id"].as_str().unwrap();
    let scaled = scaled_ingredients(&app, &unspecified["recipe"], 2).await;
    assert_eq!(scaled["ingredients"].as_array().unwrap().len(), 2);
    let html = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    assert!(!html.contains("<li id=\"step-"));

    let measured = publish(&app, json!({"title":"Measured sauce","servings":2,
        "body":"For the base use @butter{20%g} and @butter{10%g}. Melt @butter{} in #saucepan{} for ~{1%minute}, then add @flour{15%g} and whisk in @milk{200%ml}."})).await;
    let id = measured["recipe"]["id"].as_str().unwrap();
    let scaled = scaled_ingredients(&app, &measured["recipe"], 2).await;
    let ingredients = scaled["ingredients"].as_array().unwrap();
    assert_eq!(ingredients.len(), 5);
    assert_eq!(
        ingredients
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["butter", "butter", "butter", "flour", "milk"]
    );
    assert_eq!(
        ingredients
            .iter()
            .map(|item| item["quantity"].as_str())
            .collect::<Vec<_>>(),
        [
            Some("20 g"),
            Some("10 g"),
            None,
            Some("15 g"),
            Some("200 ml")
        ]
    );
    let html = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    assert_eq!(html.matches("<li id=\"step-").count(), 1);
    assert!(html.contains("saucepan"));
    assert!(html.contains("1 minute"));
}

#[tokio::test]
async fn declaration_detection_is_structural_and_only_suppresses_block_references() {
    let app = support::TestApp::start().await;
    let instruction = publish(
        &app,
        json!({"title":"Fried onion","servings":1,
        "body":"@onion{1}, fry until golden\n\nServe the onion."}),
    )
    .await;
    let id = instruction["recipe"]["id"].as_str().unwrap();
    let scaled = scaled_ingredients(&app, &instruction["recipe"], 1).await;
    assert_eq!(scaled["ingredients"].as_array().unwrap().len(), 1);
    let html = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    assert_eq!(html.matches("<li id=\"step-").count(), 2);
    assert!(html.contains("fry until golden"));
    assert!(html.contains("Serve the onion"));

    let repeated = publish(
        &app,
        json!({"title":"Repeated onions","servings":1,
        "body":"Add @onion{}(diced) to the pan. Stir in @onion{}(thinly sliced)."}),
    )
    .await;
    let scaled = scaled_ingredients(&app, &repeated["recipe"], 1).await;
    let ingredients = scaled["ingredients"].as_array().unwrap();
    assert_eq!(
        ingredients.len(),
        2,
        "ordinary repeated references are not deduplicated"
    );
    assert_eq!(ingredients[0]["note"], "diced");
    assert_eq!(ingredients[1]["note"], "thinly sliced");

    let declared_then_prepped = publish(
        &app,
        json!({"title":"Onion occurrences","servings":1,
        "body":"@onion{1}\n@salt{1%pinch}\n\nAdd @onion{}(thinly sliced) to the pan."}),
    )
    .await;
    let scaled = scaled_ingredients(&app, &declared_then_prepped["recipe"], 1).await;
    let ingredients = scaled["ingredients"].as_array().unwrap();
    assert_eq!(
        ingredients.len(),
        3,
        "a meaningful later occurrence note keeps its own row"
    );
    assert_eq!(ingredients[2]["name"], "onion");
    assert_eq!(ingredients[2]["note"], "thinly sliced");
}

#[tokio::test]
async fn tags_combine_with_dish_types_and_show_in_the_panel() {
    let app = support::TestApp::start().await;
    publish(&app, json!({"title":"Dutch Stew","servings":2,"tags":["Main dish","dutch"],"body":"@beef{500%g}"})).await;
    publish(&app, json!({"title":"Dutch Cake","servings":2,"tags":["Dessert","dutch"],"body":"@flour{200%g}"})).await;
    publish(&app, json!({"title":"Quick Pasta","servings":2,"tags":["Main dish","Quick"],"body":"@pasta{200%g}"})).await;

    // The Quick tag turns on the Quick filter instead of a plain tag filter.
    let recipe = app.get("/recipes/quick-pasta").await.text().await.unwrap();
    assert!(recipe.contains("href=\"/recipes?quick=true\">Quick</a>"));
    let quick = app.get("/recipes?tag=Quick").await.text().await.unwrap();
    assert!(quick.contains("class=\"filter-check is-active\""));
    assert!(quick.contains("<h2 class=\"card-title\">Quick Pasta</h2>"));
    assert!(!quick.contains("<h2 class=\"card-title\">Dutch Stew</h2>"));

    // Other tags are listed in the panel and kept when picking a dish type.
    let dutch = app.get("/recipes?tag=dutch").await.text().await.unwrap();
    assert!(dutch.contains("aria-label=\"Remove tag dutch\""));
    assert!(dutch.contains("href=\"/recipes?tag=main%20dish&amp;tag=dutch\""));
    let dutch_mains = app
        .get("/recipes?tag=main%20dish&tag=dutch")
        .await
        .text()
        .await
        .unwrap();
    assert!(dutch_mains.contains("<h2 class=\"card-title\">Dutch Stew</h2>"));
    assert!(!dutch_mains.contains("<h2 class=\"card-title\">Dutch Cake</h2>"));
    assert!(!dutch_mains.contains("<h2 class=\"card-title\">Quick Pasta</h2>"));
    // Removing the tag keeps the dish type.
    assert!(
        dutch_mains.contains("href=\"/recipes?tag=main%20dish\" aria-label=\"Remove tag dutch\"")
    );
    // Options show how many recipes they would leave; empty ones are greyed out.
    assert!(dutch.contains("href=\"/recipes?tag=main%20dish&amp;tag=dutch\"><span class=\"filter-label\"><span class=\"dish-dot dish-main\"></span>Main dish</span> <span class=\"filter-count-inline\" aria-label=\"1 recipe\">1</span></a>"));
    assert!(dutch.contains("<span class=\"browse-filter is-empty\" aria-disabled=\"true\"><span class=\"filter-label\"><span class=\"dish-dot dish-bread\"></span>Bread</span> <span class=\"filter-count-inline\" aria-label=\"0 recipes\">0</span></span>"));
    assert!(dutch_mains
        .contains("<span class=\"filter-check is-empty\" aria-disabled=\"true\">Quick only"));
    let mains = app
        .get("/recipes?tag=main%20dish")
        .await
        .text()
        .await
        .unwrap();
    assert!(mains.contains("href=\"/recipes?tag=main%20dish&amp;quick=true\">Quick only <span class=\"filter-count-inline\" aria-label=\"1 recipe\">1</span></a>"));
}

#[tokio::test]
async fn public_browsing_filters_and_canonical_ingredient_directory_work_over_http() {
    let app = support::TestApp::start().await;
    let soup = publish(
        &app,
        json!({"title":"Chicken Soup","servings":2,"tags":["soup"],
        "body":"@chicken{200%g}\n@chicken{50%g}\n@onion{1%piece}"}),
    )
    .await;
    let second = publish(&app, json!({"title":"Chicken Stew","servings":2,"tags":["soup","dinner"],"body":"@chicken{300%g}"})).await;
    let unrelated = publish(
        &app,
        json!({"title":"Toast","servings":2,"tags":["main dish","quick"],"body":"@bread{2%slice}"}),
    )
    .await;
    publish(&app, json!({"title":"<script>alert(1)</script>","servings":2,"tags":["soup"],"body":"@pepper\n@chicken"})).await;
    publish(
        &app,
        json!({"title":"Chicken Variant","servings":2,"tags":["dinner"],"body":"@chickens{200%g}"}),
    )
    .await;
    let soup_id = soup["recipe"]["id"].as_str().unwrap();
    let second_id = second["recipe"]["id"].as_str().unwrap();
    let soup_slug = soup["recipe"]["slug"].as_str().unwrap();
    let second_slug = second["recipe"]["slug"].as_str().unwrap();
    let unrelated_slug = unrelated["recipe"]["slug"].as_str().unwrap();

    let listing = app.get("/recipes?tag=soup").await;
    assert_eq!(
        listing.status(),
        200,
        "/recipes must be a public listing route"
    );
    let listing = listing.text().await.unwrap();
    assert!(listing.contains("<h2 class=\"card-title\">Chicken Soup</h2>"));
    assert!(listing.contains("<h2 class=\"card-title\">Chicken Stew</h2>"));
    assert!(listing.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(!listing.contains("<script>alert(1)</script>"));
    assert!(!listing.contains("<h2 class=\"card-title\">Toast</h2>"));
    assert!(listing.contains("href=\"/recipes/"));
    assert!(app.get("/tags/soup").await.status().is_success());
    publish(&app, json!({"title":"Quick Bread","servings":2,"tags":["Bread","Side dish","Quick"],"body":"@bread{1%slice}"})).await;
    let browse = app.get("/recipes").await.text().await.unwrap();
    assert!(!browse.contains("Printable cookbook"));
    for label in [
        "Main dish",
        "Side dish",
        "Dessert",
        "Bread",
        "Drink",
        "Condiment",
        "Quick",
    ] {
        assert!(browse.contains(label));
    }
    assert!(browse.contains("type=\"search\" name=\"q\""));
    assert!(browse.contains("href=\"/ingredients\""));
    let matching = app
        .get("/recipes?tag=side%20dish&quick=true")
        .await
        .text()
        .await
        .unwrap();
    assert!(matching.contains("<h2 class=\"card-title\">Quick Bread</h2>"));
    assert!(!matching.contains("<h2 class=\"card-title\">Toast</h2>"));
    assert!(matching.contains("tag=bread&amp;quick=true"));
    assert_eq!(matching.matches("aria-current=\"page\"").count(), 2);
    let bread = app.get("/recipes?tag=bread").await.text().await.unwrap();
    assert!(bread.contains("<h2 class=\"card-title\">Quick Bread</h2>"));
    publish(
        &app,
        json!({"title":"AeroPress Coffee","servings":1,"tags":["drink"],"body":"@bread{1%slice}"}),
    )
    .await;
    let drinks = app.get("/recipes?tag=Drink").await.text().await.unwrap();
    assert!(drinks.contains("<h2 class=\"card-title\">AeroPress Coffee</h2>"));
    assert!(!drinks.contains("<h2 class=\"card-title\">Quick Bread</h2>"));
    assert!(drinks.contains("<span class=\"dish-dot dish-condiment\"></span>Condiment</span> <span class=\"filter-count-inline\" aria-label=\"0 recipes\">"));
    let no_match = app
        .get("/recipes?tag=dessert&quick=true")
        .await
        .text()
        .await
        .unwrap();
    assert!(no_match.contains("No recipes"));
    assert!(no_match.contains("Clear filters"));

    clear_categories(&app).await;
    let directory = app.get("/ingredients").await;
    assert_eq!(directory.status(), 200);
    let directory = directory.text().await.unwrap();
    assert!(directory.contains("<title>Ingredients | Rik’s Cookbook</title>"));
    assert!(directory
        .contains("class=\"site-brand\" href=\"/recipes\">Rik’s <span>Cookbook</span></a>"));
    assert!(directory.contains("<h1 class=\"collection-title\">Ingredients</h1>"));
    // One detail panel per ingredient, in name order.
    assert_eq!(
        ingredient_panels(&directory)
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        ["bread", "chicken", "chickens", "onion", "pepper"]
    );
    let chicken = ingredient_panel(&directory, "chicken").unwrap();
    // Nothing is categorized yet, so everything sits in one card.
    assert!(directory.contains("id=\"cat-uncategorized\""));
    assert!(chicken.contains("3 recipes"));
    assert!(chicken.contains(&format!("/recipes/{soup_slug}")));
    assert!(chicken.contains(&format!("/recipes/{second_slug}")));
    assert!(!chicken.contains(&format!("/recipes/{unrelated_slug}")));
    let linked_id = chicken
        .split("href=\"/recipes/")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let linked_recipe = app.get(&format!("/recipes/{linked_id}")).await;
    assert_eq!(linked_recipe.status(), 200);
    let linked_recipe = linked_recipe.text().await.unwrap();
    assert!(linked_recipe.contains("<h1>"));

    let client = app.client();
    let url = app.url("");
    let ingredients = mcp::tool(&client, &url, "test-secret", "list_ingredients", json!({})).await;
    let ingredient_id = |name: &str| {
        ingredients
            .as_array()
            .unwrap()
            .iter()
            .find(|ingredient| ingredient["name"] == name)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let chicken_id = ingredient_id("chicken");
    let chickens_id = ingredient_id("chickens");
    let merged = mcp::call(
        &client,
        &url,
        "test-secret",
        "merge_ingredients",
        json!({"id":chickens_id,"survivor":chicken_id}),
    )
    .await;
    assert_ne!(merged["isError"], true);
    let directory = app.get("/ingredients").await.text().await.unwrap();
    let chicken = ingredient_panel(&directory, "chicken").unwrap();
    assert!(chicken.contains("4 recipes"));
    assert!(ingredient_panel(&directory, "chickens").is_none());
    assert!(directory.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(!directory.contains("<script>alert(1)</script>"));

    let pepper_id = ingredient_id("pepper");
    let renamed = mcp::call(
        &client,
        &url,
        "test-secret",
        "rename_ingredient",
        json!({"id":pepper_id,"name":"pepper <b>hot</b>"}),
    )
    .await;
    assert_ne!(renamed["isError"], true);
    let directory = app.get("/ingredients").await.text().await.unwrap();
    assert!(directory.contains("pepper &lt;b&gt;hot&lt;/b&gt;"));
    assert!(!directory.contains("pepper <b>hot</b>"));

    let edit = mcp::tool(
        &client,
        &url,
        "test-secret",
        "save_draft",
        json!({
            "recipe_id":soup_id,"document":{"body":"@rice{200%g}"}
        }),
    )
    .await;
    mcp::tool(
        &client,
        &url,
        "test-secret",
        "publish_draft",
        json!({
            "id":edit["id"],"expected_revision":edit["revision"]
        }),
    )
    .await;
    let directory = app.get("/ingredients").await.text().await.unwrap();
    let chicken = ingredient_panel(&directory, "chicken").unwrap();
    assert!(chicken.contains("3 recipes"));
    assert!(!chicken.contains(&format!("/recipes/{soup_slug}")));

    let rev = second["recipe"]["revision"].as_str().unwrap();
    let deleted = mcp::tool(
        &client,
        &url,
        "test-secret",
        "delete_recipe",
        json!({
            "id":second_id,"base_revision":rev
        }),
    )
    .await;
    assert_eq!(deleted["deleted"], true);
    let directory = app.get("/ingredients").await.text().await.unwrap();
    let chicken = ingredient_panel(&directory, "chicken").unwrap();
    assert!(chicken.contains("2 recipes"));
    assert!(!chicken.contains(&format!("/recipes/{second_slug}")));
}

#[tokio::test]
async fn unicode_pdf_filename_is_shared_by_individual_and_selection() {
    let app = support::TestApp::start().await;
    let recipe = publish(
        &app,
        json!({"title":"Crème brûlée","servings":2,"body":"Cook @cream{1}."}),
    )
    .await;
    let id = recipe["recipe"]["id"].as_str().unwrap();
    let individual = app.get(&format!("/recipes/{id}.pdf")).await;
    assert_eq!(individual.status(), 200);
    let expected =
        "inline; filename=\"Cr_me br_l_e.pdf\"; filename*=UTF-8''Cr%C3%A8me%20br%C3%BBl%C3%A9e.pdf";
    assert_eq!(individual.headers()["content-disposition"], expected);
    let selected = app
        .client()
        .post(app.url("/recipes.pdf"))
        .form(&[("selected", id)])
        .send()
        .await
        .unwrap();
    assert_eq!(selected.status(), 200);
    assert_eq!(selected.headers()["content-disposition"], expected);
}

#[tokio::test]
async fn selected_pdfs_are_stitched_in_title_order() {
    let app = support::TestApp::start().await;
    let zebra = publish(
        &app,
        json!({"title":"Zebra soup","servings":2,"body":"Cook @carrot{1}."}),
    )
    .await;
    let apple = publish(
        &app,
        json!({"title":"Apple pie","servings":2,"body":"Bake @apple{1}."}),
    )
    .await;
    publish(
        &app,
        json!({"title":"Excluded","servings":2,"body":"Cook @water{1}."}),
    )
    .await;
    let selected = format!(
        "{},{}",
        zebra["recipe"]["id"].as_str().unwrap(),
        apple["recipe"]["id"].as_str().unwrap()
    );
    let apple_id = apple["recipe"]["id"].as_str().unwrap();
    let individual = app.get(&format!("/recipes/{apple_id}.pdf")).await;
    assert_eq!(
        individual.headers()["content-disposition"],
        "inline; filename=\"Apple pie.pdf\"; filename*=UTF-8''Apple%20pie.pdf"
    );
    let one = app
        .client()
        .post(app.url("/recipes.pdf"))
        .form(&[("selected", apple_id)])
        .send()
        .await
        .unwrap();
    assert_eq!(
        one.headers()["content-disposition"],
        individual.headers()["content-disposition"]
    );
    for _ in 0..2 {
        let response = app
            .client()
            .post(app.url("/recipes.pdf"))
            .form(&[("selected", &selected)])
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.headers()["content-disposition"],
            "inline; filename=\"apple-pie-and-1-more.pdf\"; filename*=UTF-8''apple-pie-and-1-more.pdf"
        );
        let bytes = response.bytes().await.unwrap();
        let pages = pdf_extract::extract_text_from_mem_by_pages(&bytes).unwrap();
        assert_eq!(pages.len(), 2);
        assert!(pages[0].contains("Apple pie"));
        assert!(pages[1].contains("Zebra soup"));
    }
    let mut many = vec![zebra["recipe"]["id"].as_str().unwrap().to_owned()];
    many.extend((0..1000).map(|i| format!("rcp_missing_{i}")));
    let response = app
        .client()
        .post(app.url("/recipes.pdf"))
        .form(&[("selected", many.join(","))])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.headers()["content-disposition"],
        "inline; filename=\"Zebra soup.pdf\"; filename*=UTF-8''Zebra%20soup.pdf"
    );
    let collection = app.get("/recipes.pdf").await;
    assert_eq!(
        collection.headers()["content-disposition"],
        "inline; filename=\"apple-pie-and-2-more.pdf\"; filename*=UTF-8''apple-pie-and-2-more.pdf"
    );
}

#[tokio::test]
async fn selected_pdf_rejects_invalid_and_oversized_selections() {
    let app = support::TestApp::start().await;
    for selected in ["rcp_one,,rcp_two".to_owned(), "x".repeat(1_048_577)] {
        let response = app
            .client()
            .post(app.url("/recipes.pdf"))
            .form(&[("selected", selected)])
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 422);
    }
}

#[tokio::test]
async fn collection_pdf_contains_current_recipes_in_title_order() {
    let app = support::TestApp::start().await;
    assert_eq!(app.get("/recipes.pdf").await.status(), 404);
    let zebra = publish(
        &app,
        json!({"title":"Zebra soup","servings":2,"body":"Cook @carrot{1}."}),
    )
    .await;
    let alpha = publish(
        &app,
        json!({"title":"Apple pie","servings":2,"body":"Bake @apple{1}."}),
    )
    .await;
    let response = app.get("/recipes.pdf").await;
    assert_eq!(response.status(), 200);
    let bytes = response.bytes().await.unwrap();
    let pages = pdf_extract::extract_text_from_mem_by_pages(&bytes).unwrap();
    assert_eq!(pages.len(), 2);
    assert!(pages[0].contains("Apple pie"));
    assert!(pages[0].contains("Bake"));
    assert!(pages[1].contains("Zebra soup"));
    assert!(pages[1].contains("Cook"));
    mcp::tool(
        &app.client(),
        &app.url(""),
        "test-secret",
        "delete_recipe",
        json!({"id":zebra["recipe"]["id"],"base_revision":zebra["recipe"]["revision"]}),
    )
    .await;
    let remaining = app.get("/recipes.pdf").await.bytes().await.unwrap();
    let pages = pdf_extract::extract_text_from_mem_by_pages(&remaining).unwrap();
    assert_eq!(pages.len(), 1);
    assert!(pages[0].contains("Apple pie"));
    assert!(!pages[0].contains("Zebra soup"));
    assert!(alpha["recipe"]["id"].is_string());
}

#[tokio::test]
async fn public_pdf_is_a_deterministic_one_page_landscape_a4_render() {
    let app = support::TestApp::start().await;
    let created = create(&app).await;
    let id = created["recipe"]["id"].as_str().unwrap();
    let slug = created["recipe"]["slug"].as_str().unwrap();

    let public = app.get(&format!("/recipes/{id}.pdf?servings=4")).await;
    assert_eq!(public.status(), 200);
    assert_eq!(
        public.headers().get("content-type").unwrap(),
        "application/pdf"
    );
    let public = public.bytes().await.unwrap();
    assert!(public.starts_with(b"%PDF-"));
    assert!(
        !public
            .windows(b"/Subtype /Image".len())
            .any(|part| part == b"/Subtype /Image"),
        "image-free recipe must not embed a picture"
    );
    let document = lopdf::Document::load_mem(&public).unwrap();
    let pages = document.get_pages();
    assert_eq!(pages.len(), 1, "PDF must contain exactly one page");
    let page = document
        .get_object(*pages.values().next().unwrap())
        .unwrap()
        .as_dict()
        .unwrap();
    let media_box = page.get(b"MediaBox").unwrap().as_array().unwrap();
    let width = media_box[2].as_float().unwrap();
    let height = media_box[3].as_float().unwrap();
    assert!((width - 841.89).abs() < 0.01);
    assert!((height - 595.276).abs() < 0.01);

    let repeat = app.get(&format!("/recipes/{id}.pdf?servings=4")).await;
    assert_eq!(repeat.status(), 200);
    assert_eq!(repeat.bytes().await.unwrap(), public);

    let html = app
        .get(&format!("/recipes/{id}?servings=4"))
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("gather-name\">pasta</span> <span class=\"gather-amount\">400 <span class=\"gather-unit\">g</span></span>"));
    assert!(html.contains(&format!("/recipes/{slug}.pdf?servings=4")));
    mcp::tool(
        &app.client(),
        &app.url(""),
        "test-secret",
        "delete_recipe",
        json!({"id":id,"base_revision":created["recipe"]["revision"]}),
    )
    .await;
    assert_eq!(
        app.get(&format!("/recipes/{id}.pdf?servings=4"))
            .await
            .status(),
        404
    );
}

#[tokio::test]
async fn cooking_view_formats_fractional_quantities_as_decimals() {
    let app = support::TestApp::start().await;
    let body = "Add @orange{1/2} and @oil{7 1/2%ml}.\n\nAdd @&orange{1/2} and @salt{1/3%g}.";
    let recipe = publish(
        &app,
        json!({"title":"Decimal quantities","servings":2,"body":body}),
    )
    .await;
    let id = recipe["recipe"]["id"].as_str().unwrap();
    let html = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("0.5 orange"), "{html}");
    assert!(html.contains("7.5 ml oil"), "{html}");
    assert!(html.contains("0.3333 g salt"), "{html}");
    assert!(html.contains("href=\"#step-1\" aria-label=\"Step 1\" class=\"step-color-1\">1</a>"));
    assert!(html.contains("href=\"#step-2\" aria-label=\"Step 2\" class=\"step-color-2\">2</a>"));
    let scaled = app
        .get(&format!("/recipes/{id}?servings=4"))
        .await
        .text()
        .await
        .unwrap();
    assert!(scaled.contains("1 orange"), "{scaled}");
    assert!(scaled.contains("15 ml oil"), "{scaled}");
    assert!(scaled.contains("666.6667 mg salt"), "{scaled}");
    assert_eq!(recipe["recipe"]["body"], body);
}

#[tokio::test]
async fn pdf_uses_scaled_fractional_and_fixed_quantities_and_fits_long_recipes() {
    let app = support::TestApp::start().await;
    let recipe = publish(
        &app,
        json!({
            "title": "Sauce",
            "servings": 2,
            "body": "@pepper{=1%g}\n@butter{20%g}\n@flour{10%g}\n@sugar{1%g}"
        }),
    )
    .await["recipe"]
        .clone();
    let id = recipe["id"].as_str().unwrap();
    let html = app
        .get(&format!("/recipes/{id}?servings=3"))
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("1 <span class=\"gather-unit\">g</span>"));
    assert!(html.contains("30 <span class=\"gather-unit\">g</span>"));
    assert!(html.contains("15 <span class=\"gather-unit\">g</span>"));
    assert!(
        html.contains("1.5 <span class=\"gather-unit\">g</span>"),
        "HTML was: {html}"
    );

    let scaled = mcp::tool(
        &app.client(),
        &app.url(""),
        "test-secret",
        "validate_recipe",
        json!({
            "title":recipe["title"],"servings":2,"body":recipe["body"],"target_servings":3,"recipe_id":recipe["id"]
        }),
    )
    .await;
    let quantities = scaled["ingredients"]
        .as_array()
        .unwrap()
        .iter()
        .map(|ingredient| ingredient["quantity"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(quantities, ["1 g", "30 g", "15 g", "1.5 g"]);

    let pdf = app
        .get(&format!("/recipes/{id}.pdf?servings=3"))
        .await
        .bytes()
        .await
        .unwrap();
    let text = pdf_extract::extract_text_from_mem(&pdf).unwrap();
    assert!(text.contains("1 g"), "PDF text was: {text}");
    assert!(text.contains("30 g"), "PDF text was: {text}");
    assert!(text.contains("15 g"), "PDF text was: {text}");
    assert!(text.contains("1.5 g"), "PDF text was: {text}");

    let long_body = (0..70)
        .map(|index| format!("Mix for step {index}: add a careful pinch of seasoning."))
        .collect::<Vec<_>>()
        .join("\n");
    let long = publish(
        &app,
        json!({"title":"Long recipe","servings":2,"body":long_body}),
    )
    .await["recipe"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let fit = mcp::tool(
        &app.client(),
        &app.url(""),
        "test-secret",
        "validate_recipe",
        json!({
            "title":"Long recipe","servings":2,"body":long_body,"slug":"long-recipe-check"
        }),
    )
    .await;
    assert_eq!(fit["print_fit"]["fits"], true);
    assert!(fit["print_fit"]["font_size_pt"].as_u64().unwrap() < 11);

    let pdf = app.get(&format!("/recipes/{long}.pdf")).await;
    assert_eq!(pdf.status(), 200);
    let pdf = pdf.bytes().await.unwrap();
    assert_eq!(
        pdf_extract::extract_text_from_mem_by_pages(&pdf)
            .unwrap()
            .len(),
        1
    );
    let accepted_text = pdf_extract::extract_text_from_mem(&pdf).unwrap();
    assert!(
        accepted_text.contains("step 69"),
        "PDF text was: {accepted_text}"
    );
}

#[tokio::test]
async fn shared_outputs_preserve_timers_tiny_quantities_ranges_notes_tags_and_source() {
    let app = support::TestApp::start().await;
    let created = publish(&app, json!({
            "title": "Details",
            "description": "Candidate description",
            "servings": 2,
            "tags": ["baking/sweet?yes#later"],
            "notes": "Rest before serving.",
            "source_url": "https://example.com/recipe",
            "body": "Add @salt{0.000001%g}(fine-grained), @pepper{1-2%g}, and @trace{0.0004-0.0008%g}.\nLet the dough rest for ~{1%hour}.\nAllow ~rest{2%minutes} before serving."
        })).await["recipe"].clone();
    let id = created["id"].as_str().unwrap();
    let html = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("fine-grained"));
    assert!(html.contains("0.000001 g"), "{html}");
    assert!(
        html.contains("1-2 g") || html.contains("1 to 2 g"),
        "{html}"
    );
    assert!(html.contains("0.0004-0.0008 g"), "{html}");
    assert!(html.contains("1 hour"), "{html}");
    assert!(html.contains("rest (<strong>2 minutes</strong>)"), "{html}");
    assert!(html.contains("Rest before serving."));
    assert!(html.contains("https://example.com/recipe"));
    assert!(html.contains("/recipes?tag=baking%2Fsweet%3Fyes%23later"));
    assert!(!html.contains("/tags/baking/"));

    let pdf = app
        .get(&format!("/recipes/{id}.pdf"))
        .await
        .bytes()
        .await
        .unwrap();
    let text = pdf_extract::extract_text_from_mem(&pdf)
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(!text.contains("https://example.com/recipe"));
    assert!(text.contains("1 hour") || text.contains("1hour"), "{text}");
    for expected in [
        "0.000001 g",
        "1-2 g",
        "0.0004-0.0008 g",
        "rest",
        "2 minutes",
        "fine-grained",
        "Rest before serving.",
    ] {
        assert!(text.contains(expected), "missing {expected:?}: {text}");
    }

    let candidate = json!({
        "title": "Candidate",
        "description": "Full candidate description",
        "servings": 2,
        "body": "@rice{100%g}\nLet it rest for ~{5%minutes}.",
        "notes": "Candidate note.",
        "source_url": "https://example.org/source",
        "tags": ["rice"],
        "target_servings": 3
    });
    let fit = mcp::tool(
        &app.client(),
        &app.url(""),
        "test-secret",
        "validate_recipe",
        candidate.clone(),
    )
    .await;
    assert_eq!(fit["print_fit"]["fits"], true);
    let mut document = candidate.clone();
    document.as_object_mut().unwrap().remove("target_servings");
    let actual = publish(&app, document).await;
    let actual_id = actual["recipe"]["id"].as_str().unwrap();
    let actual_pdf = app
        .get(&format!("/recipes/{actual_id}.pdf?servings=3"))
        .await
        .bytes()
        .await
        .unwrap();
    let pdf_text = pdf_extract::extract_text_from_mem(&actual_pdf).unwrap();
    assert!(pdf_text.contains("Full candidate description"));
    assert!(pdf_text.contains("Candidate note."));
    assert!(pdf_text.contains("5 minutes"));
}

#[tokio::test]
async fn oversized_recipe_returns_structured_422_without_a_partial_pdf() {
    let app = support::TestApp::start().await;
    // Three pages at the minimum size: safely over one page without slowing every font-size attempt.
    let body = (0..40)
        .map(|index| format!("Step {index}: {}", "carefully stir and cook ".repeat(14)))
        .collect::<Vec<_>>()
        .join("\n");
    let id = publish(
        &app,
        json!({"title":"Impossible recipe","servings":2,"body":body.clone()}),
    )
    .await["recipe"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let response = app.get(&format!("/recipes/{id}.pdf")).await;
    assert_eq!(response.status(), 422);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["code"], "print_does_not_fit");
    assert_eq!(error["details"]["minimum_font_size_pt"], 8);
    assert!(
        error["details"]["page_count_at_minimum_font_size"]
            .as_u64()
            .unwrap()
            > 1
    );
    let collection = app.get("/recipes.pdf").await;
    assert_eq!(collection.status(), 422);
    let collection_error: Value = collection.json().await.unwrap();
    assert_eq!(collection_error["code"], "print_does_not_fit");
    assert_eq!(
        collection_error["details"]["recipe_title"],
        "Impossible recipe"
    );
    let selected = app
        .client()
        .post(app.url("/recipes.pdf"))
        .form(&[("selected", &id)])
        .send()
        .await
        .unwrap();
    assert_eq!(selected.status(), 422);
    let selected_error: Value = selected.json().await.unwrap();
    assert_eq!(
        selected_error["details"]["recipe_title"],
        "Impossible recipe"
    );
    assert_eq!(
        selected_error["details"]["page_count_at_minimum_font_size"],
        collection_error["details"]["page_count_at_minimum_font_size"]
    );

    let validation = mcp::tool(
        &app.client(),
        &app.url(""),
        "test-secret",
        "validate_recipe",
        json!({
            "title":"Impossible recipe","servings":2,"body":body,"slug":"impossible-check"
        }),
    )
    .await;
    assert_eq!(validation["print_fit"]["fits"], false);
    assert_eq!(validation["print_fit"]["font_size_pt"], Value::Null);
    assert_eq!(validation["print_fit"]["status"], "does_not_fit");
}

#[tokio::test]
async fn pdf_embeds_attached_picture() {
    let app = support::TestApp::start().await;
    let recipe = create(&app).await;
    let recipe = &recipe["recipe"];
    let id = recipe["id"].as_str().unwrap();
    let mut jpeg = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(24, 24, image::Rgb([220, 30, 40]))
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    app.install_image_fixture("img_pdf_fixture", jpeg.get_ref());
    mcp::tool(
        &app.client(),
        &app.url(""),
        "test-secret",
        "attach_image",
        json!({
            "id":id,"base_revision":recipe["revision"],"image_ref":"img_pdf_fixture"
        }),
    )
    .await;

    let fit = mcp::tool(
        &app.client(),
        &app.url(""),
        "test-secret",
        "validate_recipe",
        json!({
            "recipe_id": recipe["id"],
            "title": recipe["title"],
            "description": recipe["description"],
            "servings": recipe["servings"],
            "tags": ["quick"],
            "body": "@butter{20%g}\n@pasta{200%g}",
            "image_ref": "img_pdf_fixture"
        }),
    )
    .await;
    assert_eq!(fit["print_fit"]["fits"], true);

    let pdf = app
        .get(&format!("/recipes/{id}.pdf"))
        .await
        .bytes()
        .await
        .unwrap();
    assert!(
        pdf.windows(b"/Subtype /Image".len())
            .any(|window| window == b"/Subtype /Image"),
        "attached picture must be embedded in the PDF"
    );
}

#[tokio::test]
async fn authenticated_crud_keeps_immutable_history_and_rejects_stale_writes() {
    let app = support::TestApp::start().await;
    let (stored_hash, label) = app.stored_token().await;
    assert_eq!(label, "integration");
    assert_eq!(stored_hash.len(), 64);
    assert_ne!(stored_hash, "test-secret");
    let unauthenticated_write = reqwest::Client::new()
        .post(app.url("/mcp"))
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"save_draft","arguments":{"document":{}}}}))
        .send()
        .await
        .expect("unauthenticated request");
    assert_eq!(unauthenticated_write.status(), 401);

    let first = create(&app).await;
    let id = first["recipe"]["id"].as_str().unwrap();
    let rev1 = first["recipe"]["revision"].as_str().unwrap();
    assert_eq!(first["recipe"]["author_label"], "integration");
    assert!(first["recipe"]["revision_created_at"]
        .as_str()
        .unwrap()
        .contains('T'));

    let update = json!({
        "title": "Butter noodles",
        "description": "Updated",
        "servings": 3,
        "tags": ["quick", "edited"],
        "body": "@butter{30%g}\n@pasta{300%g}"
    });
    let stale_draft = tool(
        &app,
        "save_draft",
        json!({"recipe_id":id,"document":update}),
    )
    .await;
    let first_draft = tool(
        &app,
        "save_draft",
        json!({"recipe_id":id,"document":update}),
    )
    .await;
    let second = tool(
        &app,
        "publish_draft",
        json!({"id":first_draft["id"],"expected_revision":first_draft["revision"]}),
    )
    .await;
    let rev2 = second["recipe"]["revision"].as_str().unwrap();

    let second_update = json!({
        "title": "Butter noodles",
        "description": "Edited a second time",
        "servings": 4,
        "tags": ["quick", "edited"],
        "body": "@butter{40%g}\n@pasta{400%g}"
    });
    let edit = tool(
        &app,
        "save_draft",
        json!({"recipe_id":id,"document":second_update}),
    )
    .await;
    assert_eq!(edit["base_revision"], rev2);
    let third = tool(
        &app,
        "publish_draft",
        json!({"id":edit["id"],"expected_revision":edit["revision"]}),
    )
    .await;
    let rev3 = third["recipe"]["revision"].as_str().unwrap();

    let stale = call(
        &app,
        "test-secret",
        "publish_draft",
        json!({"id":stale_draft["id"],"expected_revision":stale_draft["revision"]}),
    )
    .await;
    let stale = error(&stale);
    assert_eq!(stale["code"], "conflict");
    assert_eq!(stale["current_revision_id"], rev3);

    let history = tool(&app, "list_revisions", json!({"id":id})).await;
    assert_eq!(history.as_array().unwrap().len(), 3);
    let historical = tool(&app, "get_revision", json!({"id":id,"revision":rev1})).await;
    assert_eq!(historical["description"], "A simple supper");

    let deleted = tool(&app, "delete_recipe", json!({"id":id,"base_revision":rev3})).await;
    assert_eq!(deleted["deleted"], true);
    assert_eq!(app.get(&format!("/recipes/{id}.pdf")).await.status(), 404);
    let list = tool(&app, "list_recipes", json!({})).await;
    assert!(list.as_array().unwrap().is_empty());

    let restored = tool(
        &app,
        "restore_recipe",
        json!({"id":id,"base_revision":deleted["revision"]}),
    )
    .await;
    assert_eq!(restored["deleted"], false);
    assert_ne!(restored["revision"], rev3);
    let history = tool(&app, "list_revisions", json!({"id":id})).await;
    assert_eq!(history.as_array().unwrap().len(), 5);

    let restored_old = tool(
        &app,
        "restore_revision",
        json!({"id":id,"revision":rev1,"base_revision":restored["revision"]}),
    )
    .await;
    assert_eq!(restored_old["description"], "A simple supper");
    assert_ne!(restored_old["revision"], rev1);
}

#[tokio::test]
async fn only_one_concurrent_update_from_the_same_base_can_win() {
    let app = support::TestApp::start().await;
    let created = create(&app).await;
    let id = created["recipe"]["id"].as_str().unwrap();
    let client = reqwest::Client::new();
    let base_url = app.url("");
    let left = mcp::tool(
        &client,
        &base_url,
        "test-secret",
        "save_draft",
        json!({
            "recipe_id":id,"document":{"title":"Left edit","servings":2,"body":"@rice{100%g}"}
        }),
    )
    .await;
    let right = mcp::tool(
        &client,
        &base_url,
        "test-secret",
        "save_draft",
        json!({
            "recipe_id":id,"document":{"title":"Right edit","servings":3,"body":"@rice{150%g}"}
        }),
    )
    .await;
    let (left, right) = tokio::join!(
        mcp::call(
            &client,
            &base_url,
            "test-secret",
            "publish_draft",
            json!({
                "id":left["id"],"expected_revision":left["revision"]
            })
        ),
        mcp::call(
            &client,
            &base_url,
            "test-secret",
            "publish_draft",
            json!({
                "id":right["id"],"expected_revision":right["revision"]
            })
        )
    );
    assert_ne!(left["isError"], right["isError"]);
    let conflict = if left["isError"] == true { left } else { right };
    let error: Value =
        serde_json::from_str(conflict["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(error["code"], "conflict");
    let history = mcp::tool(
        &client,
        &base_url,
        "test-secret",
        "list_revisions",
        json!({"id":id}),
    )
    .await;
    assert_eq!(history.as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn stale_revision_wins_over_invalid_cooklang_and_invalid_current_update_rolls_back() {
    let app = support::TestApp::start().await;
    let created = create(&app).await;
    let id = created["recipe"]["id"].as_str().unwrap();
    let client = app.client();
    let url = app.url("");
    let stale_draft = mcp::tool(
        &client,
        &url,
        "test-secret",
        "save_draft",
        json!({
            "recipe_id":id,"document":{"title":"Invalid stale edit","body":"~rest{}"}
        }),
    )
    .await;
    let first_draft = mcp::tool(
        &client,
        &url,
        "test-secret",
        "save_draft",
        json!({
            "recipe_id":id,"document":{"title":"Committed","body":"@rice{100%g}"}
        }),
    )
    .await;
    let first_update = mcp::tool(
        &client,
        &url,
        "test-secret",
        "publish_draft",
        json!({
            "id":first_draft["id"],"expected_revision":first_draft["revision"]
        }),
    )
    .await;
    let current_revision = first_update["recipe"]["revision"]
        .as_str()
        .unwrap()
        .to_owned();

    let stale_invalid = mcp::call(
        &client,
        &url,
        "test-secret",
        "publish_draft",
        json!({
            "id":stale_draft["id"],"expected_revision":stale_draft["revision"]
        }),
    )
    .await;
    assert_eq!(stale_invalid["isError"], true);
    let error: Value =
        serde_json::from_str(stale_invalid["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(error["code"], "conflict");
    assert_eq!(error["current_revision_id"], current_revision);

    let invalid_draft = mcp::tool(
        &client,
        &url,
        "test-secret",
        "save_draft",
        json!({
            "recipe_id":id,"document":{"title":"Invalid current edit","body":"~rest{}"}
        }),
    )
    .await;
    let invalid_current = mcp::call(
        &client,
        &url,
        "test-secret",
        "publish_draft",
        json!({
            "id":invalid_draft["id"],"expected_revision":invalid_draft["revision"]
        }),
    )
    .await;
    assert_eq!(invalid_current["isError"], true);
    let error: Value =
        serde_json::from_str(invalid_current["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(error["code"], "cooklang_invalid");
    let current = mcp::tool(&client, &url, "test-secret", "get_recipe", json!({"id":id})).await;
    assert_eq!(current["revision"], current_revision);
    assert_eq!(current["title"], "Committed");
}

#[tokio::test]
async fn structured_recipe_validation_and_guidelines_are_available() {
    let app = support::TestApp::start().await;
    let client = app.client();
    let url = app.url("");
    let invalid_cooklang = mcp::call(
        &client,
        &url,
        "test-secret",
        "validate_recipe",
        json!({
            "title": "Invalid body",
            "servings": 1,
            "body": "First step\n~rest{}"
        }),
    )
    .await;
    assert_eq!(invalid_cooklang["isError"], true);
    let diagnostic: Value =
        serde_json::from_str(invalid_cooklang["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(diagnostic["code"], "cooklang_invalid");
    assert_eq!(diagnostic["diagnostics"][0]["line"], 2);
    assert!(diagnostic["diagnostics"][0]["column"].as_u64().is_some());
    assert!(!diagnostic["diagnostics"][0]["message"]
        .as_str()
        .unwrap()
        .is_empty());
    let unchanged = mcp::tool(&client, &url, "test-secret", "list_recipes", json!({})).await;
    assert!(unchanged.as_array().unwrap().is_empty());

    for body in [
        "---\ntitle: duplicated\n---\n@rice{100%g}",
        ">> servings: 1\n@rice{100%g}",
    ] {
        let rejected = mcp::call(
            &client,
            &url,
            "test-secret",
            "validate_recipe",
            json!({
                "title": "Cooklang metadata",
                "servings": 1,
                "body": body
            }),
        )
        .await;
        assert_eq!(rejected["isError"], true);
        let error: Value =
            serde_json::from_str(rejected["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(error["code"], "cooklang_metadata_forbidden");
    }

    let malformed_yaml = mcp::call(
        &client,
        &url,
        "test-secret",
        "validate_recipe",
        json!({
            "title": "Malformed Cooklang metadata",
            "servings": 1,
            "body": "---\ntitle: duplicated\n---\n~rest{}"
        }),
    )
    .await;
    assert_eq!(malformed_yaml["isError"], true);
    let yaml_error: Value =
        serde_json::from_str(malformed_yaml["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(yaml_error["code"], "cooklang_invalid");
    assert!(!yaml_error["diagnostics"].as_array().unwrap().is_empty());

    let incomplete = mcp::call(
        &client,
        &url,
        "test-secret",
        "validate_recipe",
        json!({"title":"Missing required fields"}),
    )
    .await;
    assert_eq!(incomplete["isError"], true);

    let created = create(&app).await;
    assert_eq!(created["warnings"].as_array().unwrap().len(), 0);
    let guideline = mcp::call(&client, &url, "test-secret", "get_guidelines", json!({})).await;
    assert_ne!(guideline["isError"], true);
    let text = guideline["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("temperatures"));
    assert!(text.contains("Never invent"));
}

#[tokio::test]
async fn references_round_trip_through_drafts_revisions_and_safe_public_pages() {
    let app = support::TestApp::start().await;
    let target = create(&app).await["recipe"].clone();
    let target_id = target["id"].as_str().unwrap();
    let references = json!([
        {"name":"Family <book>"},
        {"name":"Online & source","url":"https://example.org/source"},
        {"name":"Another recipe","recipe_id":target_id}
    ]);
    let document = json!({"title":"Attributed","servings":2,"body":"Cook @rice{1%cup}.",
        "source_url":"https://example.org/source","references":references});
    let draft = tool(&app, "save_draft", json!({"document":document})).await;
    let read = tool(&app, "get_draft", json!({"id":draft["id"]})).await;
    assert_eq!(read["document"]["references"], references);
    let mut candidate = document.clone();
    candidate["draft_id"] = draft["id"].clone();
    let validation = tool(&app, "validate_recipe", candidate).await;
    assert!(validation["print_fit"].is_object());
    let first = tool(
        &app,
        "publish_draft",
        json!({"id":draft["id"],"expected_revision":draft["revision"]}),
    )
    .await["recipe"]
        .clone();
    assert_eq!(first["references"], references);
    let id = first["id"].as_str().unwrap();
    let html = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("Family &lt;book&gt;"));
    assert!(html.contains("Online &amp; source"));
    assert_eq!(html.matches("https://example.org/source").count(), 1);
    assert!(html.contains(&format!(
        "href=\"/recipes/{}\"",
        target["slug"].as_str().unwrap()
    )));
    let edit = tool(
        &app,
        "save_draft",
        json!({"recipe_id":id,"document":{"references":[{"name":"New credit"}]}}),
    )
    .await;
    let second = tool(
        &app,
        "publish_draft",
        json!({"id":edit["id"],"expected_revision":edit["revision"]}),
    )
    .await["recipe"]
        .clone();
    assert_eq!(second["references"][0]["name"], "New credit");
    let old = tool(
        &app,
        "get_revision",
        json!({"id":id,"revision":first["revision"]}),
    )
    .await;
    assert_eq!(old["references"], references);
    let restored = tool(
        &app,
        "restore_revision",
        json!({"id":id,"base_revision":second["revision"],"revision":first["revision"]}),
    )
    .await;
    assert_eq!(restored["references"], references);
    tool(
        &app,
        "delete_recipe",
        json!({"id":target_id,"base_revision":target["revision"]}),
    )
    .await;
    let html = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("Another recipe"));
    assert!(!html.contains(&format!("href=\"/recipes/{target_id}\"")));
    let invalid = call(&app, "test-secret", "validate_recipe", json!({"title":"Bad","servings":1,"body":"Cook.","references":[{"name":"X","url":"javascript:alert(1)"}]})).await;
    assert_eq!(error(&invalid)["code"], "invalid_request");
}

#[tokio::test]
async fn corrupt_reference_metadata_fails_closed_in_reads_and_edits() {
    let app = support::TestApp::start().await;
    let recipe = create(&app).await["recipe"].clone();
    let id = recipe["id"].as_str().unwrap();
    sqlx::query("UPDATE recipe_revisions SET reference_json='invalid' WHERE id=?")
        .bind(recipe["revision"].as_str().unwrap())
        .execute(app.pool())
        .await
        .unwrap();
    for (name, args) in [
        ("get_recipe", json!({"id":id})),
        ("list_recipes", json!({})),
        ("save_draft", json!({"recipe_id":id,"document":{}})),
    ] {
        let result = call(&app, "test-secret", name, args).await;
        assert_eq!(error(&result)["code"], "internal_error", "{name}");
    }
    assert_eq!(app.get(&format!("/recipes/{id}")).await.status(), 500);
    assert!(recipe_app::book_snapshot::capture(
        app.pool(),
        std::sync::Arc::new(recipe_app::storage::FileImageStorage::new(
            app.content_dir()
        ))
    )
    .await
    .is_err());
}

async fn ok(app: &support::TestApp, name: &str, arguments: Value) {
    let result = call(app, "test-secret", name, arguments).await;
    assert_ne!(result["isError"], true, "{result}");
}

/// Undo the placeholder categories that `mcp::call` adds when publishing.
async fn clear_categories(app: &support::TestApp) {
    let listed = tool(app, "list_ingredients", json!({})).await;
    let items: Vec<_> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|item| json!({"id":item["id"],"categories":[]}))
        .collect();
    ok(app, "update_ingredients", json!({"ingredients":items})).await;
}

async fn ingredient_id(app: &support::TestApp, name: &str) -> String {
    let listed = tool(app, "list_ingredients", json!({})).await;
    listed
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == name)
        .unwrap_or_else(|| panic!("{name} not listed: {listed}"))["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// (name, html) of each ingredient detail panel on the ingredients page.
fn ingredient_panels(page: &str) -> Vec<(String, String)> {
    page.split("<section class=\"ingredient-panel\"")
        .skip(1)
        .map(|panel| {
            let panel = panel.split("</section>").next().unwrap();
            let name = panel
                .split("</h2>")
                .next()
                .unwrap()
                .rsplit('>')
                .next()
                .unwrap();
            (name.to_owned(), panel.to_owned())
        })
        .collect()
}

fn ingredient_panel(page: &str, name: &str) -> Option<String> {
    ingredient_panels(page)
        .into_iter()
        .find(|(panel_name, _)| panel_name == name)
        .map(|(_, panel)| panel)
}

/// Validation warnings other than the missing-category ones.
async fn warnings_for(app: &support::TestApp, body: &str) -> Vec<String> {
    all_warnings_for(app, body)
        .await
        .into_iter()
        .filter(|warning| {
            !warning.contains("has no category") && !warning.contains("is a new ingredient")
        })
        .collect()
}

async fn all_warnings_for(app: &support::TestApp, body: &str) -> Vec<String> {
    let result = tool(
        app,
        "validate_recipe",
        json!({"title":"Curry","servings":2,"body":body}),
    )
    .await;
    result["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn countable_ingredients_default_off_and_can_be_toggled_by_mcp() {
    let app = support::TestApp::start().await;
    publish(
        &app,
        json!({"title":"Soup","servings":2,"body":"@onion{300%g}\n@sugar{10%g}"}),
    )
    .await;
    let onion = ingredient_id(&app, "onion").await;
    let listed = tool(&app, "list_ingredients", json!({})).await;
    assert!(listed
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["countable"] == false));
    assert_eq!(
        tool(&app, "get_ingredient", json!({"id":onion})).await["countable"],
        false
    );

    ok(
        &app,
        "update_ingredients",
        json!({"ingredients":[{"id":onion,"countable":true}]}),
    )
    .await;
    assert_eq!(
        tool(&app, "get_ingredient", json!({"id":onion})).await["countable"],
        true
    );

    // The flag survives renaming.
    ok(
        &app,
        "rename_ingredient",
        json!({"id":onion,"name":"yellow onion"}),
    )
    .await;
    assert_eq!(
        tool(&app, "get_ingredient", json!({"id":onion})).await["countable"],
        true
    );

    let bad = call(
        &app,
        "test-secret",
        "update_ingredients",
        json!({"ingredients":[{"id":onion,"countable":"yes"}]}),
    )
    .await;
    assert_eq!(bad["isError"], true);
    let missing = call(
        &app,
        "test-secret",
        "update_ingredients",
        json!({"ingredients":[{"id":"ing_missing","countable":true}]}),
    )
    .await;
    assert_eq!(error(&missing)["details"]["errors"][0]["code"], "not_found");
}

#[tokio::test]
async fn validation_warns_when_a_countable_ingredient_is_weight_only() {
    let app = support::TestApp::start().await;
    publish(
        &app,
        json!({"title":"Soup","servings":2,"body":"@onion{300%g}\n@sugar{10%g}\n@egg{2}"}),
    )
    .await;
    let onion = ingredient_id(&app, "onion").await;
    let egg = ingredient_id(&app, "egg").await;
    // Not flagged yet: no warning, so the flag is the only trigger.
    assert!(warnings_for(&app, "@onion{300%g}").await.is_empty());
    for id in [&onion, &egg] {
        ok(
            &app,
            "update_ingredients",
            json!({"ingredients":[{"id":id,"countable":true}]}),
        )
        .await;
    }

    let warnings = warnings_for(&app, "@onion{300%g}\n@sugar{10%g}\n@egg{2}").await;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].starts_with("onion is countable"),
        "{warnings:?}"
    );

    // A natural-unit note, a count, or a bare later reference satisfies it.
    assert!(warnings_for(&app, "@onion{300%g}(about 2 onions)")
        .await
        .is_empty());
    assert!(warnings_for(&app, "@onion{2}").await.is_empty());
    assert!(warnings_for(
        &app,
        "Chop @onion{300%g}(about 2 onions).\n\nFry @&onion{}."
    )
    .await
    .is_empty());
    // A note without a count does not help.
    assert_eq!(warnings_for(&app, "@onion{300%g}(diced)").await.len(), 1);
    // Aliases resolve to the flagged ingredient.
    ok(
        &app,
        "add_ingredient_alias",
        json!({"id":onion,"alias":"brown onion"}),
    )
    .await;
    assert_eq!(warnings_for(&app, "@brown onion{300%g}").await.len(), 1);

    // Warnings never block saving or publishing.
    let published = publish(
        &app,
        json!({"title":"Weighty","servings":2,"body":"@onion{300%g}"}),
    )
    .await;
    assert!(published["recipe"]["id"].is_string(), "{published}");
}

#[tokio::test]
async fn natural_amount_note_is_shown_in_the_ingredient_list_like_optional() {
    let app = support::TestApp::start().await;
    let created = publish(
        &app,
        json!({"title":"Onion soup","servings":2,"body":"Fry @onion{300%g}(about 2 onions).\n\nAdd @&onion{}."}),
    )
    .await;
    let id = created["recipe"]["id"].as_str().unwrap();
    let html = app
        .get(&format!("/recipes/{id}"))
        .await
        .text()
        .await
        .unwrap();
    assert!(
        html.contains("<span class=\"gather-note\">about 2 onions</span>"),
        "{html}"
    );
    let scaled = scaled_ingredients(&app, &created["recipe"], 2).await;
    assert_eq!(scaled["ingredients"][0]["note"], "about 2 onions");
}

#[tokio::test]
async fn ingredient_categories_are_set_by_mcp_and_survive_merges() {
    let app = support::TestApp::start().await;
    publish(
        &app,
        json!({"title":"Soup","servings":2,"body":"@onion{300%g}\n@shallot{20%g}\n@thyme{1%g}"}),
    )
    .await;
    clear_categories(&app).await;
    let onion = ingredient_id(&app, "onion").await;
    let shallot = ingredient_id(&app, "shallot").await;
    let thyme = ingredient_id(&app, "thyme").await;
    assert!(tool(&app, "list_ingredients", json!({}))
        .await
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["categories"] == json!([])));

    // Keys are checked, deduplicated and put in display order.
    let set = tool(
        &app,
        "update_ingredients",
        json!({"ingredients":[{"id":onion,"categories":["spices","Vegetables","vegetables"]}]}),
    )
    .await;
    assert_eq!(
        set["ingredients"],
        json!([{"id":onion,"categories":["vegetables","spices"]}])
    );
    assert_eq!(
        tool(&app, "get_ingredient", json!({"id":onion})).await["categories"],
        json!(["vegetables", "spices"])
    );
    // Setting replaces the previous set.
    ok(
        &app,
        "update_ingredients",
        json!({"ingredients":[{"id":onion,"categories":["vegetables"]}]}),
    )
    .await;
    ok(
        &app,
        "update_ingredients",
        json!({"ingredients":[{"id":shallot,"categories":["vegetables","herbs"]}]}),
    )
    .await;
    let listed = tool(&app, "list_ingredients", json!({"q":"onion"})).await;
    assert_eq!(listed[0]["categories"], json!(["vegetables"]));
    // The ingredients page groups them into category cards.
    let page = app.get("/ingredients").await.text().await.unwrap();
    let vegetables = page
        .split("id=\"cat-vegetables\"")
        .nth(1)
        .unwrap()
        .split("</section>")
        .next()
        .unwrap();
    assert!(vegetables.contains(&format!("href=\"#ing-{onion}\"")));
    assert!(vegetables.contains(&format!("href=\"#ing-{shallot}\"")));
    assert!(page.contains("id=\"cat-herbs\""));

    // The survivor of a merge keeps the union of both sets.
    ok(
        &app,
        "merge_ingredients",
        json!({"id":shallot,"survivor":onion}),
    )
    .await;
    assert_eq!(
        tool(&app, "get_ingredient", json!({"id":onion})).await["categories"],
        json!(["vegetables", "herbs"])
    );

    let unknown = call(
        &app,
        "test-secret",
        "update_ingredients",
        json!({"ingredients":[{"id":thyme,"categories":["veg"]}]}),
    )
    .await;
    assert_eq!(error(&unknown)["code"], "invalid_request");
    let bad = call(
        &app,
        "test-secret",
        "update_ingredients",
        json!({"ingredients":[{"id":thyme,"categories":"herbs"}]}),
    )
    .await;
    assert_eq!(bad["isError"], true);
    let missing = call(
        &app,
        "test-secret",
        "update_ingredients",
        json!({"ingredients":[{"id":"ing_missing","categories":["herbs"]}]}),
    )
    .await;
    assert_eq!(error(&missing)["details"]["errors"][0]["code"], "not_found");
    // An empty list clears the categories.
    ok(
        &app,
        "update_ingredients",
        json!({"ingredients":[{"id":onion,"categories":[]}]}),
    )
    .await;
    assert_eq!(
        tool(&app, "get_ingredient", json!({"id":onion})).await["categories"],
        json!([])
    );
}

#[tokio::test]
async fn ingredient_batches_save_everything_or_nothing() {
    let app = support::TestApp::start().await;
    publish(
        &app,
        json!({"title":"Soup","servings":2,"body":"@onion{300%g}\n@thyme{1%g}\n@salt{1%g}"}),
    )
    .await;
    clear_categories(&app).await;
    let onion = ingredient_id(&app, "onion").await;
    let thyme = ingredient_id(&app, "thyme").await;
    let salt = ingredient_id(&app, "salt").await;

    // Every bad item is reported, whether it fails parsing or lookup.
    let failed = call(
        &app,
        "test-secret",
        "update_ingredients",
        json!({"ingredients":[
            {"id":onion,"categories":["vegetables"],"countable":true},
            {"id":"ing_missing","countable":true},
            {"id":thyme,"categories":["veg"]},
            {"id":onion,"countable":false},
            {"id":salt},
            {"id":salt,"category":"spices"},
            {"countable":true},
        ]}),
    )
    .await;
    let failed = error(&failed);
    assert_eq!(failed["code"], "invalid_request");
    let errors = failed["details"]["errors"].as_array().unwrap();
    let summary: Vec<_> = errors
        .iter()
        .map(|error| json!([error["index"], error["ingredient"], error["code"]]))
        .collect();
    assert_eq!(
        json!(summary),
        json!([
            [1, "ing_missing", "not_found"],
            [2, thyme, "invalid_request"],
            [3, onion, "invalid_request"],
            [4, salt, "invalid_request"],
            [5, salt, "invalid_request"],
            [6, null, "invalid_request"],
        ])
    );
    let unchanged = tool(&app, "get_ingredient", json!({"id":onion})).await;
    assert_eq!(unchanged["countable"], false);
    assert_eq!(unchanged["categories"], json!([]));

    // An unknown ID alone also rolls back the valid items before it.
    let missing = call(
        &app,
        "test-secret",
        "update_ingredients",
        json!({"ingredients":[{"id":onion,"countable":true},{"id":"ing_missing","countable":true}]}),
    )
    .await;
    assert_eq!(missing["isError"], true);
    assert_eq!(
        tool(&app, "get_ingredient", json!({"id":onion})).await["countable"],
        false
    );

    let saved = tool(
        &app,
        "update_ingredients",
        json!({"ingredients":[
            {"id":onion,"categories":["vegetables"],"countable":true},
            {"id":thyme,"categories":["herbs"]},
        ]}),
    )
    .await;
    assert_eq!(
        saved["ingredients"],
        json!([
            {"id":onion,"categories":["vegetables"],"countable":true},
            {"id":thyme,"categories":["herbs"]},
        ])
    );
    // Omitted fields keep their value.
    ok(
        &app,
        "update_ingredients",
        json!({"ingredients":[{"id":onion,"countable":false}]}),
    )
    .await;
    let onion = tool(&app, "get_ingredient", json!({"id":onion})).await;
    assert_eq!(onion["countable"], false);
    assert_eq!(onion["categories"], json!(["vegetables"]));

    let empty = call(
        &app,
        "test-secret",
        "update_ingredients",
        json!({"ingredients":[]}),
    )
    .await;
    assert_eq!(error(&empty)["code"], "invalid_request");
}

#[tokio::test]
async fn validation_warns_about_ingredients_without_a_category() {
    let app = support::TestApp::start().await;
    publish(
        &app,
        json!({"title":"Soup","servings":2,"body":"@onion{2}\n@thyme{1%g}"}),
    )
    .await;
    clear_categories(&app).await;
    let onion = ingredient_id(&app, "onion").await;
    let thyme = ingredient_id(&app, "thyme").await;
    ok(
        &app,
        "update_ingredients",
        json!({"ingredients":[{"id":onion,"categories":["vegetables"]}]}),
    )
    .await;
    let warnings = all_warnings_for(&app, "@onion{2}\n@thyme{1%g}\n@saffron{1%pinch}").await;
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(
        warnings[0].starts_with("thyme has no category"),
        "{warnings:?}"
    );
    assert!(
        warnings[1].starts_with("saffron is a new ingredient"),
        "{warnings:?}"
    );
    ok(
        &app,
        "update_ingredients",
        json!({"ingredients":[{"id":thyme,"categories":["herbs"]}]}),
    )
    .await;
    assert_eq!(
        all_warnings_for(&app, "@onion{2}\n@thyme{1%g}").await.len(),
        0
    );
}

#[tokio::test]
async fn index_search_matches_ingredients_tags_and_method_ranked_by_field() {
    let app = support::TestApp::start().await;
    for document in [
        json!({"title":"AeroPress coffee","servings":1,"tags":["drink"],
            "body":"Brew @ground coffee{15%g} with @water{200%ml}."}),
        json!({"title":"Tiramisu","servings":6,"tags":["dessert"],
            "body":"Soak the biscuits in @ground coffee{10%g}, then layer with @mascarpone{250%g}."}),
        json!({"title":"Lemon cake","servings":8,"tags":["dessert"],
            "body":"Mix @flour{200%g} and @sugar{150%g}. Serve with coffee."}),
        json!({"title":"Lentil soup","servings":4,"tags":["main dish"],
            "body":"Simmer @green lentils{200%g} in @water{1%l}."}),
    ] {
        publish(&app, document).await;
    }
    let page = |query: &'static str| {
        let app = &app;
        async move {
            app.get(&format!("/recipes?{query}"))
                .await
                .text()
                .await
                .unwrap()
        }
    };
    let titles = |page: &str| -> Vec<String> {
        page.split("<h2 class=\"card-title\">")
            .skip(1)
            .map(|part| part.split('<').next().unwrap().to_owned())
            .collect()
    };

    // Title matches first, then ingredients, then the method.
    let coffee = page("q=coffee&sort=added").await;
    assert_eq!(
        titles(&coffee),
        ["AeroPress coffee", "Tiramisu", "Lemon cake"]
    );
    assert!(coffee.contains("Best match first"));
    assert!(!coffee.contains("class=\"sort-form\""));
    assert!(
        coffee.contains("name=\"sort\" value=\"added\""),
        "the header keeps the chosen sort"
    );
    assert!(coffee.contains("/assets/recipe-search.js?v="));
    // Filter counts follow the query: two of the three coffee matches are desserts.
    assert!(coffee.contains(
        "Dessert</span> <span class=\"filter-count-inline\" aria-label=\"2 recipes\">2</span>"
    ));

    // Every word must match, in any field; tags and prefixes count.
    assert_eq!(titles(&page("q=coffee%20mascarp").await), ["Tiramisu"]);
    assert_eq!(titles(&page("q=dessert").await), ["Lemon cake", "Tiramisu"]);
    assert_eq!(titles(&page("q=LENTIL").await), ["Lentil soup"]);
    // One typo is tolerated in longer words, not in short ones.
    assert_eq!(titles(&page("q=tiramsu").await), ["Tiramisu"]);
    assert!(titles(&page("q=sope").await).is_empty());
    let none = page("q=zzzz").await;
    assert!(none.contains("No recipes match these filters."));

    // Aliases of a linked ingredient match too.
    let listed = tool(&app, "list_ingredients", json!({"q":"ground coffee"})).await;
    let id = listed[0]["id"].as_str().unwrap().to_owned();
    let added = call(
        &app,
        "test-secret",
        "add_ingredient_alias",
        json!({"id":id,"alias":"espresso"}),
    )
    .await;
    assert_ne!(added["isError"], true, "{added}");
    assert_eq!(
        titles(&page("q=espresso").await),
        ["AeroPress coffee", "Tiramisu"]
    );

    // Without a query the chosen sort applies as before.
    let all = page("").await;
    assert!(all.contains("class=\"sort-form\""));
    assert_eq!(titles(&all).len(), 4);
}

#[tokio::test]
async fn publishing_requires_a_dish_type() {
    let app = support::TestApp::start().await;
    let client = app.client();
    let url = app.url("");
    let exact = |name: &'static str, arguments: Value| {
        mcp::call_exact(&client, &url, "test-secret", name, arguments)
    };
    let text = |result: &Value| result["content"][0]["text"].as_str().unwrap().to_owned();
    let saved = exact(
        "save_draft",
        json!({"document":{"title":"Rice","servings":2,"tags":["rice"],"body":"Cook @rice{100%g}."}}),
    )
    .await;
    let draft: Value = serde_json::from_str(&text(&saved)).unwrap();
    assert!(draft["validation"]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("needs a dish type"));
    let refused = exact(
        "publish_draft",
        json!({"id":draft["id"],"expected_revision":1,"ingredients":[{"name":"rice","categories":["grains"]}]}),
    )
    .await;
    assert_eq!(refused["isError"], true);
    assert!(text(&refused).contains("needs a dish type"));
}

#[tokio::test]
async fn cuisines_are_filterable_reused_and_kept_apart_from_tags() {
    let app = support::TestApp::start().await;
    let recipe = |title: &str, tags: Value, cuisine: Value| json!({"title":title,"servings":2,"tags":tags,"cuisine":cuisine,"body":"Cook @rice{100%g}."});
    let stew = publish(
        &app,
        recipe(
            "Stew",
            json!(["Main dish"]),
            json!({"name":" Dutch ","country":"NL"}),
        ),
    )
    .await;
    assert_eq!(
        stew["recipe"]["cuisine"],
        json!({"name":"Dutch","country":"nl"})
    );
    // A known cuisine needs only its name and keeps the existing spelling.
    let cake = publish(
        &app,
        recipe("Cake", json!(["Dessert", "Quick"]), json!({"name":"dutch"})),
    )
    .await;
    assert_eq!(cake["recipe"]["cuisine"], stew["recipe"]["cuisine"]);
    publish(
        &app,
        recipe(
            "Ragu",
            json!(["Main dish"]),
            json!({"name":"Italian","country":"it"}),
        ),
    )
    .await;
    publish(
        &app,
        recipe("Plain rice", json!(["Side dish"]), json!(null)),
    )
    .await;

    // Problems are reported when saving and refused when publishing.
    for (index, (tags, cuisine, message)) in [
        (
            json!(["Main dish"]),
            json!({"name":"Thai"}),
            "Existing cuisines: Dutch, Italian",
        ),
        (
            json!(["Main dish"]),
            json!({"name":"Thai","country":"xx"}),
            "No flag",
        ),
        (
            json!(["Main dish"]),
            json!({"name":"Dutch","country":"be"}),
            "already uses country nl",
        ),
        (json!(["Main dish"]), json!({"name":" "}), "needs a name"),
        (
            json!(["Main dish", "italian"]),
            json!(null),
            "is a cuisine, not a tag",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let document = recipe(&format!("Bad {index}"), tags, cuisine);
        let draft = tool(&app, "save_draft", json!({"document":document})).await;
        let error = draft["validation"]["error"]["message"]
            .as_str()
            .unwrap_or_else(|| panic!("{draft}"));
        assert!(error.contains(message), "{error}");
        let refused = call(
            &app,
            "test-secret",
            "publish_draft",
            json!({"id":draft["id"],"expected_revision":1}),
        )
        .await;
        assert_eq!(refused["isError"], true, "{message}");
    }
    let similar = tool(
        &app,
        "save_draft",
        json!({"document":recipe("Pizza", json!(["Main dish"]), json!({"name":"Sicilian","country":"it"}))}),
    )
    .await;
    assert!(similar["validation"]["warnings"]
        .to_string()
        .contains("same flag as the existing cuisine Italian"));

    let page = |path: &'static str| {
        let app = &app;
        async move { app.get(path).await.text().await.unwrap() }
    };
    let index = page("/recipes").await;
    let flag = |country: &str, alt: &str, name: &str| {
        format!("<img class=\"flag\" src=\"/assets/flags/{country}.svg\" alt=\"{alt}\" title=\"{name}\"")
    };
    // Cards show the dish type colour, the Quick marker and the flag.
    assert!(index.contains("class=\"recipe-card dish-main\""));
    assert!(index.contains("<span class=\"sr-only\">Dessert</span>"));
    assert!(index.contains(&flag("nl", "Dutch", "Dutch")));
    assert_eq!(index.matches("class=\"card-quick\"").count(), 1);
    // The most common cuisine comes first in the panel.
    let dutch = index.find("href=\"/recipes?cuisine=dutch\"").unwrap();
    assert!(dutch < index.find("href=\"/recipes?cuisine=italian\"").unwrap());

    let filtered = page("/recipes?cuisine=dutch&tag=dessert").await;
    assert!(filtered.contains("<h2 class=\"card-title\">Cake</h2>"));
    assert!(!filtered.contains("<h2 class=\"card-title\">Stew</h2>"));
    assert!(filtered.contains("Dessert <span class=\"heading-tags\">· Dutch</span>"));
    // Choosing the active cuisine again clears it; the other filters stay.
    assert!(filtered.contains(
        "<a class=\"browse-filter is-active\" data-sort-link href=\"/recipes?tag=dessert\" aria-current=\"page\"><span class=\"filter-label\"><img class=\"flag\""
    ));
    assert!(filtered.contains("aria-label=\"Remove cuisine Dutch\""));
    assert!(filtered.contains("name=\"cuisine\" value=\"dutch\""));
    assert!(page("/recipes?q=italian").await.contains(">Ragu</h2>"));

    let detail = page("/recipes/stew").await;
    assert!(detail.contains("class=\"tag tag-cuisine\" href=\"/recipes?cuisine=dutch\""));
    assert!(detail.contains("\"recipeCuisine\":\"Dutch\""));
    assert!(!page("/recipes/plain-rice").await.contains("tag-cuisine"));

    let found = tool(&app, "search_recipes", json!({"query":{"cuisine":"DUTCH"}})).await;
    assert_eq!(found.as_array().unwrap().len(), 2);
    assert_eq!(found[0]["cuisine"]["country"], "nl");

    let flag = app.get("/assets/flags/nl.svg").await;
    assert_eq!(flag.headers()["content-type"], "image/svg+xml");
    assert_eq!(app.get("/assets/flags/xx.svg").await.status(), 404);

    // The only recipe of a cuisine can change its country, and clear it.
    let ragu = tool(&app, "search_recipes", json!({"query":{"q":"Ragu"}})).await;
    for cuisine in [json!({"name":"Italian","country":"sm"}), json!(null)] {
        let draft = tool(
            &app,
            "save_draft",
            json!({"recipe_id":ragu[0]["id"],"document":{"cuisine":cuisine}}),
        )
        .await;
        let saved = tool(
            &app,
            "publish_draft",
            json!({"id":draft["id"],"expected_revision":1}),
        )
        .await;
        assert_eq!(saved["recipe"]["cuisine"], cuisine);
    }
}

#[tokio::test]
async fn cards_identify_recipes_for_printing_and_print_links_share_the_pdf() {
    let app = support::TestApp::start().await;
    let created = publish(
        &app,
        json!({"title":"Leek soup","servings":2,"body":"Simmer @leek{200%g}."}),
    )
    .await;
    let id = created["recipe"]["id"].as_str().unwrap();
    // The card links to the slug; printing a selection sends the recipe ID.
    let index = app.get("/recipes").await.text().await.unwrap();
    let selected = index
        .split("data-recipe-id=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    assert_eq!(selected, id);
    assert!(index.contains("href=\"/recipes/leek-soup\""));
    let printed = app
        .client()
        .post(app.url("/recipes.pdf"))
        .form(&[("selected", selected)])
        .send()
        .await
        .unwrap();
    assert_eq!(printed.status(), 200);

    let page = app.get("/recipes/leek-soup?servings=4").await;
    let page = page.text().await.unwrap();
    assert!(page.contains("data-print target=\"_blank\" rel=\"noopener\" href=\"/recipes/leek-soup.pdf?servings=4\">Print</a>"));
    assert!(page.contains("/assets/pdf-share.js?v="));
    assert!(
        index.find("/assets/pdf-share.js").unwrap()
            < index.find("/assets/recipe-selection.js").unwrap()
    );
    assert_eq!(app.get("/assets/pdf-share.js").await.status(), 200);
    // The cached PDF is only for the original serving count.
    let original = app.get("/recipes/leek-soup.pdf").await.bytes().await;
    let scaled = app.get("/recipes/leek-soup.pdf?servings=4").await;
    let scaled = scaled.bytes().await.unwrap();
    let again = app.get("/recipes/leek-soup.pdf?servings=2").await;
    let original = original.unwrap();
    assert_ne!(original, scaled);
    assert_eq!(original, again.bytes().await.unwrap());
}

#[tokio::test]
async fn kitchen_guides_have_pages_pdfs_and_sources() {
    let app = support::TestApp::start().await;
    let index = app.get("/guides").await.text().await.unwrap();
    let sitemap = app.get("/sitemap.xml").await.text().await.unwrap();
    for slug in [
        "doneness-temperatures",
        "key-temperatures",
        "fridge-or-pantry",
        "fridge-life",
    ] {
        assert!(index.contains(&format!("href=\"/guides/{slug}\"")));
        assert!(sitemap.contains(&format!("/guides/{slug}</loc>")));
        let page = app.get(&format!("/guides/{slug}")).await;
        assert_eq!(page.status(), 200, "{slug}");
        let page = page.text().await.unwrap();
        assert!(page.contains(&format!("href=\"/guides/{slug}.pdf\"")));
        assert!(page.contains("<h2>Sources</h2><ul><li><a"));
        assert!(page.contains("data-print") && page.contains("/assets/pdf-share.js?v="));
        let pdf = app.get(&format!("/guides/{slug}.pdf")).await;
        assert_eq!(pdf.headers()["content-type"], "application/pdf");
        let disposition = pdf.headers()["content-disposition"].to_str().unwrap();
        assert!(disposition.ends_with(&format!("filename*=UTF-8''{slug}.pdf")));
        assert!(pdf.bytes().await.unwrap().starts_with(b"%PDF"));
    }
    assert!(app
        .get("/recipes")
        .await
        .text()
        .await
        .unwrap()
        .contains("<a href=\"/guides\">Guides</a>"));
    assert_eq!(app.get("/guides/nope").await.status(), 404);
    assert_eq!(app.get("/guides/nope.pdf").await.status(), 404);
}
