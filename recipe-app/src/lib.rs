pub mod book_archive;
pub mod book_snapshot;
pub mod config;
pub mod cover;
mod cuisine;
pub mod database;
mod diesel_auth;
mod diesel_drafts;
mod diesel_images;
mod diesel_recipes;
mod guides;
mod ingredient_categories;
mod ingredient_pages;
mod key_numbers;
pub mod logs;
mod mcp;
mod mcp_http;
mod pdf;
mod persistence;
mod recipe_search;
mod recipe_web;
pub mod schema;
mod seo;
mod slug;
pub mod storage;
pub mod token;

use axum::{
    extract::{Path, Query, RawQuery, State},
    http::{HeaderValue, StatusCode},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
    Form, Json, Router,
};
use cooklang::CooklangParser;
use cover::Generator;
use cuisine::Cuisine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqlitePool};
use std::{
    collections::{HashMap, HashSet},
    io,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use storage::{FileImageStorage, ImageStorage};
use subtle::ConstantTimeEq;
use tracing::Instrument;
use unicode_casefold::UnicodeCaseFold;
use uuid::Uuid;

/// The release tag, or the package version in local builds.
pub const VERSION: &str = match option_env!("RELEASE_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(Clone)]
pub(crate) struct RecipeService {
    pool: SqlitePool,
    parser: Arc<CooklangParser>,
    images: Arc<dyn ImageStorage>,
    cover_generator: Option<Arc<Generator>>,
    mcp_allowed_origins: Arc<Vec<String>>,
    public_base_url: Option<reqwest::Url>,
    logs: Option<Arc<logs::LogFile>>,
    token_activity: Arc<TokenActivity>,
    pdf_cache: Arc<pdf::PdfCache>,
    pdf_warming: Arc<tokio::sync::Semaphore>,
    pdf_pending: Arc<Mutex<Option<String>>>,
    pdf_warmed_revision_set: Arc<Mutex<Option<String>>>,
    pdf_retry_after: Arc<Mutex<Option<(String, Instant)>>>,
    pdf_unrenderable: Arc<Mutex<HashSet<String>>>,
}

struct TokenActivity {
    last_attempt: Mutex<HashMap<String, Instant>>,
    writer: Arc<tokio::sync::Semaphore>,
}

impl RecipeService {
    pub(crate) fn new(
        pool: SqlitePool,
        images: Arc<dyn ImageStorage>,
        cover_generator: Option<Arc<Generator>>,
    ) -> Self {
        Self {
            pool,
            parser: Arc::new(recipe_parser()),
            pdf_cache: Arc::new(pdf::PdfCache::new(images.derived_cache_dir(), VERSION)),
            images,
            cover_generator,
            mcp_allowed_origins: Arc::new(Vec::new()),
            public_base_url: None,
            logs: None,
            token_activity: Arc::new(TokenActivity {
                last_attempt: Mutex::new(HashMap::new()),
                writer: Arc::new(tokio::sync::Semaphore::new(1)),
            }),
            pdf_warming: Arc::new(tokio::sync::Semaphore::new(1)),
            pdf_pending: Arc::new(Mutex::new(None)),
            pdf_warmed_revision_set: Arc::new(Mutex::new(None)),
            pdf_retry_after: Arc::new(Mutex::new(None)),
            pdf_unrenderable: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub(crate) fn parse_body(&self, body: &str) -> Result<Vec<String>, ApiError> {
        validate_body(&self.parser, body)
    }
}

pub fn app(pool: SqlitePool) -> Router {
    app_with_storage(pool, Arc::new(FileImageStorage::new("data/content")))
}

pub fn app_with_storage(pool: SqlitePool, images: Arc<dyn ImageStorage>) -> Router {
    app_with_storage_and_cover_generator(pool, images, None)
}

pub fn app_with_storage_and_cover_generator(
    pool: SqlitePool,
    images: Arc<dyn ImageStorage>,
    cover_generator: Option<Arc<Generator>>,
) -> Router {
    app_with_mcp_origins(pool, images, cover_generator, Vec::new())
}

pub fn app_with_mcp_origins(
    pool: SqlitePool,
    images: Arc<dyn ImageStorage>,
    cover_generator: Option<Arc<Generator>>,
    allowed_origins: Vec<String>,
) -> Router {
    app_with_public_base_url(pool, images, cover_generator, allowed_origins, None, None)
}

pub fn app_with_public_base_url(
    pool: SqlitePool,
    images: Arc<dyn ImageStorage>,
    cover_generator: Option<Arc<Generator>>,
    allowed_origins: Vec<String>,
    public_base_url: Option<reqwest::Url>,
    logs: Option<Arc<logs::LogFile>>,
) -> Router {
    app_router(
        pool,
        images,
        cover_generator,
        allowed_origins,
        public_base_url,
        logs,
    )
}

pub async fn configure_tokens(pool: &SqlitePool, tokens: &[String]) -> Result<(), sqlx::Error> {
    let in_memory = database::is_memory(pool);
    for configured in tokens {
        let (label, secret) = configured
            .split_once(':')
            .ok_or_else(|| sqlx::Error::Protocol("invalid token".into()))?;
        if !in_memory {
            persistence::insert_configured_token(
                pool,
                label.to_owned(),
                token_hash(secret),
                Uuid::new_v4().to_string(),
                now(),
            )
            .await
            .map_err(|error| sqlx::Error::Protocol(error.message))?;
            continue;
        }
        sqlx::query("INSERT INTO api_tokens(token_hash,label,id,created_at) VALUES(?,?,?,?)")
            .bind(token_hash(secret))
            .bind(label)
            .bind(Uuid::new_v4().to_string())
            .bind(now())
            .execute(pool)
            .await?;
    }
    Ok(())
}

fn app_router(
    pool: SqlitePool,
    images: Arc<dyn ImageStorage>,
    cover_generator: Option<Arc<Generator>>,
    allowed_origins: Vec<String>,
    public_base_url: Option<reqwest::Url>,
    logs: Option<Arc<logs::LogFile>>,
) -> Router {
    let mut state = RecipeService::new(pool, images, cover_generator);
    state.mcp_allowed_origins = Arc::new(allowed_origins);
    state.public_base_url = public_base_url;
    state.logs = logs;
    let mcp_router = Router::new()
        .route(
            "/mcp",
            post(mcp_http::post).options(|| async { StatusCode::NO_CONTENT }),
        )
        .layer(axum::extract::DefaultBodyLimit::max(10 * 1024 * 1024))
        .route_layer(middleware::from_fn_with_state(
            state.mcp_allowed_origins.clone(),
            mcp_http::check_origin,
        ));
    Router::new()
        .merge(mcp_router)
        .route("/health", get(health))
        .route("/", get(public_index))
        .route("/recipes", get(public_index))
        .route(
            "/recipes.pdf",
            get(public_collection_pdf).post(public_selected_pdf),
        )
        .route("/ingredients", get(ingredient_pages::public_ingredients))
        .route(
            "/ingredients/graph",
            get(ingredient_pages::public_ingredient_graph),
        )
        .route("/guides", get(guides::public_guides))
        .route("/guides/:guide", get(guides::public_guide))
        .route("/sitemap.xml", get(seo::sitemap))
        .route("/robots.txt", get(seo::robots))
        .route("/assets/site.css", get(public_stylesheet))
        .route("/assets/recipe-sort.js", get(public_recipe_sort))
        .route("/assets/pdf-share.js", get(public_pdf_share))
        .route("/assets/recipe-selection.js", get(public_recipe_selection))
        .route("/assets/recipe-search.js", get(public_recipe_search))
        .route(
            "/assets/ingredient-filter.js",
            get(public_ingredient_filter),
        )
        .route(
            "/assets/ingredient-graph.js",
            get(public_ingredient_graph_js),
        )
        .route("/assets/Lora.ttf", get(public_font))
        .route("/assets/BricolageGrotesque.woff2", get(public_display_font))
        .route("/assets/flags/:file", get(cuisine::public_flag))
        .route("/tags/:tag", get(public_tag))
        .route("/recipes/:id", get(public_recipe))
        .route("/images/:ref", get(get_image))
        .layer(middleware::from_fn(log_request))
        .with_state(state)
}

const REQUEST_ID_HEADER: &str = "x-request-id";

/// Give each request an ID and log how it ended.
async fn log_request(request: axum::extract::Request, next: middleware::Next) -> Response {
    let id = new_id("req");
    // The MCP transport fills in the token label and tool name.
    let span = tracing::info_span!(
        "request",
        request_id = id,
        token = tracing::field::Empty,
        tool = tracing::field::Empty
    );
    let mut log = RequestLog {
        method: request.method().to_string(),
        path: logs::short(request.uri().path()).to_owned(),
        started: Instant::now(),
        finished: false,
    };
    logs::REQUEST_ID
        .scope(
            id.clone(),
            async move {
                let mut response = next.run(request).await;
                log.finish(response.status());
                response.headers_mut().insert(
                    REQUEST_ID_HEADER,
                    id.parse().expect("request IDs are valid header values"),
                );
                response
            }
            .instrument(span),
        )
        .await
}

struct RequestLog {
    method: String,
    path: String,
    started: Instant,
    finished: bool,
}

impl RequestLog {
    fn finish(&mut self, status: StatusCode) {
        self.finished = true;
        let (method, path) = (self.method.as_str(), self.path.as_str());
        let duration_ms = self.started.elapsed().as_millis() as u64;
        let status_code = status.as_u16();
        // Successful health checks, images and assets would crowd out the rest.
        let routine = path == "/health"
            || ["/assets/", "/images/"]
                .iter()
                .any(|prefix| path.starts_with(prefix));
        if status.is_server_error() {
            tracing::error!(
                method,
                path,
                status = status_code,
                duration_ms,
                "request failed"
            );
        } else if routine && !status.is_client_error() {
            tracing::debug!(
                method,
                path,
                status = status_code,
                duration_ms,
                "request completed"
            );
        } else {
            tracing::info!(
                method,
                path,
                status = status_code,
                duration_ms,
                "request completed"
            );
        }
    }
}

impl Drop for RequestLog {
    /// The server drops a request when the client disconnects, for example
    /// because it did not want to wait any longer.
    fn drop(&mut self) {
        if !self.finished {
            tracing::warn!(
                method = self.method,
                path = self.path,
                duration_ms = self.started.elapsed().as_millis() as u64,
                "request abandoned: the client disconnected"
            );
        }
    }
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
    version: &'static str,
}

async fn health() -> Json<Health> {
    Json(Health {
        status: "ok",
        version: VERSION,
    })
}

#[derive(Debug, Serialize)]
pub(crate) struct ApiError {
    code: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_revision_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostics: Option<Vec<Diagnostic>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Diagnostic {
    line: usize,
    column: usize,
    message: String,
}

impl ApiError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            current_revision_id: None,
            diagnostics: None,
            details: None,
        }
    }

    fn with_details(mut self, details: serde_json::Value) -> Self {
        self.details = Some(details);
        self
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self.code {
            "unauthorized" => StatusCode::UNAUTHORIZED,
            "not_found" => StatusCode::NOT_FOUND,
            "conflict" => StatusCode::CONFLICT,
            "cooklang_invalid"
            | "cooklang_metadata_forbidden"
            | "invalid_request"
            | "invalid_image"
            | "print_does_not_fit" => StatusCode::UNPROCESSABLE_ENTITY,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(self)).into_response()
    }
}

fn token_hash(secret: &str) -> String {
    format!("{:x}", Sha256::digest(secret.as_bytes()))
}

struct CallerIdentity {
    label: String,
    token_id: String,
    token_hash: String,
}

async fn authorize_secret(state: &RecipeService, value: &str) -> Result<CallerIdentity, ApiError> {
    let candidate = token_hash(value);
    let rows = if database::is_memory(&state.pool) {
        sqlx::query_as::<_, TokenRow>(
            "SELECT token_hash, label, id FROM api_tokens WHERE revoked=0",
        )
        .fetch_all(&state.pool)
        .await
        .map_err(internal_error)?
    } else {
        diesel_auth::active_tokens(&state.pool).await?
    };
    let mut matched = None;
    for row in rows {
        if row.token_hash.as_bytes().ct_eq(candidate.as_bytes()).into() {
            matched = Some(row);
        }
    }
    let row =
        matched.ok_or_else(|| ApiError::new("unauthorized", "The bearer token is invalid"))?;
    // Last-use bookkeeping must not turn read-only requests into SQLite
    // writers. It is best effort and checks the hash again after rotation.
    record_token_activity(state, &row.id, &candidate);
    Ok(CallerIdentity {
        label: row.label,
        token_id: row.id,
        token_hash: candidate,
    })
}

fn record_token_activity(state: &RecipeService, id: &str, hash: &str) {
    let Ok(permit) = state.token_activity.writer.clone().try_acquire_owned() else {
        return;
    };
    let mut attempts = state.token_activity.last_attempt.lock().unwrap();
    let instant = Instant::now();
    attempts.retain(|_, previous| instant.duration_since(*previous) < Duration::from_secs(60));
    if attempts.contains_key(id) || attempts.len() >= 1024 {
        return;
    }
    attempts.insert(id.to_owned(), instant);
    drop(attempts);
    let pool = state.pool.clone();
    let id = id.to_owned();
    let hash = hash.to_owned();
    let timestamp = now();
    tokio::spawn(async move {
        let _permit = permit;
        if !database::is_memory(&pool) {
            // Failures are logged where they happen.
            let _ = diesel_auth::record_activity(&pool, id, hash, timestamp).await;
            return;
        }
        let _ = sqlx::query(
            "UPDATE api_tokens SET last_used_at=? WHERE id=? AND token_hash=? AND revoked=0 AND (last_used_at IS NULL OR last_used_at < ?)",
        )
        .bind(&timestamp).bind(id).bind(hash).bind(&timestamp).execute(&pool).await;
    });
}

async fn caller_is_active(
    state: &RecipeService,
    caller: &CallerIdentity,
) -> Result<bool, ApiError> {
    if !database::is_memory(&state.pool) {
        return diesel_auth::is_active(
            &state.pool,
            caller.token_id.clone(),
            caller.token_hash.clone(),
        )
        .await;
    }
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM api_tokens WHERE id=? AND token_hash=? AND revoked=0)",
    )
    .bind(&caller.token_id)
    .bind(&caller.token_hash)
    .fetch_one(&state.pool)
    .await
    .map_err(internal_error)
}

