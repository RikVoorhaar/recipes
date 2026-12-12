//! Worker service bindings for the shared native MCP dispatcher.
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use chrono::{SecondsFormat, Utc};
use recipe_core::{
    drafts::{DraftDocument, DraftWrite},
    search::SearchQuery,
    RecipeDocument,
};
use recipe_persistence::{drafts, history, publication, recipes, search, tokens};
use recipe_storage::{r2::R2ImageStorage, ImageStorage};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;
use worker::{send::SendWrapper, Env, Error, State};

pub(crate) const RECIPE_GUIDELINES: &str =
    include_str!("../../recipe-app/guidelines/recipe-writing.md");
pub(crate) const GENERATED_COVER_MIME: &str = "image/jpeg";

#[derive(Clone)]
pub(crate) struct RecipeService {
    pub(crate) state: Arc<SendWrapper<State>>,
    pub(crate) public_base_url: Option<url::Url>,
    pub(crate) allowed_origins: Arc<Vec<String>>,
    images: Arc<dyn ImageStorage>,
    cover_generator: Option<Arc<crate::cover::Generator>>,
    env: Env,
}

impl RecipeService {
    pub(crate) fn new(state: Arc<SendWrapper<State>>, env: &Env) -> worker::Result<Self> {
        let public_base_url = env
            .var("PUBLIC_BASE_URL")
            .ok()
            .and_then(|v| url::Url::parse(&v.to_string()).ok());
        let allowed_origins: Vec<String> = env
            .var("MCP_ALLOWED_ORIGINS")
            .ok()
            .map(|value| {
                value
                    .to_string()
                    .split(',')
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if allowed_origins
            .iter()
            .any(|origin| !crate::mcp_http::valid_origin(origin))
        {
            return Err(worker::Error::RustError(
                "invalid MCP allowed origin".into(),
            ));
        }
        let cover_generator = crate::cover::Generator::from_env(env)
            .map_err(|error| {
                worker::Error::RustError(format!("invalid cover configuration: {error:?}"))
            })?
            .map(Arc::new);
        Ok(Self {
            state,
            public_base_url,
            allowed_origins: Arc::new(allowed_origins),
            images: Arc::new(R2ImageStorage::new(env.bucket("IMAGES")?)),
            cover_generator,
            env: env.clone(),
        })
    }

    pub(crate) fn sql(&self) -> worker::SqlStorage {
        self.state.storage().sql()
    }

    pub(crate) fn env(&self) -> &Env {
        &self.env
    }

    pub(crate) async fn store_image(&self, reference: &str, bytes: &[u8]) -> Result<(), ApiError> {
        if !(reference.starts_with("img_") || reference.starts_with("dimg_"))
            || !reference
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return Err(ApiError::new("not_found", "Image not found"));
        }
        self.images.put(reference, bytes).await.map_err(internal)
    }

    pub(crate) async fn image_exists(&self, reference: &str) -> Result<bool, ApiError> {
        self.images.exists(reference).await.map_err(internal)
    }

    pub(crate) async fn load_image(&self, reference: &str) -> Result<Vec<u8>, ApiError> {
        self.images.get(reference).await.map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                ApiError::new("not_found", "Image not found")
            } else {
                internal(error)
            }
        })
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct ApiError {
    pub(crate) code: &'static str,
    pub(crate) message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_revision_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostics: Option<Vec<recipe_core::validation::Diagnostic>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<serde_json::Value>,
}

impl ApiError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            current_revision_id: None,
            diagnostics: None,
            details: None,
        }
    }

    pub(crate) fn set_details(&mut self, details: serde_json::Value) {
        self.details = Some(details);
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self.code {
            "unauthorized" => StatusCode::UNAUTHORIZED,
            "not_found" => StatusCode::NOT_FOUND,
            "conflict" => StatusCode::CONFLICT,
            "invalid_request"
            | "cooklang_invalid"
            | "cooklang_metadata_forbidden"
            | "invalid_image"
            | "print_does_not_fit" => StatusCode::UNPROCESSABLE_ENTITY,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(self)).into_response()
    }
}

pub(crate) fn internal(_: impl std::fmt::Display) -> ApiError {
    ApiError::new("internal_error", "The request could not be completed")
}
pub(crate) fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}
fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", Uuid::new_v4().simple())
}
#[derive(Deserialize)]
struct TokenCount {
    count: i64,
}

