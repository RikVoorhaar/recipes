#[path = "support/mcp.rs"]
mod mcp;
#[allow(dead_code)]
mod support;

use serde_json::{json, Value};
use std::io::Cursor;

async fn tool(app: &support::TestApp, name: &str, arguments: Value) -> Value {
    mcp::tool(&app.client(), &app.url(""), "test-secret", name, arguments).await
}

async fn call(app: &support::TestApp, name: &str, arguments: Value) -> Value {
    mcp::call(&app.client(), &app.url(""), "test-secret", name, arguments).await
}

async fn save(app: &support::TestApp, document: Value) -> Value {
    tool(app, "save_draft", json!({"document": document})).await
}

fn publish_args(draft: &Value) -> Value {
    json!({"id": draft["id"], "expected_revision": draft["revision"]})
}

async fn publish(app: &support::TestApp, document: Value) -> Value {
    let draft = save(app, document).await;
    tool(app, "publish_draft", publish_args(&draft)).await["recipe"].clone()
}

fn doc(title: &str) -> Value {
    json!({"title": title, "servings": 4, "tags": ["dessert", "quick"],
        "description": "A silky custard.", "body": "Whisk @egg yolk{4} with @sugar{50%g}.\n\nBake for 40 minutes."})
}

fn error_message(result: &Value) -> String {
    assert_eq!(result["isError"], true, "{result}");
    result["content"][0]["text"].as_str().unwrap().to_owned()
}

fn no_redirects() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

fn json_ld(html: &str) -> Value {
    let start = html
        .split("<script type=\"application/ld+json\">")
        .nth(1)
        .expect("JSON-LD script");
    serde_json::from_str(start.split("</script>").next().unwrap()).unwrap()
}

#[tokio::test]
async fn slug_comes_from_the_title_and_stays_fixed() {
    let app = support::TestApp::start().await;
    let recipe = publish(&app, doc("Crème brûlée")).await;
    assert_eq!(recipe["slug"], "creme-brulee");
    let edit = tool(
        &app,
        "save_draft",
        json!({"recipe_id": recipe["id"], "document": {"title": "Vanilla custard"}}),
    )
    .await;
    assert_eq!(edit["document"]["slug"], "creme-brulee");
    // Validating the edit by draft alone keeps the recipe's slug and does not
    // conflict with the recipe itself, with or without a title change.
    for title in ["Vanilla custard", "Crème brûlée"] {
        let validation = tool(
            &app,
            "validate_recipe",
            json!({"title": title, "servings": 2, "body": "@egg", "draft_id": edit["id"]}),
        )
        .await;
        assert_eq!(validation["slug"], "creme-brulee", "{validation}");
    }
    let edited = tool(&app, "publish_draft", publish_args(&edit)).await["recipe"].clone();
    assert_eq!(edited["title"], "Vanilla custard");
    assert_eq!(edited["slug"], "creme-brulee");
    assert_eq!(app.get("/recipes/creme-brulee").await.status(), 200);
    assert_eq!(app.get("/recipes/vanilla-custard").await.status(), 404);
}

#[tokio::test]
async fn explicit_slugs_are_validated_and_can_be_changed() {
    let app = support::TestApp::start().await;
    for bad in ["Has Caps", "a--b", "-lead", "new", "rcp-abc", "é"] {
        let mut document = doc("Pie");
        document["slug"] = json!(bad);
        let draft = save(&app, document).await;
        let result = call(&app, "publish_draft", publish_args(&draft)).await;
        error_message(&result);
    }
    let mut document = doc("Pie");
    document["slug"] = json!("apple-pie");
    let recipe = publish(&app, document).await;
    assert_eq!(recipe["slug"], "apple-pie");
    // An explicit change on an existing recipe takes effect.
    let edit = tool(
        &app,
        "save_draft",
        json!({"recipe_id": recipe["id"], "document": {"slug": "appeltaart"}}),
    )
    .await;
    let changed = tool(&app, "publish_draft", publish_args(&edit)).await["recipe"].clone();
    assert_eq!(changed["slug"], "appeltaart");
    assert_eq!(app.get("/recipes/appeltaart").await.status(), 200);
    assert_eq!(app.get("/recipes/apple-pie").await.status(), 404);
}

#[tokio::test]
async fn titles_without_letters_need_an_explicit_slug() {
    let app = support::TestApp::start().await;
    let draft = save(&app, doc("🍰🍰")).await;
    let message = error_message(&call(&app, "publish_draft", publish_args(&draft)).await);
    assert!(message.contains("explicit slug"), "{message}");
    let validation = call(
        &app,
        "validate_recipe",
        json!({"title": "🍰", "servings": 2, "body": "@egg"}),
    )
    .await;
    error_message(&validation);
    tool(
        &app,
        "save_draft",
        json!({"id": draft["id"], "expected_revision": 1, "document": {"slug": "taart"}}),
    )
    .await;
    let draft = tool(&app, "get_draft", json!({"id": draft["id"]})).await;
    let recipe = tool(&app, "publish_draft", publish_args(&draft)).await["recipe"].clone();
    assert_eq!(recipe["slug"], "taart");
}

