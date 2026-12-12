//! Structured search filters shared by native and Worker services.
use serde::Deserialize;

#[derive(Deserialize, Default)]
pub struct SearchQuery {
    pub q: Option<String>,
    pub ingredients: Option<String>,
    pub ingredient_mode: Option<String>,
    pub exclude_ingredients: Option<String>,
    pub tags: Option<String>,
    pub tag_mode: Option<String>,
    pub exclude_tags: Option<String>,
    pub min_servings: Option<u32>,
    pub max_servings: Option<u32>,
    pub has_image: Option<bool>,
    pub include_deleted: Option<bool>,
    pub updated_since: Option<String>,
    pub sort: Option<String>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

/// Validate the strict MCP query object before deserializing its filters.
pub fn parse_mcp_query(value: Option<&serde_json::Value>) -> Result<SearchQuery, String> {
    let Some(value) = value else {
        return Ok(SearchQuery::default());
    };
    let fields = value
        .as_object()
        .ok_or("query must be an object of named search filters")?;
    for (key, value) in fields {
        let valid = match key.as_str() {
            "q"
            | "ingredients"
            | "exclude_ingredients"
            | "tags"
            | "exclude_tags"
            | "updated_since" => value.is_string(),
            "ingredient_mode" | "tag_mode" => matches!(value.as_str(), Some("all" | "any")),
            "sort" => matches!(value.as_str(), Some("relevance" | "title" | "updated")),
            "min_servings" | "max_servings" | "limit" | "offset" => value.is_u64(),
            "has_image" | "include_deleted" => value.is_boolean(),
            _ => return Err(format!("unsupported search filter: {key}")),
        };
        if !valid {
            return Err(format!("invalid value for search filter: {key}"));
        }
    }
    serde_json::from_value(value.clone()).map_err(|error| format!("invalid arguments: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mcp_query_rejects_unknown_null_and_wrong_types() {
        assert!(parse_mcp_query(None).is_ok());
        assert!(parse_mcp_query(Some(&json!({"ingredients":"salt","limit":5}))).is_ok());
        for value in [
            json!({"unknown":1}),
            json!({"q":null}),
            json!({"limit":"5"}),
            json!({"tag_mode":"wrong"}),
        ] {
            assert!(parse_mcp_query(Some(&value)).is_err());
        }
    }
}