/// Initialize only an empty token database when an operator supplies a secret.
/// Existing or revoked identities are never replaced or silently reactivated.
pub(crate) fn bootstrap_token(state: &RecipeService, env: &Env) -> worker::Result<()> {
    let Ok(secret) = env.var("BOOTSTRAP_TOKEN") else {
        return Ok(());
    };
    let secret = secret.to_string();
    if secret.is_empty()
        || secret
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte == b',')
    {
        return Err(worker::Error::RustError("invalid bootstrap token".into()));
    }
    let sql = state.sql();
    let rows: Vec<TokenCount> = sql
        .exec("SELECT count(*) AS count FROM api_tokens", None)?
        .to_array()?;
    if rows.first().is_some_and(|row| row.count == 0) {
        sql.exec(
            "INSERT INTO api_tokens(token_hash,label,id,created_at) VALUES(?,'owner',?,?)",
            vec![
                recipe_core::authentication::token_hash(&secret).into(),
                Uuid::new_v4().to_string().into(),
                now().into(),
            ],
        )?;
    }
    Ok(())
}

pub(crate) struct CallerIdentity {
    label: String,
    token_id: String,
    token_hash: String,
}

pub(crate) async fn authorize_secret(
    state: &RecipeService,
    secret: &str,
) -> Result<CallerIdentity, ApiError> {
    let caller = tokens::authorize(&state.sql(), secret, &now())
        .map_err(internal)?
        .ok_or_else(|| ApiError::new("unauthorized", "The bearer token is invalid"))?;
    Ok(CallerIdentity {
        label: caller.label,
        token_id: caller.token_id,
        token_hash: caller.token_hash,
    })
}

pub(crate) async fn caller_is_active(
    state: &RecipeService,
    caller: &CallerIdentity,
) -> Result<bool, ApiError> {
    tokens::is_active(
        &state.sql(),
        &tokens::Caller {
            label: caller.label.clone(),
            token_id: caller.token_id.clone(),
            token_hash: caller.token_hash.clone(),
        },
    )
    .map_err(internal)
}

pub(crate) async fn public_image(
    state: &RecipeService,
    reference: &str,
) -> Result<Response, ApiError> {
    let draft = reference.starts_with("dimg_");
    if !reference.starts_with("img_") && !draft {
        return Err(ApiError::new("not_found", "Image not found"));
    }
    let sql = state.sql();
    let private: Vec<TokenCount> = sql
        .exec(
            "SELECT count(*) AS count FROM private_image_refs WHERE image_ref=?",
            vec![reference.into()],
        )
        .map_err(internal)?
        .to_array()
        .map_err(internal)?;
    let private = private.first().is_some_and(|row| row.count > 0);
    if private || draft {
        let rows: Vec<TokenCount> = sql
            .exec(
                "SELECT count(*) AS count FROM recipe_revisions WHERE image_ref=?",
                vec![reference.into()],
            )
            .map_err(internal)?
            .to_array()
            .map_err(internal)?;
        if rows.first().is_none_or(|row| row.count == 0) || (draft && private) {
            return Err(ApiError::new("not_found", "Image not found"));
        }
    }
    let bytes = state.images.get(reference).await.map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            ApiError::new("not_found", "Image not found")
        } else {
            internal(error)
        }
    })?;
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, "image/jpeg"),
            (
                axum::http::header::CACHE_CONTROL,
                "public, max-age=31536000, immutable",
            ),
        ],
        bytes,
    )
        .into_response())
}

fn save_error(error: drafts::SaveError) -> ApiError {
    match error {
        drafts::SaveError::InvalidRequest(message) => ApiError::new("invalid_request", message),
        drafts::SaveError::Conflict(message) => ApiError::new("conflict", message),
        drafts::SaveError::NotFound(message) => ApiError::new("not_found", message),
        drafts::SaveError::Internal(message) => internal(message),
    }
}

