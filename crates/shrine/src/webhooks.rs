use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::{Client, Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{sync::mpsc, time::Instant};

use crate::config::Config;

const CAPACITY: usize = 128;
const ATTEMPTS: usize = 3;
const BACKOFF: Duration = Duration::from_millis(100);
const MAX_RATE_LIMIT_WAIT: Duration = Duration::from_secs(30);

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    #[serde(serialize_with = "serialize_url", deserialize_with = "deserialize_url")]
    url: Url,
    events: Vec<Kind>,
    #[serde(default)]
    format: Format,
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Endpoint").field("url", &"[redacted]").field("events", &self.events).field("format", &self.format).finish()
    }
}

fn serialize_url<S: serde::Serializer>(url: &Url, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(url.as_str())
}

fn deserialize_url<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Url, D::Error> {
    let raw = String::deserialize(deserializer)?;
    Url::parse(&raw)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|host| !crate::state::avoided_host(host)))
        .ok_or_else(|| serde::de::Error::custom("invalid webhook URL"))
}

pub fn deserialize_endpoints<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<Endpoint>, D::Error> {
    // Deserialization errors can quote the invalid value, which may be a credential.
    Vec::<Endpoint>::deserialize(deserializer).map_err(|_| {
        serde::de::Error::custom(
            "invalid webhooks entry: expected an HTTP(S) URL on an allowed host, known events, and format discord or json",
        )
    })
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Format {
    #[default]
    Discord,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Registration,
    FirstPlace,
    TopPlay,
    RankedStatus,
    AdminAction,
    ServerStart,
}

impl Kind {
    fn bit(self) -> u8 {
        1 << self as u8
    }
}

#[derive(Clone, Serialize)]
pub struct Score {
    pub score_id: i64,
    pub user_id: i64,
    pub username: String,
    pub beatmap_id: i64,
    pub beatmap_name: String,
    pub mode: u8,
    pub client: &'static str,
    pub score: i64,
    pub pp: f64,
}

#[derive(Serialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum Event {
    Registration {
        user_id: i64,
        username: String,
    },
    FirstPlace(Score),
    TopPlay {
        #[serde(flatten)]
        score: Score,
        position: i64,
    },
    RankedStatus {
        beatmap_id: i64,
        beatmapset_id: i64,
        old_status: i64,
        new_status: i64,
    },
    AdminAction {
        actor_id: i64,
        user_id: i64,
        action: String,
        detail: String,
    },
    ServerStart {
        name: String,
        domain: String,
    },
}

impl Event {
    fn kind(&self) -> Kind {
        match self {
            Self::Registration { .. } => Kind::Registration,
            Self::FirstPlace(_) => Kind::FirstPlace,
            Self::TopPlay { .. } => Kind::TopPlay,
            Self::RankedStatus { .. } => Kind::RankedStatus,
            Self::AdminAction { .. } => Kind::AdminAction,
            Self::ServerStart { .. } => Kind::ServerStart,
        }
    }
}

#[derive(Serialize)]
struct Message {
    #[serde(flatten)]
    event: Event,
    timestamp: DateTime<Utc>,
}

