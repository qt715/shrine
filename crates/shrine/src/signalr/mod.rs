//! ASP.NET Core SignalR server side, MessagePack hub protocol over WebSockets,
//! as used by lazer's spectator/metadata/multiplayer hubs.

pub mod metadata;
pub mod msgpack;
pub mod multiplayer;
pub mod spectator;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use dashmap::DashMap;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc;

use crate::fastjson::Json;
use crate::lazer::auth::BearerUser;
use crate::state::AppState;
use msgpack::{Reader, Writer};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hub {
    Spectator,
    Metadata,
    Multiplayer,
}

impl Hub {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "spectator" => Some(Self::Spectator),
            "metadata" => Some(Self::Metadata),
            "multiplayer" => Some(Self::Multiplayer),
            _ => None,
        }
    }
}

/// One connected hub client.
pub struct Conn {
    pub id: String,
    pub hub: Hub,
    pub user_id: i32,
    pub username: String,
    tx: mpsc::UnboundedSender<Vec<u8>>,
}

impl Conn {
    fn send_frame(&self, payload: &[u8]) {
        let mut framed = Vec::with_capacity(payload.len() + 5);
        let mut n = payload.len();
        loop {
            let byte = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                framed.push(byte);
                break;
            }
            framed.push(byte | 0x80);
        }
        framed.extend_from_slice(payload);
        let _ = self.tx.send(framed);
    }

    /// Server-to-client invocation without a reply. `args` writes each argument.
    pub fn invoke(&self, target: &str, argc: usize, args: impl FnOnce(&mut Writer)) {
        let mut w = Writer::new();
        w.array(6).int(1).map(0).nil().str(target).array(argc);
        args(&mut w);
        w.array(0);
        self.send_frame(&w.buf);
    }

    pub fn complete_void(&self, invocation_id: Option<&str>) {
        if let Some(id) = invocation_id {
            let mut w = Writer::new();
            w.array(4).int(3).map(0).str(id).int(2);
            self.send_frame(&w.buf);
        }
    }

    pub fn complete_result(&self, invocation_id: Option<&str>, result: impl FnOnce(&mut Writer)) {
        if let Some(id) = invocation_id {
            let mut w = Writer::new();
            w.array(5).int(3).map(0).str(id).int(3);
            result(&mut w);
            self.send_frame(&w.buf);
        }
    }

    pub fn complete_error(&self, invocation_id: Option<&str>, error: &str) {
        if let Some(id) = invocation_id {
            let mut w = Writer::new();
            w.array(5).int(3).map(0).str(id).int(1).str(error);
            self.send_frame(&w.buf);
        }
    }

    fn ping(&self) {
        self.send_frame(&[0x91, 0x06]);
    }
}

/// A decoded client invocation; `args` is positioned inside the arguments array.
pub struct Invocation<'a> {
    pub id: Option<&'a str>,
    pub target: &'a str,
    pub args: Reader<'a>,
}

#[derive(Default)]
pub struct Hubs {
    /// Negotiated connection tokens awaiting their WebSocket: token -> (user, hub).
    pending: DashMap<String, (i32, Hub)>,
    pub conns: DashMap<String, Arc<Conn>>,
    pub spectator: spectator::SpectatorState,
    pub metadata: metadata::MetadataState,
}

impl Hubs {
    pub fn conns_of(&self, hub: Hub) -> Vec<Arc<Conn>> {
        self.conns.iter().filter(|c| c.hub == hub).map(|c| c.clone()).collect()
    }

    pub fn conns_for_user(&self, hub: Hub, user_id: i32) -> Vec<Arc<Conn>> {
        self.conns.iter().filter(|c| c.hub == hub && c.user_id == user_id).map(|c| c.clone()).collect()
    }
}

