//! Placeholder: routes and page styles land here.

use axum::Router;

use crate::state::AppState;

pub const CSS: &str = "";
pub const JS: &str = "";

pub fn router() -> Router<AppState> {
    Router::new()
}
