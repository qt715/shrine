//! The website on `osu.<domain>`: server-rendered HTML at the URLs stable and
//! lazer already open (`/users/{id}`, `/beatmapsets/{id}`, `/scores/{id}`…).
//!
//! Each page module owns its routes (`router()`) and its page-specific `CSS`/`JS`,
//! which are served as one stylesheet and one script. No inline scripts or
//! styles: the CSP below forbids them.

pub mod fmt;
pub mod session;

pub mod account;
pub mod admin;
pub mod beatmaps;
pub mod home;
pub mod rankings;
pub mod rooms;
pub mod scores;
pub mod users;

use std::sync::LazyLock;

use axum::Router;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use maud::{DOCTYPE, Markup, html};

pub use session::{Admin, Auth, SessionUser, Viewer};

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/static/site.css", get(|| async { asset(&STYLESHEET, "text/css; charset=utf-8") }))
        .route("/static/site.js", get(|| async { asset(&SCRIPT, "text/javascript; charset=utf-8") }))
        .merge(home::router())
        .merge(users::router())
        .merge(rankings::router())
        .merge(beatmaps::router())
        .merge(scores::router())
        .merge(account::router())
        .merge(admin::router())
        .merge(rooms::router())
}

static STYLESHEET: LazyLock<String> = LazyLock::new(|| {
    let stars = fmt::star_css();
    [
        include_str!("site.css"),
        home::CSS,
        users::CSS,
        rankings::CSS,
        beatmaps::CSS,
        scores::CSS,
        account::CSS,
        admin::CSS,
        rooms::CSS,
        &stars,
    ]
    .concat()
});

static SCRIPT: LazyLock<String> =
    LazyLock::new(|| [home::JS, users::JS, rankings::JS, beatmaps::JS, scores::JS, account::JS, admin::JS, rooms::JS].concat());

fn asset(body: &'static str, content_type: &'static str) -> Response {
    ([(header::CONTENT_TYPE, content_type), (header::CACHE_CONTROL, "public, max-age=300")], body).into_response()
}

/// A rendered HTML page with the site's security headers.
pub struct Page(pub Markup);

impl IntoResponse for Page {
    fn into_response(self) -> Response {
        let mut response = self.0.into_response();
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                "default-src 'self'; img-src 'self' https: data: blob:; style-src 'self'; script-src 'self'; frame-ancestors 'none'; form-action 'self'; base-uri 'none'",
            ),
        );
        headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
        response
    }
}

/// Wraps `body` in the site layout (header, navigation, footer).
pub fn layout(app: &AppState, viewer: &Viewer, title: &str, body: Markup) -> Page {
    let server = &app.config.server.name;
    let online = app.online.users().len();
    Page(html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { @if !title.is_empty() { (title) " · " } (server) }
                link rel="stylesheet" href="/static/site.css";
                script src="/static/site.js" defer {}
            }
            body {
                header.site-header {
                    div.wrap {
                        a.brand href="/" { (server) }
                        nav.site-nav {
                            a href="/rankings/osu/performance" { "Rankings" }
                            a href="/beatmapsets" { "Beatmaps" }
                            a href="/multiplayer/rooms" { "Multiplayer" }
                            @if viewer.0.as_ref().is_some_and(SessionUser::is_admin) { a href="/admin" { "Admin" } }
                        }
                        form.search action="/users" method="get" role="search" {
                            input type="search" name="q" placeholder="Find a player" aria-label="Find a player";
                        }
                        div.account-nav {
                            @if let Some(session) = &viewer.0 {
                                a.me href={ "/users/" (session.user.id) } { (fmt::avatar(session.user.id, 28)) span { (session.user.username) } }
                                a href="/account" { "Settings" }
                                form.inline action="/logout" method="post" {
                                    (fmt::csrf_field(session))
                                    button.link type="submit" { "Log out" }
                                }
                            } @else {
                                a href="/login" { "Log in" }
                                @if app.config.server.allow_registration { a.button href="/register" { "Register" } }
                            }
                        }
                    }
                }
                main.wrap { (body) }
                footer.site-footer {
                    div.wrap { (server) " · " (online) " online · powered by Shrine" }
                }
            }
        }
    })
}

/// Error pages. Handlers return `Result<Page, SiteError>`.
#[derive(Debug)]
pub enum SiteError {
    NotFound,
    Forbidden,
    BadRequest(String),
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for SiteError {
    fn from(error: anyhow::Error) -> Self {
        Self::Internal(error)
    }
}

impl From<sqlx::Error> for SiteError {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl IntoResponse for SiteError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            Self::NotFound => (StatusCode::NOT_FOUND, "That page doesn't exist.".to_owned()),
            Self::Forbidden => (StatusCode::FORBIDDEN, "You don't have access to this page.".to_owned()),
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, message),
            Self::Internal(error) => {
                tracing::error!("website error: {error:#}");
                (StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong on our side.".to_owned())
            }
        };
        let body = html! {
            (DOCTYPE)
            html lang="en" {
                head { meta charset="utf-8"; title { (status.as_u16()) } link rel="stylesheet" href="/static/site.css"; }
                body { main.wrap.error-page { h1 { (status.as_u16()) } p { (message) } p { a href="/" { "Back to the front page" } } } }
            }
        };
        (status, Page(body)).into_response()
    }
}

pub type PageResult = Result<Page, SiteError>;