pub(crate) async fn save_draft(
    state: &RecipeService,
    caller: &CallerIdentity,
    write: DraftWrite,
) -> Result<DraftDocument, ApiError> {
    drafts::save(
        &state.state.storage(),
        caller.token_id.clone(),
        new_id("drf"),
        write,
        now(),
    )
    .await
    .map_err(save_error)
}
pub(crate) async fn get_draft(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
) -> Result<DraftDocument, ApiError> {
    drafts::get(&state.sql(), &caller.token_id, id)
        .map_err(internal)?
        .ok_or_else(|| ApiError::new("not_found", "Draft not found"))
}
pub(crate) async fn list_drafts(
    state: &RecipeService,
    caller: &CallerIdentity,
) -> Result<Vec<DraftDocument>, ApiError> {
    drafts::list(&state.sql(), &caller.token_id).map_err(internal)
}
#[derive(Deserialize)]
pub(crate) struct ExpectedDraftRevision {
    expected_revision: i64,
}
pub(crate) async fn discard_draft(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    revision: ExpectedDraftRevision,
) -> Result<(), ApiError> {
    if revision.expected_revision <= 0 {
        return Err(ApiError::new(
            "invalid_request",
            "expected_revision must be positive",
        ));
    }
    if !drafts::discard(
        &state.sql(),
        &caller.token_id,
        id,
        revision.expected_revision,
    )
    .map_err(internal)?
    {
        return Err(ApiError::new(
            "conflict",
            "Draft not found or revision changed",
        ));
    }
    Ok(())
}
#[derive(Deserialize)]
pub(crate) struct DraftRevision {
    expected_revision: i64,
    image_ref: Option<String>,
}
#[derive(Serialize)]
pub(crate) struct SaveResult {
    pub(crate) recipe: RecipeDocument,
    pub(crate) warnings: Vec<String>,
}
pub(crate) async fn publish_draft(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    revision: DraftRevision,
) -> Result<SaveResult, ApiError> {
    let request = publication::PublishRequest {
        owner: caller.token_id.clone(),
        author: caller.label.clone(),
        draft_id: id.into(),
        expected_revision: revision.expected_revision,
        selected_image: revision.image_ref,
        new_recipe_id: new_id("rcp"),
        new_revision_id: new_id("rev"),
        timestamp: now(),
    };
    let saved = publication::publish(&state.state.storage(), request)
        .await
        .map_err(|error| match error {
            publication::PublishError::InvalidRequest(message) => {
                ApiError::new("invalid_request", message)
            }
            publication::PublishError::InvalidCooklang(
                recipe_core::validation::ValidationError::MetadataForbidden,
            ) => ApiError::new(
                "cooklang_metadata_forbidden",
                "Cooklang metadata/front matter is forbidden; use structured API fields",
            ),
            publication::PublishError::InvalidCooklang(
                recipe_core::validation::ValidationError::Invalid(diagnostics),
            ) => {
                let mut e = ApiError::new("cooklang_invalid", "Cooklang body could not be parsed");
                e.diagnostics = Some(diagnostics);
                e
            }
            publication::PublishError::Conflict {
                message,
                current_revision,
            } => {
                let mut e = ApiError::new("conflict", message);
                e.current_revision_id = current_revision;
                e
            }
            publication::PublishError::NotFound(message) => ApiError::new("not_found", message),
            publication::PublishError::Internal(message) => internal(message),
        })?;
    let recipe = recipes::get_revision(&state.sql(), &saved.recipe_id, &saved.revision_id)
        .map_err(internal)?
        .ok_or_else(|| internal("published revision missing"))?;
    Ok(SaveResult {
        recipe,
        warnings: saved.warnings,
    })
}
pub(crate) async fn get_recipe(
    state: &RecipeService,
    id: &str,
) -> Result<RecipeDocument, ApiError> {
    recipes::get(&state.sql(), id)
        .map_err(internal)?
        .ok_or_else(|| ApiError::new("not_found", "Recipe not found"))
}
pub(crate) async fn list_recipes(state: &RecipeService) -> Result<Vec<RecipeDocument>, ApiError> {
    recipes::list(&state.sql()).map_err(internal)
}
pub(crate) async fn get_revision(
    state: &RecipeService,
    id: &str,
    revision: &str,
) -> Result<RecipeDocument, ApiError> {
    recipes::get_revision(&state.sql(), id, revision)
        .map_err(internal)?
        .ok_or_else(|| ApiError::new("not_found", "Recipe revision not found"))
}
pub(crate) async fn list_revisions(
    state: &RecipeService,
    id: &str,
) -> Result<Vec<RecipeDocument>, ApiError> {
    let rows = recipes::list_revisions(&state.sql(), id).map_err(internal)?;
    if rows.is_empty() {
        Err(ApiError::new("not_found", "Recipe not found"))
    } else {
        Ok(rows)
    }
}
pub(crate) async fn search_recipes(
    state: &RecipeService,
    query: SearchQuery,
) -> Result<Vec<serde_json::Value>, ApiError> {
    search::search(&state.sql(), query).map_err(|error| match error {
        search::SearchError::InvalidRequest(m) => ApiError::new("invalid_request", m),
        search::SearchError::Internal(m) => internal(m),
    })
}
pub(crate) async fn append_state_revision(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    base: &str,
    deleted: bool,
    source: Option<&str>,
) -> Result<RecipeDocument, ApiError> {
    history::change(
        &state.state.storage(),
        history::StateChange {
            recipe_id: id.into(),
            base_revision: base.into(),
            source_revision: source.map(str::to_owned),
            new_revision: new_id("rev"),
            deleted,
            author: caller.label.clone(),
            timestamp: now(),
        },
    )
    .await
    .map_err(|error| match error {
        history::HistoryError::NotFound => ApiError::new("not_found", "Recipe not found"),
        history::HistoryError::ImageNotFound => ApiError::new("not_found", "Image not found"),
        history::HistoryError::Conflict { current_revision } => {
            let mut e = ApiError::new("conflict", "The recipe changed or does not exist");
            e.current_revision_id = current_revision;
            e
        }
        history::HistoryError::Internal(m) => internal(m),
    })
}

