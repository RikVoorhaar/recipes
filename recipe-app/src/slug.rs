//! Readable recipe URL slugs (`/recipes/appeltaart`).
use unicode_normalization::UnicodeNormalization;

use crate::{internal_error, ApiError, RecipeWrite};
use sqlx::SqliteConnection;

const MAX_LEN: usize = 80;

/// Path segments that must never be used as a recipe slug.
const RESERVED: &[&str] = &[
    "new",
    "search",
    "edit",
    "pdf",
    "all",
    "api",
    "assets",
    "images",
    "tags",
    "ingredients",
    "recipes",
    "sitemap",
    "robots",
];

/// Default slug for a title: lowercase, accents stripped, every run of
/// non-alphanumerics becomes one dash, at most 80 characters. May be empty.
pub(crate) fn slugify(title: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    // NFKD also splits ligatures and fractions (`ﬁ`, `½`); letters that do not
    // decompose get a conventional ASCII spelling.
    for c in title.nfkd().filter(|c| !is_combining_mark(*c)) {
        let spelled = match c {
            'ß' => "ss",
            'æ' | 'Æ' => "ae",
            'œ' | 'Œ' => "oe",
            'ø' | 'Ø' => "o",
            'ł' | 'Ł' => "l",
            'đ' | 'Đ' | 'ð' | 'Ð' => "d",
            'þ' | 'Þ' => "th",
            _ => "",
        };
        let ascii = if spelled.is_empty() && c.is_ascii_alphanumeric() {
            c.encode_utf8(&mut [0; 4]).to_owned()
        } else {
            spelled.to_owned()
        };
        if ascii.is_empty() {
            pending_dash = true;
            continue;
        }
        if pending_dash && !slug.is_empty() {
            slug.push('-');
        }
        pending_dash = false;
        slug.push_str(&ascii.to_ascii_lowercase());
    }
    slug.truncate(MAX_LEN);
    slug.trim_end_matches('-').to_owned()
}

pub(crate) fn is_combining_mark(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// Check an explicit slug: lowercase letters and digits separated by single
/// dashes, not reserved, and not shaped like a recipe ID.
pub(crate) fn validate_slug(slug: &str) -> Result<(), ApiError> {
    let well_formed = !slug.is_empty()
        && slug.len() <= MAX_LEN
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && !slug.contains("--")
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !well_formed {
        return Err(ApiError::new(
            "invalid_request",
            "slug must be 1-80 lowercase letters and digits separated by single dashes",
        ));
    }
    if RESERVED.contains(&slug) || slug.starts_with("rcp-") {
        return Err(ApiError::new(
            "invalid_request",
            format!("slug \"{slug}\" is reserved; choose a different slug"),
        ));
    }
    Ok(())
}

/// Fail if `slug` belongs to another live recipe or another draft. `recipe` is
/// the recipe being edited and `draft` the draft being published; neither
/// conflicts with itself. Soft-deleted recipes never block reuse.
pub(crate) async fn ensure_free(
    conn: &mut SqliteConnection,
    slug: &str,
    recipe: Option<&str>,
    draft: Option<&str>,
) -> Result<(), ApiError> {
    let taken: Option<String> =
        sqlx::query_scalar("SELECT id FROM recipes WHERE slug = ? AND deleted = 0 AND id != ?")
            .bind(slug)
            .bind(recipe.unwrap_or(""))
            .fetch_optional(&mut *conn)
            .await
            .map_err(internal_error)?;
    if let Some(id) = taken {
        return Err(conflict(slug, &format!("recipe {id}")));
    }
    let drafts: Vec<(String, Option<String>, String)> =
        sqlx::query_as("SELECT id, base_recipe_id, document FROM recipe_drafts")
            .fetch_all(&mut *conn)
            .await
            .map_err(internal_error)?;
    for (id, base, document) in drafts {
        if draft == Some(id.as_str()) || (recipe.is_some() && base.as_deref() == recipe) {
            continue;
        }
        let document: serde_json::Value = serde_json::from_str(&document).unwrap_or_default();
        let effective = match document.get("slug").and_then(|v| v.as_str()) {
            Some(explicit) => explicit.to_owned(),
            None => match &base {
                Some(base) => sqlx::query_scalar("SELECT slug FROM recipes WHERE id = ?")
                    .bind(base)
                    .fetch_optional(&mut *conn)
                    .await
                    .map_err(internal_error)?
                    .flatten()
                    .unwrap_or_default(),
                None => slugify(document.get("title").and_then(|v| v.as_str()).unwrap_or("")),
            },
        };
        if effective == slug {
            return Err(conflict(slug, &format!("draft {id}")));
        }
    }
    Ok(())
}

fn conflict(slug: &str, owner: &str) -> ApiError {
    ApiError::new(
        "conflict",
        format!("slug \"{slug}\" is already used by {owner}"),
    )
}

/// The slug a write will be published under, validated and checked for
/// conflicts. An explicit slug wins; otherwise an existing recipe keeps its
/// slug and a new one derives it from the title.
pub(crate) async fn resolve(
    conn: &mut SqliteConnection,
    write: &RecipeWrite,
    recipe: Option<&str>,
    draft: Option<&str>,
) -> Result<String, ApiError> {
    let explicit = write
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let current: Option<String> = match recipe {
        Some(id) => sqlx::query_scalar("SELECT slug FROM recipes WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(internal_error)?
            .flatten(),
        None => None,
    };
    let slug = match explicit {
        Some(explicit) => explicit.to_owned(),
        None => current.unwrap_or_else(|| slugify(&write.title)),
    };
    if slug.is_empty() {
        return Err(ApiError::new(
            "invalid_request",
            "the title has no letters or digits to build a slug from; set an explicit slug",
        ));
    }
    validate_slug(&slug)?;
    ensure_free(conn, &slug, recipe, draft)
        .await
        .map_err(|mut error| {
            error.message.push_str(
                "; when editing an existing recipe pass its recipe_id or draft_id, \
                 otherwise choose a different title or explicit slug",
            );
            error
        })?;
    Ok(slug)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugifies_titles() {
        assert_eq!(slugify("Crème brûlée"), "creme-brulee");
        assert_eq!(slugify("  Mom's -- Apple Pie!! "), "mom-s-apple-pie");
        assert_eq!(slugify("Appeltaart"), "appeltaart");
        assert_eq!(slugify("Tarte 2 (large)"), "tarte-2-large");
        assert_eq!(slugify("🍕🍕"), "");
        assert_eq!(slugify("---"), "");
        assert_eq!(slugify("Grießbrei"), "griessbrei");
        assert_eq!(slugify("Smørrebrød"), "smorrebrod");
        assert_eq!(slugify("Œufs ﬁns ½"), "oeufs-fins-1-2");
    }

    #[test]
    fn long_titles_are_truncated_without_a_trailing_dash() {
        let slug = slugify(&format!("{} {}", "a".repeat(79), "bbb"));
        assert_eq!(slug, "a".repeat(79));
        assert!(slugify(&"word ".repeat(40)).len() <= 80);
    }

    #[test]
    fn validates_explicit_slugs() {
        for ok in ["appeltaart", "creme-brulee", "a1-b2"] {
            assert!(validate_slug(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-a",
            "a-",
            "a--b",
            "A",
            "a b",
            "a_b",
            "é",
            "new",
            "search",
            "rcp-abc123",
        ] {
            assert!(validate_slug(bad).is_err(), "{bad}");
        }
        assert!(validate_slug(&"a".repeat(81)).is_err());
    }
}
