//! Transport-independent JSON-RPC dispatch for an authenticated MCP caller.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

use crate::{
    add_alias, append_image_revision, append_state_revision, attach_image, discard_draft,
    generate_draft_cover, generate_recipe_cover, get_draft, get_draft_cover, get_ingredient,
    get_recipe, get_revision, list_drafts, list_ingredients, list_recipes, list_revisions,
    list_tags, merge_ingredient, publish_draft, remove_alias, rename_ingredient, save_draft,
    search_recipes, set_ingredient_categories, set_ingredient_countable, validate_recipe,
    AliasBody, ApiError, AttachImage, CallerIdentity, DraftWrite, GenerateDraftCover,
    GenerateRecipeCover, IngredientQuery, MergeBody, NameBody, RecipeService, SearchQuery,
    GENERATED_COVER_MIME, RECIPE_GUIDELINES,
};

// Keep the wire name, description, and required fields together. The enum makes
// dispatch exhaustive while this declaration also supplies the entire catalog.
macro_rules! define_tools {
    ($( $variant:ident => ($name:literal, $description:literal, $required:literal) ),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Tool { $( $variant ),+ }

        impl Tool {
            const ALL: &'static [Self] = &[$(Self::$variant),+];

            fn parse(name: &str) -> Option<Self> {
                match name { $( $name => Some(Self::$variant), )+ _ => None }
            }

            fn metadata(self) -> (&'static str, &'static str, &'static str) {
                match self { $( Self::$variant => ($name, $description, $required), )+ }
            }
        }
    };
}

define_tools! {
    SearchRecipes => ("search_recipes", "Search recipes using structured filters in query.", ""),
    ListRecipes => ("list_recipes", "List current recipes.", ""),
    GetRecipe => ("get_recipe", "Get a recipe by ID.", "id"),
    SaveDraft => ("save_draft", "Start or revise an owner-private draft. Existing drafts require id and expected_revision; use recipe_id to start an edit.", "document"),
    GetDraft => ("get_draft", "Read one of your private drafts.", "id"),
    ListDrafts => ("list_drafts", "List your private drafts.", ""),
    DiscardDraft => ("discard_draft", "Discard a draft using its expected_revision.", "id,expected_revision"),
    PublishDraft => ("publish_draft", "Validate and explicitly publish a draft using its expected_revision; optionally select its generated image_ref. Publishing consumes it. After success, share the returned public_url with the user.", "id,expected_revision"),
    GenerateCover => ("generate_cover", "By default make one cover attempt for a new dish unless the user opts out. Provide exactly one target: draft_id with expected_revision for a private candidate, or recipe_id with base_revision and optional replace for immediate attachment. Inspect a draft preview before explicitly publishing; if generation fails, report it and proceed without a cover when publication was requested.", ""),
    DeleteRecipe => ("delete_recipe", "Soft-delete a recipe using its current base_revision.", "id,base_revision"),
    RestoreRecipe => ("restore_recipe", "Restore a soft-deleted recipe using its current base_revision.", "id,base_revision"),
    ListRevisions => ("list_revisions", "List a recipe's immutable revisions.", "id"),
    GetRevision => ("get_revision", "Get one immutable recipe revision.", "id,revision"),
    RestoreRevision => ("restore_revision", "Restore a historical revision as a new current revision; base_revision is required.", "id,revision,base_revision"),
    AttachImage => ("attach_image", "Attach or replace an uploaded image, requiring base_revision.", "id,base_revision,image_ref"),
    DetachImage => ("detach_image", "Detach the image, requiring base_revision.", "id,base_revision"),
    ListIngredients => ("list_ingredients", "List canonical ingredients with aliases and merged names. Recommended: omit q and queries to return all ingredients; alternatively search names with q or multiple queries (union).", ""),
    GetIngredient => ("get_ingredient", "Get ingredient details and linked recipes.", "id"),
    AddIngredientAlias => ("add_ingredient_alias", "Add an alias to an ingredient.", "id,alias"),
    RemoveIngredientAlias => ("remove_ingredient_alias", "Remove an ingredient alias.", "id,alias"),
    RenameIngredient => ("rename_ingredient", "Rename a canonical ingredient.", "id,name"),
    SetIngredientCountable => ("set_ingredient_countable", "Mark whether an ingredient is countable (bought and counted in pieces, such as onion, carrot, egg or garlic clove; not sugar or flour). Validation warns when a countable ingredient is given by weight only, without a natural-unit note.", "id,countable"),
    SetIngredientCategories => ("set_ingredient_categories", "Replace an ingredient's categories, which group it on the public ingredients page. Give one or more category keys (usually one); an empty list removes them. Validation warns about ingredients without a category.", "id,categories"),
    MergeIngredients => ("merge_ingredients", "Merge this ingredient into a survivor. The survivor keeps the categories of both.", "id,survivor"),
    ListTags => ("list_tags", "List tags with recipe counts.", ""),
    ValidateRecipe => ("validate_recipe", "Dry-run Cooklang validation and print-fit check without saving.", "title,servings,body"),
    GetGuidelines => ("get_guidelines", "Get recipe-writing guidelines. Read before drafting. Workflow: read guidelines, save a draft, read it back and validate, then explicitly publish.", ""),
}

impl Tool {
    // Hints describe all supported argument variants, not just the safest path.
    fn annotations(self) -> Value {
        use Tool::*;
        let (read_only, destructive, idempotent, open_world) = match self {
            SearchRecipes | ListRecipes | GetRecipe | GetDraft | ListDrafts | ListRevisions
            | GetRevision | ListIngredients | GetIngredient | ListTags | ValidateRecipe
            | GetGuidelines => (true, false, true, false),
            // Draft edits overwrite unversioned draft data; publishing consumes the draft
            // and its unselected cover candidates. Neither has an undo operation.
            SaveDraft => (false, true, false, false),
            DiscardDraft | PublishDraft | MergeIngredients => (false, true, true, false),
            GenerateCover => (false, false, false, true),
            RenameIngredient => (false, false, false, false),
            DeleteRecipe
            | RestoreRecipe
            | RestoreRevision
            | AttachImage
            | DetachImage
            | AddIngredientAlias
            | RemoveIngredientAlias
            | SetIngredientCountable
            | SetIngredientCategories => (false, false, true, false),
        };
        json!({
            "readOnlyHint": read_only,
            "destructiveHint": destructive,
            "idempotentHint": idempotent,
            "openWorldHint": open_world
        })
    }
}