// Remaining operations are intentionally unavailable until their Worker
// implementations are completed. Do not deploy this work-in-progress Worker.
#[derive(Deserialize)]
pub(crate) struct AliasBody {
    pub alias: String,
}
#[derive(Deserialize)]
pub(crate) struct NameBody {
    pub name: String,
}
#[derive(Deserialize)]
pub(crate) struct MergeBody {
    pub survivor: String,
}
pub(crate) struct IngredientQuery {
    pub q: Option<String>,
    pub queries: Option<Vec<String>>,
}
#[derive(Deserialize)]
pub(crate) struct AttachImage {
    pub base_revision: String,
    pub image_ref: String,
}
#[derive(Deserialize)]
pub(crate) struct GenerateDraftCover {
    pub expected_revision: i64,
    pub dish_description: String,
}
#[derive(Deserialize)]
pub(crate) struct GenerateRecipeCover {
    pub base_revision: String,
    pub dish_description: String,
    pub replace: bool,
}
#[derive(Serialize)]
pub(crate) struct DraftCoverCandidate {
    pub image_ref: String,
}
#[derive(Deserialize)]
pub(crate) struct ValidationRequest {
    title: String,
    servings: u32,
    body: String,
    target_servings: Option<u32>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    references: Vec<recipe_core::RecipeReference>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    defining_ingredients: Option<Vec<recipe_core::DefiningIngredient>>,
    #[serde(default)]
    image_ref: Option<String>,
}
#[derive(Deserialize, Serialize)]
pub(crate) struct IngredientSummary {
    id: String,
    name: String,
    usage_count: i64,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    redirected_names: Vec<String>,
}
#[derive(Deserialize)]
struct IngredientAlias {
    ingredient_id: String,
    alias: String,
}
#[derive(Deserialize)]
struct RedirectedIngredient {
    redirect_to: String,
    name: String,
}
#[derive(Deserialize)]
struct StringValue {
    value: String,
}
pub(crate) async fn list_ingredients(
    state: &RecipeService,
    query: IngredientQuery,
) -> Result<Vec<IngredientSummary>, ApiError> {
    let sql = state.sql();
    let mut rows:Vec<IngredientSummary>=sql.exec("SELECT i.id, i.name, COUNT(DISTINCT CASE WHEN p.deleted = 0 THEN p.id END) AS usage_count FROM ingredients i LEFT JOIN ingredient_occurrences o ON o.ingredient_id = COALESCE(i.redirect_to, i.id) LEFT JOIN recipe_revisions r ON r.id = o.revision_id LEFT JOIN recipes p ON p.current_revision_id = r.id WHERE i.deleted = 0 GROUP BY i.id ORDER BY i.name COLLATE NOCASE",None).map_err(internal)?.to_array().map_err(internal)?;
    let aliases: Vec<IngredientAlias> = sql
        .exec(
            "SELECT ingredient_id,alias FROM ingredient_aliases ORDER BY alias COLLATE NOCASE",
            None,
        )
        .map_err(internal)?
        .to_array()
        .map_err(internal)?;
    let redirects:Vec<RedirectedIngredient>=sql.exec("SELECT redirect_to,name FROM ingredients WHERE redirect_to IS NOT NULL ORDER BY name COLLATE NOCASE",None).map_err(internal)?.to_array().map_err(internal)?;
    for row in &mut rows {
        row.aliases = aliases
            .iter()
            .filter(|a| a.ingredient_id == row.id)
            .map(|a| a.alias.clone())
            .collect();
        row.redirected_names = redirects
            .iter()
            .filter(|r| r.redirect_to == row.id)
            .map(|r| r.name.clone())
            .collect();
    }
    if let Some(terms) = query.queries.or_else(|| query.q.map(|term| vec![term])) {
        let terms: Vec<_> = terms
            .iter()
            .map(|term| recipe_core::normalize(term))
            .collect();
        rows.retain(|row| {
            terms.iter().any(|term| {
                recipe_core::normalize(&row.name).contains(term)
                    || row
                        .aliases
                        .iter()
                        .any(|alias| recipe_core::normalize(alias).contains(term))
                    || row
                        .redirected_names
                        .iter()
                        .any(|name| recipe_core::normalize(name).contains(term))
            })
        });
    }
    Ok(rows)
}
pub(crate) async fn get_ingredient(
    state: &RecipeService,
    id: &str,
) -> Result<serde_json::Value, ApiError> {
    let sql = state.sql();
    let rows:Vec<IngredientSummary>=sql.exec("SELECT i.id,i.name,COUNT(DISTINCT p.id) AS usage_count FROM ingredients i LEFT JOIN ingredient_occurrences o ON o.ingredient_id=COALESCE(i.redirect_to,i.id) LEFT JOIN recipe_revisions r ON r.id=o.revision_id LEFT JOIN recipes p ON p.current_revision_id=r.id AND p.deleted=0 WHERE i.id=? AND i.deleted=0 GROUP BY i.id",vec![id.into()]).map_err(internal)?.to_array().map_err(internal)?;
    let row = rows
        .into_iter()
        .next()
        .ok_or_else(|| ApiError::new("not_found", "Ingredient not found"))?;
    let aliases:Vec<StringValue>=sql.exec("SELECT alias AS value FROM ingredient_aliases WHERE ingredient_id=? ORDER BY alias COLLATE NOCASE",vec![id.into()]).map_err(internal)?.to_array().map_err(internal)?;
    let recipes:Vec<StringValue>=sql.exec("SELECT DISTINCT p.id AS value FROM ingredient_occurrences o JOIN recipe_revisions r ON r.id=o.revision_id JOIN recipes p ON p.current_revision_id=r.id WHERE o.ingredient_id=? AND p.deleted=0 ORDER BY p.id",vec![id.into()]).map_err(internal)?.to_array().map_err(internal)?;
    Ok(
        serde_json::json!({"id":row.id,"name":row.name,"usage_count":row.usage_count,"aliases":aliases.into_iter().map(|v|v.value).collect::<Vec<_>>(),"recipe_ids":recipes.into_iter().map(|v|v.value).collect::<Vec<_>>()}),
    )
}
pub(crate) async fn add_alias(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    body: AliasBody,
) -> Result<(), ApiError> {
    crate::ingredients::add_alias(state, id.into(), body.alias, caller.label.clone()).await
}
pub(crate) async fn remove_alias(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    alias: &str,
) -> Result<(), ApiError> {
    crate::ingredients::remove_alias(state, id.into(), alias.into(), caller.label.clone()).await
}
pub(crate) async fn rename_ingredient(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    body: NameBody,
) -> Result<(), ApiError> {
    crate::ingredients::rename(state, id.into(), body.name, caller.label.clone()).await
}
pub(crate) async fn merge_ingredient(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    body: MergeBody,
) -> Result<(), ApiError> {
    crate::ingredients::merge(state, id.into(), body.survivor, caller.label.clone()).await
}
#[derive(Deserialize)]
struct TagCount {
    tag: String,
    count: i64,
}
pub(crate) async fn list_tags(state: &RecipeService) -> Result<Vec<serde_json::Value>, ApiError> {
    let rows:Vec<TagCount>=state.sql().exec("SELECT j.value AS tag,COUNT(DISTINCT p.id) AS count FROM recipes p JOIN recipe_revisions r ON r.id=p.current_revision_id JOIN json_each(r.tags) j WHERE p.deleted=0 GROUP BY j.value ORDER BY j.value COLLATE NOCASE",None).map_err(internal)?.to_array().map_err(internal)?;
    Ok(rows
        .into_iter()
        .map(|row| serde_json::json!({"tag":row.tag,"count":row.count}))
        .collect())
}
pub(crate) async fn validate_recipe(
    state: &RecipeService,
    request: ValidationRequest,
) -> Result<serde_json::Value, ApiError> {
    let parser = cooklang::CooklangParser::extended();
    let warnings = recipe_core::validation::validate_body(&parser, &request.body).map_err(
        |error| match error {
            recipe_core::validation::ValidationError::MetadataForbidden => ApiError::new(
                "cooklang_metadata_forbidden",
                "Cooklang metadata/front matter is forbidden; use structured API fields",
            ),
            recipe_core::validation::ValidationError::Invalid(diagnostics) => {
                let mut e = ApiError::new("cooklang_invalid", "Cooklang body could not be parsed");
                e.diagnostics = Some(diagnostics);
                e
            }
        },
    )?;
    let write = recipe_core::RecipeWrite {
        title: request.title.clone(),
        description: request.description.clone(),
        servings: request.servings,
        tags: request.tags.clone(),
        defining_ingredients: request.defining_ingredients.clone(),
        source_url: request.source_url.clone(),
        references: request.references.clone(),
        notes: request.notes.clone(),
        body: request.body.clone(),
    };
    recipe_core::validation::validate_write(&write)
        .map_err(|message| ApiError::new("invalid_request", message))?;
    if let Some(reference) = request.image_ref.as_deref() {
        if !reference.starts_with("img_")
            || !state.images.exists(reference).await.map_err(internal)?
        {
            return Err(ApiError::new("invalid_request", "image_ref does not exist"));
        }
    }
    let target = request.target_servings.unwrap_or(request.servings);
    if target == 0 || target > 1000 {
        return Err(ApiError::new(
            "invalid_request",
            "target_servings must be between 1 and 1000",
        ));
    }
    let sql = state.sql();
    let mut resolutions = Vec::new();
    for name in recipe_core::validation::ingredient_names(&request.body) {
        let normalized = recipe_core::normalize(&name);
        let found = search::resolve(&sql, &normalized).map_err(internal)?;
        resolutions.push(serde_json::json!({"wording":name,"ingredient_id":found,"would_create":found.is_none(),"normalized_name":normalized}));
    }
    let tags = serde_json::to_string(&request.tags).map_err(internal)?;
    let references = serde_json::to_string(&request.references).map_err(internal)?;
    let image = request
        .image_ref
        .as_ref()
        .map(|reference| recipe_core::ImageReference {
            r#ref: reference.clone(),
            url: format!("/images/{reference}"),
        });
    let input = recipe_core::scaling::ScaleInput {
        id: "dry-run",
        title: &request.title,
        description: &request.description,
        base_servings: request.servings,
        tags_json: &tags,
        image,
        body: &request.body,
        notes: request.notes.clone(),
        source_url: request.source_url.clone(),
        references_json: &references,
    };
    let (view, ()) = recipe_core::scaling::scaled_view_with(&parser, input, target, |_, _, _| ())
        .map_err(|e| internal(format!("{e:?}")))?;
    let image = match request.image_ref.as_deref() {
        Some(reference) => Some(state.images.get(reference).await.map_err(internal)?),
        None => None,
    };
    let fit = crate::pdf::render(&view, image.as_deref());
    let (fits, font_size_pt, status) = match fit {
        Ok(rendered) => (true, Some(rendered.font_size_pt), "fits"),
        Err(
            crate::pdf::RenderError::DoesNotFit { .. }
            | crate::pdf::RenderError::TitleDoesNotFit { .. }
            | crate::pdf::RenderError::IngredientWordDoesNotFit { .. }
            | crate::pdf::RenderError::TextDoesNotFit { .. },
        ) => (false, None, "does_not_fit"),
        Err(error) => return Err(internal(error)),
    };
    Ok(
        serde_json::json!({"ingredients":view.ingredients,"resolutions":resolutions,"warnings":warnings,"print_fit":{"fits":fits,"font_size_pt":font_size_pt,"status":status,"minimum_font_size_pt":8}}),
    )
}
pub(crate) async fn attach_image(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    request: AttachImage,
) -> Result<RecipeDocument, ApiError> {
    if !request.image_ref.starts_with("img_")
        || !state
            .images
            .exists(&request.image_ref)
            .await
            .map_err(internal)?
    {
        return Err(ApiError::new("not_found", "Image not found"));
    }
    append_image_revision(
        state,
        caller,
        id,
        &request.base_revision,
        Some(request.image_ref),
    )
    .await
}
pub(crate) async fn append_image_revision(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    base: &str,
    image: Option<String>,
) -> Result<RecipeDocument, ApiError> {
    history::change_image(
        &state.state.storage(),
        history::StateChange {
            recipe_id: id.into(),
            base_revision: base.into(),
            source_revision: None,
            new_revision: new_id("rev"),
            deleted: false,
            author: caller.label.clone(),
            timestamp: now(),
        },
        image,
        false,
    )
    .await
    .map_err(|error| match error {
        history::HistoryError::NotFound => ApiError::new("not_found", "Recipe not found"),
        history::HistoryError::ImageNotFound => ApiError::new("not_found", "Image not found"),
        history::HistoryError::Conflict { current_revision } => {
            let mut e = ApiError::new(
                "conflict",
                "The recipe changed, was deleted, or does not exist",
            );
            e.current_revision_id = current_revision;
            e
        }
        history::HistoryError::Internal(message) => internal(message),
    })
}
fn cover_error(error: crate::cover::CoverError) -> ApiError {
    match error {
        crate::cover::CoverError::NotConfigured => {
            ApiError::new("invalid_request", "Cover generation is not configured")
        }
        crate::cover::CoverError::Provider(message) => {
            ApiError::new("cover_generation_failed", message)
        }
    }
}