pub async fn negotiate(State(app): State<AppState>, user: BearerUser, Path(hub): Path<String>) -> Response {
    let Some(hub) = Hub::parse(&hub) else { return StatusCode::NOT_FOUND.into_response() };
    let token = uuid::Uuid::new_v4().to_string();
    app.lazer.hubs.pending.insert(token.clone(), (user.id, hub));
    Json(json!({
        "negotiateVersion": 1,
        "connectionId": uuid::Uuid::new_v4().to_string(),
        "connectionToken": token,
        "availableTransports": [{"transport": "WebSockets", "transferFormats": ["Binary"]}],
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct ConnectQuery {
    id: String,
}

pub async fn connect(
    State(app): State<AppState>,
    user: BearerUser,
    Path(hub): Path<String>,
    Query(q): Query<ConnectQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(hub) = Hub::parse(&hub) else { return StatusCode::NOT_FOUND.into_response() };
    match app.lazer.hubs.pending.remove(&q.id) {
        Some((_, (uid, h))) if uid == user.id && h == hub => {}
        _ => return StatusCode::NOT_FOUND.into_response(),
    }
    ws.on_upgrade(move |socket| async move {
        if let Err(e) = run(app, socket, q.id, hub, user).await {
            tracing::debug!("signalr connection ended: {e:#}");
        }
    })
}

async fn run(app: AppState, socket: WebSocket, id: String, hub: Hub, user: BearerUser) -> Result<()> {
    let (mut sink, mut stream) = socket.split();

    // Handshake: JSON terminated by 0x1e, even on the binary transport.
    let mut buf = Vec::new();
    while !buf.contains(&0x1e) {
        match stream.next().await {
            Some(Ok(WsMessage::Binary(b))) => buf.extend_from_slice(&b),
            Some(Ok(WsMessage::Text(t))) => buf.extend_from_slice(t.as_bytes()),
            Some(Ok(_)) => {}
            _ => bail!("closed before handshake"),
        }
    }
    let end = buf.iter().position(|b| *b == 0x1e).expect("checked above");
    let handshake: serde_json::Value = serde_json::from_slice(&buf[..end])?;
    if handshake["protocol"] != "messagepack" {
        sink.send(WsMessage::Binary(b"{\"error\":\"Only the messagepack protocol is supported.\"}\x1e".to_vec().into())).await?;
        bail!("unsupported protocol {}", handshake["protocol"]);
    }
    sink.send(WsMessage::Binary(b"{}\x1e".to_vec().into())).await?;
    let mut leftover = buf[end + 1..].to_vec();

    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let conn = Arc::new(Conn { id: id.clone(), hub, user_id: user.id, username: user.username.clone(), tx });
    app.lazer.hubs.conns.insert(id.clone(), conn.clone());
    tracing::debug!(user = %user.username, ?hub, "hub connected");
    on_connect(&app, &conn, &user).await;

    let writer = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            if sink.send(WsMessage::Binary(frame.into())).await.is_err() {
                break;
            }
        }
    });
    let pinger = {
        let conn = conn.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(15));
            loop {
                interval.tick().await;
                conn.ping();
            }
        })
    };

    let result = async {
        loop {
            process_buffer(&app, &conn, &mut leftover).await?;
            let msg = tokio::time::timeout(Duration::from_secs(60), stream.next()).await;
            match msg {
                Ok(Some(Ok(WsMessage::Binary(b)))) => leftover.extend_from_slice(&b),
                Ok(Some(Ok(WsMessage::Close(_)))) | Ok(None) => return Ok(()),
                Ok(Some(Ok(_))) => {}
                Ok(Some(Err(e))) => return Err(e.into()),
                Err(_) => bail!("client timed out"),
            }
        }
    }
    .await;

    pinger.abort();
    writer.abort();
    app.lazer.hubs.conns.remove(&id);
    on_disconnect(&app, &conn).await;
    tracing::debug!(user = %user.username, ?hub, "hub disconnected");
    result
}

/// Decodes all complete varint-prefixed messages in `buf`.
async fn process_buffer(app: &AppState, conn: &Arc<Conn>, buf: &mut Vec<u8>) -> Result<()> {
    loop {
        let mut len = 0usize;
        let mut shift = 0;
        let mut header = 0;
        let mut complete = false;
        for (i, b) in buf.iter().enumerate().take(5) {
            len |= ((b & 0x7f) as usize) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                header = i + 1;
                complete = true;
                break;
            }
        }
        if !complete || buf.len() < header + len {
            return Ok(());
        }
        let message: Vec<u8> = buf.drain(..header + len).skip(header).collect();
        if let Err(e) = handle_message(app, conn, &message).await {
            tracing::warn!(user = %conn.username, hub = ?conn.hub, "bad hub message: {e:#}");
        }
    }
}

async fn handle_message(app: &AppState, conn: &Arc<Conn>, message: &[u8]) -> Result<()> {
    let mut r = Reader::new(message);
    r.array_len()?;
    match r.int()? {
        1 => {
            r.skip()?; // headers
            let id = r.opt_str()?;
            let target = r.str()?;
            r.array_len()?; // argument count; each hub method reads its own arguments
            let inv = Invocation { id, target, args: r };
            let result = match conn.hub {
                Hub::Spectator => spectator::handle(app, conn, inv).await,
                Hub::Metadata => metadata::handle(app, conn, inv).await,
                Hub::Multiplayer => multiplayer::handle(app, conn, inv).await,
            };
            if let Err(e) = result {
                tracing::warn!(user = %conn.username, hub = ?conn.hub, "hub method {target} failed: {e:#}");
                conn.complete_error(id, "Internal server error.");
            }
        }
        // Ping, completions of our (fire-and-forget) invocations, close.
        3 | 6 | 7 => {}
        other => tracing::debug!("ignoring hub message type {other}"),
    }
    Ok(())
}

async fn on_connect(app: &AppState, conn: &Arc<Conn>, user: &BearerUser) {
    match conn.hub {
        Hub::Metadata => crate::lazer::session::connect(app, user).await,
        Hub::Spectator => spectator::connected(app, conn),
        Hub::Multiplayer => {}
    }
}

async fn on_disconnect(app: &AppState, conn: &Arc<Conn>) {
    match conn.hub {
        Hub::Spectator => spectator::disconnected(app, conn).await,
        Hub::Metadata => {
            metadata::disconnected(app, conn);
            crate::lazer::session::disconnect(app, conn.user_id).await;
        }
        Hub::Multiplayer => multiplayer::disconnected(app, conn).await,
    }
}
