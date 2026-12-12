//! Public cookbook pages rendered from Durable Object SQLite.
use axum::{
    extract::{Form, Path, Query, State},
    http::{header, HeaderValue},
    response::{IntoResponse, Response},
};
use recipe_core::{
    escape_html,
    pdf_meta::{collection_pdf_disposition, pdf_disposition},
    recipe_web, scaling, RecipeDocument,
};
use recipe_persistence::recipes::{self, PublicRecipe};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::service::{internal, ApiError, RecipeService};

pub(crate) const PUBLIC_CSS: &str = concat!(
    include_str!("../../recipe-app/assets/site.css"),
    "\n",
    include_str!("../../recipe-app/assets/recipe-detail.css")
);
const INGREDIENT_FILTER_JS: &str = include_str!("../../recipe-app/assets/ingredient-filter.js");
const RECIPE_SORT_JS: &str = include_str!("../../recipe-app/assets/recipe-sort.js");
const RECIPE_SELECTION_JS: &str = include_str!("../../recipe-app/assets/recipe-selection.js");

fn asset_version(content: &str) -> String {
    format!("{:x}", Sha256::digest(content.as_bytes()))
}

fn query_component(value: &str) -> String {
    value.bytes().fold(String::new(), |mut out, byte| {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{byte:02X}");
        }
        out
    })
}

fn browse_url(mut params: Vec<String>, q: &str, newest: bool) -> String {
    if !q.is_empty() {
        params.push(format!("q={}", query_component(q)));
    }
    if newest {
        params.push("sort=added".to_owned());
    }
    if params.is_empty() {
        "/recipes".into()
    } else {
        format!("/recipes?{}", params.join("&"))
    }
}

fn page(title: &str, content: &str) -> Response {
    let page_title = if title == "Rik’s Cookbook" {
        escape_html(title)
    } else {
        format!("{} | Rik’s Cookbook", escape_html(title))
    };
    let body = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"color-scheme\" content=\"light\"><title>{page_title}</title><link rel=\"stylesheet\" href=\"/assets/site.css?v={}\"></head><body><a class=\"skip-link\" href=\"#main\">Skip to content</a><header class=\"site-header\"><nav class=\"site-nav\" aria-label=\"Main navigation\"><a class=\"site-brand\" href=\"/recipes\">Rik’s Cookbook</a><a href=\"/recipes\">Recipes</a><a href=\"/ingredients\">Ingredients</a></nav></header><main id=\"main\">{content}</main></body></html>",
        asset_version(PUBLIC_CSS)
    );
    ([("content-type", "text/html; charset=utf-8")], body).into_response()
}

fn script(mime: &'static str, content: &'static str) -> Response {
    ([(header::CONTENT_TYPE, mime)], content).into_response()
}

pub(crate) fn stylesheet() -> Response {
    script("text/css; charset=utf-8", PUBLIC_CSS)
}
pub(crate) fn sort_script() -> Response {
    script("text/javascript; charset=utf-8", RECIPE_SORT_JS)
}
pub(crate) fn selection_script() -> Response {
    script("text/javascript; charset=utf-8", RECIPE_SELECTION_JS)
}
pub(crate) fn ingredient_script() -> Response {
    script("text/javascript; charset=utf-8", INGREDIENT_FILTER_JS)
}
pub(crate) fn font() -> Response {
    (
        [(header::CONTENT_TYPE, "font/ttf")],
        include_bytes!("../../recipe-app/assets/Lora.ttf").as_slice(),
    )
        .into_response()
}

pub(crate) fn health() -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        format!(
            "{{\"status\":\"ok\",\"version\":\"{}\"}}",
            option_env!("RELEASE_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
        ),
    )
        .into_response()
}

#[derive(Deserialize, Default)]
pub(crate) struct PublicFilter {
    q: Option<String>,
    tag: Option<String>,
    sort: Option<String>,
    category: Option<String>,
    #[serde(default)]
    quick: bool,
}

