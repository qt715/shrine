//! HTTP front door: dispatches by subdomain the way stable expects
//! (`c*.` bancho, `a.` avatars, `b.` beatmap assets, everything else web/API).

pub mod form;
mod register;
pub mod site;
mod stable;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use tower::ServiceExt;

use crate::config::Config;
use crate::state::AppState;

tokio::task_local! {
    /// `scheme://host[:port]` the current web/API request was addressed to.
    static REQUEST_BASE: String;
    /// The current request's client address (see [`crate::config::client_ip`]).
    static CLIENT_IP: Option<std::net::IpAddr>;
}

/// Public base URL for links in API responses: the host the client used
/// (lazer may be pointed at a plain-HTTP port), else the configured one.
pub fn base_url(config: &Config) -> String {
    REQUEST_BASE.try_with(Clone::clone).unwrap_or_else(|_| config.web_base())
}

/// The client address of the request being handled; `None` outside requests (CLI, tests).
pub fn client_ip() -> Option<std::net::IpAddr> {
    CLIENT_IP.try_with(|ip| *ip).ok().flatten()
}

/// `tls` tells handlers which scheme this listener serves.
pub fn router(app: AppState, tls: bool) -> Router {
    let bancho = Router::new().route("/", post(crate::bancho::handle).get(site::home::index)).with_state(app.clone());
    let avatars = Router::new().route("/{id}", get(avatar)).route("/", get(|| async { StatusCode::NOT_FOUND })).with_state(app.clone());
    let assets = Router::new().fallback(beatmap_asset).with_state(app.clone());
    let web = Router::new()
        .route("/", get(site::home::index).post(stable_bancho_fallback))
        .route("/users", post(register::register))
        .route("/a/{id}", get(avatar))
        .route("/banners/{id}", get(banner))
        .merge(site::router())
        .merge(stable::router())
        .merge(crate::lazer::router())
        .fallback(|| async { site::SiteError::NotFound })
        .with_state(app.clone());

    let domain = app.config.domain.clone();
    let config = app.config.clone();
    Router::new().fallback(move |mut req: Request| {
        // lazer requests some routes with a trailing slash (`me/`, `users/1/`).
        let path = req.uri().path();
        if path.len() > 1 && path.ends_with('/') {
            let trimmed = path.trim_end_matches('/').to_owned();
            let pq = match req.uri().query() {
                Some(q) => format!("{trimmed}?{q}"),
                None => trimmed,
            };
            if let Ok(uri) = pq.parse() {
                *req.uri_mut() = uri;
            }
        }
        let raw_host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or_default().to_owned();
        let host = raw_host.split(':').next().unwrap_or_default().to_ascii_lowercase();
        let sub = host.strip_suffix(&domain).and_then(|s| s.strip_suffix('.')).unwrap_or("").to_owned();
        let is_bancho =
            sub == "c" || sub == "ce" || (sub.len() > 1 && sub.starts_with('c') && sub[1..].chars().all(|c| c.is_ascii_digit()));
        let target = match sub.as_str() {
            _ if is_bancho => bancho.clone(),
            "a" => avatars.clone(),
            "b" => assets.clone(),
            _ => web.clone(),
        };
        let forwarded_tls = req.headers().get("x-forwarded-proto").is_some_and(|p| p == "https");
        let scheme = if tls || forwarded_tls { "https" } else { "http" };
        let is_web = !is_bancho && sub != "a" && sub != "b" && !raw_host.is_empty();
        let base = format!("{scheme}://{raw_host}");
        let peer = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
        let ip = crate::config::client_ip(&config, req.headers(), peer);
        async move {
            let fut = target.oneshot(req);
            let fut = async move { if is_web { REQUEST_BASE.scope(base, fut).await.into_response() } else { fut.await.into_response() } };
            CLIENT_IP.scope(ip, fut).await
        }
    })
}

/// stable posts bancho traffic to `c.<domain>`; this lets setups that cannot
/// route subdomains (tests, single-host proxies) use the web host as well.
async fn stable_bancho_fallback(state: State<AppState>, headers: axum::http::HeaderMap, body: axum::body::Bytes) -> Response {
    if headers.get(header::USER_AGENT).is_some_and(|ua| ua == "osu!") {
        return crate::bancho::handle(state, headers, body).await;
    }
    StatusCode::METHOD_NOT_ALLOWED.into_response()
}

async fn avatar(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    let id: String = id.chars().take_while(char::is_ascii_digit).collect();
    for name in [format!("{id}.png"), format!("{id}.jpg"), "default.png".into(), "default.jpg".into()] {
        if name.starts_with('.') {
            continue;
        }
        let path = app.config.data_path("avatars").join(&name);
        if let Ok(data) = tokio::fs::read(&path).await {
            let ct = if name.ends_with(".png") { "image/png" } else { "image/jpeg" };
            return ([(header::CONTENT_TYPE, ct), (header::CACHE_CONTROL, "max-age=60")], data).into_response();
        }
    }
    (
        [(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "max-age=60")],
        Body::from(include_bytes!("site/default-avatar.png").as_slice()),
    )
        .into_response()
}

async fn banner(State(app): State<AppState>, Path(id): Path<i64>) -> Response {
    match tokio::fs::read(app.config.data_path(format!("banners/{id}.jpg"))).await {
        Ok(data) => ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "max-age=60")], data).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `b.<domain>`: thumbnails and previews are public osu! assets, redirect there.
async fn beatmap_asset(req: Request) -> Redirect {
    Redirect::to(&format!("https://b.ppy.sh{}", req.uri().path()))
}
