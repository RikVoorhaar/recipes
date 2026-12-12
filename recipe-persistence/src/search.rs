//! Structured recipe search over Durable Object SQLite.
use crate::recipes;
use recipe_core::{normalize, search::SearchQuery, RecipeDocument};
use serde::Deserialize;
use serde_json::{json, Value};
use worker::{Error, SqlStorage};

#[derive(Debug)]
pub enum SearchError {
    InvalidRequest(&'static str),
    Internal(String),
}

impl From<Error> for SearchError {
    fn from(error: Error) -> Self {
        Self::Internal(error.to_string())
    }
}

#[derive(Deserialize)]
struct IngredientId {
    id: String,
}

#[derive(Deserialize)]
struct Occurrence {
    ingredient_id: String,
    wording: String,
}

pub fn resolve(sql: &SqlStorage, value: &str) -> worker::Result<Option<String>> {
    let normalized = normalize(value);
    let rows: Vec<IngredientId> = sql.exec(
        "SELECT COALESCE(redirect_to,id) AS id FROM ingredients WHERE id=? OR normalized_name=? UNION SELECT COALESCE(i.redirect_to,i.id) AS id FROM ingredient_aliases a JOIN ingredients i ON i.id=a.ingredient_id WHERE a.normalized_alias=? LIMIT 1",
        vec![value.into(),normalized.as_str().into(),normalized.as_str().into()],
    )?.to_array()?;
    Ok(rows.into_iter().next().map(|row| row.id))
}

fn names(value: &Option<String>) -> Vec<String> {
    value
        .as_deref()
        .unwrap_or("")
        .split(',')
        .filter(|value| !value.trim().is_empty())
        .map(normalize)
        .collect()
}

/// Search current recipe revisions with the same filters and result shape as MCP.
pub fn search(sql: &SqlStorage, query: SearchQuery) -> Result<Vec<Value>, SearchError> {
    let rows = recipes::list_all(sql)?;
    let requested = names(&query.ingredients);
    let excluded = names(&query.exclude_ingredients);
    let tags = names(&query.tags);
    let no_tags = names(&query.exclude_tags);
    let mut want = Vec::new();
    let mut unresolved = false;
    for value in &requested {
        if let Some(id) = resolve(sql, value)? {
            if !want.contains(&id) {
                want.push(id);
            }
        } else {
            unresolved = true;
        }
    }
    let mut excluded_ids = Vec::new();
    for value in &excluded {
        if let Some(id) = resolve(sql, value)? {
            if !excluded_ids.contains(&id) {
                excluded_ids.push(id);
            }
        }
    }
    let since = query
        .updated_since
        .as_deref()
        .map(chrono::DateTime::parse_from_rfc3339)
        .transpose()
        .map_err(|_| SearchError::InvalidRequest("updated_since must be RFC3339"))?;
    if query
        .ingredient_mode
        .as_deref()
        .is_some_and(|v| v != "all" && v != "any")
        || query
            .tag_mode
            .as_deref()
            .is_some_and(|v| v != "all" && v != "any")
        || query
            .sort
            .as_deref()
            .is_some_and(|v| v != "title" && v != "updated" && v != "relevance")
    {
        return Err(SearchError::InvalidRequest(
            "search modes must be all/any and sort must be title/updated/relevance",
        ));
    }
    let has_requested = !requested.is_empty();
    let mut found: Vec<(RecipeDocument, Vec<Occurrence>)> = Vec::new();
    for row in rows {
        if row.deleted != 0 && !query.include_deleted.unwrap_or(false) {
            continue;
        }
        if query
            .min_servings
            .is_some_and(|v| row.servings < i64::from(v))
            || query
                .max_servings
                .is_some_and(|v| row.servings > i64::from(v))
        {
            continue;
        }
        if let Some(since) = since {
            let Some(updated) = chrono::DateTime::parse_from_rfc3339(&row.created_at).ok() else {
                continue;
            };
            if updated < since {
                continue;
            }
        }
        if query
            .has_image
            .is_some_and(|wanted| row.image_ref.is_some() != wanted)
        {
            continue;
        }
        if query.q.as_ref().is_some_and(|value| {
            let needle = value.to_lowercase();
            ![
                row.title.as_str(),
                row.description.as_str(),
                row.notes.as_deref().unwrap_or(""),
                row.body.as_str(),
            ]
            .iter()
            .any(|text| text.to_lowercase().contains(&needle))
        }) {
            continue;
        }
        let doc = row.document()?;
        let recipe_tags: Vec<_> = doc.tags.iter().map(|tag| normalize(tag)).collect();
        if tags.iter().any(|tag| !recipe_tags.contains(tag))
            && query.tag_mode.as_deref().unwrap_or("all") == "all"
        {
            continue;
        }
        if !tags.is_empty()
            && query.tag_mode.as_deref() == Some("any")
            && !tags.iter().any(|tag| recipe_tags.contains(tag))
        {
            continue;
        }
        if no_tags.iter().any(|tag| recipe_tags.contains(tag)) {
            continue;
        }
        let revision = doc.revision.as_deref().unwrap_or("");
        let linked: Vec<Occurrence> = sql.exec(
            "SELECT ingredient_id,wording FROM ingredient_occurrences WHERE revision_id=? ORDER BY ordinal",
            vec![revision.into()],
        )?.to_array()?;
        if linked
            .iter()
            .any(|item| excluded_ids.contains(&item.ingredient_id))
        {
            continue;
        }
        if has_requested
            && (want.is_empty()
                || (unresolved && query.ingredient_mode.as_deref().unwrap_or("all") == "all"))
        {
            continue;
        }
        if !want.is_empty()
            && query.ingredient_mode.as_deref().unwrap_or("all") == "all"
            && want
                .iter()
                .any(|id| !linked.iter().any(|item| &item.ingredient_id == id))
        {
            continue;
        }
        if !want.is_empty()
            && query.ingredient_mode.as_deref() == Some("any")
            && !want
                .iter()
                .any(|id| linked.iter().any(|item| &item.ingredient_id == id))
        {
            continue;
        }
        found.push((doc, linked));
    }
    match query.sort.as_deref().unwrap_or("title") {
        "updated" => found.sort_by(|a, b| {
            let updated = |value: &Option<String>| {
                value
                    .as_deref()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .map(|date| date.timestamp_millis())
                    .unwrap_or_default()
            };
            updated(&b.0.revision_created_at)
                .cmp(&updated(&a.0.revision_created_at))
                .then_with(|| a.0.title.cmp(&b.0.title))
                .then_with(|| a.0.id.cmp(&b.0.id))
        }),
        "relevance" => {
            let needle = query.q.as_deref().unwrap_or("").to_lowercase();
            found.sort_by(|a, b| {
                (!a.0.title.to_lowercase().contains(&needle))
                    .cmp(&(!b.0.title.to_lowercase().contains(&needle)))
                    .then_with(|| a.0.title.to_lowercase().cmp(&b.0.title.to_lowercase()))
                    .then_with(|| a.0.id.cmp(&b.0.id))
            });
        }
        _ => found.sort_by(|a, b| {
            a.0.title
                .to_lowercase()
                .cmp(&b.0.title.to_lowercase())
                .then_with(|| a.0.id.cmp(&b.0.id))
        }),
    }
    let needle = query.q.as_deref().unwrap_or("").to_lowercase();
    Ok(found.into_iter().skip(query.offset.unwrap_or(0) as usize).take(query.limit.unwrap_or(50).min(200) as usize)
        .map(|(doc,linked)| {
            let matched: Vec<String> = linked.into_iter().filter(|item| if has_requested { want.contains(&item.ingredient_id) } else { !needle.is_empty() && normalize(&item.wording).contains(&normalize(&needle)) }).map(|item| item.wording).collect();
            let snippet = doc.body.chars().take(180).collect::<String>();
            json!({"id":doc.id,"title":doc.title,"tags":doc.tags,"matched_ingredients":matched,"snippet":snippet})
        }).collect())
}
