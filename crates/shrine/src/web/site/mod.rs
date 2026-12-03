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
    layout_with_meta(app, viewer, title, None, body)
}

struct PageMeta<'a> {
    title: &'a str,
    description: String,
    url: String,
    image: String,
    image_size: Option<(u32, u32)>,
    kind: &'static str,
    card: &'static str,
    theme_color: Option<String>,
}

fn layout_with_meta(app: &AppState, viewer: &Viewer, title: &str, meta: Option<PageMeta<'_>>, body: Markup) -> Page {
    let server = &app.config.server.name;
    let description = meta.as_ref().map_or("Play osu! with stable and lazer on the same server.", |m| m.description.as_str());
    let shortened = (description.len() > 200)
        .then(|| description.char_indices().nth(199).map(|(end, _)| format!("{}…", description[..end].trim_end())))
        .flatten();
    let description = shortened.as_deref().unwrap_or(description);
    let online = app.online.users().len();
    Page(html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { @if !title.is_empty() { (title) " · " } (server) }
                meta name="description" content=(description);
                meta property="og:site_name" content=(server);
                meta property="og:type" content=(meta.as_ref().map_or("website", |m| m.kind));
                meta property="og:title" content=(meta.as_ref().map_or(server.as_str(), |m| m.title));
                meta property="og:description" content=(description);
                @if let Some(m) = &meta {
                    meta property="og:url" content=(m.url);
                    meta property="og:image" content=(m.image);
                    @if let Some((width, height)) = m.image_size {
                        meta property="og:image:width" content=(width);
                        meta property="og:image:height" content=(height);
                    }
                }
                meta name="twitter:card" content=(meta.as_ref().map_or("summary", |m| m.card));
                meta name="theme-color" content=(meta.as_ref().and_then(|m| m.theme_color.as_deref()).unwrap_or("#7c9cff"));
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

#[cfg(test)]
mod tests {
    use axum::{
        Json, Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
        routing::get,
    };
    use serde_json::json;
    use tower::ServiceExt;

    use crate::{config::Config, state::App};

    async fn page(web: &Router, path: &str, status: StatusCode) -> String {
        let request = Request::get(path)
            .header(header::HOST, "osu.embed.example:8443")
            .header("x-forwarded-proto", "https")
            .body(Body::empty())
            .unwrap();
        let response = web.clone().oneshot(request).await.unwrap();
        let actual = response.status();
        let body = String::from_utf8(to_bytes(response.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
        assert_eq!(actual, status, "{path}: {body}");
        body
    }

    fn head(body: &str) -> &str {
        body.split_once("<head>").unwrap().1.split_once("</head>").unwrap().0
    }

    fn assert_meta(head: &str, attr: &str, key: &str, content: &str) {
        assert!(head.contains(&format!(r#"<meta {attr}="{key}" content="{content}">"#)), "{key}: {head}");
    }

    fn assert_preview(head: &str, title: &str, description: &str, url: &str, image: &str) {
        for (key, value) in [("og:title", title), ("og:description", description), ("og:url", url), ("og:image", image)] {
            assert_meta(head, "property", key, value);
        }
        assert_meta(head, "name", "description", description);
    }

    #[tokio::test]
    async fn public_link_previews() {
        const MAP_MD5: &str = "0123456789abcdef0123456789abcdef";
        let mirror = Router::new().route(
            "/api/v2/s/25",
            get(|| async {
                Json(json!({
                    "id": 25, "artist": "Artist & Co.", "title": "Song", "creator": "A \"Mapper\"", "ranked": 1,
                    "beatmaps": [
                        {"id": 26, "checksum": MAP_MD5, "version": "Expert", "ranked": 1, "mode_int": 0,
                         "difficulty_rating": 5.8, "total_length": 125, "bpm": 180, "max_combo": 520},
                        {"id": 27, "checksum": "abcdef0123456789abcdef0123456789", "version": "Normal", "ranked": 1, "mode_int": 0,
                         "difficulty_rating": 2.0, "total_length": 125, "bpm": 180, "max_combo": 300}
                    ]
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mirror_task = tokio::spawn(async move { axum::serve(listener, mirror).await });
        let mut config = Config::example();
        config.domain = "embed.example".into();
        config.server.name = "Embed Shrine".into();
        config.data_dir = std::env::temp_dir().join(format!("shrine-preview-test-{}", uuid::Uuid::new_v4()));
        config.beatmaps.mirror = format!("http://{addr}");
        config.beatmaps.metadata_mirrors.clear();
        let app = App::new(config).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO users (id, username, username_safe, email, password_hash, country, created_at, last_seen)
                 VALUES (2, 'Singer', 'singer', 'singer@example.test', '*', 'DE', 1, 1),
                        (3, 'Other', 'other', 'other@example.test', '*', 'DE', 1, 1);
             INSERT INTO user_stats (user_id, mode, pp, accuracy, playcount, playtime)
                 VALUES (2, 0, 500, 0.9925, 15, 3600), (2, 3, 685, 0.987, 42, 3600), (3, 0, 600, 1, 10, 3600);",
        )
        .execute(&app.db)
        .await
        .unwrap();
        app.avatar_versions.insert(2, 649);
        app.banner_versions.insert(2, 650);
        sqlx::query(
            "INSERT INTO scores (id, user_id, beatmap_id, beatmap_md5, mode, client, score, max_combo, n300, n100, n50, ngeki, nkatu,
                 nmiss, mods, mods_json, accuracy, grade, perfect, passed, pp, created_at)
             VALUES (42, 2, 26, ?, 0, 'lazer', 987654, 412, 200, 0, 0, 0, 0, 0, 64, ?, 0.9875, 'SH', 0, 1, 234, 1)",
        )
        .bind(MAP_MD5)
        .bind(r#"[{"acronym":"DT","settings":{"speed_change":1.2}},{"acronym":"DA"}]"#)
        .execute(&app.db)
        .await
        .unwrap();

        let web = crate::web::router(app.clone(), false);
        let base = "https://osu.embed.example:8443";
        let avatar = format!("{base}/a/2?v=649");
        let cover = "https://assets.ppy.sh/beatmaps/25/covers/cover.jpg";
        let profile = page(&web, "/users/2", StatusCode::OK).await;
        assert_preview(
            head(&profile),
            "Singer",
            "Germany · 57 plays · 2h 0m played · Best: osu!mania · #1 global · 685pp · 98.70%",
            &format!("{base}/users/2"),
            &avatar,
        );
        assert_meta(head(&profile), "property", "og:site_name", "Embed Shrine");
        assert_meta(head(&profile), "property", "og:type", "profile");
        assert_meta(head(&profile), "property", "og:image:width", "256");
        assert_meta(head(&profile), "property", "og:image:height", "256");
        assert_meta(head(&profile), "name", "twitter:card", "summary");
        let mode = page(&web, "/users/2/osu", StatusCode::OK).await;
        assert_preview(
            head(&mode),
            "Singer",
            "Germany · osu! · #2 global · 500pp · 99.25% · 15 plays",
            &format!("{base}/users/2/osu"),
            &avatar,
        );

        let beatmap = page(&web, "/beatmapsets/25", StatusCode::OK).await;
        assert_preview(
            head(&beatmap),
            "Artist &amp; Co. – Song [Expert]",
            "ranked · 5.80★ · 2:05 · 180.0 BPM · Mapped by A &quot;Mapper&quot;",
            &format!("{base}/beatmapsets/25"),
            cover,
        );
        assert_meta(head(&beatmap), "name", "twitter:card", "summary_large_image");
        assert_meta(head(&beatmap), "name", "theme-color", "#c645b8");
        let difficulty = page(&web, "/beatmapsets/25?b=27", StatusCode::OK).await;
        assert_preview(
            head(&difficulty),
            "Artist &amp; Co. – Song [Normal]",
            "ranked · 2.00★ · 2:05 · 180.0 BPM · Mapped by A &quot;Mapper&quot;",
            &format!("{base}/beatmapsets/25?b=27&amp;mode=osu&amp;client=lazer"),
            cover,
        );
        assert_meta(head(&difficulty), "name", "theme-color", "#4fffd5");

        let score = page(&web, "/scores/42", StatusCode::OK).await;
        assert_preview(
            head(&score),
            "Singer on Artist &amp; Co. – Song [Expert]",
            "S · 234pp · 987,654 score · 98.75% · 412× combo · +DTDA",
            &format!("{base}/scores/42"),
            cover,
        );
        assert_meta(head(&score), "name", "twitter:card", "summary_large_image");

        for (kind, body) in [("profile", &profile), ("beatmap", &beatmap), ("score", &score)] {
            eprintln!("{kind}: <head>{}</head>", head(body));
        }

        let login = page(&web, "/login", StatusCode::OK).await;
        assert_meta(head(&login), "property", "og:title", "Embed Shrine");
        assert_meta(head(&login), "name", "description", "Play osu! with stable and lazer on the same server.");
        sqlx::query("UPDATE users SET privileges=0 WHERE id=2").execute(&app.db).await.unwrap();
        for path in ["/users/2", "/users/2/osu", "/users/999", "/scores/42", "/beatmapsets/25?b=999"] {
            let body = page(&web, path, StatusCode::NOT_FOUND).await;
            assert!(!head(&body).contains("og:") && !body.contains("Singer"), "{path}: {body}");
        }

        mirror_task.abort();
        app.db.close().await;
        std::fs::remove_dir_all(&app.config.data_dir).unwrap();
    }
}
