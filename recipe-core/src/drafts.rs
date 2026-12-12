//! Portable draft request and response types shared by persistence backends.
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct DraftDocument {
    pub id: String,
    pub revision: i64,
    pub base_recipe_id: Option<String>,
    pub base_revision: Option<String>,
    pub document: serde_json::Value,
    pub updated_at: String,
}

#[derive(Deserialize)]
pub struct DraftWrite {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub expected_revision: Option<i64>,
    #[serde(default)]
    pub recipe_id: Option<String>,
    pub document: serde_json::Value,
}