impl Message {
    fn discord(&self, base: &str) -> Value {
        let avatar = |id| format!("{base}/a/{id}");
        let (title, description, color, path, thumbnail) = match &self.event {
            Event::Registration { user_id, username } => (
                "New player",
                format!("{} joined the server.", discord_text(username)),
                0x57f287,
                format!("/users/{user_id}"),
                Some(avatar(*user_id)),
            ),
            Event::FirstPlace(score) => {
                ("New first place", score_description(score), 0xfee75c, format!("/scores/{}", score.score_id), Some(avatar(score.user_id)))
            }
            Event::TopPlay { score, position } => (
                "New top play",
                format!("**#{position}** · {}", score_description(score)),
                0x5865f2,
                format!("/scores/{}", score.score_id),
                Some(avatar(score.user_id)),
            ),
            Event::RankedStatus { beatmap_id, beatmapset_id, old_status, new_status } => (
                "Beatmap status changed",
                format!("Beatmap #{beatmap_id}: {} → {}", status_name(*old_status), status_name(*new_status)),
                0xeb459e,
                format!("/b/{beatmap_id}"),
                Some(format!("https://assets.ppy.sh/beatmaps/{beatmapset_id}/covers/card.jpg")),
            ),
            Event::AdminAction { actor_id, user_id, action, detail } => (
                "Admin action",
                format!("**{}** on user #{user_id} by staff #{actor_id}: {}", discord_text(action), discord_text(detail)),
                0xed4245,
                format!("/admin/users/{user_id}"),
                None,
            ),
            Event::ServerStart { name, domain } => {
                ("Server started", format!("{} is up for {}.", discord_text(name), discord_text(domain)), 0x57f287, "/".into(), None)
            }
        };
        let mut embed = json!({
            "title": title,
            "description": description,
            "color": color,
            "url": format!("{base}{path}"),
            "timestamp": self.timestamp,
        });
        if let Some(url) = thumbnail {
            embed["thumbnail"] = json!({"url": url});
        }
        json!({"embeds": [embed], "allowed_mentions": {"parse": []}})
    }
}

fn discord_text(text: &str) -> String {
    let mut escaped = String::new();
    for c in text.chars().take(512) {
        match c {
            '\r' | '\n' => escaped.push(' '),
            '@' => escaped.push_str("@\u{200b}"),
            '\\' | '*' | '_' | '`' | '~' | '[' | ']' | '<' | '>' | '|' => {
                escaped.push('\\');
                escaped.push(c);
            }
            _ => escaped.push(c),
        }
    }
    escaped
}

fn score_description(score: &Score) -> String {
    format!("{} on {} · **{:.2}pp** ({})", discord_text(&score.username), discord_text(&score.beatmap_name), score.pp, score.client,)
}

fn status_name(status: i64) -> &'static str {
    match status {
        -2 => "Graveyard",
        -1 => "WIP",
        0 => "Pending",
        1 => "Ranked",
        2 => "Approved",
        3 => "Qualified",
        4 => "Loved",
        _ => "Unknown",
    }
}

#[derive(Clone, Default)]
pub struct Webhooks(Option<Arc<Queue>>);

struct Queue {
    kinds: u8,
    tx: mpsc::Sender<Message>,
    rx: Mutex<Option<mpsc::Receiver<Message>>>,
}

impl Webhooks {
    pub fn new(config: &Config) -> Self {
        let kinds = config.webhooks.iter().flat_map(|endpoint| &endpoint.events).fold(0, |mask, kind| mask | kind.bit());
        if kinds == 0 {
            return Self::default();
        }
        let (tx, rx) = mpsc::channel(CAPACITY);
        Self(Some(Arc::new(Queue { kinds, tx, rx: Mutex::new(Some(rx)) })))
    }