pub(crate) async fn browse(
    State(state): State<RecipeService>,
    Query(query): Query<PublicFilter>,
) -> Result<Response, ApiError> {
    let sql = state.sql();
    let newest = query.sort.as_deref() == Some("added");
    let mut rows = recipes::public_list(&sql, newest).map_err(internal)?;
    let title_order = {
        let mut sorted: Vec<usize> = (0..rows.len()).collect();
        sorted.sort_by(|a, b| rank(&rows[*a], &rows[*b], false));
        sorted
    };
    let added_order = {
        let mut sorted: Vec<usize> = (0..rows.len()).collect();
        sorted.sort_by(|a, b| rank(&rows[*a], &rows[*b], true));
        sorted
    };
    let mut title_rank = HashMap::new();
    let mut added_rank = HashMap::new();
    for (position, index) in title_order.into_iter().enumerate() {
        title_rank.insert(rows[index].recipe.id.clone().unwrap_or_default(), position);
    }
    for (position, index) in added_order.into_iter().enumerate() {
        added_rank.insert(rows[index].recipe.id.clone().unwrap_or_default(), position);
    }
    let q = query.q.as_deref().unwrap_or("").trim().to_owned();
    let filter = q.to_lowercase();
    let tag = query
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(recipe_core::normalize);
    let category = if tag.as_deref() == Some("main dish") {
        query
            .category
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(recipe_core::normalize)
    } else {
        None
    };
    let mut categories = BTreeMap::new();
    for row in &rows {
        if row
            .recipe
            .tags
            .iter()
            .any(|name| recipe_core::normalize(name) == "main dish")
        {
            for assignment in row
                .recipe
                .defining_ingredients
                .as_deref()
                .unwrap_or_default()
            {
                categories
                    .entry(recipe_core::normalize(&assignment.category))
                    .or_insert_with(|| assignment.category.clone());
            }
        }
    }
    let cards = rows
        .drain(..)
        .filter(|row| {
            let matches_filter = row.recipe.title.to_lowercase().contains(&filter);
            let matches_tag = tag.as_ref().is_none_or(|tag| {
                row.recipe
                    .tags
                    .iter()
                    .any(|item| recipe_core::normalize(item) == *tag)
            });
            let matches_quick = !query.quick
                || row
                    .recipe
                    .tags
                    .iter()
                    .any(|item| recipe_core::normalize(item) == "quick");
            let matches_category = category.as_ref().is_none_or(|category| {
                row.recipe
                    .defining_ingredients
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .any(|item| recipe_core::normalize(&item.category) == *category)
            });
            matches_filter && matches_tag && matches_quick && matches_category
        })
        .map(|row| {
            let id = row.recipe.id.clone().unwrap_or_default();
            card(
                &row,
                title_rank.get(&id).copied().unwrap_or_default(),
                added_rank.get(&id).copied().unwrap_or_default(),
                &q,
                newest,
            )
        })
        .collect::<String>();
    let empty = if cards.is_empty() {
        "<p class=\"empty-notice\">No recipes match these filters.</p>"
    } else {
        ""
    };
    let clear = if tag.is_some() || query.quick || category.is_some() || !q.is_empty() {
        format!(
            "<a class=\"text-link\" data-sort-link href=\"{}\">Clear filters</a>",
            escape_html(&browse_url(vec![], "", newest))
        )
    } else {
        String::new()
    };
    let mut filters = String::new();
    for (label, value) in [
        ("All", None),
        ("Main dish", Some("main dish")),
        ("Side dish", Some("side dish")),
        ("Dessert", Some("dessert")),
        ("Bread", Some("bread")),
    ] {
        let selected = tag.as_deref() == value;
        let mut params = Vec::new();
        if let Some(value) = value {
            params.push(format!("tag={}", query_component(value)));
        }
        if query.quick {
            params.push("quick=true".to_owned());
        }
        if value == Some("main dish") {
            if let Some(category) = &category {
                params.push(format!("category={}", query_component(category)));
            }
        }
        let href = browse_url(params, &q, newest);
        filters.push_str(&format!(
            "<a class=\"browse-filter{}\" data-sort-link href=\"{}\"{}>{label}</a>",
            if selected { " is-active" } else { "" },
            escape_html(&href),
            if selected {
                " aria-current=\"page\""
            } else {
                ""
            }
        ));
    }
    let mut quick_params = Vec::new();
    if let Some(tag) = &tag {
        quick_params.push(format!("tag={}", query_component(tag)));
    }
    if let Some(category) = &category {
        quick_params.push(format!("category={}", query_component(category)));
    }
    if !query.quick {
        quick_params.push("quick=true".to_owned());
    }
    let quick_href = browse_url(quick_params, &q, newest);
    let mut category_filters = String::new();
    if tag.as_deref() == Some("main dish") && !categories.is_empty() {
        let base_params = || {
            let mut params = vec!["tag=main%20dish".to_owned()];
            if query.quick {
                params.push("quick=true".to_owned());
            }
            params
        };
        category_filters
            .push_str("<nav class=\"browse-filters\" aria-label=\"Defining ingredient\"><span>Defining ingredient</span>");
        category_filters.push_str(&format!(
            "<a class=\"browse-filter{}\" data-sort-link href=\"{}\"{}>All</a>",
            if category.is_none() { " is-active" } else { "" },
            escape_html(&browse_url(base_params(), &q, newest)),
            if category.is_none() {
                " aria-current=\"page\""
            } else {
                ""
            }
        ));
        for (key, label) in &categories {
            let selected = category.as_ref() == Some(key);
            let mut params = base_params();
            params.insert(1, format!("category={}", query_component(key)));
            category_filters.push_str(&format!(
                "<a class=\"browse-filter{}\" data-sort-link href=\"{}\"{}>{}</a>",
                if selected { " is-active" } else { "" },
                escape_html(&browse_url(params, &q, newest)),
                if selected {
                    " aria-current=\"page\""
                } else {
                    ""
                },
                escape_html(label)
            ));
        }
        category_filters.push_str("</nav>");
    }
    let hidden = format!(
        "{}{}{}",
        tag.as_ref()
            .map(|value| format!(
                "<input type=\"hidden\" name=\"tag\" value=\"{}\">",
                escape_html(value)
            ))
            .unwrap_or_default(),
        category
            .as_ref()
            .map(|value| format!(
                "<input type=\"hidden\" name=\"category\" value=\"{}\">",
                escape_html(value)
            ))
            .unwrap_or_default(),
        if query.quick {
            "<input type=\"hidden\" name=\"quick\" value=\"true\">"
        } else {
            ""
        }
    );
    let content = format!("<h1 class=\"collection-title\">Rik’s Cookbook</h1><section class=\"browse-panel\" aria-label=\"Browse recipes\"><form class=\"recipe-search\" action=\"/recipes\" method=\"get\">{hidden}<input type=\"hidden\" name=\"sort\" value=\"{}\"><label>Search recipes <input type=\"search\" name=\"q\" value=\"{}\" placeholder=\"Recipe name\"></label><button class=\"button\" type=\"submit\">Search</button></form><nav class=\"browse-filters\" aria-label=\"Dish type\">{filters}</nav>{category_filters}<div class=\"effort-filter\"><span>Effort</span> <a class=\"browse-filter{}\" data-sort-link href=\"{}\"{}>Quick</a> {clear}</div><form class=\"sort-form\" action=\"/recipes\" method=\"get\" aria-label=\"Sort recipes\">{hidden}<input type=\"hidden\" name=\"q\" value=\"{}\"><span>Sort by</span><button class=\"browse-filter{}\" type=\"submit\" name=\"sort\" value=\"title\" aria-pressed=\"{}\">Alphabetical</button><button class=\"browse-filter{}\" type=\"submit\" name=\"sort\" value=\"added\" aria-pressed=\"{}\">Newest added</button></form></section>{empty}<section class=\"recipe-grid\" aria-label=\"Recipes\">{cards}</section><script src=\"/assets/recipe-sort.js?v={}\" defer></script>", if newest { "added" } else { "title" }, escape_html(&q), if query.quick { " is-active" } else { "" }, escape_html(&quick_href), if query.quick { " aria-current=\"page\"" } else { "" }, escape_html(&q), if newest { "" } else { " is-active" }, !newest, if newest { " is-active" } else { "" }, newest, asset_version(RECIPE_SORT_JS));
    let content = format!(
        "{content}<script src=\"/assets/recipe-selection.js?v={}\" defer></script>",
        asset_version(RECIPE_SELECTION_JS)
    );
    Ok(page("Rik’s Cookbook", &content))
}