/// Generate and normalize one image with exactly one provider attempt.
async fn generated_image(
    state: &RecipeService,
    description: &str,
) -> Result<(String, Vec<u8>), ApiError> {
    let generator = state
        .cover_generator
        .as_ref()
        .ok_or_else(|| ApiError::new("invalid_request", "Cover generation is not configured"))?;
    let raw = generator.generate(description).await.map_err(cover_error)?;
    let safe = crate::image_normalize::normalize_generated_image(raw)
        .map_err(|message| ApiError::new("invalid_image", message))?;
    Ok((new_id("dimg"), safe))
}

/// Insert the durable private guard before writing shared object storage.
async fn guard_private(state: &RecipeService, reference: &str) -> Result<(), ApiError> {
    let storage = state.state.storage();
    let sql = storage.sql();
    let reference = reference.to_owned();
    storage
        .transaction(move |_| {
            let reference = reference.clone();
            async move {
                sql.exec(
                    "INSERT OR IGNORE INTO private_image_refs(image_ref) VALUES(?)",
                    vec![reference.as_str().into()],
                )?;
                Ok(())
            }
        })
        .await
        .map_err(internal)
}

#[derive(Deserialize)]
struct RevisionNumber {
    revision: i64,
}

pub(crate) async fn generate_draft_cover(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    request: GenerateDraftCover,
) -> Result<DraftCoverCandidate, ApiError> {
    if request.expected_revision <= 0 {
        return Err(ApiError::new(
            "invalid_request",
            "expected_revision must be positive",
        ));
    }
    let sql = state.sql();
    let rows: Vec<RevisionNumber> = sql
        .exec(
            "SELECT revision FROM recipe_drafts WHERE id=? AND owner_token_id=?",
            vec![id.into(), caller.token_id.as_str().into()],
        )
        .map_err(internal)?
        .to_array()
        .map_err(internal)?;
    match rows.first() {
        None => return Err(ApiError::new("not_found", "Draft not found")),
        Some(row) if row.revision != request.expected_revision => {
            return Err(ApiError::new("conflict", "The draft changed"))
        }
        _ => {}
    }
    let (reference, safe) = generated_image(state, &request.dish_description).await?;
    guard_private(state, &reference).await?;
    state
        .images
        .put(&reference, &safe)
        .await
        .map_err(internal)?;
    let storage = state.state.storage();
    let sql = storage.sql();
    let (owner, draft, expected, image, timestamp) = (
        caller.token_id.clone(),
        id.to_owned(),
        request.expected_revision,
        reference.clone(),
        now(),
    );
    let outcome = std::rc::Rc::new(std::cell::RefCell::new(None));
    let captured = outcome.clone();
    let transaction = storage
        .transaction(move |_| {
            let (owner, draft, image, timestamp) = (
                owner.clone(),
                draft.clone(),
                image.clone(),
                timestamp.clone(),
            );
            let sql = sql.clone();
            async move {
                let rows: Vec<RevisionNumber> = sql
                    .exec(
                        "SELECT revision FROM recipe_drafts WHERE id=? AND owner_token_id=?",
                        vec![draft.as_str().into(), owner.as_str().into()],
                    )?
                    .to_array()?;
                let stale = rows.first().is_none_or(|row| row.revision != expected);
                *captured.borrow_mut() = Some(stale);
                if stale {
                    return Err(Error::RustError("draft changed during cover generation".into()));
                }
                sql.exec(
                    "INSERT INTO draft_cover_candidates(image_ref,draft_id,owner_token_id,created_at) VALUES(?,?,?,?)",
                    vec![image.as_str().into(), draft.as_str().into(), owner.as_str().into(), timestamp.into()],
                )?;
                Ok(())
            }
        })
        .await;
    let stale = outcome.borrow_mut().take().unwrap_or(true);
    if stale || transaction.is_err() {
        return Err(ApiError::new(
            "conflict",
            "The draft changed during cover generation",
        ));
    }
    Ok(DraftCoverCandidate {
        image_ref: reference,
    })
}