    pub fn start(&self, config: &Config) -> anyhow::Result<()> {
        let Some(queue) = &self.0 else { return Ok(()) };
        let client = Client::builder()
            .user_agent(concat!("shrine/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(5))
            .build()?;
        let rx = queue.rx.lock().unwrap().take().expect("start webhook worker once");
        tokio::spawn(run(rx, client, config.webhooks.clone(), config.web_base()));
        Ok(())
    }

    pub fn enabled(&self, kind: Kind) -> bool {
        self.0.as_ref().is_some_and(|queue| queue.kinds & kind.bit() != 0)
    }

    pub fn emit(&self, event: Event) {
        let Some(queue) = &self.0 else { return };
        let kind = event.kind();
        if queue.kinds & kind.bit() == 0 {
            return;
        }
        match queue.tx.try_reserve() {
            Ok(permit) => permit.send(Message { event, timestamp: Utc::now() }),
            Err(mpsc::error::TrySendError::Full(())) => tracing::warn!(?kind, "webhook queue full; dropping event"),
            Err(mpsc::error::TrySendError::Closed(())) => tracing::warn!(?kind, "webhook worker stopped; dropping event"),
        }
    }
}

async fn run(mut rx: mpsc::Receiver<Message>, client: Client, endpoints: Vec<Endpoint>, base: String) {
    let mut rate_limits = vec![None; endpoints.len()];
    while let Some(message) = rx.recv().await {
        let kind = message.event.kind();
        let mut discord = None;
        let mut json = None;
        for (index, endpoint) in endpoints.iter().enumerate() {
            if !endpoint.events.contains(&kind) {
                continue;
            }
            if rate_limits[index].is_some_and(|until| until > Instant::now()) {
                tracing::warn!(index, "webhook still rate limited; dropping delivery");
                continue;
            }
            let body = match endpoint.format {
                Format::Discord => discord
                    .get_or_insert_with(|| bytes::Bytes::from(serde_json::to_vec(&message.discord(&base)).expect("serializable embed"))),
                Format::Json => json.get_or_insert_with(|| bytes::Bytes::from(serde_json::to_vec(&message).expect("serializable event"))),
            };
            deliver(&client, endpoint, body, index, &mut rate_limits[index]).await;
        }
    }
}

async fn deliver(client: &Client, endpoint: &Endpoint, body: &bytes::Bytes, index: usize, rate_limit: &mut Option<Instant>) {
    for attempt in 0..ATTEMPTS {
        let result =
            client.post(endpoint.url.clone()).header(reqwest::header::CONTENT_TYPE, "application/json").body(body.clone()).send().await;
        let backoff = BACKOFF * (1 << attempt);
        let delay = match result {
            Ok(response) => {
                let status = response.status();
                if status.is_success() {
                    return;
                }
                if status == StatusCode::TOO_MANY_REQUESTS {
                    let delay = retry_after(response, endpoint.format).await.unwrap_or(backoff);
                    *rate_limit = Instant::now().checked_add(delay);
                    if delay > MAX_RATE_LIMIT_WAIT || attempt + 1 == ATTEMPTS {
                        tracing::warn!(index, %status, "webhook delivery failed: rate limited");
                        return;
                    }
                    delay
                } else if status.is_server_error() && attempt + 1 < ATTEMPTS {
                    backoff
                } else {
                    tracing::warn!(index, %status, "webhook delivery failed");
                    return;
                }
            }
            Err(error) if (error.is_timeout() || error.is_connect()) && attempt + 1 < ATTEMPTS => backoff,
            Err(error) => {
                tracing::warn!(index, timeout = error.is_timeout(), connect = error.is_connect(), "webhook request failed");
                return;
            }
        };
        tokio::time::sleep(delay).await;
    }
}

async fn retry_after(mut response: Response, format: Format) -> Option<Duration> {
    let header = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok());
    if !matches!(format, Format::Discord) {
        return header;
    }
    #[derive(Deserialize)]
    struct RateLimit {
        retry_after: f64,
    }
    let mut body = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        if body.len() + chunk.len() > 4096 {
            return header;
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice::<RateLimit>(&body)
        .ok()
        .and_then(|rate_limit| Duration::try_from_secs_f64(rate_limit.retry_after).ok())
        .or(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum::{Json, Router, body::Body, http::Request, response::IntoResponse, routing::post};
    use tower::ServiceExt;

    fn config(webhooks: &str) -> Config {
        toml::from_str(&format!(
            "domain = \"example.com\"\ndata_dir = \"data\"\n[http]\nlisten = \"127.0.0.1:8080\"\nbehind_proxy = true\n{webhooks}"
        ))
        .unwrap()
    }

    async fn listen(router: Router) -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        addr
    }

    async fn received<T>(rx: &mut mpsc::UnboundedReceiver<T>) -> T {
        tokio::time::timeout(Duration::from_secs(3), rx.recv()).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn webhook_registration_reaches_subscribers_in_both_formats() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let addr = listen(
            Router::new().route("/redirect", post(|| async { (StatusCode::TEMPORARY_REDIRECT, [("location", "/unexpected")]) })).route(
                "/{format}",
                post(move |axum::extract::Path(format): axum::extract::Path<String>, Json(body): Json<Value>| {
                    tx.send((format, body)).unwrap();
                    async { StatusCode::NO_CONTENT }
                }),
            ),
        )
        .await;
        let mut config = config(&format!(
            r#"
[[webhooks]]
url = "http://{addr}/ignored"
events = ["server_start"]

[[webhooks]]
url = "http://{addr}/redirect"
events = ["registration"]

[[webhooks]]
url = "http://{addr}/json"
events = ["registration"]
format = "json"

[[webhooks]]
url = "http://{addr}/discord"
events = ["registration"]
"#
        ));
        config.data_dir = std::env::temp_dir().join(format!("shrine-webhook-registration-{}", uuid::Uuid::new_v4()));
        let dir = config.data_dir.clone();
        let app = crate::state::App::new(config).await.unwrap();
        app.webhooks.start(&app.config).unwrap();
        let router = crate::web::router(app.clone(), false);
        for (username, check) in [("Validation Only", 1), ("New Player", 0)] {
            let response = router
                .clone()
                .oneshot(
                    Request::post("/users")
                        .header("host", "osu.example.com")
                        .header("content-type", "application/x-www-form-urlencoded")
                        .body(Body::from(format!(
                            "check={check}&user%5Busername%5D={username}&user%5Buser_email%5D=private%40example.com&user%5Bpassword%5D=PrivatePass1"
                        )))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
        let id = crate::users::by_name(&app.db, "New Player").await.unwrap().unwrap().id;
        drop(router);
        drop(app);
        let (kind, body) = received(&mut rx).await;
        assert_eq!(kind, "json");
        assert_eq!(body["event"], "registration");
        assert_eq!(body["data"], json!({"user_id": id, "username": "New Player"}));
        assert!(DateTime::parse_from_rfc3339(body["timestamp"].as_str().unwrap()).is_ok());
        let (kind, discord) = received(&mut rx).await;
        assert_eq!(kind, "discord");
        let embed = &discord["embeds"][0];
        assert_eq!(embed["title"], "New player");
        assert_eq!(embed["description"], "New Player joined the server.");
        assert_eq!(embed["color"], 0x57f287);
        assert_eq!(embed["url"], format!("https://osu.example.com/users/{id}"));
        assert_eq!(embed["thumbnail"]["url"], format!("https://osu.example.com/a/{id}"));
        assert_eq!(embed["timestamp"], body["timestamp"]);
        assert_eq!(discord["allowed_mentions"]["parse"], json!([]));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn webhook_ranking_uses_committed_status_and_score_projections() {
        use std::sync::atomic::{AtomicI64, Ordering};

        use crate::{
            beatmaps::status,
            scores::{self, NewScore},
            scoring::Hits,
        };

        let (tx, mut rx) = mpsc::unbounded_channel();
        let ranked = Arc::new(AtomicI64::new(status::PENDING));
        let mirror_status = ranked.clone();
        let addr = listen(
            Router::new()
                .route(
                    "/",
                    post(move |Json(body): Json<Value>| {
                        tx.send(body).unwrap();
                        async { StatusCode::NO_CONTENT }
                    }),
                )
                .route(
                    "/api/v2/s/7",
                    axum::routing::get(move || {
                        let ranked = mirror_status.load(Ordering::Relaxed);
                        async move {
                            Json(json!({
                                "id": 7, "artist": "Artist", "title": "Song", "creator": "Mapper", "ranked": ranked,
                                "beatmaps": [{"id": 7, "checksum": "target", "version": "Hard", "ranked": ranked}]
                            }))
                        }
                    }),
                ),
        )
        .await;
        let mut config = config(&format!(
            "[[webhooks]]\nurl = \"http://{addr}\"\nevents = [\"first_place\", \"top_play\", \"ranked_status\", \"server_start\"]\nformat = \"json\""
        ));
        config.data_dir = std::env::temp_dir().join(format!("shrine-webhook-ranking-{}", uuid::Uuid::new_v4()));
        config.beatmaps.mirror = format!("http://{addr}");
        config.beatmaps.metadata_mirrors.clear();
        let dir = config.data_dir.clone();
        let app = crate::state::App::new(config).await.unwrap();
        app.webhooks.start(&app.config).unwrap();
        app.beatmaps.fetch_set(7).await.unwrap().unwrap();
        ranked.store(status::RANKED, Ordering::Relaxed);
        app.beatmaps.fetch_set(7).await.unwrap().unwrap();
        app.beatmaps.fetch_set(7).await.unwrap().unwrap();
        let map = app.beatmaps.by_id(7).await.unwrap().unwrap();
        let user_id = crate::users::create(&app.db, "Player", "local@example.com", "PrivatePass1", "XX").await.unwrap();
        let parsed = rosu_pp::Beatmap::from_bytes(
            b"osu file format v14\n\n[General]\nMode: 0\n\n[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\n\
              ApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n[TimingPoints]\n0,300,4,2,0,100,1,0\n\n\
              [HitObjects]\n100,192,1000,1,0,0:0:0:0:\n400,192,1150,1,0,0:0:0:0:\n100,192,1300,1,0,0:0:0:0:\n",
        )
        .unwrap();
        app.beatmaps.cache_pp_map(map.id, map.md5.clone(), Arc::new(parsed));
        // Nine better eligible plays and one on a map that is no longer ranked.
        sqlx::query(
            "WITH RECURSIVE ids(id) AS (VALUES(8) UNION ALL SELECT id + 1 FROM ids WHERE id < 17)
             INSERT INTO beatmaps (
                id, set_id, md5, status, official_status, mode, artist, title, version, creator, filename,
                total_length, max_combo, bpm, cs, ar, od, hp, stars, last_update, fetched_at
             )
             SELECT ids.id, b.set_id, 'other_' || ids.id, ids.id < 17, ids.id < 17, b.mode, b.artist, b.title, b.version,
                b.creator, b.filename, b.total_length, b.max_combo, b.bpm, b.cs, b.ar, b.od, b.hp, b.stars, b.last_update, b.fetched_at
             FROM ids CROSS JOIN beatmaps b WHERE b.id = 7",
        )
        .execute(&app.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO scores (
                user_id, beatmap_id, beatmap_md5, mode, client, score, max_combo, n300, n100, n50, ngeki, nkatu, nmiss,
                mods, accuracy, grade, perfect, passed, pp, unranked, created_at
             )
             SELECT ?, id, md5, 0, 'lazer', 100000, 3, 3, 0, 0, 0, 0, 0, 0, 1.0, 'X', 1, 1, 10000.0, 0, 1
             FROM beatmaps WHERE id > 7",
        )
        .bind(user_id)
        .execute(&app.db)
        .await
        .unwrap();

        let play = |client, n300: u32, nmiss| NewScore {
            user_id,
            mode: 0,
            client,
            score: 1000,
            max_combo: n300.into(),
            hits: Hits { n300, nmiss, ..Hits::default() },
            mods: 0,
            mods_json: None,
            statistics: None,
            max_statistics: None,
            accuracy: f64::from(n300) / 3.0,
            grade: "A".into(),
            perfect: nmiss == 0,
            passed: true,
            unranked: false,
            client_version: String::new(),
            checksum: None,
            started_at: None,
            playtime: 1,
        };
        let stable = scores::submit(&app, &map, play(scores::STABLE, 3, 0), None, true).await.unwrap();
        scores::submit(&app, &map, play(scores::STABLE, 3, 0), None, true).await.unwrap();
        let lazer = scores::submit(&app, &map, play(scores::LAZER, 2, 1), None, false).await.unwrap();
        // A marker lets us assert the absence of duplicate notifications without sleeping for them.
        app.webhooks.emit(Event::ServerStart { name: "Shrine".into(), domain: "example.com".into() });

        let status = received(&mut rx).await;
        assert_eq!(status["event"], "ranked_status");
        assert_eq!(status["data"], json!({"beatmap_id": 7, "beatmapset_id": 7, "old_status": 0, "new_status": 1}));
        for (event, id, client) in
            [("first_place", stable.id, "stable"), ("top_play", stable.id, "stable"), ("first_place", lazer.id, "lazer")]
        {
            let body = received(&mut rx).await;
            assert_eq!(body["event"], event);
            assert_eq!(body["data"]["score_id"], id);
            assert_eq!(body["data"]["client"], client);
            assert_eq!(body["data"]["beatmap_name"], "Artist - Song [Hard]");
            if event == "top_play" {
                assert_eq!(body["data"]["position"], 10);
            }
        }
        assert_eq!(received(&mut rx).await["event"], "server_start");
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn webhook_retries_server_error_and_waits_for_discord_rate_limit() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let (tx, mut rx) = mpsc::unbounded_channel();
        let calls = Arc::new(AtomicUsize::new(0));
        let addr = listen(Router::new().route(
            "/",
            post(move |Json(body): Json<Value>| {
                let attempt = calls.fetch_add(1, Ordering::Relaxed);
                tx.send((Instant::now(), body)).unwrap();
                async move {
                    match attempt {
                        0 => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                        1 => (StatusCode::TOO_MANY_REQUESTS, Json(json!({"retry_after": 0.32}))).into_response(),
                        _ => StatusCode::NO_CONTENT.into_response(),
                    }
                }
            }),
        ))
        .await;
        let config = config(&format!("[[webhooks]]\nurl = \"http://{addr}\"\nevents = [\"server_start\"]"));
        let webhooks = Webhooks::new(&config);
        webhooks.start(&config).unwrap();
        webhooks.emit(Event::ServerStart { name: "Shrine".into(), domain: "example.com".into() });
        let (first, payload) = received(&mut rx).await;
        let (second, retry) = received(&mut rx).await;
        let (third, success) = received(&mut rx).await;
        assert_eq!(payload, retry);
        assert_eq!(retry, success);
        assert!(second - first >= BACKOFF);
        assert!(third - second >= Duration::from_millis(320));
    }

    #[test]
    fn webhook_full_queue_drops_new_events_without_waiting() {
        let config = config("[[webhooks]]\nurl = \"https://example.com/hook\"\nevents = [\"registration\"]");
        let webhooks = Webhooks::new(&config);
        for user_id in 0..=CAPACITY as i64 {
            webhooks.emit(Event::Registration { user_id, username: "Player".into() });
        }
        let mut guard = webhooks.0.as_ref().unwrap().rx.lock().unwrap();
        let rx = guard.as_mut().unwrap();
        for expected in 0..CAPACITY as i64 {
            let Event::Registration { user_id, .. } = rx.try_recv().unwrap().event else { panic!("wrong event") };
            assert_eq!(user_id, expected);
        }
        assert!(matches!(rx.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    }

    #[test]
    fn webhook_config_rejects_bad_urls_and_unknown_events_without_echoing_secrets() {
        let path = std::env::temp_dir().join(format!("shrine-webhook-config-{}.toml", uuid::Uuid::new_v4()));
        for (url, event) in [
            ("not-a-url/secret", "registration"),
            ("ftp://example.com/secret", "registration"),
            ("https://osu.ppy.sh./secret", "registration"),
            ("https://osu.direct/secret", "registration"),
            ("https://api.osu.direct/secret", "registration"),
            ("https://example.com/secret", "not_an_event"),
        ] {
            std::fs::write(
                &path,
                format!(
                    "domain = 'example.com'\ndata_dir = 'data'\nwebhooks = [{{url = '{url}', events = ['{event}']}}]\n[http]\nlisten = '127.0.0.1:8080'"
                ),
            )
            .unwrap();
            let error = Config::load(&path).unwrap_err().to_string();
            assert!(error.contains("invalid webhooks entry"), "{error}");
            assert!(!error.contains("secret"));
        }
        std::fs::remove_file(path).unwrap();
    }
}