#[derive(FromRow)]
struct TokenRow {
    token_hash: String,
    label: String,
    id: String,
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
    /// Readable public URL segment; stable across revisions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub servings: u32,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub defining_ingredients: Option<Vec<DefiningIngredient>>,
    #[serde(default)]
    pub cuisine: Option<Cuisine>,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageReference {
    pub r#ref: String,
    pub url: String,
}

#[derive(Deserialize)]
pub struct RecipeWrite {
    /// Explicit slug; when absent a new recipe gets one from its title and an
    /// existing recipe keeps its current slug.
    #[serde(default)]
    pub slug: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub servings: u32,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub defining_ingredients: Option<Vec<DefiningIngredient>>,
    #[serde(default)]
    pub cuisine: Option<Cuisine>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub references: Vec<RecipeReference>,
    #[serde(default)]
    pub notes: Option<String>,
    pub body: String,
}

#[derive(Serialize)]
struct SaveResult {
    recipe: RecipeDocument,
    warnings: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct DraftDocument {
    id: String,
    revision: i64,
    base_recipe_id: Option<String>,
    base_revision: Option<String>,
    document: serde_json::Value,
    updated_at: String,
}

#[derive(FromRow)]
struct DraftRow {
    id: String,
    revision: i64,
    base_recipe_id: Option<String>,
    base_revision_id: Option<String>,
    document: String,
    updated_at: String,
}

impl DraftRow {
    fn document(self) -> Result<DraftDocument, ApiError> {
        Ok(DraftDocument {
            id: self.id,
            revision: self.revision,
            base_recipe_id: self.base_recipe_id,
            base_revision: self.base_revision_id,
            document: serde_json::from_str(&self.document).map_err(internal_error)?,
            updated_at: self.updated_at,
        })
    }
}

#[derive(Deserialize)]
struct DraftWrite {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    expected_revision: Option<i64>,
    #[serde(default)]
    recipe_id: Option<String>,
    document: serde_json::Value,
}

#[derive(Deserialize)]
struct DraftRevision {
    expected_revision: i64,
    #[serde(default)]
    image_ref: Option<String>,
    /// Categories and countable flags to save with the recipe, by name.
    #[serde(default)]
    ingredients: Vec<serde_json::Value>,
}

impl DraftRevision {
    fn ingredient_updates(&self) -> Result<Vec<IngredientUpdate>, ApiError> {
        let (updates, errors) = parse_ingredient_updates(&self.ingredients, "name");
        check_ingredient_updates(errors)?;
        Ok(updates)
    }
}

#[derive(Deserialize)]
struct ExpectedDraftRevision {
    expected_revision: i64,
}

#[derive(FromRow)]
struct RevisionRow {
    id: String,
    recipe_id: String,
    created_at: String,
    author_label: String,
    title: String,
    description: String,
    servings: i64,
    tags: String,
    defining_ingredients: Option<String>,
    cuisine: Option<String>,
    source_url: Option<String>,
    reference_json: String,
    notes: Option<String>,
    body: String,
    deleted: i64,
    image_ref: Option<String>,
    slug: Option<String>,
}

fn decode_references(json: &str) -> Result<Vec<RecipeReference>, serde_json::Error> {
    serde_json::from_str(json)
}

impl RevisionRow {
    fn document(self) -> Result<RecipeDocument, ApiError> {
        Ok(RecipeDocument {
            id: Some(self.recipe_id),
            revision: Some(self.id),
            revision_created_at: Some(self.created_at),
            slug: self.slug,
            title: self.title,
            description: self.description,
            servings: self.servings as u32,
            tags: serde_json::from_str(&self.tags).unwrap_or_default(),
            defining_ingredients: self
                .defining_ingredients
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(internal_error)?,
            cuisine: cuisine::decode(self.cuisine.as_deref())?,
            source_url: self.source_url,
            references: decode_references(&self.reference_json).map_err(internal_error)?,
            notes: self.notes,
            body: self.body,
            deleted: self.deleted != 0,
            image: self.image_ref.map(|reference| ImageReference {
                url: format!("/images/{reference}"),
                r#ref: reference,
            }),
            author_label: Some(self.author_label),
        })
    }
}

const REVISION_COLUMNS: &str = "r.id, r.recipe_id, r.created_at, r.author_label, r.title, r.description, r.servings, r.tags, r.defining_ingredients, r.cuisine, r.source_url, r.reference_json, r.notes, r.body, r.deleted, r.image_ref, (SELECT slug FROM recipes WHERE id = r.recipe_id) AS slug";

async fn save_draft(
    state: &RecipeService,
    caller: &CallerIdentity,
    write: DraftWrite,
) -> Result<DraftDocument, ApiError> {
    if database::is_memory(&state.pool) {
        return in_memory_save_draft(state, caller, write).await;
    }
    diesel_drafts::save(&state.pool, caller.token_id.clone(), write).await
}

// SQLite `:memory:` databases are private to one connection, so the Diesel
// helpers (which open their own connection) cannot reach an in-memory pool.
// The `in_memory_*` functions and inline branches are the SQLx-only path;
// file-backed databases always use the Diesel implementations above.
async fn in_memory_save_draft(
    state: &RecipeService,
    caller: &CallerIdentity,
    mut write: DraftWrite,
) -> Result<DraftDocument, ApiError> {
    let owner_id = &caller.token_id;
    if !write.document.is_object() {
        return Err(ApiError::new(
            "invalid_request",
            "document must be a JSON object",
        ));
    }
    let timestamp = now();
    let id = write.id.take().unwrap_or_else(|| new_id("drf"));
    let mut tx = state.pool.begin().await.map_err(internal_error)?;
    if let Some(expected) = write.expected_revision {
        let locked = sqlx::query(
            "UPDATE recipe_drafts SET revision=revision WHERE id=? AND owner_token_id=? AND revision=?",
        )
        .bind(&id)
        .bind(owner_id)
        .bind(expected)
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;
        if locked.rows_affected() == 0 {
            return Err(ApiError::new(
                "conflict",
                "Draft not found or revision changed",
            ));
        }
    } else {
        // Lock a real existing row before reads. Updating a nonexistent draft ID
        // may not acquire SQLite's writer lock and leaves a deferred read txn.
        let locked = if let Some(recipe_id) = write.recipe_id.as_deref() {
            sqlx::query("UPDATE recipes SET current_revision_id=current_revision_id WHERE id=?")
                .bind(recipe_id)
                .execute(&mut *tx)
                .await
        } else {
            sqlx::query("UPDATE api_tokens SET label=label WHERE id=? AND revoked=0")
                .bind(owner_id)
                .execute(&mut *tx)
                .await
        }
        .map_err(internal_error)?;
        if locked.rows_affected() == 0 {
            return Err(ApiError::new("not_found", "Recipe not found"));
        }
    }
    let existing = sqlx::query_as::<_, DraftRow>(
        "SELECT id,revision,base_recipe_id,base_revision_id,document,updated_at FROM recipe_drafts WHERE id=? AND owner_token_id=?",
    )
    .bind(&id).bind(owner_id).fetch_optional(&mut *tx).await.map_err(internal_error)?;
    let (revision, base_recipe, base_revision, document) = if let Some(existing) = existing {
        let expected = write.expected_revision.ok_or_else(|| {
            ApiError::new(
                "invalid_request",
                "expected_revision is required to revise a draft",
            )
        })?;
        if expected != existing.revision {
            tx.rollback().await.map_err(internal_error)?;
            return Err(ApiError::new("conflict", "The draft changed"));
        }
        if let Some(object) = write.document.as_object_mut() {
            let mut merged = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(
                &existing.document,
            )
            .map_err(internal_error)?;
            merged.append(object);
            write.document = serde_json::Value::Object(merged);
        }
        (
            existing.revision + 1,
            existing.base_recipe_id,
            existing.base_revision_id,
            write.document,
        )
    } else {
        if write.expected_revision.is_some() {
            tx.rollback().await.map_err(internal_error)?;
            return Err(ApiError::new("not_found", "Draft not found"));
        }
        let (base_recipe, base_revision) = if let Some(recipe_id) = write.recipe_id.as_deref() {
            let query = format!(
                "SELECT {REVISION_COLUMNS} FROM recipes p JOIN recipe_revisions r ON r.id=p.current_revision_id WHERE p.id=?"
            );
            let current = sqlx::query_as::<_, RevisionRow>(&query)
                .bind(recipe_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(internal_error)?
                .ok_or_else(|| ApiError::new("not_found", "Recipe not found"))?;
            let base_revision = current.id.clone();
            let mut base: serde_json::Value =
                serde_json::to_value(current.document()?).map_err(internal_error)?;
            if let (Some(target), Some(fields)) = (base.as_object_mut(), write.document.as_object())
            {
                target.extend(fields.clone());
            }
            write.document = base;
            (Some(recipe_id.to_owned()), Some(base_revision))
        } else {
            (None, None)
        };
        (1, base_recipe, base_revision, write.document)
    };
    let encoded = serde_json::to_string(&document).map_err(internal_error)?;
    let saved = sqlx::query("INSERT INTO recipe_drafts(id,owner_token_id,revision,base_recipe_id,base_revision_id,document,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET revision=excluded.revision, document=excluded.document, updated_at=excluded.updated_at WHERE owner_token_id=excluded.owner_token_id AND revision=?")
        .bind(&id).bind(owner_id).bind(revision).bind(&base_recipe).bind(&base_revision).bind(encoded).bind(&timestamp).bind(&timestamp)
        .bind(revision - 1)
        .execute(&mut *tx).await.map_err(internal_error)?;
    if saved.rows_affected() == 0 {
        return Err(ApiError::new("conflict", "Draft ID is already in use"));
    }
    tx.commit().await.map_err(internal_error)?;
    Ok(DraftDocument {
        id,
        revision,
        base_recipe_id: base_recipe,
        base_revision,
        document,
        updated_at: timestamp,
    })
}

async fn get_draft(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
) -> Result<DraftDocument, ApiError> {
    if !database::is_memory(&state.pool) {
        return diesel_drafts::get(&state.pool, caller.token_id.clone(), id.to_owned()).await;
    }
    let row = sqlx::query_as::<_, DraftRow>("SELECT id,revision,base_recipe_id,base_revision_id,document,updated_at FROM recipe_drafts WHERE id=? AND owner_token_id=?")
        .bind(id).bind(&caller.token_id).fetch_optional(&state.pool).await.map_err(internal_error)?
        .ok_or_else(|| ApiError::new("not_found", "Draft not found"))?;
    row.document()
}

async fn list_drafts(
    state: &RecipeService,
    caller: &CallerIdentity,
) -> Result<Vec<DraftDocument>, ApiError> {
    if !database::is_memory(&state.pool) {
        return diesel_drafts::list(&state.pool, caller.token_id.clone()).await;
    }
    let rows = sqlx::query_as::<_, DraftRow>("SELECT id,revision,base_recipe_id,base_revision_id,document,updated_at FROM recipe_drafts WHERE owner_token_id=? ORDER BY updated_at,id")
        .bind(&caller.token_id).fetch_all(&state.pool).await.map_err(internal_error)?;
    rows.into_iter()
        .map(|row| row.document())
        .collect::<Result<Vec<_>, _>>()
}

async fn discard_draft(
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
    if !database::is_memory(&state.pool) {
        return diesel_drafts::discard(
            &state.pool,
            caller.token_id.clone(),
            id.to_owned(),
            revision.expected_revision,
        )
        .await;
    }
    let result =
        sqlx::query("DELETE FROM recipe_drafts WHERE id=? AND owner_token_id=? AND revision=?")
            .bind(id)
            .bind(&caller.token_id)
            .bind(revision.expected_revision)
            .execute(&state.pool)
            .await
            .map_err(internal_error)?;
    if result.rows_affected() == 0 {
        return Err(ApiError::new(
            "conflict",
            "Draft not found or revision changed",
        ));
    }
    Ok(())
}

async fn publish_draft(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    expected: DraftRevision,
) -> Result<SaveResult, ApiError> {
    if database::is_memory(&state.pool) {
        return in_memory_publish_draft(state, caller, id, expected).await;
    }
    if expected.expected_revision <= 0 {
        return Err(ApiError::new(
            "invalid_request",
            "expected_revision must be positive",
        ));
    }
    let ingredient_updates = expected.ingredient_updates()?;
    let (write, base_recipe) = diesel_drafts::publish_write(
        &state.pool,
        caller.token_id.clone(),
        id.to_owned(),
        expected.expected_revision,
    )
    .await?;
    let mut warnings = state.parse_body(&write.body)?;
    let (slug, cuisine) = {
        let mut conn = state.pool.acquire().await.map_err(internal_error)?;
        let (cuisine, warning) =
            cuisine::resolve(&mut conn, &write, base_recipe.as_deref()).await?;
        warnings.extend(warning);
        let slug = slug::resolve(&mut conn, &write, base_recipe.as_deref(), Some(id)).await?;
        (slug, cuisine)
    };
    let (recipe_id, revision_id) = persistence::publish_draft(
        &state.pool,
        caller.token_id.clone(),
        caller.label.clone(),
        id.to_owned(),
        expected.expected_revision,
        expected.image_ref,
        slug,
        cuisine,
        ingredient_updates,
    )
    .await?;
    let recipe = fetch_revision(&state.pool, &recipe_id, &revision_id)
        .await?
        .document()?;
    Ok(SaveResult { recipe, warnings })
}

async fn append_state_revision(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    base: &str,
    deleted: bool,
    restore: Option<&str>,
) -> Result<RecipeDocument, ApiError> {
    if !deleted {
        // Restoring brings the recipe's slug back into use.
        let mut conn = state.pool.acquire().await.map_err(internal_error)?;
        let slug: Option<Option<String>> =
            sqlx::query_scalar("SELECT slug FROM recipes WHERE id = ?")
                .bind(id)
                .fetch_optional(&mut *conn)
                .await
                .map_err(internal_error)?;
        if let Some(slug) = slug.flatten() {
            slug::ensure_free(&mut conn, &slug, Some(id), None)
                .await
                .map_err(|mut error| {
                    error.message = format!(
                        "Cannot restore this recipe: {}. Rename or delete the other one first",
                        error.message
                    );
                    error
                })?;
        }
    }
    if database::is_memory(&state.pool) {
        return in_memory_append_state_revision(state, caller, id, base, deleted, restore).await;
    }
    let author = &caller.label;
    let source = if let Some(revision) = restore {
        fetch_revision(&state.pool, id, revision).await?
    } else {
        fetch_current(&state.pool, id).await?
    };
    let source_revision_id = source.id.clone();
    let source_image_ref = source.image_ref.clone();
    let revision_id = new_id("rev");
    let created_at = now();
    let write = RecipeWrite {
        slug: None,
        title: source.title,
        description: source.description,
        servings: source.servings as u32,
        tags: serde_json::from_str(&source.tags).unwrap_or_default(),
        defining_ingredients: source
            .defining_ingredients
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(internal_error)?,
        cuisine: cuisine::decode(source.cuisine.as_deref())?,
        source_url: source.source_url,
        references: decode_references(&source.reference_json).map_err(internal_error)?,
        notes: source.notes,
        body: source.body,
    };
    let changed = persistence::append_state_revision(
        &state.pool,
        persistence::StateRevision {
            recipe_id: id.to_owned(),
            base: base.to_owned(),
            revision_id: revision_id.clone(),
            source_revision_id,
            created_at,
            author: author.to_owned(),
            write,
            deleted,
            image_ref: source_image_ref,
            require_live: false,
            release_private_image: false,
        },
    )
    .await?;
    if !changed {
        return Err(conflict_error(&state.pool, id, "The recipe changed or does not exist").await?);
    }
    fetch_revision(&state.pool, id, &revision_id)
        .await?
        .document()
}

async fn list_recipes(state: &RecipeService) -> Result<Vec<RecipeDocument>, ApiError> {
    // Kept as SQL for SQLite's NOCASE title ordering, which Diesel's DSL cannot
    // express without a custom collation.
    let query = format!("SELECT {REVISION_COLUMNS} FROM recipe_revisions r JOIN recipes p ON p.current_revision_id = r.id WHERE p.deleted = 0 ORDER BY r.title COLLATE NOCASE");
    let rows = sqlx::query_as::<_, RevisionRow>(&query)
        .fetch_all(&state.pool)
        .await
        .map_err(internal_error)?;
    rows.into_iter().map(RevisionRow::document).collect()
}

async fn get_recipe(state: &RecipeService, id: &str) -> Result<RecipeDocument, ApiError> {
    let row = fetch_current(&state.pool, id).await?;
    row.document()
}

#[derive(Deserialize)]
struct ServingQuery {
    servings: Option<u32>,
}

#[derive(Clone, Serialize)]
struct ScaledIngredient {
    name: String,
    quantity: Option<String>,
    note: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    optional: bool,
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", content = "text", rename_all = "snake_case")]
enum InstructionPart {
    Text(String),
    Ingredient(String),
    OptionalIngredient(String),
    /// A detected time or temperature, shown in bold.
    Strong(String),
}

impl InstructionPart {
    fn text(&self) -> &str {
        match self {
            Self::Text(text)
            | Self::Ingredient(text)
            | Self::OptionalIngredient(text)
            | Self::Strong(text) => text,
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
    // Keep the public JSON API's array of plain strings.
    serializer.collect_seq(
        steps
            .iter()
            .map(|step| step.iter().map(InstructionPart::text).collect::<String>()),
    )
}

#[derive(Clone, Serialize)]
struct ScaledRecipe {
    id: String,
    title: String,
    description: String,
    base_servings: u32,
    servings: u32,
    tags: Vec<String>,
    cuisine: Option<Cuisine>,
    image: Option<ImageReference>,
    ingredients: Vec<ScaledIngredient>,
    #[serde(skip)]
    gather_ingredients: Vec<recipe_web::GatherIngredient>,
    #[serde(skip)]
    print_method: Vec<recipe_web::PrintStep>,
    #[serde(serialize_with = "serialize_instruction_text")]
    instructions: Vec<Vec<InstructionPart>>,
    notes: Option<String>,
    source_url: Option<String>,
    references: Vec<RecipeReference>,
}

fn scaled_view(
    state: &RecipeService,
    row: &RevisionRow,
    target: u32,
) -> Result<ScaledRecipe, ApiError> {
    scaled_view_with(state, row, target, |_, _, _| ()).map(|(view, ())| view)
}

fn scaled_view_with<T>(
    state: &RecipeService,
    row: &RevisionRow,
    target: u32,
    render: impl FnOnce(&cooklang::Recipe, &HashMap<usize, String>, &ScaledRecipe) -> T,
) -> Result<(ScaledRecipe, T), ApiError> {
    if target == 0 || target > 1000 {
        return Err(ApiError::new(
            "invalid_request",
            "servings must be between 1 and 1000",
        ));
    }
    let base = u32::try_from(row.servings)
        .map_err(|_| ApiError::new("invalid_request", "base servings are invalid"))?;
    let parsed =
        state.parser.parse(&row.body).into_output().ok_or_else(|| {
            ApiError::new("cooklang_invalid", "Cooklang body could not be parsed")
        })?;
    let mut recipe = parsed;
    if target != base {
        recipe.scale(target as f64 / base as f64, state.parser.converter());
    }
    let declaration_notes =
        leading_declaration_block(&state.parser, &row.body, &recipe).unwrap_or_default();
    let declared_names = declaration_notes
        .keys()
        .filter_map(|index| recipe.ingredients.get(*index))
        .map(|ingredient| {
            (
                normalize(&ingredient.display_name()),
                ingredient.modifiers().is_optional(),
            )
        })
        .collect::<HashSet<_>>();
    let ingredients = recipe
        .ingredients
        .iter()
        .enumerate()
        .filter_map(|(index, ingredient)| {
            if ingredient.quantity.is_none()
                && ingredient.note.as_deref().is_none_or(str::is_empty)
                && !declaration_notes.contains_key(&index)
                && declared_names.contains(&(
                    normalize(&ingredient.display_name()),
                    ingredient.modifiers().is_optional(),
                ))
            {
                return None;
            }
            let name = ingredient.display_name().into_owned();
            let note = match (
                ingredient.note.as_deref(),
                declaration_notes
                    .get(&index)
                    .filter(|note| !note.is_empty())
                    .map(String::as_str),
            ) {
                (Some(existing), Some(declaration)) if !existing.is_empty() => {
                    Some(format!("{existing}; {declaration}"))
                }
                (Some(existing), _) if !existing.is_empty() => Some(existing.to_owned()),
                (_, Some(declaration)) => Some(declaration.to_owned()),
                _ => None,
            };
            Some(ScaledIngredient {
                name,
                quantity: ingredient.quantity.as_ref().map(format_quantity),
                note,
                optional: ingredient.modifiers().is_optional(),
            })
        })
        .collect();
    // Cooklang parses a leading declaration block as a step; omit only one
    // verified against standalone source lines.
    let instructions: Vec<Vec<InstructionPart>> =
        method_content(&recipe, !declaration_notes.is_empty())
            .map(|(_, content)| match content {
                cooklang::Content::Step(step) => step
                    .items
                    .iter()
                    .map(|item| match item {
                        cooklang::Item::Text { value } => InstructionPart::Text(value.clone()),
                        cooklang::Item::Ingredient { index } => {
                            let ingredient = &recipe.ingredients[*index];
                            let name = ingredient.display_name().into_owned();
                            if ingredient.modifiers().is_optional() {
                                InstructionPart::OptionalIngredient(name)
                            } else {
                                InstructionPart::Ingredient(name)
                            }
                        }
                        cooklang::Item::Cookware { index } => {
                            InstructionPart::Text(recipe.cookware[*index].name.clone())
                        }
                        cooklang::Item::Timer { index } => {
                            let timer = &recipe.timers[*index];
                            InstructionPart::Text(match (&timer.name, &timer.quantity) {
                                (Some(name), Some(quantity)) => {
                                    format!("{name} ({})", format_quantity(quantity))
                                }
                                (Some(name), None) => name.clone(),
                                (None, Some(quantity)) => format_quantity(quantity),
                                (None, None) => String::new(),
                            })
                        }
                        cooklang::Item::InlineQuantity { index } => InstructionPart::Text(
                            format_quantity(&recipe.inline_quantities[*index]),
                        ),
                    })
                    .collect(),
                cooklang::Content::Text(value) => vec![InstructionPart::Text(value.clone())],
            })
            .collect();
    let view = ScaledRecipe {
        id: row.recipe_id.clone(),
        title: row.title.clone(),
        description: row.description.clone(),
        base_servings: base,
        servings: target,
        tags: serde_json::from_str(&row.tags).unwrap_or_default(),
        cuisine: cuisine::decode(row.cuisine.as_deref())?,
        image: row.image_ref.clone().map(|reference| ImageReference {
            url: format!("/images/{reference}"),
            r#ref: reference,
        }),
        ingredients,
        gather_ingredients: recipe_web::gather(
            &recipe,
            &declaration_notes,
            state.parser.converter(),
        ),
        print_method: recipe_web::print_method(&recipe, &declaration_notes, &instructions),
        instructions,
        notes: row.notes.clone(),
        source_url: row.source_url.clone(),
        references: decode_references(&row.reference_json).map_err(internal_error)?,
    };
    let extra = render(&recipe, &declaration_notes, &view);
    Ok((view, extra))
}

fn method_content(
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

fn leading_declaration_block(
    parser: &CooklangParser,
    body: &str,
    recipe: &cooklang::Recipe,
) -> Option<HashMap<usize, String>> {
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

    let mut notes = HashMap::new();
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

fn format_quantity(quantity: &cooklang::quantity::Quantity) -> String {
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

fn format_quantity_number(number: &cooklang::quantity::Number) -> String {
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

fn pdf_workers() -> &'static Arc<tokio::sync::Semaphore> {
    static PDF_WORKERS: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    PDF_WORKERS.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(2)))
}

async fn pdf_permit() -> Result<tokio::sync::OwnedSemaphorePermit, ApiError> {
    pdf_workers()
        .clone()
        .acquire_owned()
        .await
        .map_err(internal_error)
}

// Start background work only when both slots are free, retaining one for
// foreground requests. Never queue warming ahead of waiting requests.
fn background_pdf_permit(
    workers: &Arc<tokio::sync::Semaphore>,
) -> Option<tokio::sync::OwnedSemaphorePermit> {
    let mut permits = workers.clone().try_acquire_many_owned(2).ok()?;
    drop(permits.split(1));
    Some(permits)
}

#[cfg(test)]
fn pdf_test_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    &LOCK
}

#[cfg(test)]
#[tokio::test]
async fn pdf_workers_are_bounded_and_permits_released() {
    let _guard = pdf_test_lock().lock().await;
    let first = pdf_permit().await.unwrap();
    let second = pdf_permit().await.unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), pdf_permit())
            .await
            .is_err()
    );
    drop(first);
    let third = tokio::time::timeout(std::time::Duration::from_secs(1), pdf_permit())
        .await
        .unwrap()
        .unwrap();
    drop((second, third));

    // Cancelling the request must not release a permit while its blocking
    // render continues in the background.
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (finish_tx, finish_rx) = std::sync::mpsc::channel();
    let request = tokio::spawn(async move {
        let permit = pdf_permit().await.unwrap();
        let _ = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let _ = started_tx.send(());
            let _ = finish_rx.recv();
        })
        .await;
    });
    started_rx.await.unwrap();
    request.abort();
    let other = pdf_permit().await.unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), pdf_permit())
            .await
            .is_err()
    );
    finish_tx.send(()).unwrap();
    let released = tokio::time::timeout(std::time::Duration::from_secs(1), pdf_permit())
        .await
        .unwrap()
        .unwrap();
    drop((other, released));
}

async fn recipe_pdf(
    state: &RecipeService,
    row: RevisionRow,
    servings: u32,
) -> Result<Response, ApiError> {
    let disposition = single_pdf_disposition(&row.title);
    let permit = pdf_permit().await?;
    let state = state.clone();
    let bytes = logs::spawn_blocking(move || -> Result<Vec<u8>, ApiError> {
        let _permit = permit;
        // The cache holds recipes at their original serving count. Touch
        // devices fetch the PDF on every recipe page, so use it here too.
        if servings == row.servings as u32 {
            return Ok(cached_pdf(&state, &row)?.to_vec());
        }
        let (view, image) = pdf_input(&state, &row, servings)?;
        let rendered = pdf::render(&view, image.as_deref()).map_err(render_error)?;
        Ok(rendered.bytes)
    })
    .await
    .map_err(internal_error)??;
    let mut response = bytes.into_response();
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/pdf"),
    );
    response
        .headers_mut()
        .insert(axum::http::header::CONTENT_DISPOSITION, disposition);
    Ok(response)
}

fn single_pdf_disposition(title: &str) -> HeaderValue {
    // Keep filenames safe on common filesystems, and never put user input
    // directly into a quoted HTTP header value.
    let mut name = String::new();
    for ch in title.chars() {
        let ch = if ch.is_control()
            || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            || matches!(ch, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            '_'
        } else {
            ch
        };
        if name.len() + ch.len_utf8() > 120 {
            break;
        }
        name.push(ch);
    }
    let name = name.trim().trim_matches('.').trim();
    let name = if name.is_empty() { "recipe" } else { name };
    // Windows treats these device names as reserved even with an extension.
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    let name = if reserved {
        format!("_{name}")
    } else {
        name.to_owned()
    };
    let fallback: String = name
        .chars()
        .map(|ch| if ch.is_ascii() && ch != '%' { ch } else { '_' })
        .collect();
    let filename = format!("{name}.pdf");
    let mut encoded = String::new();
    for byte in filename.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            encoded.push(byte as char);
        } else {
            use std::fmt::Write;
            write!(encoded, "%{byte:02X}").unwrap();
        }
    }
    HeaderValue::from_str(&format!(
        "inline; filename=\"{fallback}.pdf\"; filename*=UTF-8''{encoded}"
    ))
    .expect("sanitized PDF filename is a valid header")
}

fn collection_pdf_disposition(recipes: &[RevisionRow]) -> HeaderValue {
    if recipes.len() == 1 {
        return single_pdf_disposition(&recipes[0].title);
    }
    // Leave room for the count suffix, even for unusually long titles.
    let mut title = String::new();
    for ch in recipes[0].title.chars().flat_map(char::to_lowercase) {
        let ch = if ch.is_whitespace() { '-' } else { ch };
        if title.len() + ch.len_utf8() > 80 {
            break;
        }
        title.push(ch);
    }
    single_pdf_disposition(&format!(
        "{}-and-{}-more",
        title.trim_matches('-'),
        recipes.len() - 1
    ))
}

#[test]
fn single_pdf_filenames_are_safe_and_support_unicode() {
    assert_eq!(
        single_pdf_disposition("Crème brûlée").to_str().unwrap(),
        "inline; filename=\"Cr_me br_l_e.pdf\"; filename*=UTF-8''Cr%C3%A8me%20br%C3%BBl%C3%A9e.pdf"
    );
    assert_eq!(
        single_pdf_disposition("../a\\b\"\r\n%2F").to_str().unwrap(),
        "inline; filename=\"_a_b____2F.pdf\"; filename*=UTF-8''_a_b___%252F.pdf"
    );
    assert_eq!(
        single_pdf_disposition("...").to_str().unwrap(),
        "inline; filename=\"recipe.pdf\"; filename*=UTF-8''recipe.pdf"
    );
    assert!(single_pdf_disposition("CON")
        .to_str()
        .unwrap()
        .contains("\"_CON.pdf\""));
    assert!(
        single_pdf_disposition(&"é".repeat(200))
            .to_str()
            .unwrap()
            .len()
            < 600
    );
}

#[derive(Deserialize, Default)]
struct PdfSelection {
    selected: Option<String>,
}

const MAX_SELECTED_PDF_BYTES: usize = 1024 * 1024;

fn parse_pdf_selection(selected: &str) -> Result<HashSet<&str>, ApiError> {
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
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(invalid());
        }
        ids.insert(id);
    }
    Ok(ids)
}

async fn public_collection_pdf(State(state): State<RecipeService>) -> Result<Response, ApiError> {
    collection_pdf(state, PdfSelection::default()).await
}

async fn public_selected_pdf(
    State(state): State<RecipeService>,
    Form(selection): Form<PdfSelection>,
) -> Result<Response, ApiError> {
    if selection.selected.as_deref().is_none_or(str::is_empty) {
        return Err(ApiError::new("invalid_request", "Select recipes to print"));
    }
    collection_pdf(state, selection).await
}

async fn collection_pdf(
    state: RecipeService,
    selection: PdfSelection,
) -> Result<Response, ApiError> {
    let selected_ids = selection
        .selected
        .as_deref()
        .map(parse_pdf_selection)
        .transpose()?;
    let permit = pdf_permit().await?;
    let recipes: Vec<_> = public_rows(&state, false)
        .await?
        .into_iter()
        .map(|public| public.revision)
        .filter(|row| {
            selected_ids
                .as_ref()
                .is_none_or(|selected| selected.contains(row.recipe_id.as_str()))
        })
        .collect();
    if recipes.is_empty() {
        return Err(ApiError::new("not_found", "No recipes to print"));
    }
    let selected = selection.selected.is_some();
    let disposition = collection_pdf_disposition(&recipes);
    let bytes = logs::spawn_blocking(move || -> Result<Vec<u8>, ApiError> {
        let _permit = permit;
        if selected {
            let mut pages = Vec::new();
            let mut input_size = 0;
            for row in recipes {
                let page = cached_pdf(&state, &row)?;
                input_size =
                    pdf::add_stitch_input_size(input_size, page.len()).map_err(render_error)?;
                pages.push(page);
            }
            pdf::stitch(&pages).map_err(render_error)
        } else {
            let recipes = recipes
                .iter()
                .map(|row| pdf_input(&state, row, row.servings as u32))
                .collect::<Result<Vec<_>, _>>()?;
            pdf::render_collection(&recipes).map_err(render_error)
        }
    })
    .await
    .map_err(internal_error)??;
    let mut response = bytes.into_response();
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/pdf"),
    );
    response
        .headers_mut()
        .insert(axum::http::header::CONTENT_DISPOSITION, disposition);
    Ok(response)
}

/// A recipe's PDF at its original serving count, rendered on a cache miss.
fn cached_pdf(state: &RecipeService, row: &RevisionRow) -> Result<Arc<Vec<u8>>, ApiError> {
    if let Some(bytes) = state.pdf_cache.get(&row.id) {
        return Ok(bytes);
    }
    let (view, image) = pdf_input(state, row, row.servings as u32)?;
    state
        .pdf_cache
        .render(&row.id, &view, image.as_deref())
        .map_err(|error| render_error(error.with_recipe_title(&view.title)))
}

