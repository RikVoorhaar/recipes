use axum::{routing::get, Router};
use tower::ServiceExt;
use worker::*;

// The production health response, without the native server or database.
#[path = "../../../recipe-app/src/health.rs"]
mod health;
#[path = "../../../recipe-app/src/public_assets.rs"]
mod public_assets;

async fn health_handler() -> axum::Json<health::Health> {
    health::response(option_env!("RELEASE_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")))
}

#[event(fetch)]
async fn fetch(
    request: HttpRequest,
    _env: Env,
    _ctx: Context,
) -> Result<axum::http::Response<axum::body::Body>> {
    let app = Router::new()
        .route("/health", get(health_handler))
        .route("/assets/site.css", get(public_assets::public_stylesheet))
        .route(
            "/assets/ingredient-filter.js",
            get(public_assets::public_ingredient_filter),
        )
        .route(
            "/assets/recipe-sort.js",
            get(public_assets::public_recipe_sort),
        )
        .route(
            "/assets/recipe-selection.js",
            get(public_assets::public_recipe_selection),
        )
        .route("/assets/Lora.ttf", get(public_assets::public_font));
    Ok(app.oneshot(request).await?)
}
