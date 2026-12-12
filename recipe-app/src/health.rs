use axum::Json;
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct Health {
    status: &'static str,
    version: &'static str,
}

pub(super) fn response(version: &'static str) -> Json<Health> {
    Json(Health {
        status: "ok",
        version,
    })
}