fn pdf_input(
    state: &RecipeService,
    row: &RevisionRow,
    servings: u32,
) -> Result<(ScaledRecipe, Option<Vec<u8>>), ApiError> {
    let view = scaled_view(state, row, servings)?;
    let image = view
        .image
        .as_ref()
        .map(|image| state.images.get(&image.r#ref).map_err(internal_error))
        .transpose()?;
    Ok((view, image))
}

async fn warm_cached_pdf(state: &RecipeService, revision: &str) -> Option<bool> {
    let cache = state.pdf_cache.clone();
    let revision = revision.to_owned();
    logs::spawn_blocking(move || cache.warm_cached(&revision))
        .await
        .ok()
        .flatten()
}

// A single background worker shares the foreground PDF render budget.
fn warm_pdfs(state: RecipeService, revision_set: String) {
    let mut pending = state.pdf_pending.lock().unwrap();
    let Ok(warming) = state.pdf_warming.clone().try_acquire_owned() else {
        *pending = Some(revision_set);
        return;
    };
    if !should_warm(&state, &revision_set) {
        return;
    }
    *pending = None;
    drop(pending);
    tokio::spawn(async move {
        let mut revision_set = revision_set;
        loop {
            warm_pass(&state, revision_set.clone()).await;
            // Hold the pending lock while releasing the permit, so a request
            // cannot be lost between the last check and the worker exiting.
            let mut pending = state.pdf_pending.lock().unwrap();
            match pending.take() {
                Some(next) if next != revision_set && should_warm(&state, &next) => {
                    revision_set = next;
                }
                _ => {
                    drop(warming);
                    break;
                }
            }
        }
    });
}

fn should_warm(state: &RecipeService, revision_set: &str) -> bool {
    if state
        .pdf_warmed_revision_set
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|set| set == revision_set)
    {
        return false;
    }
    if state
        .pdf_retry_after
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|(set, until)| set == revision_set && Instant::now() < *until)
    {
        return false;
    }
    true
}

async fn warm_pass(state: &RecipeService, revision_set: String) {
    let cache = state.pdf_cache.clone();
    if !matches!(
        logs::spawn_blocking(move || cache.storage_ready()).await,
        Ok(true)
    ) {
        *state.pdf_retry_after.lock().unwrap() =
            Some((revision_set, Instant::now() + Duration::from_secs(30)));
        return;
    }
    let Ok(rows) = public_rows(state, false).await else {
        *state.pdf_retry_after.lock().unwrap() =
            Some((revision_set, Instant::now() + Duration::from_secs(30)));
        return;
    };
    let current_revisions: HashSet<_> = rows.iter().map(|row| row.revision.id.as_str()).collect();
    state
        .pdf_unrenderable
        .lock()
        .unwrap()
        .retain(|revision| current_revisions.contains(revision.as_str()));
    let mut complete = true;
    for public in rows {
        let row = public.revision;
        if state.pdf_unrenderable.lock().unwrap().contains(&row.id) {
            continue;
        }
        if let Some(stored) = warm_cached_pdf(state, &row.id).await {
            if !stored {
                complete = false;
                break;
            }
            continue;
        }
        let permit = loop {
            if let Some(permit) = background_pdf_permit(pdf_workers()) {
                break permit;
            }
            // Do not join the semaphore's FIFO queue: a two-permit waiter
            // would hold up foreground requests when only one slot is free.
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let state = state.clone();
        let success = logs::spawn_blocking(move || {
            let _permit = permit;
            // Check again after waiting for a worker: an export may have
            // filled the entry while this task was queued.
            if let Some(stored) = state.pdf_cache.warm_cached(&row.id) {
                return if stored { Some(true) } else { None };
            }
            if let Ok((view, image)) = pdf_input(&state, &row, row.servings as u32) {
                return match state.pdf_cache.warm(&row.id, &view, image.as_deref()) {
                    Ok(true) => Some(true),
                    Ok(false) => None,
                    Err(error @ pdf::RenderError::Compile(_)) => {
                        tracing::error!(recipe_id = row.recipe_id, revision = row.id, %error, "recipe PDF could not be prepared");
                        Some(false)
                    }
                    // Fit failures are deterministic for an immutable revision.
                    Err(error) => {
                        tracing::warn!(recipe_id = row.recipe_id, revision = row.id, %error, "recipe PDF does not fit");
                        state.pdf_unrenderable.lock().unwrap().insert(row.id);
                        Some(true)
                    }
                };
            }
            Some(false)
        })
        .await;
        match success {
            Ok(Some(success)) => complete &= success,
            _ => {
                complete = false;
                break;
            }
        }
    }
    if complete {
        *state.pdf_warmed_revision_set.lock().unwrap() = Some(revision_set);
        *state.pdf_retry_after.lock().unwrap() = None;
    } else {
        *state.pdf_retry_after.lock().unwrap() =
            Some((revision_set, Instant::now() + Duration::from_secs(30)));
    }
}

#[cfg(test)]
mod warming_tests {
    use super::*;

    #[test]
    fn selection_is_bounded_and_parsed_once() {
        let ids = parse_pdf_selection("rcp_one,rcp_two,rcp_one").unwrap();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains("rcp_two"));
        for invalid in [
            "",
            "rcp_one,",
            "rcp one",
            &"x".repeat(MAX_SELECTED_PDF_BYTES + 1),
        ] {
            assert!(parse_pdf_selection(invalid).is_err());
        }
        assert_eq!(
            parse_pdf_selection(&vec!["x"; 1001].join(","))
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn background_uses_shared_budget_and_leaves_a_foreground_slot() {
        let workers = Arc::new(tokio::sync::Semaphore::new(2));
        let background = background_pdf_permit(&workers).unwrap();
        assert!(background_pdf_permit(&workers).is_none());
        let foreground = workers.clone().try_acquire_owned().unwrap();
        assert!(workers.clone().try_acquire_owned().is_err());
        drop((background, foreground));
        let foreground = workers.clone().try_acquire_owned().unwrap();
        assert!(background_pdf_permit(&workers).is_none());
        drop(foreground);
        assert!(background_pdf_permit(&workers).is_some());
    }

    #[tokio::test]
    async fn warming_processes_latest_request_when_worker_is_busy() {
        let _guard = pdf_test_lock().lock().await;
        let dir = tempfile::tempdir().unwrap();
        let pool = database::connect(std::path::Path::new(":memory:"))
            .await
            .unwrap();
        database::migrate(&pool).await.unwrap();
        sqlx::query("INSERT INTO recipes(id,current_revision_id,deleted) VALUES('rcp_1234567890','rev_one',0)")
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body,deleted) VALUES('rev_one','rcp_1234567890','2026-01-01','cook','Soup','',2,'[]','Cook water.',0)")
            .execute(&pool).await.unwrap();
        let state = RecipeService::new(
            pool.clone(),
            Arc::new(FileImageStorage::new(dir.path())),
            None,
        );
        let foreground = pdf_permit().await.unwrap();
        warm_pdfs(state.clone(), "old".into());
        tokio::time::sleep(Duration::from_millis(150)).await;
        sqlx::query("INSERT INTO recipes(id,current_revision_id,deleted) VALUES('rcp_abcdef1234','rev_two',0)")
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body,deleted) VALUES('rev_two','rcp_abcdef1234','2026-01-01','cook','Pie','',2,'[]','Bake.',0)")
            .execute(&pool).await.unwrap();
        warm_pdfs(state.clone(), "intermediate".into());
        warm_pdfs(state.clone(), "latest".into());
        drop(foreground);
        drop(
            tokio::time::timeout(Duration::from_secs(3), state.pdf_warming.acquire())
                .await
                .unwrap()
                .unwrap(),
        );
        assert_eq!(
            state.pdf_warmed_revision_set.lock().unwrap().as_deref(),
            Some("latest")
        );
        assert!(state.pdf_cache.get("rev_two").is_some());
    }

    #[tokio::test]
    async fn permanent_fit_failure_is_not_retried_with_transient_failure() {
        let _guard = pdf_test_lock().lock().await;
        let dir = tempfile::tempdir().unwrap();
        let pool = database::connect(std::path::Path::new(":memory:"))
            .await
            .unwrap();
        database::migrate(&pool).await.unwrap();
        sqlx::query("INSERT INTO recipes(id,current_revision_id,deleted) VALUES('rcp_1234567890','rev_fit',0),('rcp_abcdef1234','rev_image',0)")
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body,deleted,image_ref) VALUES('rev_fit','rcp_1234567890','2026-01-01','cook',?,'',2,'[]','Cook.',0,NULL),('rev_image','rcp_abcdef1234','2026-01-01','cook','Soup','',2,'[]','Cook.',0,'img_missing')")
            .bind("W".repeat(1000)).execute(&pool).await.unwrap();
        let state = RecipeService::new(
            pool.clone(),
            Arc::new(FileImageStorage::new(dir.path())),
            None,
        );
        warm_pdfs(state.clone(), "set".into());
        drop(state.pdf_warming.acquire().await.unwrap());
        assert!(state.pdf_unrenderable.lock().unwrap().contains("rev_fit"));
        assert!(state.pdf_retry_after.lock().unwrap().is_some());
        // Change the fixture in place to detect an erroneous second render.
        sqlx::query("UPDATE recipe_revisions SET title='Now fits' WHERE id='rev_fit'")
            .execute(&pool)
            .await
            .unwrap();
        *state.pdf_retry_after.lock().unwrap() = None;
        warm_pdfs(state.clone(), "set".into());
        drop(state.pdf_warming.acquire().await.unwrap());
        assert!(state.pdf_cache.get("rev_fit").is_none());
        assert!(state.pdf_retry_after.lock().unwrap().is_some());
    }

    #[tokio::test]
    async fn unwritable_cache_does_not_repeat_large_library_warming_after_eviction() {
        let _guard = pdf_test_lock().lock().await;
        let dir = tempfile::tempdir().unwrap();
        let pool = database::connect(std::path::Path::new(":memory:"))
            .await
            .unwrap();
        database::migrate(&pool).await.unwrap();
        sqlx::query("WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<256) INSERT INTO recipes(id,current_revision_id,deleted) SELECT printf('rcp_%010d',i),printf('rev_%03d',i),0 FROM n")
            .execute(&pool).await.unwrap();
        sqlx::query("WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<256) INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body,deleted) SELECT printf('rev_%03d',i),printf('rcp_%010d',i),'2026-01-01','cook',printf('Soup %03d',i),'',2,'[]','Cook.',0 FROM n")
            .execute(&pool).await.unwrap();
        let blocked = dir.path().join("blocked");
        std::fs::write(&blocked, b"not a directory").unwrap();
        let mut state = RecipeService::new(pool, Arc::new(FileImageStorage::new(dir.path())), None);
        state.pdf_cache = Arc::new(pdf::PdfCache::new(Some(blocked), "test"));
        warm_pdfs(state.clone(), "set".into());
        drop(state.pdf_warming.acquire().await.unwrap());
        assert!(state.pdf_cache.get("rev_000").is_some());
        assert!(state.pdf_cache.get("rev_001").is_none());
        state.pdf_cache.clear_memory();
        *state.pdf_retry_after.lock().unwrap() = None;
        warm_pdfs(state.clone(), "set".into());
        drop(state.pdf_warming.acquire().await.unwrap());
        assert!(state.pdf_cache.get("rev_000").is_none());
        assert!(state.pdf_retry_after.lock().unwrap().is_some());
    }

    #[tokio::test]
    async fn failed_input_is_retried_for_the_same_revision_set() {
        let _guard = pdf_test_lock().lock().await;
        let dir = tempfile::tempdir().unwrap();
        let pool = database::connect(std::path::Path::new(":memory:"))
            .await
            .unwrap();
        database::migrate(&pool).await.unwrap();
        sqlx::query("INSERT INTO recipes(id,current_revision_id,deleted) VALUES('rcp_1234567890','rev_one',0)")
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body,deleted,image_ref) VALUES('rev_one','rcp_1234567890','2026-01-01','cook','Soup','',2,'[]','Cook water.',0,'img_missing')")
            .execute(&pool).await.unwrap();
        let images = Arc::new(FileImageStorage::new(dir.path()));
        let state = RecipeService::new(pool, images.clone(), None);
        warm_pdfs(state.clone(), "set".into());
        drop(state.pdf_warming.acquire().await.unwrap());
        assert_eq!(*state.pdf_warmed_revision_set.lock().unwrap(), None);

        let mut bytes = io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut bytes, image::ImageFormat::Jpeg)
            .unwrap();
        images.put("img_missing", &bytes.into_inner()).unwrap();
        assert!(state.pdf_retry_after.lock().unwrap().is_some());
        warm_pdfs(state.clone(), "set".into());
        drop(state.pdf_warming.acquire().await.unwrap());
        assert!(state.pdf_cache.get("rev_one").is_none());
        *state.pdf_retry_after.lock().unwrap() = None;
        warm_pdfs(state.clone(), "set".into());
        drop(state.pdf_warming.acquire().await.unwrap());
        assert_eq!(
            state.pdf_warmed_revision_set.lock().unwrap().as_deref(),
            Some("set")
        );
        assert!(state.pdf_cache.get("rev_one").is_some());

        let blocked = dir.path().join("blocked-cache");
        std::fs::write(&blocked, b"not a directory").unwrap();
        let mut retry = RecipeService::new(state.pool.clone(), images, None);
        retry.pdf_cache = Arc::new(pdf::PdfCache::new(Some(blocked.clone()), "test"));
        warm_pdfs(retry.clone(), "set".into());
        drop(retry.pdf_warming.acquire().await.unwrap());
        assert_eq!(*retry.pdf_warmed_revision_set.lock().unwrap(), None);
        assert!(retry.pdf_cache.get("rev_one").is_some());
        std::fs::remove_file(blocked).unwrap();
        *retry.pdf_retry_after.lock().unwrap() = None;
        warm_pdfs(retry.clone(), "set".into());
        drop(retry.pdf_warming.acquire().await.unwrap());
        assert_eq!(
            retry.pdf_warmed_revision_set.lock().unwrap().as_deref(),
            Some("set")
        );

        let restarted = pdf::PdfCache::new(Some(dir.path().join("blocked-cache")), "test");
        assert!(restarted.get("rev_one").is_some());

        sqlx::query("UPDATE recipe_revisions SET title = ? WHERE id = 'rev_one'")
            .bind("W".repeat(1000))
            .execute(&state.pool)
            .await
            .unwrap();
        let mut render_retry = RecipeService::new(state.pool.clone(), state.images.clone(), None);
        render_retry.pdf_cache = Arc::new(pdf::PdfCache::new(None, "test"));
        warm_pdfs(render_retry.clone(), "set".into());
        drop(render_retry.pdf_warming.acquire().await.unwrap());
        assert_eq!(
            render_retry
                .pdf_warmed_revision_set
                .lock()
                .unwrap()
                .as_deref(),
            Some("set")
        );
        sqlx::query("UPDATE recipe_revisions SET title = 'Soup' WHERE id = 'rev_one'")
            .execute(&state.pool)
            .await
            .unwrap();
        warm_pdfs(render_retry.clone(), "set".into());
        drop(render_retry.pdf_warming.acquire().await.unwrap());
        assert!(render_retry.pdf_cache.get("rev_one").is_none());
        // Production revisions are immutable; the fixture above deliberately
        // edited one in place, so clear its remembered failure for this check.
        render_retry
            .pdf_unrenderable
            .lock()
            .unwrap()
            .remove("rev_one");
        warm_pdfs(render_retry.clone(), "new-set".into());
        drop(render_retry.pdf_warming.acquire().await.unwrap());
        assert_eq!(
            render_retry
                .pdf_warmed_revision_set
                .lock()
                .unwrap()
                .as_deref(),
            Some("new-set")
        );

        let mut delayed = RecipeService::new(state.pool.clone(), state.images.clone(), None);
        delayed.pdf_cache = Arc::new(pdf::PdfCache::new(None, "test"));
        let foreground = pdf_permit().await.unwrap();
        warm_pdfs(delayed.clone(), "set".into());
        assert!(
            tokio::time::timeout(Duration::from_millis(100), delayed.pdf_warming.acquire())
                .await
                .is_err()
        );
        let second_foreground = tokio::time::timeout(Duration::from_secs(1), pdf_permit())
            .await
            .unwrap()
            .unwrap();
        drop(second_foreground);
        drop(foreground);
        drop(
            tokio::time::timeout(Duration::from_secs(3), delayed.pdf_warming.acquire())
                .await
                .unwrap()
                .unwrap(),
        );
        assert_eq!(
            delayed.pdf_warmed_revision_set.lock().unwrap().as_deref(),
            Some("set")
        );
    }
}

fn render_error(error: pdf::RenderError) -> ApiError {
    match error {
        pdf::RenderError::CollectionTooLarge => ApiError::new(
            "print_does_not_fit",
            "Selected recipe PDFs exceed the export size limit; select fewer recipes",
        ),
        pdf::RenderError::DoesNotFit { pages, title } => ApiError::new(
            "print_does_not_fit",
            "Recipe does not fit on one landscape A4 page at the minimum font size of 8 pt",
        )
        .with_details(serde_json::json!({
            "page_count_at_minimum_font_size": pages,
            "recipe_title": title,
            "minimum_font_size_pt": 8,
            "maximum_font_size_pt": 12
        })),
        pdf::RenderError::TitleDoesNotFit { title } => ApiError::new(
            "print_does_not_fit",
            "Recipe title does not fit on one line at the minimum font size of 9 pt",
        )
        .with_details(serde_json::json!({
            "recipe_title": title,
            "minimum_title_font_size_pt": 9,
        })),
        pdf::RenderError::IngredientWordDoesNotFit { title } => ApiError::new(
            "print_does_not_fit",
            "An ingredient word is too wide to fit in the method panel at 8 pt",
        )
        .with_details(serde_json::json!({
            "recipe_title": title,
            "minimum_font_size_pt": 8,
        })),
        pdf::RenderError::TextDoesNotFit { title } => ApiError::new(
            "print_does_not_fit",
            "Recipe text is too wide to fit at the minimum font size of 8 pt",
        )
        .with_details(serde_json::json!({
            "recipe_title": title,
            "minimum_font_size_pt": 8,
        })),
        pdf::RenderError::Compile(message) => internal_error(message),
    }
}

#[derive(Deserialize)]
struct ValidationRequest {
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
    references: Vec<RecipeReference>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    defining_ingredients: Option<Vec<DefiningIngredient>>,
    #[serde(default)]
    cuisine: Option<Cuisine>,
    #[serde(default)]
    image_ref: Option<String>,
    /// Explicit slug to check; defaults to the one derived from the title.
    #[serde(default)]
    slug: Option<String>,
    /// Existing recipe or draft this candidate belongs to, so that it does not
    /// conflict with itself.
    #[serde(default)]
    recipe_id: Option<String>,
    #[serde(default)]
    draft_id: Option<String>,
}

async fn validate_recipe(
    state: &RecipeService,
    request: ValidationRequest,
) -> Result<serde_json::Value, ApiError> {
    let mut warnings = state.parse_body(&request.body)?;
    warnings.extend(countable_weight_warnings(state, &request.body).await?);
    warnings.extend(uncategorized_warnings(state, &request.body).await?);
    let write = RecipeWrite {
        slug: request.slug.clone(),
        title: request.title.clone(),
        description: request.description.clone(),
        servings: request.servings,
        tags: request.tags.clone(),
        defining_ingredients: request.defining_ingredients.clone(),
        cuisine: request.cuisine.clone(),
        source_url: request.source_url.clone(),
        references: request.references.clone(),
        notes: request.notes.clone(),
        body: request.body.clone(),
    };
    validate_write(&write)?;
    let slug = {
        let mut conn = state.pool.acquire().await.map_err(internal_error)?;
        // A draft of an existing recipe validates as that recipe, so it keeps
        // its current slug and does not conflict with itself.
        let recipe_id = match (&request.recipe_id, &request.draft_id) {
            (Some(recipe_id), _) => Some(recipe_id.clone()),
            (None, Some(draft_id)) => {
                sqlx::query_scalar("SELECT base_recipe_id FROM recipe_drafts WHERE id = ?")
                    .bind(draft_id)
                    .fetch_optional(&mut *conn)
                    .await
                    .map_err(internal_error)?
                    .flatten()
            }
            (None, None) => None,
        };
        let (_, warning) = cuisine::resolve(&mut conn, &write, recipe_id.as_deref()).await?;
        warnings.extend(warning);
        slug::resolve(
            &mut conn,
            &write,
            recipe_id.as_deref(),
            request.draft_id.as_deref(),
        )
        .await?
    };
    if let Some(image_ref) = request.image_ref.as_deref() {
        if !image_ref.starts_with("img_")
            || !state.images.exists(image_ref).map_err(internal_error)?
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
    let ingredients = ingredient_names(&request.body);
    let mut resolutions = Vec::new();
    for name in &ingredients {
        let normalized = normalize(name);
        let found = resolve_ingredient_id(&state.pool, &normalized).await?;
        resolutions.push(serde_json::json!({
            "wording": name,
            "ingredient_id": found,
            "would_create": found.is_none(),
            "normalized_name": normalized
        }));
    }
    let row = RevisionRow {
        id: "dry-run".to_owned(),
        recipe_id: "dry-run".to_owned(),
        created_at: String::new(),
        author_label: String::new(),
        title: request.title,
        description: request.description,
        servings: request.servings as i64,
        tags: serde_json::to_string(&request.tags).map_err(internal_error)?,
        defining_ingredients: None,
        cuisine: None,
        source_url: request.source_url,
        reference_json: serde_json::to_string(&request.references).map_err(internal_error)?,
        notes: request.notes,
        body: request.body,
        deleted: 0,
        image_ref: request.image_ref,
        slug: None,
    };
    let view = scaled_view(state, &row, target)?;
    let permit = pdf_permit().await?;
    let fit_view = view.clone();
    let fit_image = fit_view
        .image
        .as_ref()
        .map(|image| state.images.get(&image.r#ref).map_err(internal_error))
        .transpose()?;
    let fit = logs::spawn_blocking(move || {
        let _permit = permit;
        pdf::render(&fit_view, fit_image.as_deref())
    })
    .await
    .map_err(internal_error)?;
    let (fits, font_size_pt, status) = match fit {
        Ok(rendered) => (true, Some(rendered.font_size_pt), "fits"),
        Err(
            pdf::RenderError::DoesNotFit { .. }
            | pdf::RenderError::TitleDoesNotFit { .. }
            | pdf::RenderError::IngredientWordDoesNotFit { .. }
            | pdf::RenderError::TextDoesNotFit { .. },
        ) => (false, None, "does_not_fit"),
        Err(pdf::RenderError::Compile(message)) => return Err(internal_error(message)),
        Err(pdf::RenderError::CollectionTooLarge) => {
            return Err(render_error(pdf::RenderError::CollectionTooLarge))
        }
    };
    Ok(serde_json::json!({
        "slug": slug,
        "ingredients": view.ingredients,
        "resolutions": resolutions,
        "warnings": warnings,
        "print_fit": {
            "fits": fits,
            "font_size_pt": font_size_pt,
            "status": status,
            "minimum_font_size_pt": 8
        }
    }))
}

/// Validate a saved draft as `validate_recipe` would.
async fn validate_draft(
    state: &RecipeService,
    draft: &DraftDocument,
) -> Result<serde_json::Value, ApiError> {
    let mut request: ValidationRequest =
        serde_json::from_value(draft.document.clone()).map_err(|error| {
            ApiError::new(
                "invalid_request",
                format!("Draft is not ready to publish: {error}"),
            )
        })?;
    request.draft_id = Some(draft.id.clone());
    request.recipe_id = draft.base_recipe_id.clone();
    request.image_ref = None;
    request.target_servings = None;
    validate_recipe(state, request).await
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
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

fn safe_source_url(value: &str) -> Option<&str> {
    let authority = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"))?
        .split(['/', '?', '#'])
        .next()?;
    (!authority.is_empty()
        && !authority.starts_with('.')
        && !authority.ends_with('.')
        && !value.chars().any(char::is_whitespace))
    .then_some(value)
}

const PUBLIC_CSS: &str = concat!(
    include_str!("../assets/site.css"),
    "\n",
    include_str!("../assets/recipe-detail.css")
);
use ingredient_pages::{INGREDIENT_FILTER_JS, INGREDIENT_GRAPH_JS};
const RECIPE_SORT_JS: &str = include_str!("../assets/recipe-sort.js");
const PDF_SHARE_JS: &str = include_str!("../assets/pdf-share.js");
const RECIPE_SELECTION_JS: &str = include_str!("../assets/recipe-selection.js");
const RECIPE_SEARCH_JS: &str = include_str!("../assets/recipe-search.js");

fn asset_version(content: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(content.as_bytes()))
}

async fn public_stylesheet() -> impl IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "text/css; charset=utf-8")],
        PUBLIC_CSS,
    )
}

