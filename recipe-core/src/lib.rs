//! Recipe data shared by transport, persistence and rendering.
use serde::{Deserialize, Serialize};
use unicode_casefold::UnicodeCaseFold;

pub mod authentication;
pub mod cover_prompt;
pub mod drafts;
pub mod mcp_protocol;
pub mod pdf_meta;
pub mod recipe_web;
pub mod scaling;
pub mod search;
pub mod validation;

pub fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub fn normalize(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .case_fold()
        .collect()
}

/// Iterate the cooking content, excluding a verified leading declaration block.
pub fn method_content(
    recipe: &cooklang::Recipe,
    has_declarations: bool,
) -> impl Iterator<Item = (Option<&str>, &cooklang::Content)> {
    recipe
        .sections
        .iter()
        .enumerate()
        .flat_map(move |(section_index, section)| {
            let mut title = section
                .name
                .as_deref()
                .filter(|name| !name.trim().is_empty());
            section
                .content
                .iter()
                .enumerate()
                .filter_map(move |(index, content)| {
                    if has_declarations && section_index == 0 && index == 0 {
                        return None;
                    }
                    let step_title = if matches!(content, cooklang::Content::Step(_)) {
                        title.take()
                    } else {
                        None
                    };
                    Some((step_title, content))
                })
        })
}

pub fn leading_declaration_block(
    parser: &cooklang::CooklangParser,
    body: &str,
    recipe: &cooklang::Recipe,
) -> Option<std::collections::HashMap<usize, String>> {
    let mut declarations = Vec::new();
    for line in body.lines().take_while(|line| !line.trim().is_empty()) {
        if line.trim() != line {
            return None;
        }
        let parsed = parser.parse(line).into_output()?;
        if parsed.sections.len() != 1
            || parsed.sections[0].name.is_some()
            || parsed.sections[0].content.len() != 1
            || parsed.ingredients.len() != 1
        {
            return None;
        }
        let cooklang::Content::Step(step) = &parsed.sections[0].content[0] else {
            return None;
        };
        let mut ingredient_index = None;
        let mut note = None;
        for item in &step.items {
            match item {
                cooklang::Item::Ingredient { index } if ingredient_index.is_none() => {
                    ingredient_index = Some(*index);
                }
                cooklang::Item::Text { value } if note.is_none() && is_prep_annotation(value) => {
                    let annotation = value.trim().strip_prefix(',')?.trim();
                    if !annotation.is_empty() {
                        note = Some(annotation.to_owned());
                    }
                }
                _ => return None,
            }
        }
        let source_ingredient = &parsed.ingredients[ingredient_index?];
        declarations.push((source_ingredient.display_name().into_owned(), note));
    }
    if declarations.len() < 2 {
        return None;
    }

    let first_step = match recipe.sections.first()?.content.first()? {
        cooklang::Content::Step(step) => step,
        cooklang::Content::Text(_) => return None,
    };
    let mut recipe_indices = Vec::new();
    for item in &first_step.items {
        match item {
            cooklang::Item::Ingredient { index } => recipe_indices.push(*index),
            cooklang::Item::Text { value } if is_prep_annotation(value) => {}
            _ => return None,
        }
    }
    if recipe_indices.len() != declarations.len() {
        return None;
    }

    let mut notes = std::collections::HashMap::new();
    for (index, (name, note)) in recipe_indices.into_iter().zip(declarations) {
        if recipe.ingredients.get(index)?.display_name() != name {
            return None;
        }
        notes.insert(index, note.unwrap_or_default());
    }
    Some(notes)
}

fn is_prep_annotation(value: &str) -> bool {
    let value = value.trim();
    let Some(note) = value.strip_prefix(',') else {
        return value.is_empty();
    };
    matches!(
        note.trim().to_ascii_lowercase().as_str(),
        "diced" | "sliced" | "minced" | "bone-in" | "chopped"
    )
}

pub fn format_quantity(quantity: &cooklang::quantity::Quantity) -> String {
    use cooklang::quantity::Value;

    let number = match quantity.value() {
        Value::Number(number) => format_quantity_number(number),
        Value::Range { start, end } => {
            format!(
                "{}-{}",
                format_quantity_number(start),
                format_quantity_number(end)
            )
        }
        Value::Text(_) => return quantity.to_string(),
    };
    match quantity.unit() {
        Some(unit) => format!("{number} {unit}"),
        None => number,
    }
}