fn rank(left: &PublicRecipe, right: &PublicRecipe, newest: bool) -> std::cmp::Ordering {
    if newest {
        right
            .added
            .cmp(&left.added)
            .then_with(|| left.recipe.title.cmp(&right.recipe.title))
            .then_with(|| left.recipe.id.cmp(&right.recipe.id))
    } else {
        left.recipe
            .title
            .to_lowercase()
            .cmp(&right.recipe.title.to_lowercase())
            .then_with(|| left.recipe.id.cmp(&right.recipe.id))
    }
}

fn card(row: &PublicRecipe, title_rank: usize, added_rank: usize, q: &str, newest: bool) -> String {
    let added = publication_time(&row.added);
    let image = row
        .recipe
        .image
        .as_ref()
        .map(|reference| format!("<img src=\"{}\" alt=\"\">", escape_html(&reference.url)))
        .unwrap_or_else(|| {
            "<div class=\"placeholder\" role=\"img\" aria-label=\"No picture\">No picture</div>"
                .to_owned()
        });
    let tags = row
        .recipe
        .tags
        .iter()
        .map(|tag| {
            format!(
                "<a class=\"tag\" data-sort-link href=\"{}\">{}</a>",
                escape_html(&browse_url(
                    vec![format!("tag={}", query_component(tag))],
                    q,
                    newest
                )),
                escape_html(tag)
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "<article class=\"recipe-card\" data-sort-title=\"{title_rank}\" data-sort-added=\"{added_rank}\"><a class=\"card-link\" href=\"/recipes/{}\"><div class=\"card-image\">{image}</div><div class=\"card-copy\"><h2 class=\"card-title\">{}</h2><p class=\"recipe-meta\">Added <time datetime=\"{}\">{}</time></p></div></a><div class=\"tag-list\">{tags}</div></article>",
        escape_html(row.recipe.id.as_deref().unwrap_or_default()),
        escape_html(&row.recipe.title),
        escape_html(&added),
        escape_html(added.get(..10).unwrap_or(&added))
    )
}

/// SQLite timestamps are RFC 3339; rendering keeps the date prefix when the
/// value cannot be parsed, matching the native archive display.
fn publication_time(value: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|time| {
            time.to_utc()
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        })
        .unwrap_or_else(|_| value.to_owned())
}

pub(crate) async fn tag(
    State(state): State<RecipeService>,
    Path(tag): Path<String>,
    Query(mut query): Query<PublicFilter>,
) -> Result<Response, ApiError> {
    query.tag = Some(tag);
    browse(State(state), Query(query)).await
}

#[derive(Deserialize)]
pub(crate) struct ServingQuery {
    servings: Option<u32>,
}

pub(crate) async fn recipe(
    State(state): State<RecipeService>,
    Path(id): Path<String>,
    Query(query): Query<ServingQuery>,
) -> Result<Response, ApiError> {
    let (id, is_pdf) = id
        .strip_suffix(".pdf")
        .map_or((id.as_str(), false), |id| (id, true));
    let sql = state.sql();
    let public = recipes::public_get(&sql, id)
        .map_err(internal)?
        .ok_or_else(|| ApiError::new("not_found", "Recipe not found"))?;
    let PublicRecipe {
        recipe: document,
        added: added_raw,
    } = public;
    let target = query.servings.unwrap_or(document.servings);
    let view = scale(&document, target)?;
    if is_pdf {
        let image = match document.image.as_ref() {
            Some(image) => Some(state.load_image(&image.r#ref).await?),
            None => None,
        };
        let rendered = crate::pdf::render(&view, image.as_deref())
            .map_err(|error| render_error(error, Some(&document.title)))?;
        return Ok(pdf_response(
            rendered.bytes,
            &pdf_disposition(&document.title),
        ));
    }
    let parser = cooklang::CooklangParser::extended();
    let (view, (ingredients, instructions)) =
        scale_with(&document, target, |recipe, declarations, view| {
            recipe_web::render(recipe, declarations, view, parser.converter())
        })?;
    let added = publication_time(&added_raw);
    let image = view
        .image
        .as_ref()
        .map(|image| {
            format!(
                "<img class=\"recipe-cover\" src=\"{}\" alt=\"\">",
                escape_html(&image.url)
            )
        })
        .unwrap_or_default();
    let tags = view
        .tags
        .iter()
        .map(|tag| {
            format!(
                "<a class=\"tag\" href=\"/recipes?tag={}\">{}</a>",
                query_component(tag),
                escape_html(tag)
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let mut entries = Vec::new();
    for reference in &view.references {
        let link = if let Some(id) = &reference.recipe_id {
            let visible: Vec<Count> = sql
                .exec(
                    "SELECT count(*) AS count FROM recipes WHERE id=? AND deleted=0",
                    vec![id.as_str().into()],
                )
                .map_err(internal)?
                .to_array()
                .map_err(internal)?;
            visible
                .first()
                .filter(|row| row.count > 0)
                .map(|_| format!("/recipes/{}", query_component(id)))
        } else {
            reference
                .url
                .as_deref()
                .and_then(recipe_core::validation::safe_source_url)
                .map(str::to_owned)
        };
        let name = escape_html(&reference.name);
        entries.push(match link {
            Some(url) => format!(
                "<li><a rel=\"noopener noreferrer\" href=\"{}\">{name}</a></li>",
                escape_html(&url)
            ),
            None => format!("<li>{name}</li>"),
        });
    }
    if let Some(url) = view
        .source_url
        .as_deref()
        .and_then(recipe_core::validation::safe_source_url)
    {
        if !view
            .references
            .iter()
            .any(|reference| reference.url.as_deref() == Some(url))
        {
            entries.push(format!(
                "<li><a rel=\"noopener noreferrer\" href=\"{}\">View original source</a></li>",
                escape_html(url)
            ));
        }
    }
    let source = if entries.is_empty() {
        String::new()
    } else {
        format!("<section class=\"recipe-section recipe-source\"><h2>References</h2><ul>{}</ul></section>", entries.join(""))
    };
    let notes = view
        .notes
        .as_deref()
        .filter(|notes| !notes.is_empty())
        .map(|notes| {
            format!(
                "<section class=\"recipe-section notes-section\"><h2>Notes</h2><p>{}</p></section>",
                escape_html(notes)
            )
        })
        .unwrap_or_default();
    let method = if instructions.is_empty() {
        String::new()
    } else {
        format!("<section class=\"recipe-section method-section\" aria-labelledby=\"method\"><h2 id=\"method\" tabindex=\"-1\">Method</h2>{instructions}</section>")
    };
    let description = if view.description.is_empty() {
        String::new()
    } else {
        format!("<p class=\"lede\">{}</p>", escape_html(&view.description))
    };
    let revision = document.revision.as_deref().unwrap_or_default();
    let content = format!(
        "<article class=\"recipe-detail\"><a class=\"button button-secondary recipe-back\" href=\"/recipes\">← Back to recipes</a><header class=\"recipe-hero\"><div class=\"recipe-heading\"><h1>{}</h1>{description}<p class=\"recipe-yield\">Serves {target}</p><p class=\"recipe-meta\">Added <time datetime=\"{}\">{}</time> · Revision {}</p><div class=\"tag-list recipe-tags\" aria-label=\"Recipe tags\">{tags}</div></div>{image}</header><div class=\"recipe-actions\"><form class=\"servings-form\" action=\"/recipes/{}#ingredients\" method=\"get\"><label for=\"servings\">Servings</label><input id=\"servings\" type=\"number\" name=\"servings\" min=\"1\" max=\"1000\" value=\"{target}\"><button class=\"button\" type=\"submit\">Update</button></form><a class=\"button button-secondary\" href=\"/recipes/{}.pdf?servings={target}\">Printable PDF</a></div><div class=\"recipe-columns\"><section class=\"recipe-section ingredients-section\" aria-labelledby=\"ingredients\"><details class=\"ingredients-details\" open><summary><h2 id=\"ingredients\">Ingredients</h2></summary>{ingredients}</details></section>{method}</div>{source}{notes}</article>",
        escape_html(&view.title),
        escape_html(&added),
        escape_html(added.get(..10).unwrap_or(&added)),
        escape_html(&revision.chars().take(12).collect::<String>()),
        escape_html(id),
        escape_html(id)
    );
    Ok(page(&view.title, &content))
}

fn render_error(error: crate::pdf::RenderError, title: Option<&str>) -> ApiError {
    match error {
        crate::pdf::RenderError::DoesNotFit { .. }
        | crate::pdf::RenderError::TitleDoesNotFit { .. }
        | crate::pdf::RenderError::IngredientWordDoesNotFit { .. }
        | crate::pdf::RenderError::TextDoesNotFit { .. } => {
            let mut error =
                ApiError::new("print_does_not_fit", "The recipe does not fit on one page");
            if let Some(title) = title {
                error.set_details(serde_json::json!({"recipe_title": title}));
            }
            error
        }
        crate::pdf::RenderError::CollectionTooLarge => {
            ApiError::new("invalid_request", "The recipe collection is too large")
        }
        crate::pdf::RenderError::Compile(message) => internal(message),
    }
}

fn pdf_response(bytes: Vec<u8>, disposition: &str) -> Response {
    let disposition =
        HeaderValue::from_str(disposition).unwrap_or(HeaderValue::from_static("attachment"));
    (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/pdf"),
            ),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        bytes,
    )
        .into_response()
}

fn scale(document: &RecipeDocument, target: u32) -> Result<recipe_core::ScaledRecipe, ApiError> {
    scale_with(document, target, |_, _, _| ()).map(|(view, ())| view)
}

fn scale_with<T>(
    document: &RecipeDocument,
    target: u32,
    render: impl FnOnce(
        &cooklang::Recipe,
        &std::collections::HashMap<usize, String>,
        &recipe_core::ScaledRecipe,
    ) -> T,
) -> Result<(recipe_core::ScaledRecipe, T), ApiError> {
    let tags = serde_json::to_string(&document.tags).map_err(internal)?;
    let references = serde_json::to_string(&document.references).map_err(internal)?;
    let input = scaling::ScaleInput {
        id: document.id.as_deref().unwrap_or_default(),
        title: &document.title,
        description: &document.description,
        base_servings: document.servings,
        tags_json: &tags,
        image: document.image.clone(),
        body: &document.body,
        notes: document.notes.clone(),
        source_url: document.source_url.clone(),
        references_json: &references,
    };
    scaling::scaled_view_with(&cooklang::CooklangParser::extended(), input, target, render).map_err(
        |error| match error {
            scaling::ScaleError::InvalidServings => {
                ApiError::new("invalid_request", "Servings must be between 1 and 1000")
            }
            scaling::ScaleError::InvalidCooklang => {
                ApiError::new("cooklang_invalid", "Cooklang body could not be parsed")
            }
            scaling::ScaleError::InvalidReferences(error) => internal(error),
        },
    )
}

#[derive(Deserialize, Default)]
pub(crate) struct PdfSelection {
    selected: Option<String>,
}

const MAX_SELECTED_PDF_BYTES: usize = 1024 * 1024;

fn parse_selection(selected: &str) -> Result<HashSet<&str>, ApiError> {
    let invalid = || ApiError::new("invalid_request", "Invalid recipe selection");
    if selected.is_empty() || selected.len() > MAX_SELECTED_PDF_BYTES {
        return Err(invalid());
    }
    let mut ids = HashSet::new();
    for id in selected.split(',') {
        if id.is_empty()
            || id.len() > 128
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return Err(invalid());
        }
        ids.insert(id);
    }
    Ok(ids)
}

pub(crate) async fn collection_pdf(
    State(state): State<RecipeService>,
) -> Result<Response, ApiError> {
    collect(state, None).await
}

pub(crate) async fn selected_pdf(
    State(state): State<RecipeService>,
    Form(selection): Form<PdfSelection>,
) -> Result<Response, ApiError> {
    if selection.selected.as_deref().is_none_or(str::is_empty) {
        return Err(ApiError::new("invalid_request", "Select recipes to print"));
    }
    collect(state, selection.selected.as_deref()).await
}

async fn collect(state: RecipeService, selected: Option<&str>) -> Result<Response, ApiError> {
    let ids = selected.map(parse_selection).transpose()?;
    let rows = recipes::public_list(&state.sql(), false).map_err(internal)?;
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|row| {
            ids.as_ref().is_none_or(|selected| {
                selected.contains(row.recipe.id.as_deref().unwrap_or_default())
            })
        })
        .collect();
    if rows.is_empty() {
        return Err(ApiError::new("not_found", "No recipes to print"));
    }
    let titles: Vec<&str> = rows.iter().map(|row| row.recipe.title.as_str()).collect();
    let disposition = collection_pdf_disposition(&titles);
    let mut inputs = Vec::with_capacity(rows.len());
    for row in &rows {
        let view = scale(&row.recipe, row.recipe.servings)?;
        let image = match row.recipe.image.as_ref() {
            Some(image) => Some(state.load_image(&image.r#ref).await?),
            None => None,
        };
        inputs.push((view, image));
    }
    let bytes =
        crate::pdf::render_collection(&inputs).map_err(|error| render_error(error, None))?;
    Ok(pdf_response(bytes, &disposition))
}

#[derive(Deserialize)]
struct Count {
    count: i64,
}

struct IngredientUse {
    recipe_id: String,
    title: String,
}

pub(crate) async fn ingredients(State(state): State<RecipeService>) -> Result<Response, ApiError> {
    let sql = state.sql();
    let mut items: BTreeMap<String, (String, Vec<IngredientUse>)> = BTreeMap::new();
    #[derive(Deserialize)]
    struct Row {
        id: String,
        name: String,
        recipe_id: Option<String>,
        title: Option<String>,
    }
    let rows: Vec<Row> = sql
        .exec(
            "SELECT i.id, i.name, p.id AS recipe_id, r.title
             FROM ingredients i
             LEFT JOIN ingredient_occurrences o ON o.ingredient_id = i.id
             LEFT JOIN recipes p ON p.current_revision_id = o.revision_id AND p.deleted = 0
             LEFT JOIN recipe_revisions r ON r.id = p.current_revision_id
             WHERE i.deleted = 0 AND i.redirect_to IS NULL
             GROUP BY i.id, p.id, r.title
             ORDER BY i.name COLLATE NOCASE, i.id, r.title COLLATE NOCASE, p.id",
            None,
        )
        .map_err(internal)?
        .to_array()
        .map_err(internal)?;
    for row in rows {
        let item = items.entry(row.id).or_insert((row.name, Vec::new()));
        if let (Some(recipe_id), Some(title)) = (row.recipe_id, row.title) {
            item.1.push(IngredientUse { recipe_id, title });
        }
    }
    #[derive(Deserialize)]
    struct Alias {
        ingredient_id: String,
        alias: String,
    }
    let aliases: Vec<Alias> = sql
        .exec(
            "SELECT ingredient_id, alias FROM ingredient_aliases ORDER BY alias",
            None,
        )
        .map_err(internal)?
        .to_array()
        .map_err(internal)?;
    let aliases: HashMap<String, Vec<String>> = {
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        for alias in aliases {
            map.entry(alias.ingredient_id)
                .or_default()
                .push(alias.alias);
        }
        map
    };
    let mut items: Vec<_> = items.into_iter().collect();
    items.sort_by(|(left_id, (left_name, _)), (right_id, (right_name, _))| {
        recipe_core::normalize(left_name)
            .cmp(&recipe_core::normalize(right_name))
            .then_with(|| left_id.cmp(right_id))
    });
    let entries = items
        .into_iter()
        .map(|(id, (name, mut uses))| {
            uses.sort_by(|left, right| {
                recipe_core::normalize(&left.title)
                    .cmp(&recipe_core::normalize(&right.title))
                    .then_with(|| left.recipe_id.cmp(&right.recipe_id))
            });
            let count = uses.len();
            let links = uses
                .iter()
                .map(|usage| {
                    format!(
                        "<li><a href=\"/recipes/{}\">{}</a></li>",
                        escape_html(&usage.recipe_id),
                        escape_html(&usage.title)
                    )
                })
                .collect::<String>();
            let aliases = serde_json::to_string(aliases.get(&id).map(Vec::as_slice).unwrap_or(&[]))
                .unwrap_or_else(|_| "[]".into());
            format!(
                "<article class=\"ingredient-card\" data-aliases=\"{}\"><h2>{}</h2><p class=\"usage-count\">{} {}</p>{}</article>",
                escape_html(&aliases),
                escape_html(&name),
                count,
                if count == 1 { "recipe" } else { "recipes" },
                if links.is_empty() {
                    "<p class=\"quiet\">Not yet used in a recipe.</p>".to_owned()
                } else {
                    format!("<details class=\"ingredient-uses\"><summary>Browse recipes</summary><ul class=\"ingredient-recipes\">{links}</ul></details>")
                }
            )
        })
        .collect::<String>();
    let entries = if entries.is_empty() {
        "<p class=\"empty-notice\">No ingredients yet.</p>"
    } else {
        entries.as_str()
    };
    let content = format!("<h1 class=\"collection-title\">Ingredients</h1><section class=\"browse-panel\" aria-label=\"Filter ingredients\"><label for=\"ingredient-filter\">Filter ingredients</label> <input id=\"ingredient-filter\" type=\"search\" placeholder=\"Name or alias\" autocomplete=\"off\"></section><p id=\"ingredient-filter-empty\" class=\"empty-notice\" hidden>No ingredients match this filter.</p><section class=\"ingredient-grid\" aria-label=\"Ingredients\">{entries}</section><script src=\"/assets/ingredient-filter.js?v={}\" defer></script>", asset_version(INGREDIENT_FILTER_JS));
    Ok(page("Ingredients", &content))
}
