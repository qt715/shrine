//! Spectator hub: records lazer plays into replays and relays them to watchers.

use std::collections::HashSet;
use std::sync::Arc;

use anyhow::Result;
use dashmap::DashMap;
use parking_lot::Mutex;

use super::msgpack::{Reader, Writer};
use super::{Conn, Hub, Invocation};
use crate::replay::Frame;
use crate::state::AppState;

/// SpectatedUserState values.
const STATE_PLAYING: i64 = 1;
const STATE_QUIT: i64 = 5;

#[derive(Debug, Clone)]
struct PlayState {
    beatmap_id: Option<i64>,
    ruleset_id: Option<i64>,
    /// Raw MessagePack of the mods and maximum statistics, for relaying.
    mods_raw: Vec<u8>,
    max_stats_raw: Vec<u8>,
    state: i64,
}

impl PlayState {
    fn read(r: &mut Reader) -> Result<Self> {
        let n = r.array_len()?;
        let beatmap_id = r.opt_int()?;
        let ruleset_id = r.opt_int()?;
        let start = r.pos();
        r.api_mods()?;
        let mods_raw = r.slice(start, r.pos()).to_vec();
        let state = r.int()?;
        let start = r.pos();
        if n > 4 {
            r.skip()?;
        }
        let max_stats_raw = if n > 4 { r.slice(start, r.pos()).to_vec() } else { vec![0x80] };
        for _ in 5..n {
            r.skip()?;
        }
        Ok(Self { beatmap_id, ruleset_id, mods_raw, max_stats_raw, state })
    }

    fn write(&self, w: &mut Writer) {
        w.array(5);
        match self.beatmap_id {
            Some(v) => w.int(v),
            None => w.nil(),
        };
        match self.ruleset_id {
            Some(v) => w.int(v),
            None => w.nil(),
        };
        w.raw(&self.mods_raw).int(self.state).raw(&self.max_stats_raw);
    }
}

struct Play {
    token: Option<i64>,
    state: PlayState,
    frames: Vec<Frame>,
}

#[derive(Default)]
pub struct SpectatorState {
    /// Active play per user.
    plays: DashMap<i32, Arc<Mutex<Play>>>,
    /// Watched user -> connection ids watching them.
    watchers: DashMap<i32, HashSet<String>>,
}

/// Index of `FrameHeader.Mods` (`APIMod[]`).
const FRAME_HEADER_MODS_KEY: usize = 7;

/// Skips a `FrameHeader?`. A generic skip is wrong here: key 7 holds `APIMod[]`,
/// whose custom settings encoding a generic reader misaligns on (it would then
/// swallow part of the frame list).
fn skip_frame_header(r: &mut Reader) -> Result<()> {
    if r.nil()? {
        return Ok(());
    }
    for key in 0..r.array_len()? {
        if key == FRAME_HEADER_MODS_KEY {
            r.api_mods()?;
        } else {
            r.skip()?;
        }
    }
    Ok(())
}

fn read_frames(r: &mut Reader) -> Result<Vec<Frame>> {
    let n = r.array_len()?;
    if n == 0 {
        return Ok(Vec::new());
    }
    // Score progress only; the final score comes via the API.
    skip_frame_header(r)?;
    let mut frames = Vec::new();
    if n > 1 {
        for _ in 0..r.array_len()? {
            let fields = r.array_len()?;
            let time = r.float()?;
            let x = r.opt_float()?.unwrap_or(0.0) as f32;
            let y = r.opt_float()?.unwrap_or(0.0) as f32;
            let buttons = r.int()? as i32;
            for _ in 4..fields {
                r.skip()?;
            }
            frames.push(Frame { time, x, y, buttons });
        }
    }
    Ok(frames)
}

fn relay(app: &AppState, user_id: i32, target: &str, args: impl Fn(&mut Writer), argc: usize) {
    let Some(ids) = app.lazer.hubs.spectator.watchers.get(&user_id).map(|w| w.clone()) else { return };
    for id in ids {
        if let Some(c) = app.lazer.hubs.conns.get(&id) {
            c.invoke(target, argc, &args);
        }
    }
}