pub fn format_quantity_number(number: &cooklang::quantity::Number) -> String {
    let value = number.value();
    // Four decimal places suppress floating point noise while keeping common
    // fractions useful; never round a nonzero amount all the way to zero.
    let rounded = format!("{value:.4}");
    let trimmed = rounded.trim_end_matches('0').trim_end_matches('.');
    if (trimmed == "0" || trimmed == "-0") && value != 0.0 {
        value.to_string()
    } else {
        trimmed.to_owned()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeReference {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageReference {
    pub r#ref: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DefiningIngredient {
    pub ingredient: String,
    pub category: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecipeDocument {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub revision_created_at: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub servings: u32,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub defining_ingredients: Option<Vec<DefiningIngredient>>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub references: Vec<RecipeReference>,
    #[serde(default)]
    pub notes: Option<String>,
    pub body: String,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub image: Option<ImageReference>,
    #[serde(default)]
    pub author_label: Option<String>,
}

#[derive(Deserialize)]
pub struct RecipeWrite {
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub servings: u32,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub defining_ingredients: Option<Vec<DefiningIngredient>>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub references: Vec<RecipeReference>,
    #[serde(default)]
    pub notes: Option<String>,
    pub body: String,
}

#[derive(Clone, Serialize)]
pub struct ScaledIngredient {
    pub name: String,
    pub quantity: Option<String>,
    pub note: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "text", rename_all = "snake_case")]
pub enum InstructionPart {
    Text(String),
    Ingredient(String),
    OptionalIngredient(String),
}

impl InstructionPart {
    pub fn text(&self) -> &str {
        match self {
            Self::Text(text) | Self::Ingredient(text) | Self::OptionalIngredient(text) => text,
        }
    }
}

fn serialize_instruction_text<S>(
    steps: &[Vec<InstructionPart>],
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.collect_seq(
        steps
            .iter()
            .map(|step| step.iter().map(InstructionPart::text).collect::<String>()),
    )
}

#[derive(Clone, Serialize)]
pub struct ScaledRecipe {
    pub id: String,
    pub title: String,
    pub description: String,
    pub base_servings: u32,
    pub servings: u32,
    pub tags: Vec<String>,
    pub image: Option<ImageReference>,
    pub ingredients: Vec<ScaledIngredient>,
    #[serde(skip)]
    pub gather_ingredients: Vec<GatherIngredient>,
    #[serde(skip)]
    pub print_method: Vec<PrintStep>,
    #[serde(serialize_with = "serialize_instruction_text")]
    pub instructions: Vec<Vec<InstructionPart>>,
    pub notes: Option<String>,
    pub source_url: Option<String>,
    pub references: Vec<RecipeReference>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct GatherIngredient {
    pub name: String,
    pub quantity: String,
    #[serde(skip)]
    pub amount_html: String,
    pub note: String,
    pub optional: bool,
    pub steps: Vec<usize>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PrintStep {
    pub number: Option<usize>,
    pub title: Option<String>,
    pub parts: Vec<InstructionPart>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scaled_recipe_serializes_plain_instructions_without_print_internals() {
        let recipe = ScaledRecipe {
            id: "recipe".into(),
            title: "Soup".into(),
            description: String::new(),
            base_servings: 2,
            servings: 2,
            tags: vec![],
            image: None,
            ingredients: vec![],
            gather_ingredients: vec![GatherIngredient {
                name: "salt".into(),
                quantity: "1 tsp".into(),
                amount_html: "<span>1 tsp</span>".into(),
                note: String::new(),
                optional: false,
                steps: vec![1],
            }],
            print_method: vec![],
            instructions: vec![vec![
                InstructionPart::Text("Add ".into()),
                InstructionPart::Ingredient("salt".into()),
                InstructionPart::Text(".".into()),
            ]],
            notes: None,
            source_url: None,
            references: vec![],
        };
        let result = serde_json::to_value(recipe).unwrap();
        assert_eq!(result["instructions"], json!(["Add salt."]));
        assert!(result.get("gather_ingredients").is_none());
        assert!(result.get("print_method").is_none());
    }

    #[test]
    fn recipe_document_preserves_mcp_defaults_and_reference_validation() {
        let value = json!({"title":"Soup","servings":2,"body":"Cook."});
        let document: RecipeDocument = serde_json::from_value(value).unwrap();
        assert!(document.references.is_empty());
        assert!(document.image.is_none());
        assert!(serde_json::from_value::<RecipeReference>(json!({
            "name": "Source", "extra": true
        }))
        .is_err());
    }
}
