//! Worker entry point. Work in progress: do not deploy.
use axum::{
    extract::{DefaultBodyLimit, Path, State as AxumState},
    http::StatusCode,
    middleware,
    routing::{get, post, put},
    Router,
};
use recipe_core::{recipe_web, ScaledRecipe};
use std::sync::Arc;
use tower::ServiceExt;
use worker::*;

#[allow(dead_code)]
#[path = "../../recipe-app/src/image_normalize.rs"]
mod image_normalize;
mod import;
mod ingredients;
#[path = "../../recipe-app/src/mcp.rs"]
mod mcp;
#[path = "../../recipe-app/src/mcp_http.rs"]
mod mcp_http;
#[allow(dead_code)]
#[path = "../../recipe-app/src/pdf.rs"]
mod pdf;
mod service;
mod site;
use service::*;
mod cover;

#[event(fetch)]
async fn fetch(request: Request, env: Env, _: Context) -> Result<Response> {
    env.durable_object("BOOK")?
        .id_from_name("book")?
        .get_stub()?
        .fetch_with_request(request)
        .await
}

#[durable_object]
pub struct Book {
    state: Arc<worker::send::SendWrapper<State>>,
    env: Env,
    migrated: Arc<std::sync::atomic::AtomicBool>,
}

impl DurableObject for Book {
    fn new(state: State, env: Env) -> Self {
        Self {
            state: Arc::new(worker::send::SendWrapper::new(state)),
            env,
            migrated: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    async fn fetch(&self, request: Request) -> Result<Response> {
        // Ledger validation is fail-closed; cache success per isolate. Failed
        // migrations are retried on the next request and keep failing closed.
        if !self.migrated.load(std::sync::atomic::Ordering::Relaxed) {
            recipe_persistence::durable::migrate(&self.state.storage()).await?;
            self.migrated
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let service = RecipeService::new(self.state.clone(), &self.env)?;
        // An import target starts empty; auto-bootstrapping would make it look
        // non-empty and block the migration.
        if self.env.var("IMPORT_TOKEN").is_err() {
            bootstrap_token(&service, &self.env)?;
        }
        let mcp = Router::new()
            .route(
                "/mcp",
                post(|state, headers, body| {
                    worker::send::SendFuture::new(mcp_http::post(state, headers, body))
                })
                .options(|| async { StatusCode::NO_CONTENT }),
            )
            .route_layer(middleware::from_fn_with_state(
                service.allowed_origins.clone(),
                mcp_http::check_origin,
            ));
        let router = Router::new()
            .route("/health", get(|| async { site::health() }))
            .route(
                "/admin/import",
                post(|state, request| {
                    worker::send::SendFuture::new(import::handle(state, request))
                })
                .put(|state, request| worker::send::SendFuture::new(import::handle(state, request)))
                .get(|state, request| {
                    worker::send::SendFuture::new(import::handle(state, request))
                }),
            )
            .route(
                "/admin/image/:reference",
                put(|state, path, request| {
                    worker::send::SendFuture::new(import::put_image(state, path, request))
                }),
            )
            .route("/", get(site::browse))
            .route("/recipes", get(site::browse))
            .route(
                "/recipes.pdf",
                get(site::collection_pdf).post(site::selected_pdf),
            )
            .route("/recipes/:id", get(site::recipe))
            .route("/tags/:tag", get(site::tag))
            .route("/ingredients", get(site::ingredients))
            .route("/assets/site.css", get(|| async { site::stylesheet() }))
            .route(
                "/assets/recipe-sort.js",
                get(|| async { site::sort_script() }),
            )
            .route(
                "/assets/recipe-selection.js",
                get(|| async { site::selection_script() }),
            )
            .route(
                "/assets/ingredient-filter.js",
                get(|| async { site::ingredient_script() }),
            )
            .route("/assets/Lora.ttf", get(|| async { site::font() }))
            .route(
                "/images/:reference",
                get(
                    |AxumState(state): AxumState<RecipeService>, Path(reference): Path<String>| {
                        worker::send::SendFuture::new(async move {
                            service::public_image(&state, &reference).await
                        })
                    },
                ),
            )
            .merge(mcp)
            .layer(DefaultBodyLimit::max(10 * 1024 * 1024))
            .with_state(service);
        let request: HttpRequest = request.try_into()?;
        let response = router.oneshot(request).await?;
        response.try_into()
    }
}