async fn public_ingredient_graph_js() -> impl IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/javascript; charset=utf-8",
        )],
        INGREDIENT_GRAPH_JS,
    )
}

async fn public_ingredient_filter() -> impl IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/javascript; charset=utf-8",
        )],
        INGREDIENT_FILTER_JS,
    )
}

async fn public_recipe_sort() -> impl IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/javascript; charset=utf-8",
        )],
        RECIPE_SORT_JS,
    )
}

async fn public_recipe_search() -> impl IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/javascript; charset=utf-8",
        )],
        RECIPE_SEARCH_JS,
    )
}

async fn public_pdf_share() -> impl IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/javascript; charset=utf-8",
        )],
        PDF_SHARE_JS,
    )
}

async fn public_recipe_selection() -> impl IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/javascript; charset=utf-8",
        )],
        RECIPE_SELECTION_JS,
    )
}

async fn public_font() -> impl IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "font/ttf")],
        include_bytes!("../assets/Lora.ttf").as_slice(),
    )
}

async fn public_display_font() -> impl IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "font/woff2")],
        include_bytes!("../assets/BricolageGrotesque.woff2").as_slice(),
    )
}

const SEARCH_ICON: &str = "<svg class=\"search-icon\" aria-hidden=\"true\" width=\"18\" height=\"18\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2.2\" stroke-linecap=\"round\"><circle cx=\"11\" cy=\"11\" r=\"7\"/><path d=\"m20 20-3.5-3.5\"/></svg>";

/// The recipe search in the site header. `hidden` carries the active filters
/// on the index so a search keeps them.
fn header_search(hidden: &str, q: &str, placeholder: &str) -> String {
    format!(
        "<form class=\"recipe-search\" action=\"/recipes\" method=\"get\" role=\"search\">{hidden}<label class=\"sr-only\" for=\"recipe-search-q\">Search recipes</label>{SEARCH_ICON}<input id=\"recipe-search-q\" type=\"search\" name=\"q\" value=\"{}\" placeholder=\"{}\"><button class=\"sr-only\" type=\"submit\">Search</button></form>",
        escape_html(q),
        escape_html(placeholder)
    )
}

fn public_page(state: &RecipeService, meta: seo::PageMeta, content: &str) -> Response {
    public_page_with_search(
        state,
        meta,
        content,
        &header_search("", "", "Search recipes"),
    )
}

fn public_page_with_search(
    state: &RecipeService,
    meta: seo::PageMeta,
    content: &str,
    search: &str,
) -> Response {
    let page_title = if meta.title == "Rik’s Cookbook" {
        escape_html(&meta.title)
    } else {
        format!("{} | Rik’s Cookbook", escape_html(&meta.title))
    };
    let head_meta = seo::head_tags(state, &meta);
    html(format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"color-scheme\" content=\"light\"><title>{}</title>{head_meta}<link rel=\"stylesheet\" href=\"/assets/site.css?v={}\"></head><body><a class=\"skip-link\" href=\"#main\">Skip to content</a><header class=\"site-header\"><div class=\"site-header-inner\"><a class=\"site-brand\" href=\"/recipes\">Rik’s <span>Cookbook</span></a>{search}<nav class=\"site-nav\" aria-label=\"Site\"><a href=\"/ingredients\">Ingredients</a><a href=\"/guides\">Guides</a>{}</nav></div></header><main id=\"main\">{}</main><footer class=\"site-footer\">{}</footer></body></html>",
        page_title, asset_version(PUBLIC_CSS), seo::HOME_LINK, content, seo::HOME_LINK
    ))
}

/// A controlled kind of dish, set as a recipe tag.
struct DishType {
    label: &'static str,
    /// The normalized tag.
    tag: &'static str,
    /// CSS class that sets the `--dish` colour.
    class: &'static str,
}

const DISH_TYPES: &[DishType] = &[
    DishType {
        label: "Main dish",
        tag: "main dish",
        class: "dish-main",
    },
    DishType {
        label: "Side dish",
        tag: "side dish",
        class: "dish-side",
    },
    DishType {
        label: "Dessert",
        tag: "dessert",
        class: "dish-dessert",
    },
    DishType {
        label: "Bread",
        tag: "bread",
        class: "dish-bread",
    },
    DishType {
        label: "Drink",
        tag: "drink",
        class: "dish-drink",
    },
    DishType {
        label: "Condiment",
        tag: "condiment",
        class: "dish-condiment",
    },
];

/// The dish type that represents a recipe: the first in list order if it has
/// several.
fn dish_type(tags: &[String]) -> Option<&'static DishType> {
    DISH_TYPES
        .iter()
        .find(|dish| tags.iter().any(|tag| normalize(tag) == dish.tag))
}

/// Filters on the recipe index, parsed from the query string. `tag` may repeat:
/// at most one dish type plus any number of other recipe tags, all of which a
/// recipe must have. Every link on the index is built from a modified copy, so
/// filters combine instead of replacing each other.
#[derive(Clone, Default)]
struct Browse {
    q: String,
    /// Normalized dish type, one of `DISH_TYPES`.
    dish: Option<String>,
    /// Other normalized recipe tags, in the order they were added.
    tags: Vec<String>,
    /// Normalized defining-ingredient category; only used with "main dish".
    category: Option<String>,
    /// Normalized cuisine name.
    cuisine: Option<String>,
    quick: bool,
    newest: bool,
}

impl Browse {
    fn parse(raw: Option<&str>) -> Self {
        Self::parse_with_tag(raw, None)
    }

    /// Parses the query, then adds `extra_tag` (from a `/tags/...` path).
    /// The category is applied last so a path dish type can keep it.
    fn parse_with_tag(raw: Option<&str>, extra_tag: Option<&str>) -> Self {
        let mut browse = Browse::default();
        let mut category = None;
        for (key, value) in form_urlencoded::parse(raw.unwrap_or("").as_bytes()) {
            let value = value.trim();
            match key.as_ref() {
                "q" => browse.q = value.to_owned(),
                "tag" if !value.is_empty() => browse.add_tag(value),
                "category" if !value.is_empty() => category = Some(normalize(value)),
                "cuisine" if !value.is_empty() => browse.cuisine = Some(normalize(value)),
                "quick" => browse.quick |= value == "true",
                "sort" => browse.newest = value == "added",
                _ => {}
            }
        }
        if let Some(tag) = extra_tag {
            browse.add_tag(tag);
        }
        if browse.dish.as_deref() == Some("main dish") {
            browse.category = category;
        }
        browse
    }

    /// Adds a recipe tag: a dish type replaces the current one and "quick"
    /// turns on the Quick filter; any other tag narrows the results.
    fn add_tag(&mut self, tag: &str) {
        let tag = normalize(tag);
        if tag == "quick" {
            self.quick = true;
        } else if DISH_TYPES.iter().any(|dish| dish.tag == tag) {
            self.set_dish(Some(tag));
        } else if !self.tags.contains(&tag) {
            self.tags.push(tag);
        }
    }

    fn with_tag(&self, tag: &str) -> Self {
        let mut next = self.clone();
        next.add_tag(tag);
        next
    }

    fn set_dish(&mut self, dish: Option<String>) {
        if dish.as_deref() != Some("main dish") {
            self.category = None;
        }
        self.dish = dish;
    }

    /// Filter parameters other than the search text and sort order.
    fn filter_params(&self) -> Vec<(&'static str, String)> {
        let mut params: Vec<_> = self.dish.iter().map(|dish| ("tag", dish.clone())).collect();
        params.extend(self.tags.iter().map(|tag| ("tag", tag.clone())));
        if let Some(category) = &self.category {
            params.push(("category", category.clone()));
        }
        if let Some(cuisine) = &self.cuisine {
            params.push(("cuisine", cuisine.clone()));
        }
        if self.quick {
            params.push(("quick", "true".to_owned()));
        }
        params
    }

    fn href(&self) -> String {
        let mut params = self.filter_params();
        if !self.q.is_empty() {
            params.push(("q", self.q.clone()));
        }
        if self.newest {
            params.push(("sort", "added".to_owned()));
        }
        if params.is_empty() {
            return "/recipes".into();
        }
        let query = params
            .iter()
            .map(|(key, value)| format!("{key}={}", query_component(value)))
            .collect::<Vec<_>>()
            .join("&");
        format!("/recipes?{query}")
    }

    /// Hidden inputs that carry the filters through the search and sort forms.
    fn hidden_inputs(&self) -> String {
        self.filter_params()
            .iter()
            .map(|(key, value)| {
                format!(
                    "<input type=\"hidden\" name=\"{key}\" value=\"{}\">",
                    escape_html(value)
                )
            })
            .collect()
    }

    fn has_filters(&self) -> bool {
        self.dish.is_some()
            || !self.tags.is_empty()
            || self.category.is_some()
            || self.cuisine.is_some()
            || self.quick
            || !self.q.is_empty()
    }

    /// Whether `row` passes the filters. The search text is ranked separately
    /// by `search_scores`.
    fn matches(&self, row: &PublicRow) -> bool {
        let tags: Vec<String> = serde_json::from_str::<Vec<String>>(&row.revision.tags)
            .unwrap_or_default()
            .iter()
            .map(|tag| normalize(tag))
            .collect();
        let has = |tag: &str| tags.iter().any(|item| item == tag);
        self.dish.as_deref().is_none_or(has)
            && self.tags.iter().all(|tag| has(tag))
            && (!self.quick || has("quick"))
            && (self.cuisine.is_none()
                || row.cuisine().map(|cuisine| normalize(&cuisine.name)) == self.cuisine)
            && self.category.as_ref().is_none_or(|category| {
                row.revision
                    .defining_ingredients
                    .as_deref()
                    .and_then(|json| serde_json::from_str::<Vec<DefiningIngredient>>(json).ok())
                    .is_some_and(|items| {
                        items
                            .iter()
                            .any(|item| normalize(&item.category) == *category)
                    })
            })
    }
}

/// A filter option with the number of recipes it would show. Options that
/// would show nothing are greyed out and not linked, unless already selected.
fn count_badge(count: usize) -> String {
    format!(
        "<span class=\"filter-count-inline\" aria-label=\"{count} {}\">{count}</span>",
        if count == 1 { "recipe" } else { "recipes" }
    )
}

/// `icon` is trusted HTML shown before the label.
fn filter_link(icon: &str, label: &str, href: &str, selected: bool, count: usize) -> String {
    let count_label = count_badge(count);
    let label = if icon.is_empty() {
        escape_html(label)
    } else {
        format!(
            "<span class=\"filter-label\">{icon}{}</span>",
            escape_html(label)
        )
    };
    if count == 0 && !selected {
        return format!(
            "<span class=\"browse-filter is-empty\" aria-disabled=\"true\">{label} {count_label}</span>"
        );
    }
    format!(
        "<a class=\"browse-filter{}\" data-sort-link href=\"{}\"{}>{label} {count_label}</a>",
        if selected { " is-active" } else { "" },
        escape_html(href),
        if selected {
            " aria-current=\"page\""
        } else {
            ""
        }
    )
}

async fn public_index(
    State(state): State<RecipeService>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    render_index(&state, Browse::parse(raw.as_deref())).await
}

async fn render_index(state: &RecipeService, browse: Browse) -> Result<Response, ApiError> {
    let newest = browse.newest;
    let rows = public_rows(state, newest).await?;
    let mut revision_ids: Vec<_> = rows.iter().map(|row| row.revision.id.as_str()).collect();
    revision_ids.sort_unstable();
    let revision_set = format!("{:x}", Sha256::digest(revision_ids.join("\0").as_bytes()));
    warm_pdfs(state.clone(), revision_set);
    let q = browse.q.as_str();
    let scores = search_scores(state, &rows, q).await?;
    let found = |row: &PublicRow| {
        scores
            .as_ref()
            .is_none_or(|scores| scores.contains_key(&row.revision.id))
    };
    let mut categories = std::collections::BTreeMap::new();
    for row in &rows {
        let tags: Vec<String> = serde_json::from_str(&row.revision.tags).map_err(internal_error)?;
        if tags.iter().any(|tag| normalize(tag) == "main dish") {
            let assignments: Option<Vec<DefiningIngredient>> = row
                .revision
                .defining_ingredients
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(internal_error)?;
            for assignment in assignments.unwrap_or_default() {
                categories
                    .entry(normalize(&assignment.category))
                    .or_insert(assignment.category);
            }
        }
    }
    let total = rows.len();
    let count = |candidate: &Browse| {
        rows.iter()
            .filter(|row| found(row) && candidate.matches(row))
            .count()
    };
    let mut filters = String::new();
    let mut all_dishes = browse.clone();
    all_dishes.set_dish(None);
    filters.push_str(&filter_link(
        "",
        "All",
        &all_dishes.href(),
        browse.dish.is_none(),
        count(&all_dishes),
    ));
    for dish in DISH_TYPES {
        let mut next = browse.clone();
        next.set_dish(Some(dish.tag.to_owned()));
        filters.push_str(&filter_link(
            &format!("<span class=\"dish-dot {}\"></span>", dish.class),
            dish.label,
            &next.href(),
            browse.dish.as_deref() == Some(dish.tag),
            count(&next),
        ));
    }
    let cuisines = cuisine_totals(&rows);
    let active_cuisine = browse.cuisine.as_ref().map(|key| {
        cuisines
            .iter()
            .map(|(cuisine, _)| cuisine)
            .find(|cuisine| normalize(&cuisine.name) == *key)
            .cloned()
            .unwrap_or_else(|| Cuisine {
                name: key.clone(),
                country: None,
            })
    });
    let without_cuisine = Browse {
        cuisine: None,
        ..browse.clone()
    };
    let mut cuisine_filters = String::new();
    if !cuisines.is_empty() {
        cuisine_filters.push_str("<div class=\"filter-group\"><h2>Cuisine</h2><nav class=\"browse-filters\" aria-label=\"Cuisine\">");
        for (cuisine, _) in &cuisines {
            let next = Browse {
                cuisine: Some(normalize(&cuisine.name)),
                ..browse.clone()
            };
            let selected = next.cuisine == browse.cuisine;
            // Choosing the active cuisine again clears it.
            let target = if selected { &without_cuisine } else { &next };
            cuisine_filters.push_str(&filter_link(
                &cuisine::flag(cuisine, ""),
                &cuisine.name,
                &target.href(),
                selected,
                count(&next),
            ));
        }
        cuisine_filters.push_str("</nav></div>");
    }
    let mut quick = browse.clone();
    quick.quick = !browse.quick;
    let quick_count = count(&Browse {
        quick: true,
        ..browse.clone()
    });
    let mut category_filters = String::new();
    if browse.dish.as_deref() == Some("main dish") && !categories.is_empty() {
        category_filters.push_str("<div class=\"filter-group\"><h2>Defining ingredient</h2><nav class=\"browse-filters\" aria-label=\"Defining ingredient\">");
        let mut all = browse.clone();
        all.category = None;
        category_filters.push_str(&filter_link(
            "",
            "All",
            &all.href(),
            browse.category.is_none(),
            count(&all),
        ));
        for (key, label) in &categories {
            let mut next = browse.clone();
            next.category = Some(key.clone());
            category_filters.push_str(&filter_link(
                "",
                label,
                &next.href(),
                browse.category.as_ref() == Some(key),
                count(&next),
            ));
        }
        category_filters.push_str("</nav></div>");
    }
    let mut shown_rows: Vec<_> = rows
        .iter()
        .filter(|row| found(row) && browse.matches(row))
        .collect();
    if let Some(scores) = &scores {
        // Stable: equally good matches keep the chosen sort order.
        shown_rows.sort_by_key(|row| scores[&row.revision.id]);
    }
    let cards = shown_rows.into_iter().map(public_card).collect::<Vec<_>>();
    let shown = cards.len();
    let cards = cards.concat();
    let empty = if cards.is_empty() {
        "<p class=\"empty-notice\">No recipes match these filters.</p>"
    } else {
        ""
    };
    let clear = if browse.has_filters() {
        let cleared = Browse {
            newest,
            ..Browse::default()
        };
        format!(
            "<a class=\"text-link\" data-sort-link href=\"{}\">Clear filters</a>",
            escape_html(&cleared.href())
        )
    } else {
        String::new()
    };
    // Active recipe tags (from tag links on recipe pages), each with a remove link.
    let mut tag_chips = String::new();
    for tag in &browse.tags {
        let mut next = browse.clone();
        next.tags.retain(|item| item != tag);
        tag_chips.push_str(&format!(
            "<a class=\"browse-filter is-active filter-remove\" data-sort-link href=\"{}\" aria-label=\"Remove tag {}\">{} <span aria-hidden=\"true\">×</span></a>",
            escape_html(&next.href()),
            escape_html(tag),
            escape_html(tag)
        ));
    }
    let tag_filters = if tag_chips.is_empty() {
        String::new()
    } else {
        format!("<div class=\"filter-group\"><h2>Tags</h2><nav class=\"browse-filters\" aria-label=\"Tags\">{tag_chips}</nav></div>")
    };
    let quick_count_label = count_badge(quick_count);
    let quick_toggle = if quick_count == 0 && !browse.quick {
        format!("<span class=\"filter-check is-empty\" aria-disabled=\"true\">Quick only {quick_count_label}</span>")
    } else {
        format!(
            "<a class=\"filter-check{}\" data-sort-link href=\"{}\"{}>Quick only {quick_count_label}</a>",
            if browse.quick { " is-active" } else { "" },
            escape_html(&quick.href()),
            if browse.quick { " aria-current=\"page\"" } else { "" }
        )
    };
    let hidden = browse.hidden_inputs();
    // While searching, results are ranked by relevance and the chosen sort only
    // breaks ties; the sort buttons come back when the search is cleared.
    let sort = if scores.is_some() {
        "<p class=\"sort-note\">Best match first</p>".to_owned()
    } else {
        format!(
            "<form class=\"sort-form\" action=\"/recipes\" method=\"get\" aria-label=\"Sort recipes\">{hidden}<button class=\"browse-filter{}\" type=\"submit\" name=\"sort\" value=\"title\" aria-pressed=\"{}\">Alphabetical</button><button class=\"browse-filter{}\" type=\"submit\" name=\"sort\" value=\"added\" aria-pressed=\"{}\">Newest added</button></form>",
            if newest { "" } else { " is-active" },
            !newest,
            if newest { " is-active" } else { "" },
            newest,
        )
    };
    let dish_label = browse.dish.as_deref().and_then(|dish| {
        DISH_TYPES
            .iter()
            .find(|item| item.tag == dish)
            .map(|item| item.label)
    });
    let heading = if !q.is_empty() {
        format!("Results for “{}”", escape_html(q))
    } else {
        let details: Vec<&str> = active_cuisine
            .iter()
            .map(|cuisine| cuisine.name.as_str())
            .chain(browse.tags.iter().map(String::as_str))
            .collect();
        let base = dish_label.unwrap_or(if details.is_empty() {
            "All recipes"
        } else {
            "Recipes"
        });
        if details.is_empty() {
            base.to_owned()
        } else {
            format!(
                "{base} <span class=\"heading-tags\">· {}</span>",
                escape_html(&details.join(", "))
            )
        }
    };
    let shown_label = if shown == 1 {
        "1 recipe".to_owned()
    } else {
        format!("{shown} recipes")
    };
    // Filters that live only in the panel, counted on the mobile Filters button.
    let panel_filters = usize::from(browse.quick)
        + usize::from(browse.category.is_some())
        + usize::from(browse.cuisine.is_some())
        + usize::from(newest)
        + browse.tags.len();
    let filter_badge = if panel_filters > 0 {
        format!(" <span class=\"filter-count\">{panel_filters}</span>")
    } else {
        String::new()
    };
    let cuisine_chip = active_cuisine
        .as_ref()
        .map(|cuisine| {
            format!(
                "<a class=\"browse-filter is-active filter-remove\" data-sort-link href=\"{}\" aria-label=\"Remove cuisine {}\"><span class=\"filter-label\">{}{}</span> <span aria-hidden=\"true\">×</span></a>",
                escape_html(&without_cuisine.href()),
                escape_html(&cuisine.name),
                cuisine::flag(cuisine, ""),
                escape_html(&cuisine.name)
            )
        })
        .unwrap_or_default();
    // The mobile shortcut row repeats the active cuisine, active tags and dish
    // types; only the panel marks the current page.
    let shortcut_filters =
        format!("{cuisine_chip}{tag_chips}{filters}").replace(" aria-current=\"page\"", "");
    let search = header_search(
        &format!(
            "{hidden}<input type=\"hidden\" name=\"sort\" value=\"{}\">",
            if newest { "added" } else { "title" }
        ),
        q,
        &format!("Search {total} recipes"),
    );
    let content = format!(
        "<div class=\"browse-layout\"><aside id=\"filters\" class=\"filter-panel\" aria-label=\"Filter recipes\"><div class=\"filter-sheet-head\"><h2>Filters</h2><a class=\"panel-close\" href=\"#\" aria-label=\"Close filters\">×</a></div><div class=\"filter-group filter-group-dish\"><h2>Dish type</h2><nav class=\"browse-filters\" aria-label=\"Dish type\">{filters}</nav></div>{category_filters}{cuisine_filters}{tag_filters}<div class=\"filter-group\"><h2>Effort</h2>{quick_toggle}</div><div class=\"filter-group\"><h2>Sort</h2>{sort}</div></aside><a class=\"sheet-backdrop\" href=\"#\" tabindex=\"-1\" aria-hidden=\"true\"></a><div class=\"results\"><nav class=\"quick-filters\" aria-label=\"Filter shortcuts\"><a class=\"filters-button\" href=\"#filters\"><svg aria-hidden=\"true\" width=\"14\" height=\"14\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2.4\" stroke-linecap=\"round\"><path d=\"M3 6h18M6 12h12M10 18h4\"/></svg>Filters{filter_badge}</a>{shortcut_filters}</nav><div class=\"results-head\"><h1 class=\"collection-title\">{heading}</h1><p class=\"results-count\" aria-live=\"polite\">{shown_label}{}</p></div>{empty}<section class=\"recipe-grid\" aria-label=\"Recipes\">{cards}</section></div></div><script src=\"/assets/recipe-sort.js?v={}\" defer></script>",
        if clear.is_empty() { String::new() } else { format!(" · {clear}") },
        asset_version(RECIPE_SORT_JS)
    );
    let content = format!(
        "{content}<script src=\"/assets/pdf-share.js?v={}\" defer></script><script src=\"/assets/recipe-selection.js?v={}\" defer></script><script src=\"/assets/recipe-search.js?v={}\" defer></script>",
        asset_version(PDF_SHARE_JS),
        asset_version(RECIPE_SELECTION_JS),
        asset_version(RECIPE_SEARCH_JS)
    );
    // Search, filter and sort variants all share the canonical /recipes URL.
    let meta = seo::PageMeta::new(
        "Rik’s Cookbook",
        "Rik’s personal collection of tried and tested recipes, with ingredients, method and a printable PDF for each.",
        "/recipes",
    );
    Ok(public_page_with_search(state, meta, &content, &search))
}

