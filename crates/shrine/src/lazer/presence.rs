//! Hooks the rest of the server calls when a user's presence changes; they
//! forward to the metadata hub so lazer clients see stable users too.

use crate::signalr::metadata;
use crate::state::AppState;

pub fn user_online(app: &AppState, user_id: i32) {
    metadata::broadcast(app, user_id);
}

pub fn user_offline(app: &AppState, user_id: i32) {
    metadata::broadcast(app, user_id);
}

pub fn user_status_changed(app: &AppState, user_id: i32) {
    metadata::broadcast(app, user_id);
}
