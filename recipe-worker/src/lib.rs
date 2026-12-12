//! Worker entry point. Work in progress: do not deploy.
extern crate url as reqwest;

use axum::{
    extract::{DefaultBodyLimit, Path, State as AxumState},
    http::StatusCode,
    middleware,
    routing::{get, post},
    Router,
};
use recipe_core::{recipe_web, ScaledRecipe};
use std::sync::Arc;
use tower::ServiceExt;
use worker::*;

#[allow(dead_code)]
#[path = "../../recipe-app/src/image_normalize.rs"]
mod image_normalize;
mod ingredients;
#[path = "../../recipe-app/src/mcp.rs"]
mod mcp;
#[path = "../../recipe-app/src/mcp_http.rs"]
mod mcp_http;
#[allow(dead_code)]
#[path = "../../recipe-app/src/pdf.rs"]
mod pdf;
mod service;
use service::*;
mod cover {
    pub const MAX_DISH_DESCRIPTION_CHARS: usize = 500;
}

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
}

impl DurableObject for Book {
    fn new(state: State, env: Env) -> Self {
        Self {
            state: Arc::new(worker::send::SendWrapper::new(state)),
            env,
        }
    }

    async fn fetch(&self, request: Request) -> Result<Response> {
        recipe_persistence::durable::migrate(&self.state.storage()).await?;
        let service = RecipeService::new(self.state.clone(), &self.env)?;
        bootstrap_token(&service, &self.env)?;
        let router = Router::new()
            .route(
                "/mcp",
                post(|state, headers, body| {
                    worker::send::SendFuture::new(mcp_http::post(state, headers, body))
                })
                .options(|| async { StatusCode::NO_CONTENT }),
            )
            .layer(DefaultBodyLimit::max(10 * 1024 * 1024))
            .route_layer(middleware::from_fn_with_state(
                service.allowed_origins.clone(),
                mcp_http::check_origin,
            ))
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
            .with_state(service);
        let request: HttpRequest = request.try_into()?;
        let response = router.oneshot(request).await?;
        response.try_into()
    }
}