async fn public_tag(
    State(state): State<RecipeService>,
    Path(tag): Path<String>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    render_index(&state, Browse::parse_with_tag(raw.as_deref(), Some(&tag))).await
}

async fn public_recipe(
    State(state): State<RecipeService>,
    Path(segment): Path<String>,
    Query(query): Query<ServingQuery>,
    RawQuery(raw_query): RawQuery,
) -> Result<impl IntoResponse, ApiError> {
    let (segment, is_pdf) = segment
        .strip_suffix(".pdf")
        .map_or((segment.as_str(), false), |segment| (segment, true));
    let id: String = if segment.starts_with("rcp_") {
        // Old ID-based links (shared before slugs existed) redirect permanently.
        let slug: Option<Option<String>> =
            sqlx::query_scalar("SELECT slug FROM recipes WHERE id=? AND deleted=0")
                .bind(segment)
                .fetch_optional(&state.pool)
                .await
                .map_err(internal_error)?;
        if let Some(Some(slug)) = slug {
            let mut location = format!("/recipes/{slug}{}", if is_pdf { ".pdf" } else { "" });
            if let Some(raw_query) = raw_query.filter(|q| !q.is_empty()) {
                location.push('?');
                location.push_str(&raw_query);
            }
            return Ok((
                StatusCode::MOVED_PERMANENTLY,
                [(axum::http::header::LOCATION, location)],
            )
                .into_response());
        }
        segment.to_owned()
    } else {
        sqlx::query_scalar("SELECT id FROM recipes WHERE slug=? AND deleted=0")
            .bind(segment)
            .fetch_optional(&state.pool)
            .await
            .map_err(internal_error)?
            .ok_or_else(|| ApiError::new("not_found", "Recipe not found"))?
    };
    let id = id.as_str();
    let row = fetch_current(&state.pool, id).await?;
    if row.deleted != 0 {
        return Err(ApiError::new("not_found", "Recipe not found"));
    }
    let slug_path = format!("/recipes/{}", row.slug.as_deref().unwrap_or(id));
    let target = query.servings.unwrap_or(row.servings as u32);
    if is_pdf {
        return recipe_pdf(&state, row, target)
            .await
            .map(IntoResponse::into_response);
    }
    let added: String =
        sqlx::query_scalar("SELECT COALESCE(p.added_at, (SELECT MIN(created_at) FROM recipe_revisions WHERE recipe_id=p.id)) FROM recipes p WHERE p.id=?")
            .bind(id)
            .fetch_one(&state.pool)
            .await
            .map_err(internal_error)?;
    let added = book_archive::publication_time(&added).unwrap_or(added);
    let (view, (ingredients, instructions)) =
        scaled_view_with(&state, &row, target, |recipe, declarations, view| {
            recipe_web::render(recipe, declarations, view, state.parser.converter())
        })?;
    let image = view
        .image
        .as_ref()
        .map(|image| {
            format!(
                "<img class=\"recipe-cover\" src=\"{}\" alt=\"{}\">",
                escape_html(&image.url),
                escape_html(&view.title)
            )
        })
        .unwrap_or_default();
    let tags = view
        .tags
        .iter()
        .map(|tag| {
            format!(
                "<a class=\"tag{}\" href=\"{}\">{}</a>",
                if normalize(tag) == "quick" {
                    " tag-quick"
                } else {
                    ""
                },
                escape_html(&Browse::default().with_tag(tag).href()),
                escape_html(tag)
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let cuisine = view
        .cuisine
        .as_ref()
        .map(|cuisine| {
            let browse = Browse {
                cuisine: Some(normalize(&cuisine.name)),
                ..Browse::default()
            };
            format!(
                "<a class=\"tag tag-cuisine\" href=\"{}\">{}{}</a> ",
                escape_html(&browse.href()),
                cuisine::flag(cuisine, ""),
                escape_html(&cuisine.name)
            )
        })
        .unwrap_or_default();
    let mut entries = Vec::new();
    for reference in &view.references {
        let link = if let Some(id) = &reference.recipe_id {
            let visible: Option<String> = sqlx::query_scalar(
                "SELECT COALESCE(slug, id) FROM recipes WHERE id=? AND deleted=0",
            )
            .bind(id)
            .fetch_optional(&state.pool)
            .await
            .map_err(internal_error)?;
            visible.map(|target| format!("/recipes/{}", query_component(&target)))
        } else {
            reference
                .url
                .as_deref()
                .and_then(safe_source_url)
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
    if let Some(url) = view.source_url.as_deref().and_then(safe_source_url) {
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
    let content = format!(
        "<article class=\"recipe-detail\"><a class=\"button button-secondary recipe-back\" href=\"/recipes\">← Back to recipes</a><header class=\"recipe-hero\"><div class=\"recipe-heading\"><h1>{}</h1>{description}<p class=\"recipe-yield\">Serves {target}</p><p class=\"recipe-meta\">Added <time datetime=\"{}\">{}</time> · Revision {}</p><div class=\"tag-list recipe-tags\" aria-label=\"Recipe tags\">{cuisine}{tags}</div></div>{image}</header><div class=\"recipe-actions\"><form class=\"servings-form\" action=\"{}#ingredients\" method=\"get\"><label for=\"servings\">Servings</label><input id=\"servings\" type=\"number\" name=\"servings\" min=\"1\" max=\"1000\" value=\"{target}\"><button class=\"button\" type=\"submit\">Update</button></form><a class=\"button button-secondary\" data-print target=\"_blank\" rel=\"noopener\" href=\"{}.pdf?servings={target}\">Print</a></div><div class=\"recipe-columns\"><section class=\"recipe-section ingredients-section\" aria-labelledby=\"ingredients\"><details class=\"ingredients-details\" open><summary><h2 id=\"ingredients\">Ingredients</h2></summary>{ingredients}</details></section>{method}</div>{source}{notes}</article><script src=\"/assets/pdf-share.js?v={}\" defer></script>",
        escape_html(&view.title), escape_html(&added), escape_html(added.get(..10).unwrap_or(&added)), escape_html(&row.id.chars().take(12).collect::<String>()), escape_html(&slug_path), escape_html(&slug_path), asset_version(PDF_SHARE_JS)
    );
    let mut meta = seo::PageMeta::new(
        &view.title,
        &if view.description.is_empty() {
            format!("{} recipe from Rik’s Cookbook.", view.title)
        } else {
            view.description.clone()
        },
        &slug_path,
    );
    meta.og_type = "article";
    meta.image = view.image.as_ref().map(|image| image.r#ref.clone());
    meta.json_ld = Some(seo::recipe_json_ld(
        &state,
        &view,
        &slug_path,
        added.get(..10).unwrap_or(&added),
    ));
    Ok(public_page(&state, meta, &content).into_response())
}

/// Every cuisine in use with its number of recipes, most common first.
fn cuisine_totals(rows: &[PublicRow]) -> Vec<(Cuisine, usize)> {
    let mut totals: Vec<(Cuisine, usize)> = Vec::new();
    for cuisine in rows.iter().filter_map(PublicRow::cuisine) {
        match totals
            .iter_mut()
            .find(|(item, _)| item.name == cuisine.name)
        {
            Some((_, total)) => *total += 1,
            None => totals.push((cuisine, 1)),
        }
    }
    totals.sort_by(|(a, a_total), (b, b_total)| {
        b_total.cmp(a_total).then_with(|| a.name.cmp(&b.name))
    });
    totals
}

const QUICK_ICON: &str = "<svg aria-hidden=\"true\" width=\"16\" height=\"16\" viewBox=\"0 0 24 24\"><path fill=\"currentColor\" d=\"M13 2 4 14h6l-1 8 9-12h-6z\"/></svg>";

fn public_card(public: &PublicRow) -> String {
    let row = &public.revision;
    let image = row
        .image_ref
        .as_ref()
        .map(|reference| {
            format!(
                "<img src=\"/images/{}\" alt=\"{}\">",
                escape_html(reference),
                escape_html(&row.title)
            )
        })
        .unwrap_or_else(|| {
            "<div class=\"placeholder\" role=\"img\" aria-label=\"No picture\">No picture</div>"
                .to_owned()
        });
    let tags = serde_json::from_str::<Vec<String>>(&row.tags).unwrap_or_default();
    // The border colour shows the dish type; screen readers get its name.
    let (dish_class, dish_label) = dish_type(&tags)
        .map(|dish| {
            (
                format!(" {}", dish.class),
                format!("<span class=\"sr-only\">{}</span>", dish.label),
            )
        })
        .unwrap_or_default();
    let quick = if tags.iter().any(|tag| normalize(tag) == "quick") {
        format!("<span class=\"card-quick\">{QUICK_ICON}Quick</span>")
    } else {
        String::new()
    };
    let flag = public
        .cuisine()
        .map(|cuisine| cuisine::flag(&cuisine, &cuisine.name))
        .unwrap_or_default();
    format!(
        "<article class=\"recipe-card{dish_class}\" data-sort-title=\"{}\" data-sort-added=\"{}\"><a class=\"card-link\" data-recipe-id=\"{}\" href=\"/recipes/{}\"><div class=\"card-image\">{image}</div><div class=\"card-copy\"><h2 class=\"card-title\">{}</h2>{dish_label}</div>{quick}{flag}</a></article>",
        public.title_rank,
        public.added_rank,
        escape_html(&row.recipe_id),
        escape_html(row.slug.as_deref().unwrap_or(&row.recipe_id)),
        escape_html(&row.title),
    )
}

fn html(body: String) -> Response {
    (
        [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
        body,
    )
        .into_response()
}

/// Search scores by revision id for the recipes matching `q`, or `None` when
/// there is no search.
async fn search_scores(
    state: &RecipeService,
    rows: &[PublicRow],
    q: &str,
) -> Result<Option<HashMap<String, recipe_search::Score>>, ApiError> {
    let query = recipe_search::words(q);
    if query.is_empty() {
        return Ok(None);
    }
    // Each ingredient occurrence contributes its wording, the canonical name
    // and every alias.
    let pairs: Vec<(String, String)> = sqlx::query_as(
        "SELECT o.revision_id, o.wording FROM ingredient_occurrences o JOIN recipes p ON p.current_revision_id=o.revision_id WHERE p.deleted=0
         UNION SELECT o.revision_id, i.name FROM ingredient_occurrences o JOIN recipes p ON p.current_revision_id=o.revision_id JOIN ingredients i ON i.id=o.ingredient_id WHERE p.deleted=0
         UNION SELECT o.revision_id, a.alias FROM ingredient_occurrences o JOIN recipes p ON p.current_revision_id=o.revision_id JOIN ingredient_aliases a ON a.ingredient_id=o.ingredient_id WHERE p.deleted=0",
    )
    .fetch_all(&state.pool)
    .await
    .map_err(internal_error)?;
    let mut ingredients: HashMap<&str, Vec<&str>> = HashMap::new();
    for (revision, text) in &pairs {
        ingredients.entry(revision).or_default().push(text);
    }
    let docs: Vec<_> = rows
        .iter()
        .map(|row| {
            let revision = &row.revision;
            let mut tags: Vec<String> = serde_json::from_str(&revision.tags).unwrap_or_default();
            tags.extend(row.cuisine().map(|cuisine| cuisine.name));
            recipe_search::SearchDoc::new(
                &revision.title,
                ingredients
                    .get(revision.id.as_str())
                    .into_iter()
                    .flatten()
                    .copied(),
                tags.iter().map(String::as_str),
                &revision.body,
            )
        })
        .collect();
    let scores = rows
        .iter()
        .zip(recipe_search::rank(&query, &docs))
        .filter_map(|(row, score)| Some((row.revision.id.clone(), score?)))
        .collect();
    Ok(Some(scores))
}

#[derive(FromRow)]
struct PublicRow {
    #[sqlx(flatten)]
    revision: RevisionRow,
    added: String,
    #[sqlx(skip)]
    title_rank: usize,
    #[sqlx(skip)]
    added_rank: usize,
}

impl PublicRow {
    fn cuisine(&self) -> Option<Cuisine> {
        cuisine::decode(self.revision.cuisine.as_deref())
            .ok()
            .flatten()
    }
}

async fn public_rows(state: &RecipeService, newest: bool) -> Result<Vec<PublicRow>, ApiError> {
    let mut rows = sqlx::query_as::<_, PublicRow>(&format!("SELECT {REVISION_COLUMNS}, COALESCE(p.added_at, (SELECT MIN(created_at) FROM recipe_revisions WHERE recipe_id=p.id)) AS added FROM recipe_revisions r JOIN recipes p ON p.current_revision_id=r.id WHERE p.deleted=0 ORDER BY r.title COLLATE NOCASE, p.id"))
        .fetch_all(&state.pool).await.map_err(internal_error)?;
    for (rank, row) in rows.iter_mut().enumerate() {
        row.title_rank = rank;
    }
    rows.sort_by_cached_key(|row| {
        std::cmp::Reverse(chrono::DateTime::parse_from_rfc3339(&row.added).ok())
    });
    for (rank, row) in rows.iter_mut().enumerate() {
        row.added_rank = rank;
    }
    if !newest {
        rows.sort_by_key(|row| row.title_rank);
    }
    Ok(rows)
}

async fn list_revisions(state: &RecipeService, id: &str) -> Result<Vec<RecipeDocument>, ApiError> {
    let rows = if database::is_memory(&state.pool) {
        let query = format!("SELECT {REVISION_COLUMNS} FROM recipe_revisions r WHERE r.recipe_id = ? ORDER BY r.created_at, r.id");
        sqlx::query_as::<_, RevisionRow>(&query)
            .bind(id)
            .fetch_all(&state.pool)
            .await
            .map_err(internal_error)?
    } else {
        diesel_recipes::list_revisions(&state.pool, id.to_owned()).await?
    };
    if rows.is_empty() {
        return Err(ApiError::new("not_found", "Recipe not found"));
    }
    rows.into_iter().map(RevisionRow::document).collect()
}

async fn get_revision(
    state: &RecipeService,
    id: &str,
    revision: &str,
) -> Result<RecipeDocument, ApiError> {
    fetch_revision(&state.pool, id, revision).await?.document()
}

const RECIPE_GUIDELINES: &str = include_str!("../guidelines/recipe-writing.md");

#[derive(Deserialize)]
struct GenerateDraftCover {
    expected_revision: i64,
    dish_description: String,
}

#[derive(Serialize)]
struct DraftCoverCandidate {
    image_ref: String,
}

#[derive(Deserialize)]
struct GenerateRecipeCover {
    base_revision: String,
    dish_description: String,
    #[serde(default)]
    replace: bool,
}

async fn generate_draft_cover(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    request: GenerateDraftCover,
) -> Result<DraftCoverCandidate, ApiError> {
    let owner = &caller.token_id;
    if request.expected_revision <= 0 {
        return Err(ApiError::new(
            "invalid_request",
            "expected_revision must be positive",
        ));
    }
    let generator = state
        .cover_generator
        .as_ref()
        .ok_or_else(|| ApiError::new("invalid_request", "Cover generation is not configured"))?;
    let exists: Option<i64> =
        sqlx::query_scalar("SELECT revision FROM recipe_drafts WHERE id=? AND owner_token_id=?")
            .bind(id)
            .bind(owner)
            .fetch_optional(&state.pool)
            .await
            .map_err(internal_error)?;
    match exists {
        None => return Err(ApiError::new("not_found", "Draft not found")),
        Some(revision) if revision != request.expected_revision => {
            return Err(ApiError::new("conflict", "The draft changed"))
        }
        _ => {}
    }
    let raw = generator
        .generate(id, &request.dish_description)
        .await
        .map_err(|message| ApiError::new("cover_generation_failed", message))?;
    let safe = logs::spawn_blocking(move || normalize_generated_image(raw))
        .await
        .map_err(internal_error)?
        .map_err(|message| ApiError::new("invalid_image", message))?;
    let reference = new_id("dimg");
    // Commit the private guard before writing to shared storage. This durable guard
    // survives either a failed file write or a later candidate-row failure.
    if database::is_memory(&state.pool) {
        let mut tx = state.pool.begin().await.map_err(internal_error)?;
        let locked = sqlx::query(
            "UPDATE recipe_drafts SET revision=revision WHERE id=? AND owner_token_id=? AND revision=?",
        )
        .bind(id)
        .bind(owner)
        .bind(request.expected_revision)
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;
        if locked.rows_affected() == 0 {
            return Err(ApiError::new(
                "conflict",
                "The draft changed during cover generation",
            ));
        }
        sqlx::query("INSERT INTO private_image_refs(image_ref) VALUES(?)")
            .bind(&reference)
            .execute(&mut *tx)
            .await
            .map_err(internal_error)?;
        tx.commit().await.map_err(internal_error)?;
    } else {
        diesel_drafts::save_cover_binding(
            &state.pool,
            owner.to_owned(),
            id.to_owned(),
            request.expected_revision,
            reference.clone(),
            false,
        )
        .await?;
    }
    state
        .images
        .put(&reference, &safe)
        .map_err(internal_error)?;
    // Recheck after I/O; a changed/deleted draft leaves only a guarded orphan.
    if database::is_memory(&state.pool) {
        let mut tx = state.pool.begin().await.map_err(internal_error)?;
        let locked = sqlx::query(
            "UPDATE recipe_drafts SET revision=revision WHERE id=? AND owner_token_id=? AND revision=?",
        )
        .bind(id)
        .bind(owner)
        .bind(request.expected_revision)
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;
        if locked.rows_affected() == 0 {
            return Err(ApiError::new(
                "conflict",
                "The draft changed during cover generation",
            ));
        }
        sqlx::query("INSERT INTO draft_cover_candidates(image_ref,draft_id,owner_token_id,created_at) VALUES(?,?,?,?)")
            .bind(&reference).bind(id).bind(owner).bind(now())
            .execute(&mut *tx).await.map_err(internal_error)?;
        tx.commit().await.map_err(internal_error)?;
    } else {
        diesel_drafts::save_cover_binding(
            &state.pool,
            owner.to_owned(),
            id.to_owned(),
            request.expected_revision,
            reference.clone(),
            true,
        )
        .await?;
    }
    Ok(DraftCoverCandidate {
        image_ref: reference,
    })
}

async fn get_draft_cover(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    reference: &str,
) -> Result<Vec<u8>, ApiError> {
    let owner = &caller.token_id;
    let in_memory = database::is_memory(&state.pool);
    let row = if in_memory {
        sqlx::query_scalar::<_, String>(
            "SELECT owner_token_id FROM draft_cover_candidates WHERE image_ref=? AND draft_id=?",
        )
        .bind(reference)
        .bind(id)
        .fetch_optional(&state.pool)
        .await
        .map_err(internal_error)?
    } else {
        diesel_images::draft_cover_candidate(&state.pool, reference.to_owned(), id.to_owned())
            .await?
    };
    let Some(candidate_owner) = row else {
        return Err(ApiError::new(
            "not_found",
            "Draft cover candidate not found",
        ));
    };
    let draft_exists = if in_memory {
        sqlx::query_scalar::<_, i64>(
            "SELECT revision FROM recipe_drafts WHERE id=? AND owner_token_id=?",
        )
        .bind(id)
        .bind(owner)
        .fetch_optional(&state.pool)
        .await
        .map_err(internal_error)?
        .is_some()
    } else {
        diesel_images::draft_exists(&state.pool, owner.clone(), id.to_owned()).await?
    };
    if candidate_owner != *owner || !draft_exists {
        return Err(ApiError::new(
            "not_found",
            "Draft cover candidate not found",
        ));
    }
    state.images.get(reference).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            ApiError::new("not_found", "Image not found")
        } else {
            internal_error(error)
        }
    })
}

async fn generate_recipe_cover(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    request: GenerateRecipeCover,
) -> Result<RecipeDocument, ApiError> {
    let generator = state
        .cover_generator
        .as_ref()
        .ok_or_else(|| ApiError::new("invalid_request", "Cover generation is not configured"))?;
    let current = fetch_revision(&state.pool, id, &request.base_revision).await?;
    ensure_current_base(&state.pool, id, &request.base_revision).await?;
    if current.image_ref.is_some() && !request.replace {
        return Err(ApiError::new(
            "conflict",
            "Recipe already has a cover; set replace=true to replace it",
        ));
    }
    let raw = generator
        .generate(id, &request.dish_description)
        .await
        .map_err(|message| ApiError::new("cover_generation_failed", message))?;
    let safe = logs::spawn_blocking(move || normalize_generated_image(raw))
        .await
        .map_err(internal_error)?
        .map_err(|message| ApiError::new("invalid_image", message))?;
    let reference = new_id("dimg");
    if database::is_memory(&state.pool) {
        sqlx::query("INSERT INTO private_image_refs(image_ref) VALUES(?)")
            .bind(&reference)
            .execute(&state.pool)
            .await
            .map_err(internal_error)?;
    } else {
        diesel_images::guard_private(&state.pool, reference.clone()).await?;
    }
    state
        .images
        .put(&reference, &safe)
        .map_err(internal_error)?;
    append_image_revision(state, caller, id, &request.base_revision, Some(&reference)).await
}

const GENERATED_COVER_MIME: &str = "image/jpeg";

fn normalize_generated_image(bytes: Vec<u8>) -> Result<Vec<u8>, &'static str> {
    if bytes.is_empty() || bytes.len() > 10 * 1024 * 1024 {
        return Err("Generated image must be non-empty and no larger than 10 MiB");
    }
    let mut reader = image::ImageReader::new(io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "Generated image format is invalid")?;
    let format = reader.format().ok_or("Generated image format is invalid")?;
    if !matches!(
        format,
        image::ImageFormat::Jpeg | image::ImageFormat::Png | image::ImageFormat::WebP
    ) {
        return Err("Generated image format is not supported");
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8_192);
    limits.max_image_height = Some(8_192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(|error| {
        tracing::warn!(?format, %error, "generated cover could not be decoded");
        "Generated image is invalid"
    })?;
    if image.width() as u64 * image.height() as u64 > 16_000_000 {
        return Err("Generated image exceeds 16 megapixels");
    }
    let thumbnail = image.thumbnail(1600, 1600);
    let mut output = io::Cursor::new(Vec::new());
    thumbnail
        .write_to(&mut output, image::ImageFormat::Jpeg)
        .map_err(|_| "Generated image could not be normalized")?;
    if output.get_ref().len() > 10 * 1024 * 1024 {
        return Err("Generated image exceeds size limit");
    }
    Ok(output.into_inner())
}

// Retain upload validation coverage as a test-only seam until upload support is
// designed separately; it is not exposed by MCP or the web application.
#[cfg(test)]
fn normalize_uploaded_image(content_type: &str, body: &[u8]) -> Result<Vec<u8>, ApiError> {
    const MAX_UPLOAD: usize = 10 * 1024 * 1024;
    if body.is_empty() || body.len() > MAX_UPLOAD {
        return Err(ApiError::new(
            "invalid_image",
            "Image must be non-empty and no larger than 10 MiB",
        ));
    }
    if !matches!(
        content_type.split(';').next().unwrap_or("").trim(),
        "image/jpeg" | "image/png" | "image/webp"
    ) {
        return Err(ApiError::new(
            "invalid_image",
            "Accepted image types are JPEG, PNG, and WebP",
        ));
    }
    let reader = image::ImageReader::new(io::Cursor::new(body))
        .with_guessed_format()
        .map_err(|_| ApiError::new("invalid_image", "Image format could not be read"))?;
    let decoded_format = reader
        .format()
        .ok_or_else(|| ApiError::new("invalid_image", "Image format could not be identified"))?;
    let declared_format = match content_type.split(';').next().unwrap_or("").trim() {
        "image/jpeg" => image::ImageFormat::Jpeg,
        "image/png" => image::ImageFormat::Png,
        "image/webp" => image::ImageFormat::WebP,
        _ => unreachable!("content type validated above"),
    };
    if decoded_format != declared_format {
        return Err(ApiError::new(
            "invalid_image",
            "Declared content type does not match the decoded image format",
        ));
    }
    let mut reader = reader;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8_192);
    limits.max_image_height = Some(8_192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|_| ApiError::new("invalid_image", "Image is invalid or cannot be decoded"))?;
    if decoded.width() as u64 * decoded.height() as u64 > 16_000_000 {
        return Err(ApiError::new(
            "invalid_image",
            "Image dimensions may not exceed 16 megapixels",
        ));
    }
    let normalized = decoded.thumbnail(1600, 1600);
    let mut encoded = io::Cursor::new(Vec::new());
    normalized
        .write_to(&mut encoded, image::ImageFormat::Jpeg)
        .map_err(internal_error)?;
    Ok(encoded.into_inner())
}

#[cfg(test)]
mod upload_image_tests {
    use super::normalize_uploaded_image;
    use image::{DynamicImage, GenericImageView, ImageFormat, Rgb, RgbImage};
    use std::io::Cursor;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut output = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(RgbImage::from_pixel(width, height, Rgb([220, 30, 40])))
            .write_to(&mut output, ImageFormat::Png)
            .unwrap();
        output.into_inner()
    }

    #[test]
    fn upload_validation_and_normalization() {
        let bytes = png(1800, 900);
        for (mime, body) in [
            ("image/gif", bytes.as_slice()),
            ("image/jpeg", bytes.as_slice()),
            ("image/png", b"not an image".as_slice()),
            ("image/png", b"".as_slice()),
        ] {
            assert_eq!(
                normalize_uploaded_image(mime, body).unwrap_err().code,
                "invalid_image"
            );
        }
        assert_eq!(
            normalize_uploaded_image("image/png", &vec![0; 10 * 1024 * 1024 + 1])
                .unwrap_err()
                .code,
            "invalid_image"
        );
        let normalized = normalize_uploaded_image("image/png", &bytes).unwrap();
        assert_eq!(&normalized[..2], &[0xff, 0xd8]);
        assert_eq!(
            image::load_from_memory(&normalized).unwrap().dimensions(),
            (1600, 800)
        );
    }

    #[test]
    fn upload_accepts_exact_sixteen_megapixels() {
        let normalized = normalize_uploaded_image("image/png", &png(4000, 4000)).unwrap();
        assert_eq!(
            image::load_from_memory(&normalized).unwrap().dimensions(),
            (1600, 1600)
        );
    }
}

async fn get_image(
    State(state): State<RecipeService>,
    Path(reference): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    // Only refs actually issued by this application are accepted. The storage
    // backend validates opaque keys too, and never receives a client path.
    let is_draft_namespace = reference.starts_with("dimg_");
    if !reference.starts_with("img_") && !is_draft_namespace {
        return Err(ApiError::new("not_found", "Image not found"));
    }
    let in_memory = database::is_memory(&state.pool);
    let private_candidate = if in_memory {
        sqlx::query_scalar::<_, i64>("SELECT 1 FROM private_image_refs WHERE image_ref=? LIMIT 1")
            .bind(&reference)
            .fetch_optional(&state.pool)
            .await
            .map_err(internal_error)?
            .is_some()
    } else {
        diesel_images::is_private(&state.pool, reference.clone()).await?
    };
    if private_candidate || is_draft_namespace {
        let published = if in_memory {
            sqlx::query_scalar::<_, i64>("SELECT 1 FROM recipe_revisions WHERE image_ref=? LIMIT 1")
                .bind(&reference)
                .fetch_optional(&state.pool)
                .await
                .map_err(internal_error)?
                .is_some()
        } else {
            diesel_images::is_published(&state.pool, reference.clone()).await?
        };
        if !published || (is_draft_namespace && private_candidate) {
            return Err(ApiError::new("not_found", "Image not found"));
        }
    }
    let bytes = state.images.get(&reference).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            ApiError::new("not_found", "Image not found")
        } else {
            internal_error(error)
        }
    })?;
    let mut response = bytes.into_response();
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("image/jpeg"),
    );
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    Ok(response)
}

