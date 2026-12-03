//! HTTP front door: dispatches by subdomain the way stable expects
//! (`c*.` bancho, `a.` avatars, `b.` beatmap assets, everything else web/API).

pub mod form;
mod register;
pub mod site;
mod stable;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, RawQuery, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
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

/// `/a/{id}` (stable, via `a.<domain>`) serves the JPEG or PNG copy; `/a/{id}.webp` (lazer and
/// the website) the WebP one, falling back to the stable copy until a picture stored before WebP
/// existed has been converted.
async fn avatar(State(app): State<AppState>, Path(id): Path<String>, RawQuery(query): RawQuery, headers: HeaderMap) -> Response {
    let webp = id.ends_with(".webp");
    let id: String = id.chars().take_while(char::is_ascii_digit).collect();
    let dir = app.config.data_path("avatars");
    let mut names = Vec::with_capacity(5);
    if !id.is_empty() {
        if webp {
            names.push(format!("{id}.webp"));
        }
        names.extend([format!("{id}.png"), format!("{id}.jpg")]);
    }
    names.extend(["default.png".to_owned(), "default.jpg".to_owned()]);
    // Only Shrine's own `.webp` links carry the avatar version, so only they can be cached for
    // good; stable may add a query of its own to `a.<domain>/{id}`.
    let immutable = webp && query.is_some();
    for name in names {
        if let Some(response) = serve_image(&dir.join(&name), immutable, &headers).await {
            return response;
        }
    }
    let cache = if immutable { IMMUTABLE } else { REVALIDATE };
    (
        [(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, cache)],
        Body::from(include_bytes!("site/default-avatar.png").as_slice()),
    )
        .into_response()
}

async fn banner(State(app): State<AppState>, Path(id): Path<String>, RawQuery(query): RawQuery, headers: HeaderMap) -> Response {
    let Some(id) = id.strip_suffix(".webp").and_then(|id| id.parse::<i64>().ok()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    serve_image(&app.config.data_path(format!("banners/{id}.webp")), query.is_some(), &headers)
        .await
        .unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
}

/// Versioned URLs: the version changes whenever the picture does.
const IMMUTABLE: &str = "public, max-age=31536000, immutable";
/// Unversioned URLs: reuse for a minute, then a cheap conditional request.
const REVALIDATE: &str = "public, max-age=60";

/// The file at `path` with caching headers, answering a matching `If-None-Match` with an
/// empty 304; `None` when there is no such file.
async fn serve_image(path: &std::path::Path, immutable: bool, headers: &HeaderMap) -> Option<Response> {
    let metadata = tokio::fs::metadata(path).await.ok()?;
    let modified = metadata.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis();
    let etag = format!("\"{modified:x}-{:x}\"", metadata.len());
    let content_type = match path.extension().and_then(|e| e.to_str()) {
        Some("webp") => "image/webp",
        Some("png") => "image/png",
        _ => "image/jpeg",
    };
    let cache = if immutable { IMMUTABLE } else { REVALIDATE };
    if headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(',').any(|t| t.trim() == etag)) {
        return Some((StatusCode::NOT_MODIFIED, [(header::ETAG, etag), (header::CACHE_CONTROL, cache.to_owned())]).into_response());
    }
    let data = tokio::fs::read(path).await.ok()?;
    Some(
        ([(header::CONTENT_TYPE, content_type.to_owned()), (header::ETAG, etag), (header::CACHE_CONTROL, cache.to_owned())], data)
            .into_response(),
    )
}

/// `b.<domain>`: thumbnails and previews are public osu! assets, redirect there.
async fn beatmap_asset(req: Request) -> Redirect {
    Redirect::to(&format!("https://b.ppy.sh{}", req.uri().path()))
}