#[tokio::test]
async fn slugs_must_be_unique_across_recipes_and_drafts() {
    let app = support::TestApp::start().await;
    let first = publish(&app, doc("Soup")).await;
    // Validating a recipe against itself is fine.
    let own = call(
        &app,
        "validate_recipe",
        json!({"title": "Soup", "servings": 2, "body": "@egg", "recipe_id": first["id"]}),
    )
    .await;
    assert_ne!(own["isError"], true, "{own}");
    // Same title: validation and publishing both fail; no suffix is invented.
    let message = error_message(
        &call(
            &app,
            "validate_recipe",
            json!({"title": "Soup", "servings": 2, "body": "@egg"}),
        )
        .await,
    );
    assert!(message.contains("already used"), "{message}");
    let draft = save(&app, doc("Soup")).await;
    let message = error_message(&call(&app, "publish_draft", publish_args(&draft)).await);
    assert!(message.contains("soup"), "{message}");
    // Another draft with the same slug blocks publishing, too.
    let a = save(&app, doc("Stew")).await;
    let _b = save(&app, doc("Stew")).await;
    let message = error_message(&call(&app, "publish_draft", publish_args(&a)).await);
    assert!(message.contains("draft"), "{message}");
    // Soft-deleted recipes release their slug...
    tool(
        &app,
        "delete_recipe",
        json!({"id": first["id"], "base_revision": first["revision"]}),
    )
    .await;
    let reused = tool(&app, "publish_draft", publish_args(&draft)).await["recipe"].clone();
    assert_eq!(reused["slug"], "soup");
    // ...and restoring the original now fails clearly.
    let deleted = tool(&app, "get_recipe", json!({"id": first["id"]})).await;
    let restore = call(
        &app,
        "restore_recipe",
        json!({"id": first["id"], "base_revision": deleted["revision"]}),
    )
    .await;
    let message = error_message(&restore);
    assert!(message.contains("Cannot restore"), "{message}");
    assert!(message.contains("soup"), "{message}");
}

#[tokio::test]
async fn id_urls_redirect_permanently_to_the_slug() {
    let app = support::TestApp::start().await;
    let recipe = publish(&app, doc("Apple pie")).await;
    let id = recipe["id"].as_str().unwrap();
    let client = no_redirects();
    let page = client
        .get(app.url(&format!("/recipes/{id}")))
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), 301);
    assert_eq!(page.headers()["location"], "/recipes/apple-pie");
    let pdf = client
        .get(app.url(&format!("/recipes/{id}.pdf?servings=4")))
        .send()
        .await
        .unwrap();
    assert_eq!(pdf.status(), 301);
    assert_eq!(
        pdf.headers()["location"],
        "/recipes/apple-pie.pdf?servings=4"
    );
    let slug_page = client
        .get(app.url("/recipes/apple-pie"))
        .send()
        .await
        .unwrap();
    assert_eq!(slug_page.status(), 200);
    assert_eq!(app.get("/recipes/rcp_unknown").await.status(), 404);
    assert_eq!(app.get("/recipes/unknown-slug").await.status(), 404);
}