pub(crate) async fn get_draft_cover(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    reference: &str,
) -> Result<Vec<u8>, ApiError> {
    #[derive(Deserialize)]
    struct Owner {
        owner_token_id: String,
    }
    let sql = state.sql();
    let candidate: Vec<Owner> = sql
        .exec(
            "SELECT owner_token_id FROM draft_cover_candidates WHERE image_ref=? AND draft_id=?",
            vec![reference.into(), id.into()],
        )
        .map_err(internal)?
        .to_array()
        .map_err(internal)?;
    let draft: Vec<RevisionNumber> = sql
        .exec(
            "SELECT revision FROM recipe_drafts WHERE id=? AND owner_token_id=?",
            vec![id.into(), caller.token_id.as_str().into()],
        )
        .map_err(internal)?
        .to_array()
        .map_err(internal)?;
    if draft.is_empty()
        || candidate
            .first()
            .is_none_or(|row| row.owner_token_id != caller.token_id)
    {
        return Err(ApiError::new(
            "not_found",
            "Draft cover candidate not found",
        ));
    }
    state.load_image(reference).await
}

pub(crate) async fn generate_recipe_cover(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    request: GenerateRecipeCover,
) -> Result<RecipeDocument, ApiError> {
    if state.cover_generator.is_none() {
        return Err(ApiError::new(
            "invalid_request",
            "Cover generation is not configured",
        ));
    }
    let current = recipes::get(&state.sql(), id)
        .map_err(internal)?
        .ok_or_else(|| ApiError::new("not_found", "Recipe not found"))?;
    if current.deleted {
        return Err(ApiError::new("not_found", "Recipe not found"));
    }
    if current.revision.as_deref() != Some(request.base_revision.as_str()) {
        return Err(ApiError::new(
            "conflict",
            "The recipe changed since this draft was started",
        ));
    }
    if current.image.is_some() && !request.replace {
        return Err(ApiError::new(
            "conflict",
            "Recipe already has a cover; set replace=true to replace it",
        ));
    }
    let (reference, safe) = generated_image(state, &request.dish_description).await?;
    guard_private(state, &reference).await?;
    state
        .images
        .put(&reference, &safe)
        .await
        .map_err(internal)?;
    history::change_image(
        &state.state.storage(),
        history::StateChange {
            recipe_id: id.into(),
            base_revision: request.base_revision,
            source_revision: None,
            new_revision: new_id("rev"),
            deleted: false,
            author: caller.label.clone(),
            timestamp: now(),
        },
        Some(reference),
        true,
    )
    .await
    .map_err(|error| match error {
        history::HistoryError::NotFound => ApiError::new("not_found", "Recipe not found"),
        history::HistoryError::ImageNotFound => ApiError::new("not_found", "Image not found"),
        history::HistoryError::Conflict { current_revision } => {
            let mut error = ApiError::new(
                "conflict",
                "The recipe changed since this draft was started",
            );
            error.current_revision_id = current_revision;
            error
        }
        history::HistoryError::Internal(message) => internal(message),
    })
}