async fn finish(app: &AppState, conn: &Conn, final_state: i64) -> Result<()> {
    let Some((_, play)) = app.lazer.hubs.spectator.plays.remove(&conn.user_id) else { return Ok(()) };
    let (token, mut state, frames) = {
        let mut p = play.lock();
        (p.token, p.state.clone(), std::mem::take(&mut p.frames))
    };
    state.state = final_state;
    relay(
        app,
        conn.user_id,
        "UserFinishedPlaying",
        |w| {
            w.int(i64::from(conn.user_id));
            state.write(w);
        },
        2,
    );
    if let Some(token) = token
        && !frames.is_empty()
        && final_state != STATE_QUIT
    {
        crate::lazer::scores::attach_replay(app, conn.user_id, token, frames).await?;
    }
    Ok(())
}

pub async fn handle(app: &AppState, conn: &Arc<Conn>, mut inv: Invocation<'_>) -> Result<()> {
    let spec = &app.lazer.hubs.spectator;
    match inv.target {
        "BeginPlaySession" | "BeginPlaySessionV2" => {
            let token = inv.args.opt_int()?;
            let state = PlayState::read(&mut inv.args)?;
            relay(
                app,
                conn.user_id,
                "UserBeganPlaying",
                |w| {
                    w.int(i64::from(conn.user_id));
                    state.write(w);
                },
                2,
            );
            spec.plays.insert(conn.user_id, Arc::new(Mutex::new(Play { token, state, frames: Vec::new() })));
            conn.complete_void(inv.id);
        }
        "SendFrameData" | "SendFrameDataV2" => {
            if inv.target == "SendFrameDataV2" {
                inv.args.opt_int()?;
            }
            let start = inv.args.pos();
            let frames = read_frames(&mut inv.args)?;
            let raw = inv.args.slice(start, inv.args.pos()).to_vec();
            if let Some(play) = spec.plays.get(&conn.user_id) {
                play.lock().frames.extend(frames);
            }
            relay(
                app,
                conn.user_id,
                "UserSentFrames",
                |w| {
                    w.int(i64::from(conn.user_id)).raw(&raw);
                },
                2,
            );
            conn.complete_void(inv.id);
        }
        "EndPlaySession" => {
            let state = PlayState::read(&mut inv.args)?;
            finish(app, conn, state.state).await?;
            conn.complete_void(inv.id);
        }
        "EndPlaySessionV2" => {
            inv.args.opt_int()?;
            let final_state = inv.args.int()?;
            finish(app, conn, final_state).await?;
            conn.complete_void(inv.id);
        }
        "StartWatchingUser" => {
            let target = inv.args.int()? as i32;
            spec.watchers.entry(target).or_default().insert(conn.id.clone());
            if let Some(play) = spec.plays.get(&target) {
                let state = play.lock().state.clone();
                if state.state == STATE_PLAYING {
                    conn.invoke("UserBeganPlaying", 2, |w| {
                        w.int(i64::from(target));
                        state.write(w);
                    });
                }
            }
            for c in app.lazer.hubs.conns_for_user(Hub::Spectator, target) {
                c.invoke("UserStartedWatching", 1, |w| {
                    w.array(1).array(2).int(i64::from(conn.user_id)).str(&conn.username);
                });
            }
            conn.complete_void(inv.id);
        }
        "EndWatchingUser" => {
            let target = inv.args.int()? as i32;
            stop_watching(app, conn, target);
            conn.complete_void(inv.id);
        }
        other => {
            tracing::debug!("unknown spectator method {other}");
            conn.complete_error(inv.id, "Unknown method.");
        }
    }
    Ok(())
}