#[derive(Deserialize)]
struct AttachImage {
    base_revision: String,
    image_ref: String,
}

async fn attach_image(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    request: AttachImage,
) -> Result<RecipeDocument, ApiError> {
    if !request.image_ref.starts_with("img_")
        || !state
            .images
            .exists(&request.image_ref)
            .map_err(internal_error)?
    {
        return Err(ApiError::new("not_found", "Image not found"));
    }
    let private_candidate = if database::is_memory(&state.pool) {
        sqlx::query_scalar::<_, i64>("SELECT 1 FROM private_image_refs WHERE image_ref=? LIMIT 1")
            .bind(&request.image_ref)
            .fetch_optional(&state.pool)
            .await
            .map_err(internal_error)?
            .is_some()
    } else {
        diesel_images::is_private(&state.pool, request.image_ref.clone()).await?
    };
    if private_candidate {
        return Err(ApiError::new("not_found", "Image not found"));
    }
    append_image_revision(
        state,
        caller,
        id,
        &request.base_revision,
        Some(&request.image_ref),
    )
    .await
}

async fn append_image_revision(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    base: &str,
    image_ref: Option<&str>,
) -> Result<RecipeDocument, ApiError> {
    let author = &caller.label;
    ensure_current_base(&state.pool, id, base).await?;
    let source = fetch_revision(&state.pool, id, base).await?;
    let revision_id = new_id("rev");
    let created_at = now();
    if !database::is_memory(&state.pool) {
        let write = RecipeWrite {
            slug: None,
            title: source.title,
            description: source.description,
            servings: source.servings as u32,
            tags: serde_json::from_str(&source.tags).unwrap_or_default(),
            defining_ingredients: source
                .defining_ingredients
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(internal_error)?,
            cuisine: cuisine::decode(source.cuisine.as_deref())?,
            source_url: source.source_url,
            references: decode_references(&source.reference_json).map_err(internal_error)?,
            notes: source.notes,
            body: source.body,
        };
        let changed = persistence::append_state_revision(
            &state.pool,
            persistence::StateRevision {
                recipe_id: id.to_owned(),
                base: base.to_owned(),
                revision_id: revision_id.clone(),
                source_revision_id: base.to_owned(),
                created_at,
                author: author.to_owned(),
                write,
                deleted: false,
                image_ref: image_ref.map(str::to_owned),
                require_live: true,
                release_private_image: image_ref
                    .is_some_and(|reference| reference.starts_with("dimg_")),
            },
        )
        .await?;
        if !changed {
            return Err(conflict_error(
                &state.pool,
                id,
                "The recipe changed, was deleted, or does not exist",
            )
            .await?);
        }
        return fetch_revision(&state.pool, id, &revision_id)
            .await?
            .document();
    }
    let mut tx = state.pool.begin().await.map_err(internal_error)?;
    let updated = sqlx::query("UPDATE recipes SET current_revision_id=? WHERE id=? AND current_revision_id=? AND deleted=0")
        .bind(&revision_id).bind(id).bind(base).execute(&mut *tx).await.map_err(internal_error)?;
    if updated.rows_affected() == 0 {
        tx.rollback().await.map_err(internal_error)?;
        return Err(conflict_error(
            &state.pool,
            id,
            "The recipe changed, was deleted, or does not exist",
        )
        .await?);
    }
    let write = RecipeWrite {
        slug: None,
        title: source.title.clone(),
        description: source.description.clone(),
        servings: source.servings as u32,
        tags: serde_json::from_str(&source.tags).unwrap_or_default(),
        defining_ingredients: source
            .defining_ingredients
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(internal_error)?,
        cuisine: cuisine::decode(source.cuisine.as_deref())?,
        source_url: source.source_url.clone(),
        references: decode_references(&source.reference_json).map_err(internal_error)?,
        notes: source.notes.clone(),
        body: source.body.clone(),
    };
    insert_revision(
        &mut tx,
        &revision_id,
        id,
        &created_at,
        author,
        &write,
        false,
        image_ref,
    )
    .await?;
    if image_ref.is_some_and(|reference| reference.starts_with("dimg_")) {
        sqlx::query("DELETE FROM private_image_refs WHERE image_ref=?")
            .bind(image_ref)
            .execute(&mut *tx)
            .await
            .map_err(internal_error)?;
    }
    copy_revision_derived(&mut tx, base, &revision_id, &write.body, author).await?;
    tx.commit().await.map_err(internal_error)?;
    fetch_revision(&state.pool, id, &revision_id)
        .await?
        .document()
}

#[derive(Serialize, FromRow)]
struct IngredientSummary {
    id: String,
    name: String,
    countable: bool,
    usage_count: i64,
    #[sqlx(skip)]
    categories: Vec<String>,
    #[sqlx(skip)]
    aliases: Vec<String>,
    #[sqlx(skip)]
    redirected_names: Vec<String>,
}

fn normalize(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .case_fold()
        .collect()
}

fn is_weight_unit(unit: &str) -> bool {
    matches!(
        unit.trim().to_lowercase().as_str(),
        "g" | "gram"
            | "grams"
            | "kg"
            | "kilogram"
            | "kilograms"
            | "mg"
            | "oz"
            | "ounce"
            | "ounces"
            | "lb"
            | "lbs"
            | "pound"
            | "pounds"
    )
}

/// Whether a note gives a piece count, such as "about 2 onions" or "one clove".
fn note_has_natural_amount(note: &str) -> bool {
    const NUMBER_WORDS: &[&str] = &[
        "a", "an", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
        "eleven", "twelve", "half", "dozen",
    ];
    note.chars().any(|c| c.is_ascii_digit())
        || note
            .split(|c: char| !c.is_alphabetic())
            .any(|word| NUMBER_WORDS.contains(&word.to_lowercase().as_str()))
}

/// Wordings of ingredients first given by weight alone, with no natural-unit
/// note. Later references are ignored: the first use carries the note.
fn weight_only_wordings(recipe: &cooklang::Recipe) -> Vec<String> {
    let mut seen = HashSet::new();
    recipe
        .ingredients
        .iter()
        .filter(|ingredient| {
            ingredient.relation.is_definition()
                && ingredient
                    .quantity
                    .as_ref()
                    .and_then(|quantity| quantity.unit())
                    .is_some_and(is_weight_unit)
                && !ingredient
                    .note
                    .as_deref()
                    .is_some_and(note_has_natural_amount)
        })
        .map(|ingredient| ingredient.name.clone())
        .filter(|name| seen.insert(normalize(name)))
        .collect()
}

/// Warnings for ingredients that have no category yet, so they would land in
/// "Uncategorized" on the ingredients page.
async fn uncategorized_warnings(
    state: &RecipeService,
    body: &str,
) -> Result<Vec<String>, ApiError> {
    let Some(recipe) = state.parser.parse(body).into_output() else {
        return Ok(Vec::new());
    };
    let mut seen = HashSet::new();
    let mut warnings = Vec::new();
    for ingredient in &recipe.ingredients {
        let normalized = normalize(&ingredient.name);
        if !seen.insert(normalized.clone()) {
            continue;
        }
        let name = &ingredient.name;
        match resolve_ingredient_id(&state.pool, &normalized).await? {
            Some(id) => {
                let has_category: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM ingredient_categories WHERE ingredient_id = ?)",
                )
                .bind(&id)
                .fetch_one(&state.pool)
                .await
                .map_err(internal_error)?;
                if !has_category {
                    warnings.push(format!(
                        "{name} has no category; publish_draft requires one, so pass it in its ingredients argument"
                    ));
                }
            }
            None => warnings.push(format!(
                "{name} is a new ingredient; publish_draft requires a category for it, so pass one in its ingredients argument"
            )),
        }
    }
    Ok(warnings)
}

/// Warnings for countable ingredients given by weight only.
async fn countable_weight_warnings(
    state: &RecipeService,
    body: &str,
) -> Result<Vec<String>, ApiError> {
    let Some(recipe) = state.parser.parse(body).into_output() else {
        return Ok(Vec::new());
    };
    let mut warnings = Vec::new();
    for name in weight_only_wordings(&recipe) {
        let Some(id) = resolve_ingredient_id(&state.pool, &normalize(&name)).await? else {
            continue;
        };
        let countable: Option<bool> =
            sqlx::query_scalar("SELECT countable FROM ingredients WHERE id = ?")
                .bind(&id)
                .fetch_optional(&state.pool)
                .await
                .map_err(internal_error)?;
        if countable == Some(true) {
            warnings.push(format!(
                "{name} is countable but is given by weight only; add the piece count as a note, for example `@onion{{300%g}}(about 2 onions)`"
            ));
        }
    }
    Ok(warnings)
}

/// The Cooklang parser for recipe bodies. Inline quantities are disabled: that
/// extension turns text such as `74°C` or `30 minutes,` into a structured
/// quantity, dropping the degree sign and any punctuation that follows. Times
/// and temperatures stay plain text, found by [`key_numbers`] when rendering.
fn recipe_parser() -> CooklangParser {
    CooklangParser::new(
        cooklang::Extensions::all() - cooklang::Extensions::INLINE_QUANTITIES,
        cooklang::Converter::bundled(),
    )
}

fn ingredient_names(body: &str) -> Vec<String> {
    recipe_parser()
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

async fn canonical_id(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    wording: &str,
    author: &str,
) -> Result<String, ApiError> {
    let normalized = normalize(wording);
    if let Some(id) = sqlx::query_scalar::<_, String>(
        "SELECT COALESCE(redirect_to, id) FROM ingredients WHERE normalized_name = ?",
    )
    .bind(&normalized)
    .fetch_optional(&mut **tx)
    .await
    .map_err(internal_error)?
    {
        return Ok(id);
    }
    if let Some(id) = sqlx::query_scalar::<_, String>(
        "SELECT id FROM ingredients WHERE normalized_name = ? AND deleted = 0",
    )
    .bind(&normalized)
    .fetch_optional(&mut **tx)
    .await
    .map_err(internal_error)?
    {
        return Ok(id);
    }
    if let Some(id) = sqlx::query_scalar::<_, String>(
        "SELECT ingredient_id FROM ingredient_aliases WHERE normalized_alias = ?",
    )
    .bind(&normalized)
    .fetch_optional(&mut **tx)
    .await
    .map_err(internal_error)?
    {
        return Ok(id);
    }
    let id = new_id("ing");
    sqlx::query("INSERT INTO ingredients(id, name, normalized_name) VALUES (?, ?, ?)")
        .bind(&id)
        .bind(wording.trim())
        .bind(&normalized)
        .execute(&mut **tx)
        .await
        .map_err(internal_error)?;
    history(tx, &id, "created", wording.trim(), "{}", author).await?;
    Ok(id)
}

async fn derive_revision(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    revision: &str,
    body: &str,
    author: &str,
) -> Result<(), ApiError> {
    for (ordinal, wording) in ingredient_names(body).iter().enumerate() {
        let id = canonical_id(tx, wording, author).await?;
        let normalized = normalize(wording);
        sqlx::query("INSERT INTO ingredient_resolution_provenance(revision_id, ordinal, normalized_wording, ingredient_id) VALUES (?, ?, ?, ?)")
            .bind(revision).bind(ordinal as i64).bind(&normalized).bind(&id)
            .execute(&mut **tx).await.map_err(internal_error)?;
        sqlx::query("INSERT INTO ingredient_occurrences(revision_id, ordinal, wording, normalized_wording, ingredient_id) VALUES (?, ?, ?, ?, ?)")
            .bind(revision).bind(ordinal as i64).bind(wording).bind(normalized).bind(id)
            .execute(&mut **tx).await.map_err(internal_error)?;
    }
    Ok(())
}

/// Copies the resolved ingredient identity along with content-preserving
/// revisions (delete/restore). This also serves future metadata-only writes
/// such as attachment changes, which must not reinterpret the body under the
/// current alias registry.
async fn copy_revision_derived(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    source_revision: &str,
    new_revision: &str,
    body: &str,
    author: &str,
) -> Result<(), ApiError> {
    let source_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM ingredient_occurrences WHERE revision_id=?")
            .bind(source_revision)
            .fetch_one(&mut **tx)
            .await
            .map_err(internal_error)?;
    if source_count == 0 && !ingredient_names(body).is_empty() {
        // Compatibility fallback for a legacy revision not yet backfilled.
        return derive_revision(tx, new_revision, body, author).await;
    }

    sqlx::query(
        "INSERT INTO ingredient_resolution_provenance(revision_id,ordinal,normalized_wording,ingredient_id)
         SELECT ?, o.ordinal, o.normalized_wording, COALESCE(p.ingredient_id,o.ingredient_id)
         FROM ingredient_occurrences o
         LEFT JOIN ingredient_resolution_provenance p
           ON p.revision_id=o.revision_id AND p.ordinal=o.ordinal
         WHERE o.revision_id=?",
    )
    .bind(new_revision)
    .bind(source_revision)
    .execute(&mut **tx)
    .await
    .map_err(internal_error)?;
    sqlx::query(
        "INSERT INTO ingredient_occurrences(revision_id,ordinal,wording,normalized_wording,ingredient_id)
         SELECT ?, o.ordinal, o.wording, o.normalized_wording, COALESCE(p.ingredient_id,o.ingredient_id)
         FROM ingredient_occurrences o
         LEFT JOIN ingredient_resolution_provenance p
           ON p.revision_id=o.revision_id AND p.ordinal=o.ordinal
         WHERE o.revision_id=?",
    )
    .bind(new_revision)
    .bind(source_revision)
    .execute(&mut **tx)
    .await
    .map_err(internal_error)?;
    Ok(())
}

#[derive(Deserialize)]
struct IngredientQuery {
    q: Option<String>,
    queries: Option<Vec<String>>,
}

async fn list_ingredients(
    s: &RecipeService,
    q: IngredientQuery,
) -> Result<Vec<IngredientSummary>, ApiError> {
    let mut rows = sqlx::query_as::<_, IngredientSummary>("SELECT i.id, i.name, i.countable, COUNT(DISTINCT CASE WHEN p.deleted = 0 THEN p.id END) AS usage_count FROM ingredients i LEFT JOIN ingredient_occurrences o ON o.ingredient_id = COALESCE(i.redirect_to, i.id) LEFT JOIN recipe_revisions r ON r.id = o.revision_id LEFT JOIN recipes p ON p.current_revision_id = r.id WHERE i.deleted = 0 GROUP BY i.id ORDER BY i.name COLLATE NOCASE")
        .fetch_all(&s.pool).await.map_err(internal_error)?;
    let aliases: Vec<(String, String)> = sqlx::query_as(
        "SELECT ingredient_id, alias FROM ingredient_aliases ORDER BY alias COLLATE NOCASE",
    )
    .fetch_all(&s.pool)
    .await
    .map_err(internal_error)?;
    let mut by_id: HashMap<String, Vec<String>> = HashMap::new();
    for (id, alias) in aliases {
        by_id.entry(id).or_default().push(alias);
    }
    let mut categories = ingredient_categories_by_id(&s.pool).await?;
    for row in &mut rows {
        row.aliases = by_id.remove(&row.id).unwrap_or_default();
        row.categories = categories.remove(&row.id).unwrap_or_default();
    }
    let redirects: Vec<(String, String)> = sqlx::query_as(
        "SELECT redirect_to, name FROM ingredients WHERE redirect_to IS NOT NULL ORDER BY name COLLATE NOCASE",
    )
    .fetch_all(&s.pool)
    .await
    .map_err(internal_error)?;
    let mut by_survivor: HashMap<String, Vec<String>> = HashMap::new();
    for (id, name) in redirects {
        by_survivor.entry(id).or_default().push(name);
    }
    for row in &mut rows {
        row.redirected_names = by_survivor.remove(&row.id).unwrap_or_default();
    }
    let terms = q.queries.or_else(|| q.q.map(|term| vec![term]));
    if let Some(terms) = terms {
        let terms: Vec<_> = terms.iter().map(|term| normalize(term)).collect();
        rows.retain(|row| {
            terms.iter().any(|term| {
                normalize(&row.name).contains(term)
                    || row
                        .aliases
                        .iter()
                        .any(|alias| normalize(alias).contains(term))
                    || row
                        .redirected_names
                        .iter()
                        .any(|name| normalize(name).contains(term))
            })
        });
    }
    Ok(rows)
}

#[derive(Serialize, FromRow)]
struct IngredientDetail {
    id: String,
    name: String,
    countable: bool,
    usage_count: i64,
}

async fn get_ingredient(s: &RecipeService, id: &str) -> Result<serde_json::Value, ApiError> {
    let row = sqlx::query_as::<_, IngredientDetail>("SELECT i.id, i.name, i.countable, COUNT(DISTINCT p.id) AS usage_count FROM ingredients i LEFT JOIN ingredient_occurrences o ON o.ingredient_id = COALESCE(i.redirect_to, i.id) LEFT JOIN recipe_revisions r ON r.id = o.revision_id LEFT JOIN recipes p ON p.current_revision_id = r.id AND p.deleted = 0 WHERE i.id = ? AND i.deleted = 0 GROUP BY i.id")
        .bind(id).fetch_optional(&s.pool).await.map_err(internal_error)?.ok_or_else(|| ApiError::new("not_found", "Ingredient not found"))?;
    let aliases: Vec<String> = sqlx::query_scalar("SELECT alias FROM ingredient_aliases WHERE ingredient_id = ? ORDER BY alias COLLATE NOCASE").bind(id).fetch_all(&s.pool).await.map_err(internal_error)?;
    let recipes: Vec<String> = sqlx::query_scalar("SELECT DISTINCT p.id FROM ingredient_occurrences o JOIN recipe_revisions r ON r.id=o.revision_id JOIN recipes p ON p.current_revision_id=r.id WHERE o.ingredient_id=? AND p.deleted=0 ORDER BY p.id").bind(id).fetch_all(&s.pool).await.map_err(internal_error)?;
    let categories = ingredient_categories_by_id(&s.pool)
        .await?
        .remove(id)
        .unwrap_or_default();
    Ok(
        serde_json::json!({"id":row.id,"name":row.name,"countable":row.countable,"categories":categories,"usage_count":row.usage_count,"aliases":aliases,"recipe_ids":recipes}),
    )
}

/// Category keys per ingredient ID, in `CATEGORIES` display order.
async fn ingredient_categories_by_id(
    pool: &SqlitePool,
) -> Result<HashMap<String, Vec<String>>, ApiError> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT ingredient_id, category FROM ingredient_categories")
            .fetch_all(pool)
            .await
            .map_err(internal_error)?;
    let mut by_id: HashMap<String, Vec<String>> = HashMap::new();
    for (id, category) in rows {
        by_id.entry(id).or_default().push(category);
    }
    for categories in by_id.values_mut() {
        categories.sort_by_key(|key| ingredient_categories::position(key));
    }
    Ok(by_id)
}

