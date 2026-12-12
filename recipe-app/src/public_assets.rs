use axum::{http::header::CONTENT_TYPE, response::IntoResponse};

pub(super) const PUBLIC_CSS: &str = concat!(
    include_str!("../assets/site.css"),
    "\n",
    include_str!("../assets/recipe-detail.css")
);
pub(super) const INGREDIENT_FILTER_JS: &str = include_str!("../assets/ingredient-filter.js");
pub(super) const RECIPE_SORT_JS: &str = include_str!("../assets/recipe-sort.js");
pub(super) const RECIPE_SELECTION_JS: &str = include_str!("../assets/recipe-selection.js");

pub(super) async fn public_stylesheet() -> impl IntoResponse {
    ([(CONTENT_TYPE, "text/css; charset=utf-8")], PUBLIC_CSS)
}

pub(super) async fn public_ingredient_filter() -> impl IntoResponse {
    (
        [(CONTENT_TYPE, "text/javascript; charset=utf-8")],
        INGREDIENT_FILTER_JS,
    )
}

pub(super) async fn public_recipe_sort() -> impl IntoResponse {
    (
        [(CONTENT_TYPE, "text/javascript; charset=utf-8")],
        RECIPE_SORT_JS,
    )
}

pub(super) async fn public_recipe_selection() -> impl IntoResponse {
    (
        [(CONTENT_TYPE, "text/javascript; charset=utf-8")],
        RECIPE_SELECTION_JS,
    )
}

pub(super) async fn public_font() -> impl IntoResponse {
    (
        [(CONTENT_TYPE, "font/ttf")],
        include_bytes!("../assets/Lora.ttf").as_slice(),
    )
}
