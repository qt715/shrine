//! Placeholder: multiplayer, playlist and ranked-play history pages land here.

use axum::Router;
use maud::{Markup, html};

use crate::state::AppState;

pub const CSS: &str = "";
pub const JS: &str = "";

pub fn router() -> Router<AppState> {
    Router::new()
}

/// One row of a room list (used by profiles for "multiplayer history").
pub struct RoomSummary {
    pub id: i64,
    pub name: String,
}

/// Rooms `user_id` took part in, newest first.
pub async fn user_rooms(_app: &AppState, _user_id: i64, _limit: i64) -> anyhow::Result<Vec<RoomSummary>> {
    Ok(Vec::new())
}

/// Compact list of rooms linking to their pages.
pub fn room_list(rooms: &[RoomSummary]) -> Markup {
    html! {
        ul.room-list { @for room in rooms { li { a href={ "/multiplayer/rooms/" (room.id) } { (room.name) } } } }
    }
}
