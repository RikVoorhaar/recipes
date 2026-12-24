//! A recipe's optional cuisine and the country flags that illustrate it.
//!
//! There is no fixed list of cuisines: publishing a recipe with a new name and
//! a country adds one. Later recipes reuse its spelling and country.
use axum::{
    extract::Path,
    http::header::{CACHE_CONTROL, CONTENT_TYPE},
    response::IntoResponse,
};
use include_dir::{include_dir, Dir};
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

use crate::{escape_html, internal_error, normalize, ApiError, RecipeWrite};

static FLAGS: Dir = include_dir!("$CARGO_MANIFEST_DIR/assets/flags");
const MAX_NAME_CHARS: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cuisine {
    pub name: String,
    /// Flag code; always present on a published recipe.
    #[serde(default)]
    pub country: Option<String>,
}

fn has_flag(country: &str) -> bool {
    FLAGS.contains(format!("{country}.svg"))
}

pub(crate) fn encode(cuisine: Option<&Cuisine>) -> Result<Option<String>, ApiError> {
    cuisine
        .map(serde_json::to_string)
        .transpose()
        .map_err(internal_error)
}

pub(crate) fn decode(json: Option<&str>) -> Result<Option<Cuisine>, ApiError> {
    json.map(serde_json::from_str)
        .transpose()
        .map_err(internal_error)
}

/// The flag as an image. `alt` is empty where the name is shown next to it.
pub(crate) fn flag(cuisine: &Cuisine, alt: &str) -> String {
    let Some(country) = &cuisine.country else {
        return String::new();
    };
    format!(
        "<img class=\"flag\" src=\"/assets/flags/{}.svg\" alt=\"{}\" title=\"{}\" width=\"24\" height=\"18\">",
        escape_html(country),
        escape_html(alt),
        escape_html(&cuisine.name)
    )
}

/// Check the cuisine of a recipe about to be published and complete it from the
/// other live recipes: a known name takes their spelling and country, and a new
/// one needs a country. Also returns a warning for a likely duplicate.
pub(crate) async fn resolve(
    conn: &mut SqliteConnection,
    write: &RecipeWrite,
    recipe_id: Option<&str>,
) -> Result<(Option<Cuisine>, Option<String>), ApiError> {
    let invalid = |message: String| Err(ApiError::new("invalid_request", message));
    let known: Vec<Cuisine> = sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT r.cuisine FROM recipes p JOIN recipe_revisions r ON r.id=p.current_revision_id WHERE p.deleted=0 AND r.cuisine IS NOT NULL AND p.id != ? ORDER BY r.cuisine",
    )
    .bind(recipe_id.unwrap_or(""))
    .fetch_all(&mut *conn)
    .await
    .map_err(internal_error)?
    .iter()
    .map(|json| serde_json::from_str(json).map_err(internal_error))
    .collect::<Result<_, _>>()?;
    let find = |name: &str| known.iter().find(|item| normalize(&item.name) == name);

    let resolved = match &write.cuisine {
        None => None,
        Some(cuisine) => {
            let name = cuisine.name.trim();
            if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
                return invalid(format!(
                    "cuisine needs a name of at most {MAX_NAME_CHARS} characters"
                ));
            }
            let country = cuisine
                .country
                .as_deref()
                .map(|country| country.trim().to_lowercase());
            if let Some(country) = country.as_deref().filter(|country| !has_flag(country)) {
                return invalid(format!(
                    "No flag for cuisine country \"{country}\"; use a two-letter ISO 3166-1 code such as nl, or gb-eng, gb-nir, gb-sct, gb-wls, es-ct, es-ga or es-pv"
                ));
            }
            match (find(&normalize(name)), country) {
                (Some(existing), country) if country.is_none() || country == existing.country => {
                    Some(existing.clone())
                }
                (Some(existing), _) => {
                    return invalid(format!(
                        "Cuisine {} already uses country {}",
                        existing.name,
                        existing.country.as_deref().unwrap_or_default()
                    ))
                }
                (None, Some(country)) => Some(Cuisine {
                    name: name.to_owned(),
                    country: Some(country),
                }),
                (None, None) => {
                    let names: Vec<_> = known.iter().map(|item| item.name.as_str()).collect();
                    return invalid(format!(
                        "{name} is a new cuisine, so it needs a country for its flag, for example {{\"name\":\"Dutch\",\"country\":\"nl\"}}. Existing cuisines: {}",
                        if names.is_empty() { "none".to_owned() } else { names.join(", ") }
                    ));
                }
            }
        }
    };
    if let Some(tag) = write.tags.iter().find(|tag| {
        let tag = normalize(tag);
        find(&tag).is_some()
            || resolved
                .as_ref()
                .is_some_and(|cuisine| normalize(&cuisine.name) == tag)
    }) {
        return invalid(format!(
            "{tag} is a cuisine, not a tag; set the cuisine field and remove the tag"
        ));
    }
    let warning = resolved
        .as_ref()
        .filter(|cuisine| find(&normalize(&cuisine.name)).is_none())
        .and_then(|cuisine| {
            let similar = known.iter().find(|item| item.country == cuisine.country)?;
            Some(format!(
                "New cuisine {} has the same flag as the existing cuisine {}; use that name if they are the same",
                cuisine.name, similar.name
            ))
        });
    Ok((resolved, warning))
}

pub(crate) async fn public_flag(Path(file): Path<String>) -> Result<impl IntoResponse, ApiError> {
    let flag = FLAGS
        .get_file(&file)
        .ok_or_else(|| ApiError::new("not_found", "Flag not found"))?;
    Ok((
        [
            (CONTENT_TYPE, "image/svg+xml"),
            (CACHE_CONTROL, "public, max-age=604800"),
        ],
        flag.contents(),
    ))
}