/// Checks category keys against the fixed list and puts them in display order.
fn normalize_categories(categories: &[String]) -> Result<Vec<String>, ApiError> {
    let mut keys = Vec::new();
    for category in categories {
        let key = category.trim().to_lowercase();
        if ingredient_categories::find(&key).is_none() {
            let known = ingredient_categories::CATEGORIES
                .iter()
                .map(|category| category.key)
                .collect::<Vec<_>>()
                .join(", ");
            return Err(ApiError::new(
                "invalid_request",
                format!("unknown category `{category}`; use one of: {known}"),
            ));
        }
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys.sort_by_key(|key| ingredient_categories::position(key));
    Ok(keys)
}

#[derive(Deserialize)]
struct NameBody {
    name: String,
}
#[derive(Deserialize)]
struct AliasBody {
    alias: String,
}
#[derive(Deserialize)]
struct MergeBody {
    survivor: String,
}

async fn rename_ingredient(
    s: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    b: NameBody,
) -> Result<(), ApiError> {
    if database::is_memory(&s.pool) {
        return in_memory_rename_ingredient(s, caller, id, b).await;
    }
    let name = b.name.trim();
    let normalized = normalize(name);
    if normalized.is_empty() {
        return Err(ApiError::new("invalid_request", "name must not be empty"));
    }
    persistence::rename_ingredient(
        &s.pool,
        id.to_owned(),
        name.to_owned(),
        normalized,
        caller.label.clone(),
    )
    .await
}

/// One item of an ingredient batch; omitted fields stay unchanged.
struct IngredientUpdate {
    index: usize,
    /// The ID for `update_ingredients`, a name or alias for `publish_draft`.
    ingredient: String,
    categories: Option<Vec<String>>,
    countable: Option<bool>,
}

#[derive(Serialize)]
struct IngredientUpdateError {
    index: usize,
    ingredient: Option<String>,
    code: &'static str,
    message: String,
}

impl IngredientUpdateError {
    fn new(update: &IngredientUpdate, code: &'static str, message: &str) -> Self {
        Self {
            index: update.index,
            ingredient: Some(update.ingredient.clone()),
            code,
            message: message.into(),
        }
    }

    fn not_found(update: &IngredientUpdate) -> Self {
        Self::new(update, "not_found", "Ingredient not found")
    }
}

/// Fail the whole batch when any item is bad, listing every bad item.
fn check_ingredient_updates(mut errors: Vec<IngredientUpdateError>) -> Result<(), ApiError> {
    if errors.is_empty() {
        return Ok(());
    }
    errors.sort_by_key(|error| error.index);
    Err(ApiError::new(
        "invalid_request",
        "Nothing was saved: fix the ingredients in details.errors and resend the whole call",
    )
    .with_details(serde_json::json!({"errors": errors})))
}

/// `key` names the field that identifies the ingredient: `id` or `name`.
fn parse_ingredient_update(
    index: usize,
    item: &serde_json::Value,
    key: &str,
) -> Result<IngredientUpdate, String> {
    let fields = item.as_object().ok_or("item must be an object")?;
    if let Some(field) = fields
        .keys()
        .find(|field| *field != key && !matches!(field.as_str(), "categories" | "countable"))
    {
        return Err(format!(
            "unsupported field: {field}; accepted: {key}, categories, countable"
        ));
    }
    let ingredient = fields
        .get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("{key} must be a string"))?;
    let categories = fields
        .get("categories")
        .map(|value| {
            let keys = value
                .as_array()
                .and_then(|items| {
                    items
                        .iter()
                        .map(|item| item.as_str().map(str::to_owned))
                        .collect::<Option<Vec<_>>>()
                })
                .ok_or("categories must be an array of strings")?;
            normalize_categories(&keys).map_err(|error| error.message)
        })
        .transpose()?;
    let countable = fields
        .get("countable")
        .map(|value| value.as_bool().ok_or("countable must be a boolean"))
        .transpose()?;
    if categories.is_none() && countable.is_none() {
        return Err("give categories, countable or both".into());
    }
    Ok(IngredientUpdate {
        index,
        ingredient: ingredient.to_owned(),
        categories,
        countable,
    })
}

fn parse_ingredient_updates(
    items: &[serde_json::Value],
    key: &str,
) -> (Vec<IngredientUpdate>, Vec<IngredientUpdateError>) {
    let mut updates = Vec::new();
    let mut errors = Vec::new();
    let mut seen = HashSet::new();
    for (index, item) in items.iter().enumerate() {
        match parse_ingredient_update(index, item, key) {
            Ok(update) if !seen.insert(update.ingredient.clone()) => errors.push(
                IngredientUpdateError::new(&update, "invalid_request", LISTED_TWICE),
            ),
            Ok(update) => updates.push(update),
            Err(message) => errors.push(IngredientUpdateError {
                index,
                ingredient: item
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                code: "invalid_request",
                message,
            }),
        }
    }
    (updates, errors)
}

const LISTED_TWICE: &str = "ingredient is listed more than once";

/// An ingredient of the revision being published, after resolving its wording.
struct PublishedIngredient {
    normalized_wording: String,
    id: String,
    name: String,
}

/// Match the ingredient settings given to `publish_draft` with the recipe's
/// ingredients, by wording or canonical name.
fn match_publish_updates<'a>(
    updates: &'a [IngredientUpdate],
    used: &'a [PublishedIngredient],
) -> Result<Vec<(&'a PublishedIngredient, &'a IngredientUpdate)>, ApiError> {
    let mut matched = Vec::new();
    let mut errors = Vec::new();
    let mut seen = HashSet::new();
    for update in updates {
        let wanted = normalize(&update.ingredient);
        let found = used
            .iter()
            .find(|item| item.normalized_wording == wanted || normalize(&item.name) == wanted);
        match found {
            None => errors.push(IngredientUpdateError::new(
                update,
                "not_found",
                "not an ingredient of this recipe",
            )),
            Some(item) if !seen.insert(&item.id) => errors.push(IngredientUpdateError::new(
                update,
                "invalid_request",
                LISTED_TWICE,
            )),
            Some(item) => matched.push((item, update)),
        }
    }
    check_ingredient_updates(errors)?;
    Ok(matched)
}

/// Every ingredient of a published recipe needs a category.
fn require_categories(missing: Vec<String>) -> Result<(), ApiError> {
    if missing.is_empty() {
        return Ok(());
    }
    Err(ApiError::new(
        "invalid_request",
        format!(
            "Not published: these ingredients have no category: {}. Pass their categories in the ingredients argument of publish_draft",
            missing.join(", ")
        ),
    )
    .with_details(serde_json::json!({"missing_categories": missing})))
}

/// Apply a batch of ingredient changes in one transaction: all items or none.
async fn update_ingredients(
    s: &RecipeService,
    caller: &CallerIdentity,
    items: &[serde_json::Value],
) -> Result<serde_json::Value, ApiError> {
    if items.is_empty() {
        return Err(ApiError::new(
            "invalid_request",
            "ingredients must not be empty",
        ));
    }
    let (updates, errors) = parse_ingredient_updates(items, "id");
    let updates = if database::is_memory(&s.pool) {
        in_memory_update_ingredients(s, caller, updates, errors).await?
    } else {
        persistence::update_ingredients(&s.pool, updates, errors, caller.label.clone()).await?
    };
    let saved: Vec<_> = updates
        .into_iter()
        .map(|update| {
            let mut item = serde_json::json!({"id": update.ingredient});
            if let Some(categories) = update.categories {
                item["categories"] = categories.into();
            }
            if let Some(countable) = update.countable {
                item["countable"] = countable.into();
            }
            item
        })
        .collect();
    Ok(serde_json::json!({"ingredients": saved}))
}

/// In-memory-only SQLx path; see the note in `in_memory_save_draft`.
async fn in_memory_update_ingredients(
    s: &RecipeService,
    caller: &CallerIdentity,
    updates: Vec<IngredientUpdate>,
    mut errors: Vec<IngredientUpdateError>,
) -> Result<Vec<IngredientUpdate>, ApiError> {
    let mut tx = s
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(internal_error)?;
    let mut names = Vec::new();
    for update in &updates {
        let name: Option<String> =
            sqlx::query_scalar("SELECT name FROM ingredients WHERE id=? AND deleted=0")
                .bind(&update.ingredient)
                .fetch_optional(&mut *tx)
                .await
                .map_err(internal_error)?;
        match name {
            Some(name) => names.push(name),
            None => errors.push(IngredientUpdateError::not_found(update)),
        }
    }
    check_ingredient_updates(errors)?;
    for (update, name) in updates.iter().zip(&names) {
        in_memory_apply_ingredient_update(&mut tx, &update.ingredient, name, update, &caller.label)
            .await?;
    }
    tx.commit().await.map_err(internal_error)?;
    Ok(updates)
}

async fn in_memory_apply_ingredient_update(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: &str,
    name: &str,
    update: &IngredientUpdate,
    author: &str,
) -> Result<(), ApiError> {
    if let Some(countable) = update.countable {
        sqlx::query("UPDATE ingredients SET countable=? WHERE id=?")
            .bind(countable)
            .bind(id)
            .execute(&mut **tx)
            .await
            .map_err(internal_error)?;
        let details = serde_json::json!({"countable": countable}).to_string();
        history(tx, id, "countable", name, &details, author).await?;
    }
    if let Some(categories) = &update.categories {
        sqlx::query("DELETE FROM ingredient_categories WHERE ingredient_id=?")
            .bind(id)
            .execute(&mut **tx)
            .await
            .map_err(internal_error)?;
        for category in categories {
            sqlx::query(
                "INSERT INTO ingredient_categories (ingredient_id, category) VALUES (?, ?)",
            )
            .bind(id)
            .bind(category)
            .execute(&mut **tx)
            .await
            .map_err(internal_error)?;
        }
        let details = serde_json::json!({"categories": categories}).to_string();
        history(tx, id, "categories", name, &details, author).await?;
    }
    Ok(())
}

/// Save the ingredient settings given with a publish, then require a category
/// on every ingredient. Runs after the revision's ingredients are resolved.
async fn in_memory_categorize_published(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    revision: &str,
    updates: &[IngredientUpdate],
    author: &str,
) -> Result<(), ApiError> {
    let used: Vec<_> = sqlx::query_as::<_, (String, String, String)>("SELECT o.normalized_wording, i.id, i.name FROM ingredient_occurrences o JOIN ingredients i ON i.id=o.ingredient_id WHERE o.revision_id=? ORDER BY o.ordinal")
        .bind(revision)
        .fetch_all(&mut **tx)
        .await
        .map_err(internal_error)?
        .into_iter()
        .map(|(normalized_wording, id, name)| PublishedIngredient { normalized_wording, id, name })
        .collect();
    for (item, update) in match_publish_updates(updates, &used)? {
        in_memory_apply_ingredient_update(tx, &item.id, &item.name, update, author).await?;
    }
    let missing = sqlx::query_scalar("SELECT i.name FROM ingredient_occurrences o JOIN ingredients i ON i.id=o.ingredient_id WHERE o.revision_id=? AND NOT EXISTS(SELECT 1 FROM ingredient_categories c WHERE c.ingredient_id=i.id) GROUP BY i.id ORDER BY MIN(o.ordinal)")
        .bind(revision)
        .fetch_all(&mut **tx)
        .await
        .map_err(internal_error)?;
    require_categories(missing)
}

async fn add_alias(
    s: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    b: AliasBody,
) -> Result<(), ApiError> {
    if database::is_memory(&s.pool) {
        return in_memory_add_alias(s, caller, id, b).await;
    }
    let alias = b.alias.trim();
    let normalized = normalize(alias);
    persistence::add_alias(
        &s.pool,
        id.to_owned(),
        alias.to_owned(),
        normalized,
        caller.label.clone(),
    )
    .await
}

async fn remove_alias(
    s: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    alias: &str,
) -> Result<(), ApiError> {
    if database::is_memory(&s.pool) {
        return in_memory_remove_alias(s, caller, id, alias).await;
    }
    persistence::remove_alias(
        &s.pool,
        id.to_owned(),
        alias.to_owned(),
        normalize(alias),
        caller.label.clone(),
    )
    .await
}

async fn merge_ingredient(
    s: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    b: MergeBody,
) -> Result<(), ApiError> {
    if database::is_memory(&s.pool) {
        return in_memory_merge_ingredient(s, caller, id, b).await;
    }
    let survivor = normalize(&b.survivor);
    persistence::merge_ingredient(
        &s.pool,
        id.to_owned(),
        b.survivor,
        survivor,
        caller.label.clone(),
    )
    .await
}

async fn history(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: &str,
    action: &str,
    name: &str,
    details: &str,
    author: &str,
) -> Result<(), ApiError> {
    sqlx::query("INSERT INTO ingredient_history(ingredient_id,action,name,details,created_at,author_label) VALUES(?,?,?,?,?,?)").bind(id).bind(action).bind(name).bind(details).bind(now()).bind(author).execute(&mut **tx).await.map_err(internal_error)?;
    Ok(())
}

async fn list_tags(s: &RecipeService) -> Result<Vec<serde_json::Value>, ApiError> {
    // json_each aggregation over a JSON column is clearer as SQL.
    let rows:Vec<(String,i64)>=sqlx::query_as("SELECT j.value,COUNT(DISTINCT p.id) FROM recipes p JOIN recipe_revisions r ON r.id=p.current_revision_id JOIN json_each(r.tags) j WHERE p.deleted=0 GROUP BY j.value ORDER BY j.value COLLATE NOCASE").fetch_all(&s.pool).await.map_err(internal_error)?;
    Ok(rows
        .into_iter()
        .map(|(tag, count)| serde_json::json!({"tag":tag,"count":count}))
        .collect())
}

#[derive(Deserialize, Default)]
struct SearchQuery {
    q: Option<String>,
    ingredients: Option<String>,
    ingredient_mode: Option<String>,
    exclude_ingredients: Option<String>,
    tags: Option<String>,
    tag_mode: Option<String>,
    exclude_tags: Option<String>,
    cuisine: Option<String>,
    min_servings: Option<u32>,
    max_servings: Option<u32>,
    has_image: Option<bool>,
    include_deleted: Option<bool>,
    updated_since: Option<String>,
    sort: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

async fn search_recipes(
    s: &RecipeService,
    q: SearchQuery,
) -> Result<Vec<serde_json::Value>, ApiError> {
    let rows:Vec<RevisionRow>=sqlx::query_as::<_,RevisionRow>(&format!("SELECT {REVISION_COLUMNS} FROM recipes p JOIN recipe_revisions r ON r.id=p.current_revision_id ORDER BY r.title COLLATE NOCASE")).fetch_all(&s.pool).await.map_err(internal_error)?;
    let names = |v: &Option<String>| {
        v.as_deref()
            .unwrap_or("")
            .split(',')
            .filter(|s| !s.trim().is_empty())
            .map(normalize)
            .collect::<Vec<_>>()
    };
    let requested = names(&q.ingredients);
    let excluded = names(&q.exclude_ingredients);
    let tags = names(&q.tags);
    let no_tags = names(&q.exclude_tags);
    let mut want = Vec::new();
    let mut unresolved_requested = false;
    for value in &requested {
        if let Some(id) = resolve_ingredient_id(&s.pool, value).await? {
            if !want.contains(&id) {
                want.push(id);
            }
        } else {
            unresolved_requested = true;
        }
    }
    let mut excluded_ids = Vec::new();
    for value in &excluded {
        if let Some(id) = resolve_ingredient_id(&s.pool, value).await? {
            if !excluded_ids.contains(&id) {
                excluded_ids.push(id);
            }
        }
    }
    let has_requested_ingredients = !requested.is_empty();
    let since = q
        .updated_since
        .as_deref()
        .map(chrono::DateTime::parse_from_rfc3339)
        .transpose()
        .map_err(|_| ApiError::new("invalid_request", "updated_since must be RFC3339"))?;
    if q.ingredient_mode
        .as_deref()
        .is_some_and(|value| value != "all" && value != "any")
        || q.tag_mode
            .as_deref()
            .is_some_and(|value| value != "all" && value != "any")
        || q.sort
            .as_deref()
            .is_some_and(|value| value != "title" && value != "updated" && value != "relevance")
    {
        return Err(ApiError::new(
            "invalid_request",
            "search modes must be all/any and sort must be title/updated/relevance",
        ));
    }
    let mut found = Vec::new();
    for r in rows {
        if r.deleted != 0 && !q.include_deleted.unwrap_or(false) {
            continue;
        }
        if q.min_servings.is_some_and(|v| r.servings < v as i64)
            || q.max_servings.is_some_and(|v| r.servings > v as i64)
        {
            continue;
        }
        if let Some(since) = since {
            let Some(updated) = chrono::DateTime::parse_from_rfc3339(&r.created_at).ok() else {
                continue;
            };
            if updated < since {
                continue;
            }
        }
        if q.has_image
            .is_some_and(|has_image| r.image_ref.is_some() != has_image)
        {
            continue;
        }
        let body = r.body.to_lowercase();
        let title = r.title.to_lowercase();
        let description = r.description.to_lowercase();
        let notes = r.notes.clone().unwrap_or_default().to_lowercase();
        if q.q.as_ref().is_some_and(|v| {
            let needle = v.to_lowercase();
            ![&title, &description, &notes, &body]
                .iter()
                .any(|x| x.contains(&needle))
        }) {
            continue;
        }
        let doc = r.document()?;
        let recipe_tags: Vec<String> = doc.tags.iter().map(|x| normalize(x)).collect();
        if tags.iter().any(|t| !recipe_tags.contains(t))
            && q.tag_mode.as_deref().unwrap_or("all") == "all"
        {
            continue;
        }
        if !tags.is_empty()
            && q.tag_mode.as_deref() == Some("any")
            && !tags.iter().any(|t| recipe_tags.contains(t))
        {
            continue;
        }
        if no_tags.iter().any(|t| recipe_tags.contains(t)) {
            continue;
        }
        if q.cuisine.as_deref().is_some_and(|wanted| {
            doc.cuisine
                .as_ref()
                .is_none_or(|cuisine| normalize(&cuisine.name) != normalize(wanted))
        }) {
            continue;
        }
        let revision = doc.revision.clone().unwrap_or_default();
        let linked: Vec<(String, String)> = sqlx::query_as(
            "SELECT ingredient_id, wording FROM ingredient_occurrences WHERE revision_id=? ORDER BY ordinal",
        )
        .bind(&revision)
        .fetch_all(&s.pool)
        .await
        .map_err(internal_error)?;
        if linked.iter().any(|(id, _)| excluded_ids.contains(id)) {
            continue;
        }
        if has_requested_ingredients
            && (want.is_empty()
                || (unresolved_requested && q.ingredient_mode.as_deref().unwrap_or("all") == "all"))
        {
            continue;
        }
        if !want.is_empty()
            && q.ingredient_mode.as_deref().unwrap_or("all") == "all"
            && want
                .iter()
                .any(|id| !linked.iter().any(|(item_id, _)| item_id == id))
        {
            continue;
        }
        if !want.is_empty()
            && q.ingredient_mode.as_deref() == Some("any")
            && !want
                .iter()
                .any(|id| linked.iter().any(|(item_id, _)| item_id == id))
        {
            continue;
        }
        if let Some(needle) = q.q.as_ref() {
            found.push((doc, linked, needle.to_lowercase()))
        } else {
            found.push((doc, linked, String::new()))
        }
    }
    match q.sort.as_deref().unwrap_or("title") {
        "updated" => found.sort_by(|a, b| {
            let updated = |value: &Option<String>| {
                value
                    .as_deref()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .map(|d| d.timestamp_millis())
                    .unwrap_or_default()
            };
            updated(&b.0.revision_created_at)
                .cmp(&updated(&a.0.revision_created_at))
                .then_with(|| a.0.title.cmp(&b.0.title))
                .then_with(|| a.0.id.cmp(&b.0.id))
        }),
        "relevance" => {
            let n = q.q.as_deref().unwrap_or("").to_lowercase();
            found.sort_by(|a, b| {
                (!a.0.title.to_lowercase().contains(&n))
                    .cmp(&(!b.0.title.to_lowercase().contains(&n)))
                    .then_with(|| a.0.title.to_lowercase().cmp(&b.0.title.to_lowercase()))
                    .then_with(|| a.0.id.cmp(&b.0.id))
            })
        }
        _ => found.sort_by(|a, b| {
            a.0.title
                .to_lowercase()
                .cmp(&b.0.title.to_lowercase())
                .then_with(|| a.0.id.cmp(&b.0.id))
        }),
    }
    let offset = q.offset.unwrap_or(0) as usize;
    let limit = q.limit.unwrap_or(50).min(200) as usize;
    let result=found.into_iter().skip(offset).take(limit).map(|(doc,linked,needle)|{let matched:Vec<String>=linked.into_iter().filter(|(id,word)|if has_requested_ingredients { want.contains(id) } else { !needle.is_empty() && normalize(word).contains(&normalize(&needle)) }).map(|(_,word)|word).collect();let snippet=doc.body.chars().take(180).collect::<String>();serde_json::json!({"id":doc.id,"slug":doc.slug,"title":doc.title,"tags":doc.tags,"cuisine":doc.cuisine,"matched_ingredients":matched,"snippet":snippet})}).collect();
    Ok(result)
}

async fn resolve_ingredient_id(pool: &SqlitePool, value: &str) -> Result<Option<String>, ApiError> {
    sqlx::query_scalar(
        "SELECT COALESCE(redirect_to,id) FROM ingredients WHERE id=? OR normalized_name=? UNION SELECT COALESCE(i.redirect_to,i.id) FROM ingredient_aliases a JOIN ingredients i ON i.id=a.ingredient_id WHERE a.normalized_alias=? LIMIT 1",
    )
    .bind(value)
    .bind(normalize(value))
    .bind(normalize(value))
    .fetch_optional(pool)
    .await
    .map_err(internal_error)
}

pub async fn rebuild_derived(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    if !database::is_memory(pool) {
        return persistence::rebuild_derived(pool)
            .await
            .map_err(sqlx_protocol);
    }
    in_memory_rebuild_derived(pool).await
}

async fn in_memory_rebuild_derived(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM ingredient_occurrences")
        .execute(&mut *tx)
        .await?;
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT id,body FROM recipe_revisions ORDER BY created_at,id")
            .fetch_all(&mut *tx)
            .await?;
    for (revision, body) in rows {
        for (ordinal, wording) in ingredient_names(&body).iter().enumerate() {
            let norm = normalize(wording);
            let id: Option<String> = sqlx::query_scalar(
                "SELECT ingredient_id FROM ingredient_resolution_provenance WHERE revision_id=? AND ordinal=? AND normalized_wording=?",
            )
            .bind(&revision)
            .bind(ordinal as i64)
            .bind(&norm)
            .fetch_optional(&mut *tx)
            .await?;
            let id = if let Some(id) = id {
                id
            } else if let Some(id) = sqlx::query_scalar(
                "SELECT COALESCE(redirect_to,id) FROM ingredients WHERE normalized_name=?",
            )
            .bind(&norm)
            .fetch_optional(&mut *tx)
            .await?
            {
                id
            } else if let Some(id) = sqlx::query_scalar(
                "SELECT ingredient_id FROM ingredient_aliases WHERE normalized_alias=?",
            )
            .bind(&norm)
            .fetch_optional(&mut *tx)
            .await?
            {
                id
            } else {
                let id = new_id("ing");
                sqlx::query("INSERT INTO ingredients(id,name,normalized_name) VALUES(?,?,?)")
                    .bind(&id)
                    .bind(wording.trim())
                    .bind(&norm)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("INSERT INTO ingredient_history(ingredient_id,action,name,details,created_at,author_label) VALUES(?, 'created', ?, '{}', ?, 'derived-data-rebuild')")
                    .bind(&id)
                    .bind(wording.trim())
                    .bind(now())
                    .execute(&mut *tx)
                    .await?;
                id
            };
            sqlx::query("INSERT INTO ingredient_resolution_provenance(revision_id,ordinal,normalized_wording,ingredient_id) VALUES(?,?,?,?) ON CONFLICT(revision_id,ordinal) DO UPDATE SET normalized_wording=excluded.normalized_wording, ingredient_id=excluded.ingredient_id")
                .bind(&revision).bind(ordinal as i64).bind(&norm).bind(&id).execute(&mut *tx).await?;
            sqlx::query("INSERT INTO ingredient_occurrences(revision_id,ordinal,wording,normalized_wording,ingredient_id) VALUES(?,?,?,?,?)").bind(&revision).bind(ordinal as i64).bind(wording).bind(&norm).bind(id).execute(&mut *tx).await?;
        }
    }
    sqlx::query("INSERT INTO app_metadata(key,value) VALUES('derived_ingredient_provenance_v1','ready') ON CONFLICT(key) DO UPDATE SET value=excluded.value")
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

pub async fn ensure_derived(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let initialized = if database::is_memory(pool) {
        sqlx::query_scalar::<_, String>(
            "SELECT value FROM app_metadata WHERE key='derived_ingredient_provenance_v1'",
        )
        .fetch_optional(pool)
        .await?
    } else {
        persistence::derived_ready(pool)
            .await
            .map_err(sqlx_protocol)?
    };
    if initialized.as_deref() != Some("ready") {
        rebuild_derived(pool).await?;
    }
    Ok(())
}

fn validate_write(write: &RecipeWrite) -> Result<(), ApiError> {
    if write.title.trim().is_empty() || write.servings == 0 {
        return Err(ApiError::new(
            "invalid_request",
            "title and positive servings are required",
        ));
    }
    if dish_type(&write.tags).is_none() {
        let types: Vec<_> = DISH_TYPES.iter().map(|dish| dish.label).collect();
        return Err(ApiError::new(
            "invalid_request",
            format!(
                "A recipe needs a dish type; add at least one of these tags: {}",
                types.join(", ")
            ),
        ));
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
            return Err(ApiError::new(
                "invalid_request",
                "references need a name and at most one valid HTTP(S) URL or recipe ID",
            ));
        }
    }
    Ok(())
}

fn validate_defining_ingredients(
    items: Option<&[DefiningIngredient]>,
    body: &str,
) -> Result<(), ApiError> {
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
            return Err(ApiError::new("invalid_request", "Defining ingredients must name an ingredient in the recipe and a nonempty category, without duplicates"));
        }
    }
    Ok(())
}

