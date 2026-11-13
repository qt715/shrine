//! Placeholder: the front page lands here.

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use maud::html;

use super::{PageResult, Viewer, layout};
use crate::state::AppState;

pub const CSS: &str = "";
pub const JS: &str = "";

pub fn router() -> Router<AppState> {
    Router::new().route("/home", get(index))
}

pub async fn index(State(app): State<AppState>, viewer: Viewer) -> PageResult {
    let body = html! { h1 { (app.config.server.name) } p { "A private osu! server." } };
    Ok(layout(&app, &viewer, "", body))
}
