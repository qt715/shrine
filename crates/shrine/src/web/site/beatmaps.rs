//! Placeholder: beatmap pages land here.

use axum::Router;
use axum::extract::{Path, State};
use axum::response::Redirect;
use axum::routing::get;

use super::SiteError;
use crate::state::AppState;

pub const CSS: &str = "";
pub const JS: &str = "";

pub fn router() -> Router<AppState> {
    Router::new().route("/b/{id}", get(beatmap)).route("/beatmaps/{id}", get(beatmap))
}

/// stable links `/b/{id}`, osu-web `/beatmaps/{id}`; both land on the set page.
async fn beatmap(State(app): State<AppState>, Path(id): Path<i64>) -> Result<Redirect, SiteError> {
    let map = app.beatmaps.by_id(id).await?.ok_or(SiteError::NotFound)?;
    Ok(Redirect::permanent(&super::fmt::beatmap_url(&map)))
}
