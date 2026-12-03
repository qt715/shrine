use std::sync::Arc;

use anyhow::{Context, Result};
use dashmap::DashMap;
use sqlx::ConnectOptions;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

use crate::beatmaps::Beatmaps;
use crate::config::Config;
use crate::multiplayer::Matches;
use crate::online::Online;
use crate::users::AuthCache;

pub type AppState = Arc<App>;
pub type CountryCache = DashMap<(i64, bool), (std::time::Instant, Arc<Vec<String>>)>;

pub struct App {
    pub config: Config,
    pub db: SqlitePool,
    pub online: Online,
    pub matches: Matches,
    pub auth: AuthCache,
    pub beatmaps: Beatmaps,
    pub lazer: crate::lazer::LazerState,
    /// Custom avatar mtime (unix seconds) per user id, loaded from `avatars/` at startup
    /// and updated on upload/removal so `lazer::json::compact_user` avoids per-row `stat()`.
    pub avatar_versions: DashMap<i64, u64>,
    /// Short-lived cache of distinct countries with ranked players per `(mode, is_performance)`.
    pub ranking_countries: CountryCache,
}

impl App {
    pub async fn new(config: Config) -> Result<AppState> {
        for dir in ["replays", "osu", "avatars", "banners", "screenshots"] {
            std::fs::create_dir_all(config.data_path(dir)).with_context(|| format!("creating {dir} directory"))?;
        }
        let db = open_db(&config).await?;
        let http = reqwest::Client::builder()
            // Not "private": catboy.best answers 403 to every User-Agent containing that word.
            .user_agent(concat!("shrine/", env!("CARGO_PKG_VERSION"), " (self-hosted osu! server)"))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.url().host_str().is_some_and(avoided_host) {
                    let message = format!("refusing redirect to {}", attempt.url());
                    attempt.error(message)
                } else if attempt.previous().len() >= 10 {
                    attempt.stop()
                } else {
                    attempt.follow()
                }
            }))
            .timeout(std::time::Duration::from_secs(30))
            .build()?;
        let online = Online::new();
        for channel in &config.server.channels {
            online.create_channel(&channel.name, &channel.topic, channel.auto_join, false);
        }
        online.create_channel("#lobby", "Multiplayer lobby discussion", false, false);
        let beatmaps = Beatmaps::new(db.clone(), http, &config);
        let avatar_versions = load_avatar_versions(&config.data_path("avatars"));
        Ok(Arc::new(App {
            config,
            db,
            online,
            matches: Matches::default(),
            auth: AuthCache::default(),
            beatmaps,
            lazer: crate::lazer::LazerState::default(),
            avatar_versions,
            ranking_countries: DashMap::new(),
        }))
    }

    pub fn avatar_version(&self, id: i64) -> u64 {
        if self.avatar_versions.is_empty() {
            return 0;
        }
        self.avatar_versions.get(&id).map_or(0, |v| *v)
    }

    pub fn refresh_avatar_version(&self, id: i64) {
        let version = ["png", "jpg"]
            .iter()
            .find_map(|ext| std::fs::metadata(self.config.data_path(format!("avatars/{id}.{ext}"))).ok()?.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        if version == 0 {
            self.avatar_versions.remove(&id);
        } else {
            self.avatar_versions.insert(id, version);
        }
    }
}

fn load_avatar_versions(dir: &std::path::Path) -> DashMap<i64, u64> {
    let versions = DashMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return versions;
    };
    let mut jpgs = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
        let (stem, is_png) = if let Some(s) = name.strip_suffix(".png") {
            (s, true)
        } else if let Some(s) = name.strip_suffix(".jpg") {
            (s, false)
        } else {
            continue;
        };
        let Ok(id) = stem.parse::<i64>() else { continue };
        let secs = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        if secs == 0 {
            continue;
        }
        if is_png {
            versions.insert(id, secs);
        } else {
            jpgs.push((id, secs));
        }
    }
    for (id, secs) in jpgs {
        versions.entry(id).or_insert(secs);
    }
    versions
}

/// Hosts Shrine never contacts, even through a redirect or the image proxy (owner's choice):
/// osu.ppy.sh and osu.direct with its subdomains.
pub fn avoided_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "osu.ppy.sh" || host == "osu.direct" || host.ends_with(".osu.direct")
}

pub async fn open_db(config: &Config) -> Result<SqlitePool> {
    std::fs::create_dir_all(&config.data_dir).with_context(|| format!("creating {}", config.data_dir.display()))?;
    let options = SqliteConnectOptions::new()
        .filename(config.data_path("shrine.db"))
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        // With WAL, NORMAL can only lose the last commits on power loss, never corrupt, and
        // saves an fsync per write: those are slow on small VPS disks.
        .synchronous(sqlx::sqlite::SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(std::time::Duration::from_secs(10))
        .log_slow_statements(log::LevelFilter::Warn, std::time::Duration::from_millis(250));
    let db = SqlitePoolOptions::new().max_connections(4).connect_with(options).await?;
    // sqlx reads the applied migrations before taking any SQLite lock, so two processes
    // starting on a new database (the service and a `shrine user add`) would both apply them.
    let lock_path = config.data_path("shrine.db.migrate-lock");
    let lock = tokio::task::spawn_blocking(move || -> Result<std::fs::File> {
        let file = std::fs::File::create(&lock_path).with_context(|| format!("creating {}", lock_path.display()))?;
        file.lock()?;
        Ok(file)
    })
    .await??;
    sqlx::migrate!("./migrations").run(&db).await.context("running database migrations")?;
    drop(lock);
    // Refreshes the planner's statistics where they went stale; cheap when nothing changed.
    sqlx::query("PRAGMA optimize=0x10002").execute(&db).await?;
    Ok(db)
}
