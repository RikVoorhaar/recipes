use cooklang::CooklangParser;
use serde::{Deserialize, Serialize};

use crate::{normalize, DefiningIngredient, RecipeWrite};

pub fn ingredient_names(body: &str) -> Vec<String> {
    CooklangParser::extended()
        .parse(body)
        .into_result()
        .map(|(recipe, _)| {
            recipe
                .ingredients
                .into_iter()
                .map(|item| item.name)
                .collect()
        })
        .unwrap_or_default()
}

pub fn validate_defining_ingredients(
    items: Option<&[DefiningIngredient]>,
    body: &str,
) -> Result<(), &'static str> {
    let words: std::collections::HashSet<_> = ingredient_names(body)
        .iter()
        .map(|word| normalize(word))
        .collect();
    let mut seen = std::collections::HashSet::new();
    for item in items.unwrap_or_default() {
        let ingredient = normalize(&item.ingredient);
        let category = normalize(&item.category);
        if ingredient.is_empty()
            || category.is_empty()
            || !words.contains(&ingredient)
            || !seen.insert((ingredient, category))
        {
            return Err("Defining ingredients must name an ingredient in the recipe and a nonempty category, without duplicates");
        }
    }
    Ok(())
}

pub fn safe_source_url(value: &str) -> Option<&str> {
    let authority = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"))
        .and_then(|value| value.split(['/', '?', '#']).next())?;
    (!authority.is_empty()
        && !authority.starts_with('.')
        && !authority.ends_with('.')
        && !value.chars().any(char::is_whitespace))
    .then_some(value)
}

pub fn validate_write(write: &RecipeWrite) -> Result<(), &'static str> {
    if write.title.trim().is_empty() || write.servings == 0 {
        return Err("title and positive servings are required");
    }
    validate_defining_ingredients(write.defining_ingredients.as_deref(), &write.body)?;
    for reference in &write.references {
        if reference.name.trim().is_empty()
            || reference
                .url
                .as_deref()
                .is_some_and(|url| safe_source_url(url).is_none())
            || reference.recipe_id.as_deref().is_some_and(|id| {
                !id.starts_with("rcp_")
                    || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
            || (reference.url.is_some() && reference.recipe_id.is_some())
        {
            return Err("references need a name and at most one valid HTTP(S) URL or recipe ID");
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnostic {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

#[derive(Debug)]
pub enum ValidationError {
    MetadataForbidden,
    Invalid(Vec<Diagnostic>),
}

pub fn validate_body(parser: &CooklangParser, body: &str) -> Result<Vec<String>, ValidationError> {
    match parser.parse(body).into_result() {
        Ok((recipe, warnings)) => {
            if !recipe.metadata.map.is_empty() {
                return Err(ValidationError::MetadataForbidden);
            }
            Ok(warnings.warnings().map(ToString::to_string).collect())
        }
        Err(report) => {
            let diagnostics = report
                .into_vec()
                .into_iter()
                .map(|diagnostic| {
                    let offset = diagnostic
                        .labels
                        .first()
                        .map(|label| label.0.start())
                        .unwrap_or(0);
                    let prefix = body.chars().take(offset).collect::<String>();
                    Diagnostic {
                        line: prefix.matches('\n').count() + 1,
                        column: prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1,
                        message: diagnostic.to_string(),
                    }
                })
                .collect();
            Err(ValidationError::Invalid(diagnostics))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn structured_write_validation_preserves_reference_and_ingredient_rules() {
        let mut write: RecipeWrite = serde_json::from_value(json!({
            "title": "Soup",
            "servings": 2,
            "body": "Add @salt{1%g}.",
            "defining_ingredients": [{"ingredient":"salt","category":"seasoning"}],
            "references": [{"name":"Source","url":"https://example.com/recipe"}]
        }))
        .unwrap();
        assert!(validate_write(&write).is_ok());
        write.references[0].url = Some("javascript:alert(1)".into());
        assert!(validate_write(&write).is_err());
        write.references.clear();
        write.defining_ingredients.as_mut().unwrap()[0].ingredient = "pepper".into();
        assert!(validate_write(&write).is_err());
    }

    #[test]
    fn source_url_filter_matches_rendering_rules() {
        assert_eq!(
            safe_source_url("https://example.com/a"),
            Some("https://example.com/a")
        );
        for value in [
            "javascript:x",
            "https://",
            "https://.invalid",
            "https://example.com/a b",
        ] {
            assert!(safe_source_url(value).is_none());
        }
    }
}
