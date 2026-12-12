//! Portable persistence components for the recipe application.

#[cfg(any(test, target_arch = "wasm32"))]
mod migrations;

#[cfg(target_arch = "wasm32")]
pub mod drafts;
#[cfg(target_arch = "wasm32")]
pub mod durable;
#[cfg(target_arch = "wasm32")]
pub mod history;
#[cfg(target_arch = "wasm32")]
pub mod publication;
#[cfg(target_arch = "wasm32")]
pub mod recipes;
#[cfg(target_arch = "wasm32")]
pub mod search;
#[cfg(target_arch = "wasm32")]
pub mod tokens;