#[tokio::test]
async fn recipe_page_has_metadata_json_ld_and_alt_text() {
    let app = support::TestApp::start().await;
    let mut document = doc("Crème brûlée");
    document["source_url"] = json!("https://example.org/original");
    let recipe = publish(&app, document).await;
    let mut jpeg = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(8, 8, image::Rgb([200, 120, 40]))
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    app.install_image_fixture("img_seo_fixture", jpeg.get_ref());
    tool(
        &app,
        "attach_image",
        json!({"id": recipe["id"], "base_revision": recipe["revision"], "image_ref": "img_seo_fixture"}),
    )
    .await;
    let html = app.get("/recipes/creme-brulee").await.text().await.unwrap();
    let base = "https://recipes.rikvoorhaar.com";
    assert!(html.contains("<meta name=\"description\" content=\"A silky custard.\">"));
    assert!(html.contains(&format!(
        "<link rel=\"canonical\" href=\"{base}/recipes/creme-brulee\">"
    )));
    assert!(html.contains("property=\"og:title\" content=\"Crème brûlée\""));
    assert!(html.contains(&format!(
        "property=\"og:url\" content=\"{base}/recipes/creme-brulee\""
    )));
    assert!(html.contains(&format!(
        "property=\"og:image\" content=\"{base}/images/img_seo_fixture\""
    )));
    assert!(html.contains("property=\"og:description\" content=\"A silky custard.\""));
    assert!(html
        .contains("class=\"recipe-cover\" src=\"/images/img_seo_fixture\" alt=\"Crème brûlée\""));

    let ld = json_ld(&html);
    assert_eq!(ld["@type"], "Recipe");
    assert_eq!(ld["name"], "Crème brûlée");
    assert_eq!(ld["description"], "A silky custard.");
    assert_eq!(ld["image"][0], format!("{base}/images/img_seo_fixture"));
    assert_eq!(ld["recipeYield"], "4 servings");
    assert_eq!(ld["recipeCategory"], "dessert");
    assert_eq!(ld["keywords"], "dessert, quick");
    assert!(ld["datePublished"].as_str().unwrap().len() == 10);
    assert!(ld["recipeIngredient"].as_array().unwrap().len() >= 2);
    assert!(ld["recipeInstructions"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Whisk"));
    for forbidden in [
        "totalTime",
        "prepTime",
        "cookTime",
        "author",
        "license",
        "copyrightHolder",
        "copyrightYear",
        "creator",
        "publisher",
    ] {
        assert!(
            ld.get(forbidden).is_none(),
            "{forbidden} must not be published"
        );
    }
}

#[tokio::test]
async fn json_ld_omits_fields_without_data_and_escapes_script_text() {
    let app = support::TestApp::start().await;
    publish(
        &app,
        json!({"title": "Plain </script><b>", "servings": 2, "body": "Cook @rice{100%g}."}),
    )
    .await;
    let html = app
        .get("/recipes/plain-script-b")
        .await
        .text()
        .await
        .unwrap();
    let ld = json_ld(&html);
    for missing in ["image", "description", "keywords", "recipeCategory"] {
        assert!(ld.get(missing).is_none(), "{missing}");
    }
    assert_eq!(ld["name"], "Plain </script><b>");
    assert!(!html.contains("</script><b>"));
    assert!(!html.contains("og:image"));
    assert!(html.contains("Plain &lt;/script&gt;&lt;b&gt; recipe from Rik’s Cookbook."));
}

#[tokio::test]
async fn browse_variants_are_canonical_and_pages_link_home() {
    let app = support::TestApp::start().await;
    let recipe = publish(&app, doc("Custard")).await;
    let mut jpeg = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(8, 8, image::Rgb([20, 120, 40]))
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    app.install_image_fixture("img_card_fixture", jpeg.get_ref());
    tool(
        &app,
        "attach_image",
        json!({"id": recipe["id"], "base_revision": recipe["revision"], "image_ref": "img_card_fixture"}),
    )
    .await;
    let canonical = "<link rel=\"canonical\" href=\"https://recipes.rikvoorhaar.com/recipes\">";
    for path in [
        "/recipes",
        "/",
        "/recipes?tag=dessert",
        "/recipes?sort=added&q=cus",
        "/recipes?quick=true",
        "/tags/dessert",
    ] {
        let html = app.get(path).await.text().await.unwrap();
        assert!(html.contains(canonical), "{path}");
        assert!(html.contains("<meta name=\"description\""), "{path}");
        assert!(
            html.contains(
                "property=\"og:url\" content=\"https://recipes.rikvoorhaar.com/recipes\""
            ),
            "{path}"
        );
        // Header and footer links back to the main site, without nofollow.
        let link = "<a href=\"https://rikvoorhaar.com\">rikvoorhaar.com <span aria-hidden=\"true\">↗</span></a>";
        assert_eq!(html.matches(link).count(), 2, "{path}");
        assert!(html.contains("<footer class=\"site-footer\">"));
    }
    let html = app.get("/recipes").await.text().await.unwrap();
    assert!(html.contains("<img src=\"/images/img_card_fixture\" alt=\"Custard\">"));
    assert!(html.contains("href=\"/recipes/custard\""));
    let ingredients = app.get("/ingredients").await.text().await.unwrap();
    assert!(ingredients
        .contains("rel=\"canonical\" href=\"https://recipes.rikvoorhaar.com/ingredients\""));
    assert!(ingredients.contains("href=\"/recipes/custard\""));
    // Servings variants of a recipe canonicalize to the plain URL.
    let scaled = app
        .get("/recipes/custard?servings=8")
        .await
        .text()
        .await
        .unwrap();
    assert!(scaled
        .contains("rel=\"canonical\" href=\"https://recipes.rikvoorhaar.com/recipes/custard\""));
}

#[tokio::test]
async fn sitemap_and_robots_list_published_recipes() {
    let app = support::TestApp::start().await;
    let kept = publish(&app, doc("Custard")).await;
    let removed = publish(&app, doc("Gone")).await;
    tool(
        &app,
        "delete_recipe",
        json!({"id": removed["id"], "base_revision": removed["revision"]}),
    )
    .await;
    let response = app.get("/sitemap.xml").await;
    assert_eq!(response.status(), 200);
    assert!(response.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("application/xml"));
    let xml = response.text().await.unwrap();
    assert!(xml.contains("<loc>https://recipes.rikvoorhaar.com/recipes</loc>"));
    assert!(xml.contains("<loc>https://recipes.rikvoorhaar.com/ingredients</loc>"));
    let created = kept["revision_created_at"].as_str().unwrap();
    assert!(xml.contains(&format!(
        "<loc>https://recipes.rikvoorhaar.com/recipes/custard</loc><lastmod>{created}</lastmod>"
    )));
    assert!(!xml.contains("gone"));
    let robots = app.get("/robots.txt").await.text().await.unwrap();
    assert!(robots.contains("Sitemap: https://recipes.rikvoorhaar.com/sitemap.xml"));
}