fn stop_watching(app: &AppState, conn: &Conn, target: i32) {
    if let Some(mut w) = app.lazer.hubs.spectator.watchers.get_mut(&target) {
        w.remove(&conn.id);
    }
    for c in app.lazer.hubs.conns_for_user(Hub::Spectator, target) {
        c.invoke("UserEndedWatching", 1, |w| {
            w.int(i64::from(conn.user_id));
        });
    }
}

/// Tells a newly connected player who is already watching them.
pub fn connected(app: &AppState, conn: &Conn) {
    let Some(ids) = app.lazer.hubs.spectator.watchers.get(&conn.user_id).map(|w| w.clone()) else { return };
    let watchers: Vec<(i32, String)> =
        ids.iter().filter_map(|id| app.lazer.hubs.conns.get(id).map(|c| (c.user_id, c.username.clone()))).collect();
    if watchers.is_empty() {
        return;
    }
    conn.invoke("UserStartedWatching", 1, |w| {
        w.array(watchers.len());
        for (id, name) in &watchers {
            w.array(2).int(i64::from(*id)).str(name);
        }
    });
}

pub async fn disconnected(app: &AppState, conn: &Conn) {
    if app.lazer.hubs.conns_for_user(Hub::Spectator, conn.user_id).is_empty()
        && let Err(e) = finish(app, conn, STATE_QUIT).await
    {
        tracing::warn!("finishing play on disconnect failed: {e:#}");
    }
    let watched: Vec<i32> = app.lazer.hubs.spectator.watchers.iter().filter(|w| w.contains(&conn.id)).map(|w| *w.key()).collect();
    for target in watched {
        stop_watching(app, conn, target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f64(w: &mut Writer, v: f64) {
        w.raw(&[0xcb]).raw(&v.to_be_bytes());
    }

    fn f32(w: &mut Writer, v: f32) {
        w.raw(&[0xca]).raw(&v.to_be_bytes());
    }

    /// A bundle laid out like lazer's MessagePack-CSharp output, with a full
    /// FrameHeader whose mods carry a setting (custom settings formatter).
    fn bundle() -> Vec<u8> {
        let mut w = Writer::new();
        w.array(2);
        // FrameHeader
        w.array(10).int(123_456);
        f64(&mut w, 0.97);
        w.int(50).int(60);
        w.map(2).int(5).int(100).int(3).int(2);
        w.array(5);
        f64(&mut w, 1000.0);
        f64(&mut w, 1200.0);
        w.int(102);
        f64(&mut w, 0.5);
        f64(&mut w, 0.0);
        // DateTimeOffset: [timestamp32 extension, offset minutes]
        w.array(2).raw(&[0xd6, 0xff, 0, 0, 0, 0]).int(0);
        // APIMod[]: DT with {speed_change: 1.5} = entry count 1, then key and value.
        w.array(1).array(2).str("DT").array(1).str("speed_change");
        f64(&mut w, 1.5);
        w.nil();
        w.array(1).int(500);
        // Frames
        w.array(2);
        for (t, x, y, b) in [(16.0, 256.0, 192.0, 1), (33.5, 260.5, 190.0, 0)] {
            w.array(4);
            f64(&mut w, t);
            f32(&mut w, x);
            f32(&mut w, y);
            w.int(b);
        }
        w.buf
    }

    #[test]
    fn reads_frames_after_header_with_mod_settings() {
        let data = bundle();
        let mut r = Reader::new(&data);
        let frames = read_frames(&mut r).unwrap();
        assert_eq!(
            frames,
            vec![Frame { time: 16.0, x: 256.0, y: 192.0, buttons: 1 }, Frame { time: 33.5, x: 260.5, y: 190.0, buttons: 0 }]
        );
        assert_eq!(r.pos(), data.len(), "bundle fully consumed");
    }

    #[test]
    fn generic_skip_would_misalign() {
        // Guards the test itself: a plain skip of the header must not land on the frames.
        let data = bundle();
        let mut r = Reader::new(&data);
        r.array_len().unwrap();
        r.skip().unwrap();
        assert!(r.array_len().map_or(true, |n| n != 2));
    }
}
