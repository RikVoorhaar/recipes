//! Search-engine metadata for the public pages: canonical URLs, Open Graph
//! tags, Recipe JSON-LD, `sitemap.xml` and `robots.txt`.
use axum::{
    extract::State,
    http::header::CONTENT_TYPE,
    response::{IntoResponse, Response},
};
use serde_json::{json, Value};

use crate::{escape_html, internal_error, ApiError, InstructionPart, RecipeService, ScaledRecipe};

/// Public base URL used when `public_base_url` is not configured.
pub(crate) const DEFAULT_BASE_URL: &str = "https://recipes.rikvoorhaar.com";

/// Link back to the owner's main site, shown in the header and footer.
pub(crate) const HOME_LINK: &str =
    "<a href=\"https://rikvoorhaar.com\">rikvoorhaar.com <span aria-hidden=\"true\">↗</span></a>";

/// Per-page values for the document head.
pub(crate) struct PageMeta {
    pub title: String,
    pub description: String,
    /// Canonical path, e.g. `/recipes` (filter and sort variants share it).
    pub path: String,
    /// Image ref to use as `og:image`.
    pub image: Option<String>,
    pub og_type: &'static str,
    pub json_ld: Option<Value>,
}

impl PageMeta {
    pub(crate) fn new(title: &str, description: &str, path: &str) -> Self {
        Self {
            title: title.to_owned(),
            description: description.to_owned(),
            path: path.to_owned(),
            image: None,
            og_type: "website",
            json_ld: None,
        }
    }
}

impl RecipeService {
    /// Absolute URL for a site path such as `/recipes/appeltaart`.
    pub(crate) fn absolute_url(&self, path: &str) -> String {
        let base = self
            .public_base_url
            .as_ref()
            .map_or(DEFAULT_BASE_URL, |url| url.as_str())
            .trim_end_matches('/');
        format!("{base}{path}")
    }
}

pub(crate) fn head_tags(state: &RecipeService, meta: &PageMeta) -> String {
    let url = escape_html(&state.absolute_url(&meta.path));
    let description = escape_html(&meta.description);
    let mut tags = format!(
        "<meta name=\"description\" content=\"{description}\"><link rel=\"canonical\" href=\"{url}\"><meta property=\"og:site_name\" content=\"Rik’s Cookbook\"><meta property=\"og:type\" content=\"{}\"><meta property=\"og:title\" content=\"{}\"><meta property=\"og:description\" content=\"{description}\"><meta property=\"og:url\" content=\"{url}\">",
        meta.og_type,
        escape_html(&meta.title),
    );
    if let Some(image) = &meta.image {
        tags.push_str(&format!(
            "<meta property=\"og:image\" content=\"{}\">",
            escape_html(&state.absolute_url(&format!("/images/{image}")))
        ));
    }
    if let Some(json_ld) = &meta.json_ld {
        // `<` is escaped so recipe text can never close the script element.
        let json = json_ld.to_string().replace('<', "\\u003c");
        tags.push_str(&format!(
            "<script type=\"application/ld+json\">{json}</script>"
        ));
    }
    tags
}

/// schema.org Recipe built from data already shown on the page. Fields without
/// data are omitted. Deliberately absent: time estimates, author and license.
pub(crate) fn recipe_json_ld(
    state: &RecipeService,
    view: &ScaledRecipe,
    slug_path: &str,
    published: &str,
) -> Value {
    let mut recipe = serde_json::Map::new();
    recipe.insert("@context".into(), json!("https://schema.org"));
    recipe.insert("@type".into(), json!("Recipe"));
    recipe.insert("name".into(), json!(view.title));
    recipe.insert("url".into(), json!(state.absolute_url(slug_path)));
    if let Some(image) = &view.image {
        recipe.insert(
            "image".into(),
            json!([state.absolute_url(&format!("/images/{}", image.r#ref))]),
        );
    }
    if !published.is_empty() {
        recipe.insert("datePublished".into(), json!(published));
    }
    if !view.description.is_empty() {
        recipe.insert("description".into(), json!(view.description));
    }
    let ingredients: Vec<String> = view
        .ingredients
        .iter()
        .map(|item| {
            let mut line = match &item.quantity {
                Some(quantity) => format!("{quantity} {}", item.name),
                None => item.name.clone(),
            };
            if let Some(note) = item.note.as_deref().filter(|note| !note.is_empty()) {
                line.push_str(&format!(" ({note})"));
            }
            line
        })
        .collect();
    if !ingredients.is_empty() {
        recipe.insert("recipeIngredient".into(), json!(ingredients));
    }
    let steps: Vec<Value> = view
        .instructions
        .iter()
        .map(|step| step.iter().map(InstructionPart::text).collect::<String>())
        .filter(|text| !text.trim().is_empty())
        .map(|text| json!({"@type": "HowToStep", "text": text}))
        .collect();
    if !steps.is_empty() {
        recipe.insert("recipeInstructions".into(), json!(steps));
    }
    recipe.insert(
        "recipeYield".into(),
        json!(format!("{} servings", view.base_servings)),
    );
    if let Some(dish) = crate::dish_type(&view.tags) {
        recipe.insert("recipeCategory".into(), json!(dish.label));
    }
    if let Some(cuisine) = &view.cuisine {
        recipe.insert("recipeCuisine".into(), json!(cuisine.name));
    }
    if !view.tags.is_empty() {
        recipe.insert("keywords".into(), json!(view.tags.join(", ")));
    }
    Value::Object(recipe)
}

pub(crate) async fn robots(State(state): State<RecipeService>) -> Response {
    (
        [(CONTENT_TYPE, "text/plain; charset=utf-8")],
        format!(
            "User-agent: *\nAllow: /\n\nSitemap: {}\n",
            state.absolute_url("/sitemap.xml")
        ),
    )
        .into_response()
}

pub(crate) async fn sitemap(State(state): State<RecipeService>) -> Result<Response, ApiError> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT COALESCE(p.slug, p.id), r.created_at
         FROM recipes p JOIN recipe_revisions r ON r.id = p.current_revision_id
         WHERE p.deleted = 0 ORDER BY 1",
    )
    .fetch_all(&state.pool)
    .await
    .map_err(internal_error)?;
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    let guides = crate::guides::all().iter().map(crate::guides::Guide::path);
    for path in ["/recipes", "/ingredients", "/ingredients/graph", "/guides"]
        .map(str::to_owned)
        .into_iter()
        .chain(guides)
    {
        xml.push_str(&format!(
            "<url><loc>{}</loc></url>\n",
            escape_html(&state.absolute_url(&path))
        ));
    }
    for (slug, modified) in rows {
        xml.push_str(&format!(
            "<url><loc>{}</loc><lastmod>{}</lastmod></url>\n",
            escape_html(&state.absolute_url(&format!("/recipes/{slug}"))),
            escape_html(&modified)
        ));
    }
    xml.push_str("</urlset>\n");
    Ok(([(CONTENT_TYPE, "application/xml; charset=utf-8")], xml).into_response())
}
