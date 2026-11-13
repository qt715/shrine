//! Placeholder: player profiles and search land here.

use axum::Router;
use axum::extract::Path;
use axum::response::Redirect;
use axum::routing::get;

use crate::state::AppState;

pub const CSS: &str = "";
pub const JS: &str = "";

pub fn router() -> Router<AppState> {
    // stable's "view profile" opens /u/{id}.
    Router::new().route("/u/{id}", get(|Path(id): Path<String>| async move { Redirect::permanent(&format!("/users/{id}")) }))
}