fn validate_body(parser: &CooklangParser, body: &str) -> Result<Vec<String>, ApiError> {
    let result = parser.parse(body);
    match result.into_result() {
        Ok((recipe, warnings)) => {
            if !recipe.metadata.map.is_empty() {
                return Err(ApiError::new(
                    "cooklang_metadata_forbidden",
                    "Cooklang metadata/front matter is forbidden; use structured API fields",
                ));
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
            let mut api_error =
                ApiError::new("cooklang_invalid", "Cooklang body could not be parsed");
            api_error.diagnostics = Some(diagnostics);
            Err(api_error)
        }
    }
}

async fn fetch_current(pool: &SqlitePool, id: &str) -> Result<RevisionRow, ApiError> {
    if !database::is_memory(pool) {
        return diesel_recipes::fetch_current(pool, id.to_owned()).await;
    }
    let query = format!("SELECT {REVISION_COLUMNS} FROM recipes p JOIN recipe_revisions r ON r.id = p.current_revision_id WHERE p.id = ?");
    sqlx::query_as::<_, RevisionRow>(&query)
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| ApiError::new("not_found", "Recipe not found"))
}

async fn fetch_revision(
    pool: &SqlitePool,
    id: &str,
    revision: &str,
) -> Result<RevisionRow, ApiError> {
    if !database::is_memory(pool) {
        return diesel_recipes::fetch_revision(pool, id.to_owned(), revision.to_owned()).await;
    }
    let query = format!(
        "SELECT {REVISION_COLUMNS} FROM recipe_revisions r WHERE r.recipe_id = ? AND r.id = ?"
    );
    sqlx::query_as::<_, RevisionRow>(&query)
        .bind(id)
        .bind(revision)
        .fetch_optional(pool)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| ApiError::new("not_found", "Recipe revision not found"))
}

async fn conflict_error(pool: &SqlitePool, id: &str, message: &str) -> Result<ApiError, ApiError> {
    let current = if database::is_memory(pool) {
        sqlx::query_scalar::<_, String>("SELECT current_revision_id FROM recipes WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(internal_error)?
    } else {
        diesel_recipes::current_revision(pool, id.to_owned()).await?
    };
    let Some(current_revision_id) = current else {
        return Ok(ApiError::new("not_found", "Recipe not found"));
    };
    Ok(revision_conflict(current_revision_id, message))
}

fn revision_conflict(current_revision_id: String, message: &str) -> ApiError {
    let mut error = ApiError::new("conflict", message);
    error.current_revision_id = Some(current_revision_id);
    error
}

async fn ensure_current_base(pool: &SqlitePool, id: &str, base: &str) -> Result<(), ApiError> {
    let current = if database::is_memory(pool) {
        sqlx::query_scalar::<_, String>("SELECT current_revision_id FROM recipes WHERE id=?")
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(internal_error)?
    } else {
        diesel_recipes::current_revision(pool, id.to_owned()).await?
    };
    let Some(current) = current else {
        return Err(ApiError::new("not_found", "Recipe not found"));
    };
    if current != base {
        return Err(conflict_error(pool, id, "The recipe changed").await?);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn insert_revision(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    revision_id: &str,
    id: &str,
    created_at: &str,
    author: &str,
    write: &RecipeWrite,
    deleted: bool,
    image_ref: Option<&str>,
) -> Result<(), ApiError> {
    sqlx::query("INSERT INTO recipe_revisions(id, recipe_id, created_at, author_label, title, description, servings, tags, defining_ingredients, cuisine, source_url, reference_json, notes, body, deleted, image_ref) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(revision_id).bind(id).bind(created_at).bind(author).bind(&write.title)
        .bind(&write.description).bind(i64::from(write.servings))
        .bind(serde_json::to_string(&write.tags).map_err(internal_error)?)
        .bind(write.defining_ingredients.as_ref().map(serde_json::to_string).transpose().map_err(internal_error)?)
        .bind(cuisine::encode(write.cuisine.as_ref())?)
        .bind(&write.source_url).bind(serde_json::to_string(&write.references).map_err(internal_error)?).bind(&write.notes).bind(&write.body).bind(i64::from(deleted)).bind(image_ref)
        .execute(&mut **tx).await.map_err(internal_error)?;
    Ok(())
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", Uuid::new_v4().simple())
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn internal_error(error: impl std::fmt::Display) -> ApiError {
    tracing::error!(
        error = logs::short(&error.to_string()),
        "API operation failed"
    );
    ApiError::new("internal_error", "The request could not be completed")
}

fn sqlx_protocol(error: ApiError) -> sqlx::Error {
    sqlx::Error::Protocol(error.message)
}

// In-memory-only SQLx path; see the note in `in_memory_save_draft`.
async fn in_memory_publish_draft(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    expected: DraftRevision,
) -> Result<SaveResult, ApiError> {
    let owner_id = &caller.token_id;
    let author = &caller.label;
    if expected.expected_revision <= 0 {
        return Err(ApiError::new(
            "invalid_request",
            "expected_revision must be positive",
        ));
    }
    let ingredient_updates = expected.ingredient_updates()?;
    let mut tx = state.pool.begin().await.map_err(internal_error)?;
    // Acquire SQLite's write lock before reading so concurrent publishers serialize
    // instead of both opening deferred read transactions and failing lock upgrade.
    let locked = sqlx::query(
        "UPDATE recipe_drafts SET revision=revision WHERE id=? AND owner_token_id=? AND revision=?",
    )
    .bind(id)
    .bind(owner_id)
    .bind(expected.expected_revision)
    .execute(&mut *tx)
    .await
    .map_err(internal_error)?;
    if locked.rows_affected() == 0 {
        return Err(ApiError::new(
            "conflict",
            "Draft not found or revision changed",
        ));
    }
    let row = sqlx::query_as::<_, DraftRow>("SELECT id,revision,base_recipe_id,base_revision_id,document,updated_at FROM recipe_drafts WHERE id=? AND owner_token_id=?")
        .bind(id).bind(owner_id).fetch_optional(&mut *tx).await.map_err(internal_error)?
        .ok_or_else(|| ApiError::new("not_found", "Draft not found"))?;
    if row.revision != expected.expected_revision {
        return Err(ApiError::new("conflict", "The draft changed"));
    }
    if let (Some(recipe), Some(base)) = (&row.base_recipe_id, &row.base_revision_id) {
        let current: Option<String> =
            sqlx::query_scalar("SELECT current_revision_id FROM recipes WHERE id=? AND deleted=0")
                .bind(recipe)
                .fetch_optional(&mut *tx)
                .await
                .map_err(internal_error)?;
        if current.as_deref() != Some(base.as_str()) {
            let latest: Option<String> =
                sqlx::query_scalar("SELECT current_revision_id FROM recipes WHERE id=?")
                    .bind(recipe)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(internal_error)?;
            tx.rollback().await.map_err(internal_error)?;
            return Err(match latest {
                Some(revision) => {
                    revision_conflict(revision, "The recipe changed since this draft was started")
                }
                None => ApiError::new("not_found", "Recipe not found"),
            });
        }
    }
    let value: serde_json::Value = serde_json::from_str(&row.document).map_err(internal_error)?;
    let mut write: RecipeWrite = serde_json::from_value(value).map_err(|_| {
        ApiError::new(
            "invalid_request",
            "Draft is incomplete; title, servings, and body are required",
        )
    })?;
    validate_write(&write)?;
    let mut warnings = state.parse_body(&write.body)?;
    let (cuisine, warning) =
        cuisine::resolve(&mut tx, &write, row.base_recipe_id.as_deref()).await?;
    write.cuisine = cuisine;
    warnings.extend(warning);
    let slug = slug::resolve(&mut tx, &write, row.base_recipe_id.as_deref(), Some(id)).await?;
    if let Some(reference) = expected.image_ref.as_deref() {
        let candidate: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM draft_cover_candidates WHERE image_ref=? AND draft_id=? AND owner_token_id=?",
        )
        .bind(reference)
        .bind(id)
        .bind(owner_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal_error)?;
        if candidate.is_none() || !reference.starts_with("dimg_") {
            return Err(ApiError::new(
                "not_found",
                "Draft cover candidate not found",
            ));
        }
    }
    let (recipe_id, revision_id, image_ref) = if let (Some(recipe), Some(base)) =
        (&row.base_recipe_id, &row.base_revision_id)
    {
        let query = format!(
            "SELECT {REVISION_COLUMNS} FROM recipe_revisions r WHERE r.recipe_id=? AND r.id=?"
        );
        let current = sqlx::query_as::<_, RevisionRow>(&query)
            .bind(recipe)
            .bind(base)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal_error)?
            .ok_or_else(|| ApiError::new("not_found", "Recipe revision not found"))?;
        let revision = new_id("rev");
        let result = sqlx::query("UPDATE recipes SET current_revision_id=?, slug=? WHERE id=? AND current_revision_id=? AND deleted=0")
            .bind(&revision).bind(&slug).bind(recipe).bind(base).execute(&mut *tx).await.map_err(internal_error)?;
        if result.rows_affected() == 0 {
            let latest: Option<String> =
                sqlx::query_scalar("SELECT current_revision_id FROM recipes WHERE id=?")
                    .bind(recipe)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(internal_error)?;
            return Err(match latest {
                Some(revision) => revision_conflict(revision, "The recipe changed"),
                None => ApiError::new("not_found", "Recipe not found"),
            });
        }
        (
            recipe.clone(),
            revision,
            expected.image_ref.clone().or(current.image_ref),
        )
    } else {
        let recipe = new_id("rcp");
        let revision = new_id("rev");
        sqlx::query("INSERT INTO recipes(id,current_revision_id,slug) VALUES(?,?,?)")
            .bind(&recipe)
            .bind(&revision)
            .bind(&slug)
            .execute(&mut *tx)
            .await
            .map_err(internal_error)?;
        (recipe, revision, expected.image_ref.clone())
    };
    insert_revision(
        &mut tx,
        &revision_id,
        &recipe_id,
        &now(),
        author,
        &write,
        false,
        image_ref.as_deref(),
    )
    .await?;
    if let Some(reference) = expected.image_ref.as_deref() {
        sqlx::query("DELETE FROM private_image_refs WHERE image_ref=?")
            .bind(reference)
            .execute(&mut *tx)
            .await
            .map_err(internal_error)?;
    }
    derive_revision(&mut tx, &revision_id, &write.body, author).await?;
    in_memory_categorize_published(&mut tx, &revision_id, &ingredient_updates, author).await?;
    sqlx::query("DELETE FROM recipe_drafts WHERE id=? AND owner_token_id=? AND revision=?")
        .bind(id)
        .bind(owner_id)
        .bind(expected.expected_revision)
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;
    tx.commit().await.map_err(internal_error)?;
    let recipe = fetch_revision(&state.pool, &recipe_id, &revision_id)
        .await?
        .document()?;
    Ok(SaveResult { recipe, warnings })
}

// In-memory-only SQLx path; see the note in `in_memory_save_draft`.
async fn in_memory_append_state_revision(
    state: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    base: &str,
    deleted: bool,
    restore: Option<&str>,
) -> Result<RecipeDocument, ApiError> {
    let author = &caller.label;
    let source = if let Some(revision) = restore {
        fetch_revision(&state.pool, id, revision).await?
    } else {
        fetch_current(&state.pool, id).await?
    };
    let source_revision_id = source.id.clone();
    let source_image_ref = source.image_ref.clone();
    let revision_id = new_id("rev");
    let created_at = now();
    let mut tx = state.pool.begin().await.map_err(internal_error)?;
    let result = sqlx::query("UPDATE recipes SET current_revision_id = ?, deleted = ? WHERE id = ? AND current_revision_id = ?")
        .bind(&revision_id).bind(i64::from(deleted)).bind(id).bind(base)
        .execute(&mut *tx).await.map_err(internal_error)?;
    if result.rows_affected() == 0 {
        tx.rollback().await.map_err(internal_error)?;
        return Err(conflict_error(&state.pool, id, "The recipe changed or does not exist").await?);
    }
    let write = RecipeWrite {
        slug: None,
        title: source.title,
        description: source.description,
        servings: source.servings as u32,
        tags: serde_json::from_str(&source.tags).unwrap_or_default(),
        defining_ingredients: source
            .defining_ingredients
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(internal_error)?,
        cuisine: cuisine::decode(source.cuisine.as_deref())?,
        source_url: source.source_url,
        references: decode_references(&source.reference_json).map_err(internal_error)?,
        notes: source.notes,
        body: source.body,
    };
    insert_revision(
        &mut tx,
        &revision_id,
        id,
        &created_at,
        author,
        &write,
        deleted,
        source_image_ref.as_deref(),
    )
    .await?;
    copy_revision_derived(
        &mut tx,
        &source_revision_id,
        &revision_id,
        &write.body,
        author,
    )
    .await?;
    tx.commit().await.map_err(internal_error)?;
    fetch_revision(&state.pool, id, &revision_id)
        .await?
        .document()
}

// In-memory-only SQLx path; see the note in `in_memory_save_draft`.
async fn in_memory_rename_ingredient(
    s: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    b: NameBody,
) -> Result<(), ApiError> {
    let name = b.name.trim();
    let normalized = normalize(name);
    if normalized.is_empty() {
        return Err(ApiError::new("invalid_request", "name must not be empty"));
    }
    // Reserve the writer before reading: WAL cannot upgrade a stale snapshot.
    let mut tx = s
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(internal_error)?;
    let collision: Option<String>=sqlx::query_scalar("SELECT id FROM ingredients WHERE normalized_name=? AND id<>? UNION SELECT ingredient_id FROM ingredient_aliases WHERE normalized_alias=?").bind(&normalized).bind(id).bind(&normalized).fetch_optional(&mut *tx).await.map_err(internal_error)?;
    if collision.is_some() {
        return Err(ApiError::new(
            "conflict",
            "ingredient name is already in use",
        ));
    }
    let old: Option<String> =
        sqlx::query_scalar("SELECT name FROM ingredients WHERE id=? AND deleted=0")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal_error)?;
    let old = old.ok_or_else(|| ApiError::new("not_found", "Ingredient not found"))?;
    sqlx::query("UPDATE ingredients SET name=?, normalized_name=? WHERE id=?")
        .bind(name)
        .bind(&normalized)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;
    sqlx::query("INSERT INTO ingredient_aliases(normalized_alias,alias,ingredient_id) VALUES(?,?,?) ON CONFLICT(normalized_alias) DO UPDATE SET alias=excluded.alias, ingredient_id=excluded.ingredient_id").bind(normalize(&old)).bind(&old).bind(id).execute(&mut *tx).await.map_err(internal_error)?;
    history(&mut tx, id, "rename", name, "{}", &caller.label).await?;
    tx.commit().await.map_err(internal_error)?;
    Ok(())
}

// In-memory-only SQLx path; see the note in `in_memory_save_draft`.
async fn in_memory_add_alias(
    s: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    b: AliasBody,
) -> Result<(), ApiError> {
    let alias = b.alias.trim();
    let normalized = normalize(alias);
    let mut tx = s
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(internal_error)?;
    let exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM ingredients WHERE id=? AND deleted=0")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal_error)?;
    if exists.is_none() {
        return Err(ApiError::new("not_found", "Ingredient not found"));
    }
    let collision: Option<String>=sqlx::query_scalar("SELECT id FROM ingredients WHERE normalized_name=? UNION SELECT ingredient_id FROM ingredient_aliases WHERE normalized_alias=?").bind(&normalized).bind(&normalized).fetch_optional(&mut *tx).await.map_err(internal_error)?;
    if collision.is_some() {
        return Err(ApiError::new(
            "conflict",
            "alias collides with a canonical name or existing alias",
        ));
    }
    sqlx::query(
        "INSERT INTO ingredient_aliases(normalized_alias,alias,ingredient_id) VALUES(?,?,?)",
    )
    .bind(&normalized)
    .bind(alias)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(internal_error)?;
    history(&mut tx, id, "alias_added", alias, "{}", &caller.label).await?;
    tx.commit().await.map_err(internal_error)?;
    Ok(())
}

// In-memory-only SQLx path; see the note in `in_memory_save_draft`.
async fn in_memory_remove_alias(
    s: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    alias: &str,
) -> Result<(), ApiError> {
    let mut tx = s.pool.begin().await.map_err(internal_error)?;
    let result =
        sqlx::query("DELETE FROM ingredient_aliases WHERE normalized_alias=? AND ingredient_id=?")
            .bind(normalize(alias))
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(internal_error)?;
    if result.rows_affected() == 0 {
        return Err(ApiError::new("not_found", "Alias not found"));
    }
    history(&mut tx, id, "alias_removed", alias, "{}", &caller.label).await?;
    tx.commit().await.map_err(internal_error)?;
    Ok(())
}

// In-memory-only SQLx path; see the note in `in_memory_save_draft`.
async fn in_memory_merge_ingredient(
    s: &RecipeService,
    caller: &CallerIdentity,
    id: &str,
    b: MergeBody,
) -> Result<(), ApiError> {
    let survivor = normalize(&b.survivor);
    let mut tx = s
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(internal_error)?;
    let source: Option<String> =
        sqlx::query_scalar("SELECT name FROM ingredients WHERE id=? AND deleted=0")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal_error)?;
    let source = source.ok_or_else(|| ApiError::new("not_found", "Source ingredient not found"))?;
    let target: Option<String> = sqlx::query_scalar(
        "SELECT id FROM ingredients WHERE id=? AND deleted=0 UNION SELECT id FROM ingredients WHERE normalized_name=? AND deleted=0 UNION SELECT ingredient_id FROM ingredient_aliases WHERE normalized_alias=? LIMIT 1",
    )
    .bind(&b.survivor)
    .bind(&survivor)
    .bind(&survivor)
    .fetch_optional(&mut *tx)
    .await
    .map_err(internal_error)?;
    let target =
        target.ok_or_else(|| ApiError::new("not_found", "Survivor ingredient not found"))?;
    if target == id {
        return Err(ApiError::new(
            "invalid_request",
            "source and survivor resolve to the same ingredient",
        ));
    }
    // Keep redirect resolution one hop so old names and IDs survive arbitrary
    // subsequent merges without relying on aliases or recursive joins.
    sqlx::query("UPDATE ingredients SET redirect_to=? WHERE redirect_to=?")
        .bind(&target)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;
    sqlx::query("UPDATE ingredient_occurrences SET ingredient_id=? WHERE ingredient_id=?")
        .bind(&target)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;
    sqlx::query("UPDATE ingredient_aliases SET ingredient_id=? WHERE ingredient_id=?")
        .bind(&target)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;
    sqlx::query(
        "UPDATE ingredient_resolution_provenance SET ingredient_id=? WHERE ingredient_id=?",
    )
    .bind(&target)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(internal_error)?;
    sqlx::query(
        "INSERT OR IGNORE INTO ingredient_categories (ingredient_id, category) SELECT ?, category FROM ingredient_categories WHERE ingredient_id=?",
    )
    .bind(&target)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(internal_error)?;
    sqlx::query("DELETE FROM ingredient_categories WHERE ingredient_id=?")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;
    sqlx::query("UPDATE ingredients SET deleted=1, redirect_to=? WHERE id=?")
        .bind(&target)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;
    history(
        &mut tx,
        id,
        "merged",
        &source,
        &serde_json::json!({"survivor":target}).to_string(),
        &caller.label,
    )
    .await?;
    history(
        &mut tx,
        &target,
        "merge_received",
        &source,
        &serde_json::json!({"source":id}).to_string(),
        &caller.label,
    )
    .await?;
    tx.commit().await.map_err(internal_error)?;
    Ok(())
}
