//! lazer multiplayer hub. Rooms are not implemented yet: the hub stays
//! connected (so lazer does not retry forever) and refuses room operations
//! with an error the lounge shows to the user.

use std::sync::Arc;

use anyhow::Result;

use super::{Conn, Invocation};
use crate::state::AppState;

pub async fn handle(_app: &AppState, conn: &Arc<Conn>, inv: Invocation<'_>) -> Result<()> {
    match inv.target {
        "LeaveRoom" => conn.complete_void(inv.id),
        _ => conn.complete_error(inv.id, "lazer multiplayer is not available on this server yet; use osu!stable for multiplayer."),
    }
    Ok(())
}