fn tools() -> Value {
    Value::Array(
        Tool::ALL
            .iter()
            .map(|&tool| {
                let (name, description, required) = tool.metadata();
                let required: Vec<&str> = required.split(',').filter(|s| !s.is_empty()).collect();
                let title = name
                    .split('_')
                    .map(|word| {
                        let mut chars = word.chars();
                        chars
                            .next()
                            .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                            .unwrap_or_default()
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                json!({
                    "name": name,
                    "title": title,
                    "description": description,
                    "inputSchema": tool_schema(tool, &required),
                    "annotations": tool.annotations()
                })
            })
            .collect(),
    )
}

fn tool_schema(tool: Tool, required: &[&str]) -> Value {
    let references = json!({"type":"array","description":"Credits: name and optional HTTP(S) url or published recipe_id.","items":{"type":"object","properties":{"name":{"type":"string"},"url":{"type":["string","null"]},"recipe_id":{"type":["string","null"]}},"required":["name"],"additionalProperties":false}});
    let defining_ingredients = json!({"type":["array","null"],"description":"Explicit defining ingredients and shared browse categories; null means unreviewed, [] means reviewed with none. Ingredient must occur in the Cooklang body.","items":{"type":"object","properties":{"ingredient":{"type":"string"},"category":{"type":"string"}},"required":["ingredient","category"],"additionalProperties":false}});
    let recipe_fields = json!({
        "id":{"type":"string"},
        "recipe_id":{"type":"string","description":"Published recipe ID to start an edit draft."},
        "expected_revision":{"type":"integer"},
        "document":{"type":"object","description":"Draft fields; incomplete documents are allowed.","properties":{"defining_ingredients":defining_ingredients}},
        "revision":{"type":"string"},
        "base_revision":{"type":"string"},
        "slug":{"type":"string","description":"Optional readable URL segment (lowercase letters, digits, single dashes). Defaults to the title; unique across recipes and drafts, never reused or suffixed; stays fixed once assigned."},
        "title":{"type":"string"},
        "description":{"type":"string"},
        "servings":{"type":"integer","minimum":1},
        "body":{"type":"string"},
        "tags":{"type":"array","items":{"type":"string"}},
        "source_url":{"type":["string","null"],"format":"uri"},
        "references":references,
        "notes":{"type":["string","null"]},
        "path":{"type":"string"},
        "image_ref":{"type":"string"},
        "draft_id":{"type":"string"},
        "dish_description":{"type":"string","description":"Short description of the finished dish."},
        "replace":{"type":"boolean","default":false},
        "alias":{"type":"string"},
        "name":{"type":"string"},
        "survivor":{"type":"string"},
        "countable":{"type":"boolean","description":"Whether the ingredient is bought and counted in pieces."},
        "categories":{
            "type":"array",
            "items":{"type":"string","enum":crate::ingredient_categories::CATEGORIES.iter().map(|category| category.key).collect::<Vec<_>>()},
            "description":format!("Category keys: {}.", crate::ingredient_categories::describe())
        }
    });
    let search_filters = json!({
        "q":{"type":"string","description":"Substring search across title, description, notes and body."},
        "ingredients":{"type":"string","description":"Comma-separated canonical IDs, names or aliases."},
        "ingredient_mode":{"type":"string","enum":["all","any"]},
        "exclude_ingredients":{"type":"string","description":"Comma-separated canonical IDs, names or aliases to exclude."},
        "tags":{"type":"string","description":"Comma-separated tags."},
        "tag_mode":{"type":"string","enum":["all","any"]},
        "exclude_tags":{"type":"string","description":"Comma-separated tags to exclude."},
        "min_servings":{"type":"integer","minimum":1},
        "max_servings":{"type":"integer","minimum":1},
        "has_image":{"type":"boolean"},
        "include_deleted":{"type":"boolean","default":false},
        "updated_since":{"type":"string","format":"date-time"},
        "sort":{"type":"string","enum":["relevance","title","updated"]},
        "limit":{"type":"integer","minimum":1,"maximum":200},
        "offset":{"type":"integer","minimum":0}
    });
    match tool {
        Tool::SearchRecipes => json!({
            "type":"object",
            "properties":{"query":{
                "type":"object",
                "description":"Optional search filters; comma-separated list filters use strings.",
                "properties":search_filters,
                "additionalProperties":false
            }},
            "additionalProperties":false
        }),
        Tool::ValidateRecipe => json!({
            "type":"object",
            "properties":{
                "slug":{"type":["string","null"],"description":"Optional explicit slug to check; defaults to the one derived from the title."},
                "recipe_id":{"type":["string","null"],"description":"Existing recipe being edited, so its own slug is not a conflict."},
                "draft_id":{"type":["string","null"],"description":"Draft being validated, so its own slug is not a conflict; a draft of an existing recipe also implies its recipe_id."},
                "title":{"type":"string"},
                "description":{"type":"string"},
                "servings":{"type":"integer","minimum":1},
                "tags":{"type":"array","items":{"type":"string"}},
                "defining_ingredients":defining_ingredients,
                "notes":{"type":["string","null"]},
                "source_url":{"type":["string","null"],"format":"uri"},
                "references":references,
                "image_ref":{"type":["string","null"],"description":"Optional opaque uploaded image ref to validate as the candidate attachment."},
                "body":{"type":"string"},
                "target_servings":{"type":"integer","minimum":1,"maximum":1000,"description":"Optional servings count for the non-mutating scaled preview; defaults to servings."}
            },
            "required":["title","servings","body"],
            "additionalProperties":false
        }),
        Tool::GenerateCover => json!({
            "type":"object",
            "properties":{
                "draft_id":{"type":"string"},
                "expected_revision":{"type":"integer","minimum":1},
                "recipe_id":{"type":"string"},
                "base_revision":{"type":"string"},
                "replace":{"type":"boolean","default":false},
                "dish_description":{"type":"string","description":"Short finished-dish description, at most 500 Unicode characters.","minLength":1,"maxLength":500}
            },
            "required":["dish_description"],
            "oneOf":[
                {"required":["draft_id","expected_revision"],"not":{"anyOf":[{"required":["recipe_id"]},{"required":["base_revision"]},{"required":["replace"]}]}},
                {"required":["recipe_id","base_revision"],"not":{"anyOf":[{"required":["draft_id"]},{"required":["expected_revision"]}]}}
            ],
            "additionalProperties":false
        }),
        Tool::ListIngredients => json!({
            "type":"object",
            "properties":{
                "q":{"type":"string","description":"Search canonical names, aliases and merged names."},
                "queries":{"type":"array","minItems":1,"items":{"type":"string"},"description":"Return the union of matches for these terms; cannot be combined with q."}
            },
            "additionalProperties":false
        }),
        Tool::ListRecipes
        | Tool::GetRecipe
        | Tool::SaveDraft
        | Tool::GetDraft
        | Tool::ListDrafts
        | Tool::DiscardDraft
        | Tool::PublishDraft
        | Tool::DeleteRecipe
        | Tool::RestoreRecipe
        | Tool::ListRevisions
        | Tool::GetRevision
        | Tool::RestoreRevision
        | Tool::AttachImage
        | Tool::DetachImage
        | Tool::GetIngredient
        | Tool::AddIngredientAlias
        | Tool::RemoveIngredientAlias
        | Tool::RenameIngredient
        | Tool::SetIngredientCountable
        | Tool::SetIngredientCategories
        | Tool::MergeIngredients
        | Tool::ListTags
        | Tool::GetGuidelines => json!({
            "type":"object",
            "properties":recipe_fields,
            "required":required,
            "additionalProperties":true
        }),
    }
}

fn arguments<T: DeserializeOwned>(args: &Value) -> Result<T, String> {
    serde_json::from_value(args.clone()).map_err(|error| format!("invalid arguments: {error}"))
}

fn draft_arguments(args: &Value) -> Result<DraftWrite, String> {
    let mut normalized = args.clone();
    let object = normalized
        .as_object_mut()
        .ok_or_else(|| "invalid arguments: expected an object".to_owned())?;
    let document = object
        .entry("document")
        .or_insert_with(|| Value::Object(Default::default()));
    let document = document
        .as_object_mut()
        .ok_or_else(|| "invalid arguments: document must be an object".to_owned())?;
    for field in [
        "slug",
        "title",
        "description",
        "servings",
        "tags",
        "source_url",
        "references",
        "notes",
        "body",
    ] {
        if let Some(value) = args.get(field) {
            document.insert(field.to_owned(), value.clone());
        }
    }
    arguments(&normalized)
}

fn required_text<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing required argument: {key}"))
}

fn json_text(value: impl Serialize) -> Result<String, String> {
    serde_json::to_string(&value).map_err(|_| "could not encode the tool result".into())
}

fn service_error(error: ApiError) -> String {
    json_text(&error).unwrap_or(error.message)
}

fn result_text<T: Serialize>(result: Result<T, ApiError>) -> Result<String, String> {
    json_text(result.map_err(service_error)?)
}

fn add_public_links(service: &RecipeService, value: &mut Value) {
    let (Some(base), Some(id)) = (
        service.public_base_url.as_ref(),
        value
            .get("slug")
            .and_then(Value::as_str)
            .or_else(|| value.get("id").and_then(Value::as_str)),
    ) else {
        return;
    };
    if value.get("deleted").and_then(Value::as_bool) == Some(true) {
        return;
    }
    let mut url = base.clone();
    if let Ok(mut segments) = url.path_segments_mut() {
        segments.pop_if_empty().push("recipes").push(id);
    } else {
        return;
    }
    let public_url = url.to_string();
    url.path_segments_mut()
        .expect("HTTP URL")
        .pop()
        .push(&format!("{id}.pdf"));
    let object = value.as_object_mut().expect("recipe object");
    object.insert("public_url".into(), public_url.into());
    object.insert("pdf_url".into(), url.to_string().into());
}

fn linked_recipe(service: &RecipeService, recipe: impl Serialize) -> Result<Value, String> {
    let mut value = serde_json::to_value(recipe).map_err(|_| "could not encode the tool result")?;
    add_public_links(service, &mut value);
    Ok(value)
}

fn search_query(value: Option<&Value>) -> Result<SearchQuery, String> {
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
    arguments(value)
}

fn ingredient_query(args: &Value) -> Result<IngredientQuery, String> {
    let fields = args
        .as_object()
        .ok_or("ingredient-list arguments must be an object")?;
    if let Some(key) = fields
        .keys()
        .find(|key| !matches!(key.as_str(), "q" | "queries"))
    {
        return Err(format!("unsupported ingredient-list parameter: {key}"));
    }
    let q = args
        .get("q")
        .map(|value| value.as_str().ok_or("q must be a string"))
        .transpose()?;
    let queries = args
        .get("queries")
        .map(|value| {
            let values = value
                .as_array()
                .ok_or("queries must be an array of strings")?;
            if values.is_empty() {
                return Err("queries must not be empty");
            }
            values
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .ok_or("queries must be an array of strings")
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    if q.is_some() && queries.is_some() {
        return Err("q and queries cannot be combined".into());
    }
    Ok(IngredientQuery {
        q: q.map(str::to_owned),
        queries,
    })
}

async fn invoke(
    service: &RecipeService,
    caller: &CallerIdentity,
    tool: Tool,
    args: &Value,
) -> Result<Vec<Value>, String> {
    let id = || required_text(args, "id");
    let base = || required_text(args, "base_revision");
    match tool {
        Tool::GetGuidelines => Ok(RECIPE_GUIDELINES.into()),
        Tool::SaveDraft => result_text(save_draft(service, caller, draft_arguments(args)?).await),
        Tool::GetDraft => result_text(get_draft(service, caller, id()?).await),
        Tool::ListDrafts => result_text(list_drafts(service, caller).await),
        Tool::DiscardDraft => {
            discard_draft(service, caller, id()?, arguments(args)?)
                .await
                .map_err(service_error)?;
            Ok(String::new())
        }
        Tool::PublishDraft => {
            let saved = publish_draft(service, caller, id()?, arguments(args)?).await.map_err(service_error)?;
            json_text(json!({"recipe": linked_recipe(service, saved.recipe)?, "warnings": saved.warnings}))
        }
        Tool::SearchRecipes => {
            let mut found = search_recipes(service, search_query(args.get("query"))?).await.map_err(service_error)?;
            if service.public_base_url.is_some() {
                let public = list_recipes(service).await.map_err(service_error)?;
                for item in &mut found {
                    if public.iter().any(|recipe| recipe.id.as_deref() == item.get("id").and_then(Value::as_str)) {
                        add_public_links(service, item);
                    }
                }
            }
            json_text(found)
        }
        Tool::ListRecipes => {
            let recipes = list_recipes(service).await.map_err(service_error)?;
            json_text(recipes.into_iter().map(|recipe| linked_recipe(service, recipe)).collect::<Result<Vec<_>, _>>()?)
        }
        Tool::GetRecipe => {
            let recipe = get_recipe(service, id()?).await.map_err(service_error)?;
            json_text(linked_recipe(service, recipe)?)
        }
        Tool::DeleteRecipe | Tool::RestoreRecipe | Tool::RestoreRevision => result_text(
            append_state_revision(
                service,
                caller,
                id()?,
                base()?,
                tool == Tool::DeleteRecipe,
                if tool == Tool::RestoreRevision {
                    Some(required_text(args, "revision")?)
                } else {
                    None
                },
            )
            .await,
        ),
        Tool::ListRevisions => result_text(list_revisions(service, id()?).await),
        Tool::GetRevision => {
            result_text(get_revision(service, id()?, required_text(args, "revision")?).await)
        }
        Tool::AttachImage => result_text(
            attach_image(
                service,
                caller,
                id()?,
                AttachImage {
                    base_revision: base()?.into(),
                    image_ref: required_text(args, "image_ref")?.into(),
                },
            )
            .await,
        ),
        Tool::DetachImage => {
            result_text(append_image_revision(service, caller, id()?, base()?, None).await)
        }
        Tool::ListIngredients => {
            result_text(list_ingredients(service, ingredient_query(args)?).await)
        }
        Tool::GetIngredient => result_text(get_ingredient(service, id()?).await),
        Tool::AddIngredientAlias => {
            add_alias(
                service,
                caller,
                id()?,
                AliasBody {
                    alias: required_text(args, "alias")?.into(),
                },
            )
            .await
            .map_err(service_error)?;
            Ok(String::new())
        }
        Tool::RemoveIngredientAlias => {
            remove_alias(service, caller, id()?, required_text(args, "alias")?)
                .await
                .map_err(service_error)?;
            Ok(String::new())
        }
        Tool::RenameIngredient => {
            rename_ingredient(
                service,
                caller,
                id()?,
                NameBody {
                    name: required_text(args, "name")?.into(),
                },
            )
            .await
            .map_err(service_error)?;
            Ok(String::new())
        }
        Tool::SetIngredientCountable => {
            let countable = args
                .get("countable")
                .and_then(Value::as_bool)
                .ok_or_else(|| "countable must be a boolean".to_owned())?;
            set_ingredient_countable(service, caller, id()?, countable)
                .await
                .map_err(service_error)?;
            Ok(String::new())
        }
        Tool::SetIngredientCategories => {
            let categories = args
                .get("categories")
                .and_then(Value::as_array)
                .and_then(|items| {
                    items
                        .iter()
                        .map(|item| item.as_str().map(str::to_owned))
                        .collect::<Option<Vec<_>>>()
                })
                .ok_or_else(|| "categories must be an array of strings".to_owned())?;
            let categories = set_ingredient_categories(service, caller, id()?, &categories)
                .await
                .map_err(service_error)?;
            Ok(json!({"categories": categories}).to_string())
        }
        Tool::MergeIngredients => {
            merge_ingredient(
                service,
                caller,
                id()?,
                MergeBody {
                    survivor: required_text(args, "survivor")?.into(),
                },
            )
            .await
            .map_err(service_error)?;
            Ok(String::new())
        }
        Tool::ListTags => result_text(list_tags(service).await),
        Tool::ValidateRecipe => result_text(validate_recipe(service, arguments(args)?).await),
        Tool::GenerateCover => return invoke_generate_cover(service, caller, args).await,
    }
    .map(|text| vec![text_content(text)])
}

async fn invoke_generate_cover(
    service: &RecipeService,
    caller: &CallerIdentity,
    args: &Value,
) -> Result<Vec<Value>, String> {
    let fields = args
        .as_object()
        .ok_or("generate_cover arguments must be an object")?;
    let has = |key| fields.contains_key(key);
    let allowed = [
        "draft_id",
        "expected_revision",
        "recipe_id",
        "base_revision",
        "replace",
        "dish_description",
    ];
    if let Some(field) = fields
        .keys()
        .find(|field| !allowed.contains(&field.as_str()))
    {
        return Err(format!("unsupported generate_cover argument: {field}"));
    }
    if has("draft_id") == has("recipe_id") {
        return Err("provide exactly one target: draft_id or recipe_id".into());
    }
    let dish = args["dish_description"]
        .as_str()
        .filter(|dish| {
            !dish.trim().is_empty()
                && dish.chars().count() <= crate::cover::MAX_DISH_DESCRIPTION_CHARS
        })
        .ok_or("dish_description must be a non-empty string of at most 500 characters")?;
    if has("draft_id") {
        if has("base_revision") || has("replace") {
            return Err("draft and published recipe targets are mutually exclusive".into());
        }
        let id = args["draft_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("draft_id must be a non-empty string")?;
        let expected_revision = args["expected_revision"]
            .as_i64()
            .filter(|revision| *revision > 0)
            .ok_or("draft target requires a positive expected_revision")?;
        let candidate = generate_draft_cover(
            service,
            caller,
            id,
            GenerateDraftCover {
                expected_revision,
                dish_description: dish.into(),
            },
        )
        .await
        .map_err(service_error)?;
        // Look up the image with the same caller and draft for the inline preview.
        let image = get_draft_cover(service, caller, id, &candidate.image_ref)
            .await
            .map_err(|_| "could not retrieve authenticated cover preview")?;
        if image.len() > 5 * 1024 * 1024 {
            return Err("cover preview exceeds the 5 MiB MCP limit".into());
        }
        if image.is_empty() {
            return Err("cover preview is empty".into());
        }
        Ok(vec![
            text_content(json_text(candidate)?),
            json!({"type":"image","data":STANDARD.encode(image),"mimeType":GENERATED_COVER_MIME}),
        ])
    } else {
        if has("expected_revision") {
            return Err("draft and published recipe targets are mutually exclusive".into());
        }
        let id = args["recipe_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("recipe_id must be a non-empty string")?;
        let base_revision = args["base_revision"]
            .as_str()
            .filter(|revision| !revision.is_empty())
            .ok_or("published recipe target requires base_revision")?;
        let replace = match args.get("replace") {
            None => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => return Err("replace must be a boolean".into()),
        };
        let text = result_text(
            generate_recipe_cover(
                service,
                caller,
                id,
                GenerateRecipeCover {
                    base_revision: base_revision.into(),
                    dish_description: dish.into(),
                    replace,
                },
            )
            .await,
        )?;
        Ok(vec![text_content(text)])
    }
}

fn text_content(text: String) -> Value {
    json!({"type":"text","text":text})
}

const GUIDELINES_URI: &str = "recipe://guidelines";
const INSTRUCTIONS: &str = include_str!("../guidelines/mcp-instructions.txt");

pub(crate) fn known_tool(name: &str) -> bool {
    Tool::parse(name).is_some()
}

/// Dispatch a decoded message after the transport has authenticated the caller.
/// Notifications have no response.
pub(crate) async fn handle(
    service: &RecipeService,
    caller: &CallerIdentity,
    message: Value,
) -> Option<Value> {
    let id = message.get("id")?;
    let params = &message["params"];
    let error =
        |code, message| json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}});
    let result = match message["method"].as_str() {
        Some("initialize") => json!({
            "protocolVersion":negotiate_protocol(params.get("protocolVersion")),
            "capabilities":{"tools":{"listChanged":false},"resources":{"subscribe":false,"listChanged":false}},
            "instructions":INSTRUCTIONS,
            "serverInfo":{"name":"recipe-mcp","version":"0.1.0"}
        }),
        Some("server/discover") => json!({
            "supportedVersions": supported_protocols(),
            "capabilities":{"tools":{"listChanged":false},"resources":{"subscribe":false,"listChanged":false}},
            "instructions":INSTRUCTIONS
        }),
        Some("ping") => json!({}),
        Some("tools/list") => json!({"tools":tools()}),
        Some("resources/list") => {
            json!({"resources":[{"uri":GUIDELINES_URI,"name":"Recipe writing guidelines","mimeType":"text/markdown","description":"Required authoring guidance; read before creating or updating recipes."}]})
        }
        Some("resources/read") if params["uri"] == GUIDELINES_URI => {
            json!({"contents":[{"uri":GUIDELINES_URI,"mimeType":"text/markdown","text":RECIPE_GUIDELINES}]})
        }
        Some("resources/read") => return Some(error(-32602, "unknown resource URI")),
        Some("tools/call") => {
            let name = params["name"].as_str().unwrap_or("");
            let empty = json!({});
            let args = params.get("arguments").unwrap_or(&empty);
            let content = match Tool::parse(name) {
                Some(tool) => invoke(service, caller, tool, args).await,
                None => Err(format!("unknown tool: {name}")),
            };
            match content {
                Ok(content) => json!({"content":content}),
                Err(error) => json!({"content":[text_content(error)],"isError":true}),
            }
        }
        _ => return Some(error(-32601, "method not found")),
    };
    if let Some((method, version)) = handshake_version(&message, &result) {
        tracing::info!(
            method,
            protocol_version = version,
            "MCP handshake completed"
        );
    }
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

// Only log server-selected or validated, supported versions, never client payloads.
fn handshake_version(message: &Value, result: &Value) -> Option<(&'static str, &'static str)> {
    match message["method"].as_str()? {
        "initialize" => {
            let version = result["protocolVersion"].as_str()?;
            PROTOCOLS
                .iter()
                .find(|(v, era)| *v == version && *era == ProtocolEra::Legacy)
                .map(|(v, _)| ("initialize", *v))
        }
        "server/discover" => {
            let version = message
                .pointer("/params/_meta/io.modelcontextprotocol~1protocolVersion")?
                .as_str()?;
            PROTOCOLS
                .iter()
                .find(|(v, era)| *v == version && *era == ProtocolEra::Modern)
                .map(|(v, _)| ("server/discover", *v))
        }
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProtocolEra {
    Modern,
    Legacy,
}

// Modern requests carry metadata on every POST; legacy versions use initialize.
// Order within each era is newest first for legacy fallback and discovery.
const PROTOCOLS: &[(&str, ProtocolEra)] = &[
    ("2026-07-28", ProtocolEra::Modern),
    ("2025-11-25", ProtocolEra::Legacy),
    ("2025-06-18", ProtocolEra::Legacy),
    ("2025-03-26", ProtocolEra::Legacy),
    ("2024-11-05", ProtocolEra::Legacy),
];

pub(crate) fn protocol_era(version: &str) -> Option<ProtocolEra> {
    PROTOCOLS
        .iter()
        .find(|(v, _)| *v == version)
        .map(|(_, era)| *era)
}

pub(crate) fn supported_protocols() -> Vec<&'static str> {
    PROTOCOLS.iter().map(|(version, _)| *version).collect()
}

fn negotiate_protocol(requested: Option<&Value>) -> &'static str {
    let legacy = || {
        PROTOCOLS
            .iter()
            .filter(|(_, era)| *era == ProtocolEra::Legacy)
    };
    requested
        .and_then(Value::as_str)
        .and_then(|version| {
            legacy()
                .find(|(supported, _)| *supported == version)
                .map(|(version, _)| *version)
        })
        .unwrap_or_else(|| legacy().next().expect("at least one legacy protocol").0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{authorize_secret, configure_tokens, database, FileImageStorage};
    use std::sync::Arc;

    async fn service(
        dir: &std::path::Path,
        generator: Option<crate::cover::Generator>,
    ) -> RecipeService {
        let pool = database::connect(&dir.join("recipes.sqlite"))
            .await
            .unwrap();
        database::migrate(&pool).await.unwrap();
        configure_tokens(
            &pool,
            &["cook:owner-secret".into(), "cook:other-secret".into()],
        )
        .await
        .unwrap();
        RecipeService::new(
            pool,
            Arc::new(FileImageStorage::new(dir.join("images"))),
            generator.map(Arc::new),
        )
    }

    async fn caller(service: &RecipeService, secret: &'static str) -> CallerIdentity {
        authorize_secret(service, secret.strip_prefix("Bearer ").unwrap())
            .await
            .unwrap()
    }

    async fn rpc(
        service: &RecipeService,
        caller: &CallerIdentity,
        method: &str,
        params: Value,
    ) -> Value {
        let response = handle(
            service,
            caller,
            json!({"jsonrpc":"2.0","id":"request-1","method":method,"params":params}),
        )
        .await
        .unwrap();
        assert_eq!(response["id"], "request-1");
        assert_eq!(response["jsonrpc"], "2.0");
        response
    }

    async fn tool(
        service: &RecipeService,
        caller: &CallerIdentity,
        name: &str,
        args: Value,
    ) -> Value {
        rpc(
            service,
            caller,
            "tools/call",
            json!({"name":name,"arguments":args}),
        )
        .await["result"]
            .clone()
    }

    fn result_json(result: &Value) -> Value {
        assert_ne!(result["isError"], true, "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    #[test]
    fn reference_schema_is_consistent_for_authoring_and_validation() {
        let draft = tool_schema(Tool::SaveDraft, &["document"]);
        let validation = tool_schema(Tool::ValidateRecipe, &["title", "servings", "body"]);
        assert_eq!(
            draft["properties"]["references"],
            validation["properties"]["references"]
        );
        assert_eq!(
            validation["properties"]["references"]["items"]["required"],
            json!(["name"])
        );
    }

    #[tokio::test]
    async fn protocol_negotiation_and_discovery_work_without_a_transport() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path(), None).await;
        let owner = caller(&service, "Bearer owner-secret").await;

        for (version, _) in PROTOCOLS
            .iter()
            .filter(|(_, era)| *era == ProtocolEra::Legacy)
        {
            let initialized = rpc(
                &service,
                &owner,
                "initialize",
                json!({"protocolVersion":version}),
            )
            .await;
            assert_eq!(&initialized["result"]["protocolVersion"], *version);
            assert_eq!(initialized["result"]["instructions"], INSTRUCTIONS);
        }
        assert_eq!(
            rpc(
                &service,
                &owner,
                "initialize",
                json!({"protocolVersion":"future"})
            )
            .await["result"]["protocolVersion"],
            "2025-11-25"
        );
        assert!(handle(
            &service,
            &owner,
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .await
        .is_none());

        let listed = rpc(&service, &owner, "tools/list", json!({})).await;
        let catalog = listed["result"]["tools"].as_array().unwrap();
        assert_eq!(catalog.len(), 27);
        let mut names = std::collections::HashSet::new();
        for (entry, tool) in catalog.iter().zip(Tool::ALL) {
            let name = entry["name"].as_str().unwrap();
            assert!(names.insert(name), "duplicate tool name: {name}");
            assert_eq!(Tool::parse(name), Some(*tool));
            assert!(!entry["title"].as_str().unwrap().is_empty());
            let hints = &entry["annotations"];
            for field in [
                "readOnlyHint",
                "destructiveHint",
                "idempotentHint",
                "openWorldHint",
            ] {
                assert!(hints[field].is_boolean(), "{name}: missing {field}");
            }
            let read_only = matches!(
                tool,
                Tool::SearchRecipes
                    | Tool::ListRecipes
                    | Tool::GetRecipe
                    | Tool::GetDraft
                    | Tool::ListDrafts
                    | Tool::ListRevisions
                    | Tool::GetRevision
                    | Tool::ListIngredients
                    | Tool::GetIngredient
                    | Tool::ListTags
                    | Tool::ValidateRecipe
                    | Tool::GetGuidelines
            );
            assert_eq!(hints["readOnlyHint"], read_only, "{name}");
            assert_eq!(
                hints["idempotentHint"],
                !matches!(
                    tool,
                    Tool::SaveDraft | Tool::GenerateCover | Tool::RenameIngredient
                ),
                "{name}"
            );
            assert_eq!(
                hints["openWorldHint"],
                *tool == Tool::GenerateCover,
                "{name}"
            );
            assert_eq!(
                hints["destructiveHint"],
                matches!(
                    tool,
                    Tool::SaveDraft
                        | Tool::DiscardDraft
                        | Tool::PublishDraft
                        | Tool::MergeIngredients
                ),
                "{name}"
            );
        }
        assert!(!catalog.iter().any(|tool| tool["name"] == "upload_image"));
        let removed = tool(
            &service,
            &owner,
            "upload_image",
            json!({"path":"/not-read.jpg"}),
        )
        .await;
        assert_eq!(removed["isError"], true);
        assert_eq!(removed["content"][0]["text"], "unknown tool: upload_image");

        let resource = rpc(
            &service,
            &owner,
            "resources/read",
            json!({"uri":GUIDELINES_URI}),
        )
        .await;
        let guidelines = tool(&service, &owner, "get_guidelines", json!({})).await;
        assert_eq!(
            resource["result"]["contents"][0]["text"],
            guidelines["content"][0]["text"]
        );
        assert_eq!(
            guidelines["content"][0]["text"],
            include_str!("../guidelines/recipe-writing.md")
        );
        let error = rpc(
            &service,
            &owner,
            "resources/read",
            json!({"uri":"recipe://unknown"}),
        )
        .await;
        assert_eq!(error["error"]["code"], -32602);
    }

    #[test]
    fn handshake_logging_uses_selected_supported_versions_only() {
        assert_eq!(
            handshake_version(
                &json!({"method":"initialize","params":{"protocolVersion":"secret"}}),
                &json!({"protocolVersion":"2025-11-25"})
            ),
            Some(("initialize", "2025-11-25"))
        );
        assert_eq!(
            handshake_version(
                &json!({"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}),
                &json!({})
            ),
            Some(("server/discover", "2026-07-28"))
        );
        assert_eq!(
            handshake_version(
                &json!({"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"secret"}}}),
                &json!({})
            ),
            None
        );
    }

    #[tokio::test]
    async fn drafts_use_the_authenticated_token_for_ownership_and_attribution() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path(), None).await;
        let owner = caller(&service, "Bearer owner-secret").await;
        let other = caller(&service, "Bearer other-secret").await;
        let draft = result_json(&tool(
            &service,
            &owner,
            "save_draft",
            json!({"document":{"title":"Soup","servings":2,"body":"Heat @water{1%l}.","author_label":"forged"}}),
        ).await);
        let id = &draft["id"];
        assert_eq!(
            result_json(&tool(&service, &other, "list_drafts", json!({})).await),
            json!([])
        );
        assert_eq!(
            tool(&service, &other, "get_draft", json!({"id":id})).await["isError"],
            true
        );
        let publish = json!({"id":id,"expected_revision":draft["revision"]});
        assert_eq!(
            tool(&service, &other, "publish_draft", publish.clone()).await["isError"],
            true
        );
        assert_eq!(
            result_json(&tool(&service, &owner, "get_draft", json!({"id":id})).await),
            draft
        );
        let published = result_json(&tool(&service, &owner, "publish_draft", publish).await);
        assert_eq!(published["recipe"]["author_label"], "cook");
        assert_eq!(
            result_json(&tool(&service, &owner, "list_drafts", json!({})).await),
            json!([])
        );
        let hits = result_json(
            &tool(
                &service,
                &other,
                "search_recipes",
                json!({"query":{"ingredients":"water","min_servings":2,"has_image":false}}),
            )
            .await,
        );
        assert_eq!(hits[0]["id"], published["recipe"]["id"]);
        let invalid = tool(
            &service,
            &owner,
            "search_recipes",
            json!({"query":{"unknown":true}}),
        )
        .await;
        assert_eq!(invalid["isError"], true);
    }

    #[tokio::test]
    async fn save_draft_applies_top_level_recipe_fields() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path(), None).await;
        let owner = caller(&service, "Bearer owner-secret").await;
        let draft = result_json(
            &tool(
                &service,
                &owner,
                "save_draft",
                json!({
                    "title":"Beef tantanmen",
                    "description":"Creamy peanut ramen",
                    "servings":2,
                    "body":"Heat @water{1%l}.",
                    "document":{}
                }),
            )
            .await,
        );
        assert_eq!(draft["document"]["title"], "Beef tantanmen");
        assert_eq!(draft["document"]["description"], "Creamy peanut ramen");
        assert_eq!(draft["document"]["servings"], 2);
        assert_eq!(draft["document"]["body"], "Heat @water{1%l}.");
    }

    #[tokio::test]
    async fn identical_write_retries_do_not_repeat_guarded_effects() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path(), None).await;
        let owner = caller(&service, "Bearer owner-secret").await;
        let doc = json!({"title":"Soup","servings":2,"body":"Heat @water and @salt."});
        let discarded =
            result_json(&tool(&service, &owner, "save_draft", json!({"document":{}})).await);
        let args = json!({"id":discarded["id"],"expected_revision":1});
        assert_ne!(
            tool(&service, &owner, "discard_draft", args.clone()).await["isError"],
            true
        );
        assert_eq!(
            tool(&service, &owner, "discard_draft", args).await["isError"],
            true
        );

        let draft =
            result_json(&tool(&service, &owner, "save_draft", json!({"document":doc})).await);
        let args = json!({"id":draft["id"],"expected_revision":1});
        let published = result_json(&tool(&service, &owner, "publish_draft", args.clone()).await);
        assert_eq!(
            tool(&service, &owner, "publish_draft", args).await["isError"],
            true
        );
        let recipe = &published["recipe"];
        let id = &recipe["id"];
        let original = recipe["revision"].clone();
        let mut base = original.clone();
        service.images.put("img_test", b"image").unwrap();
        for name in [
            "attach_image",
            "detach_image",
            "delete_recipe",
            "restore_recipe",
            "restore_revision",
        ] {
            let args =
                json!({"id":id,"base_revision":base,"revision":original,"image_ref":"img_test"});
            let first = result_json(&tool(&service, &owner, name, args.clone()).await);
            let count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM recipe_revisions WHERE recipe_id=?")
                    .bind(id.as_str().unwrap())
                    .fetch_one(&service.pool)
                    .await
                    .unwrap();
            assert_eq!(
                tool(&service, &owner, name, args).await["isError"],
                true,
                "{name}"
            );
            let after: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM recipe_revisions WHERE recipe_id=?")
                    .bind(id.as_str().unwrap())
                    .fetch_one(&service.pool)
                    .await
                    .unwrap();
            assert_eq!(count, after, "{name}");
            base = first["revision"].clone();
        }

        let ingredients = result_json(&tool(&service, &owner, "list_ingredients", json!({})).await);
        let water = ingredients
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "water")
            .unwrap()["id"]
            .clone();
        let salt = ingredients
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "salt")
            .unwrap()["id"]
            .clone();
        for (name, args) in [
            ("add_ingredient_alias", json!({"id":water,"alias":"aqua"})),
            (
                "remove_ingredient_alias",
                json!({"id":water,"alias":"aqua"}),
            ),
            ("merge_ingredients", json!({"id":water,"survivor":salt})),
        ] {
            assert_ne!(
                tool(&service, &owner, name, args.clone()).await["isError"],
                true,
                "{name}"
            );
            let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ingredient_history")
                .fetch_one(&service.pool)
                .await
                .unwrap();
            assert_eq!(
                tool(&service, &owner, name, args).await["isError"],
                true,
                "{name}"
            );
            let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ingredient_history")
                .fetch_one(&service.pool)
                .await
                .unwrap();
            assert_eq!(count, after, "{name}");
        }
    }

    #[tokio::test]
    async fn draft_creation_and_rename_repeats_have_additional_effects() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path(), None).await;
        let owner = caller(&service, "Bearer owner-secret").await;
        let args = json!({"document":{"title":"Soup","servings":2,"body":"Heat @water."}});
        let first = result_json(&tool(&service, &owner, "save_draft", args.clone()).await);
        let mut other = args;
        other["document"]["title"] = json!("Other soup");
        let second = result_json(&tool(&service, &owner, "save_draft", other).await);
        assert_ne!(first["id"], second["id"]);
        result_json(
            &tool(
                &service,
                &owner,
                "publish_draft",
                json!({"id":first["id"],"expected_revision":1}),
            )
            .await,
        );
        let ingredients = result_json(&tool(&service, &owner, "list_ingredients", json!({})).await);
        let id = &ingredients[0]["id"];
        let args = json!({"id":id,"name":"liquid"});
        assert_ne!(
            tool(&service, &owner, "rename_ingredient", args.clone()).await["isError"],
            true
        );
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ingredient_history")
            .fetch_one(&service.pool)
            .await
            .unwrap();
        assert_ne!(
            tool(&service, &owner, "rename_ingredient", args).await["isError"],
            true
        );
        let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ingredient_history")
            .fetch_one(&service.pool)
            .await
            .unwrap();
        assert_eq!(after, count + 1);
    }

    #[tokio::test]
    async fn generated_draft_cover_returns_private_jpeg_content() {
        use axum::{routing::post, Json, Router};
        use image::{ImageBuffer, ImageFormat, Rgb};
        use std::io::Cursor;

        // The only HTTP listener is the fake image provider, not the recipe app.
        let mut png = Cursor::new(Vec::new());
        ImageBuffer::from_pixel(2, 2, Rgb([180_u8, 80, 20]))
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let encoded = STANDARD.encode(png.into_inner());
        let provider = Router::new().route(
            "/images",
            post(move || {
                let encoded = encoded.clone();
                async move { Json(json!({"data":[{"b64_json":encoded}]})) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/images", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
        let generator =
            crate::cover::Generator::with_test_endpoint("test-key".into(), None, None, &endpoint)
                .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path(), Some(generator)).await;
        let owner = caller(&service, "Bearer owner-secret").await;
        let other = caller(&service, "Bearer other-secret").await;
        let draft =
            result_json(&tool(&service, &owner, "save_draft", json!({"document":{}})).await);
        let args = json!({"draft_id":draft["id"],"expected_revision":1,"dish_description":"A bowl of soup"});
        assert_eq!(
            tool(&service, &other, "generate_cover", args.clone()).await["isError"],
            true
        );

        let result = tool(&service, &owner, "generate_cover", args.clone()).await;
        let candidate = result_json(&result);
        let second = result_json(&tool(&service, &owner, "generate_cover", args).await);
        assert_ne!(candidate["image_ref"], second["image_ref"]);
        let image = &result["content"][1];
        assert_eq!(image["type"], "image");
        assert_eq!(image["mimeType"], "image/jpeg");
        let bytes = STANDARD.decode(image["data"].as_str().unwrap()).unwrap();
        assert_eq!(image::guess_format(&bytes).unwrap(), ImageFormat::Jpeg);
        let revised = result_json(
            &tool(
                &service,
                &owner,
                "save_draft",
                json!({"id":draft["id"],"expected_revision":1,"document":{"title":"Revised"}}),
            )
            .await,
        );
        assert_eq!(revised["revision"], 2);
        assert_eq!(
            get_draft_cover(
                &service,
                &owner,
                draft["id"].as_str().unwrap(),
                candidate["image_ref"].as_str().unwrap(),
            )
            .await
            .unwrap(),
            bytes
        );
        assert!(get_draft_cover(
            &service,
            &other,
            draft["id"].as_str().unwrap(),
            candidate["image_ref"].as_str().unwrap(),
        )
        .await
        .is_err());
    }

    #[tokio::test]
    async fn in_memory_candidate_survives_draft_edits() {
        let dir = tempfile::tempdir().unwrap();
        let pool = database::connect(std::path::Path::new(":memory:"))
            .await
            .unwrap();
        database::migrate(&pool).await.unwrap();
        configure_tokens(
            &pool,
            &["cook:owner-secret".into(), "cook:other-secret".into()],
        )
        .await
        .unwrap();
        let service = RecipeService::new(pool, Arc::new(FileImageStorage::new(dir.path())), None);
        let owner = caller(&service, "Bearer owner-secret").await;
        let other = caller(&service, "Bearer other-secret").await;
        let draft = result_json(
            &tool(
                &service,
                &owner,
                "save_draft",
                json!({
                    "document":{"title":"Soup","servings":2,"body":"@tomato{200%g}"}
                }),
            )
            .await,
        );
        let id = draft["id"].as_str().unwrap();
        let reference = "dimg_test";
        service.images.put(reference, b"private image").unwrap();
        sqlx::query("INSERT INTO private_image_refs(image_ref) VALUES(?)")
            .bind(reference)
            .execute(&service.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO draft_cover_candidates(image_ref,draft_id,owner_token_id,created_at) VALUES(?,?,?,?)")
            .bind(reference).bind(id).bind(&owner.token_id).bind("today")
            .execute(&service.pool).await.unwrap();
        tool(
            &service,
            &owner,
            "save_draft",
            json!({
                "id":id,"expected_revision":1,"document":{"description":"Revised"}
            }),
        )
        .await;
        assert_eq!(
            get_draft_cover(&service, &owner, id, reference)
                .await
                .unwrap(),
            b"private image"
        );
        assert!(get_draft_cover(&service, &other, id, reference)
            .await
            .is_err());
        assert_eq!(
            tool(
                &service,
                &owner,
                "publish_draft",
                json!({
                    "id":id,"expected_revision":1,"image_ref":reference
                })
            )
            .await["isError"],
            true
        );
        let published = result_json(
            &tool(
                &service,
                &owner,
                "publish_draft",
                json!({
                    "id":id,"expected_revision":2,"image_ref":reference
                }),
            )
            .await,
        );
        assert_eq!(published["recipe"]["image"]["ref"], reference);
    }
}
