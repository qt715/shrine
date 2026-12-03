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
/// A map keyed by user id, hashed with FxHash instead of SipHash: a few multiplications rather
/// than ~20 rounds per lookup, and leaderboards look up several per row. Only for maps whose
/// keys are existing users' ids (sessions, uploads), which a client can't choose to collide;
/// maps keyed by ids from requests keep the default hasher.
pub type IdMap<K, V> = DashMap<K, V, std::hash::BuildHasherDefault<rustc_hash::FxHasher>>;

pub struct App {
    pub config: Config,
    pub db: SqlitePool,
    /// Raw reads for the hottest queries; see `fastdb`.
    pub reader: crate::fastdb::Reader,
    pub online: Online,
    pub bots: crate::bots::BotChat,
    pub matches: Matches,
    pub auth: AuthCache,
    /// In-memory leaderboards; see `boards`.
    pub boards: crate::boards::Boards,
    pub beatmaps: Beatmaps,
    pub lazer: crate::lazer::LazerState,
    /// Custom avatar version (newest file mtime, unix milliseconds) per user id, loaded from
    /// `avatars/` at startup and updated on upload/removal so `lazer::json::compact_user` avoids
    /// per-row `stat()`. Part of avatar URLs, which are cached as immutable.
    pub avatar_versions: IdMap<i64, u64>,
    /// The same for profile banners (`banners/`).
    pub banner_versions: IdMap<i64, u64>,
    /// Short-lived cache of distinct countries with ranked players per `(mode, is_performance)`.
    pub ranking_countries: CountryCache,
    pub webhooks: crate::webhooks::Webhooks,
}

impl App {
    pub async fn new(config: Config) -> Result<AppState> {
        for dir in ["replays", "osu", "avatars", "banners", "screenshots"] {
            std::fs::create_dir_all(config.data_path(dir)).with_context(|| format!("creating {dir} directory"))?;
        }
        let db = open_db(&config).await?;
        let reader = crate::fastdb::Reader::new(&config.data_path("shrine.db"))?;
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
        let webhooks = crate::webhooks::Webhooks::new(&config);
        let mut beatmaps = Beatmaps::new(db.clone(), http, &config);
        beatmaps.webhooks = webhooks.clone();
        let avatar_versions = load_versions(&config.data_path("avatars"), AVATAR_FILES);
        let banner_versions = load_versions(&config.data_path("banners"), BANNER_FILES);
        Ok(Arc::new(App {
            config,
            db,
            reader,
            online,
            bots: crate::bots::BotChat::default(),
            matches: Matches::default(),
            auth: AuthCache::default(),
            beatmaps,
            lazer: crate::lazer::LazerState::default(),
            avatar_versions,
            banner_versions,
            ranking_countries: DashMap::new(),
            webhooks,
            boards: Default::default(),
        }))
    }

    /// No `is_empty()` shortcut: on a DashMap that locks and counts every shard, costing more
    /// than the one-shard lookup it would skip.
    pub fn avatar_version(&self, id: i64) -> u64 {
        self.avatar_versions.get(&id).map_or(0, |v| *v)
    }

    pub fn refresh_avatar_version(&self, id: i64) {
        refresh_version(&self.avatar_versions, &self.config.data_path("avatars"), AVATAR_FILES, id);
    }

    pub fn refresh_banner_version(&self, id: i64) {
        refresh_version(&self.banner_versions, &self.config.data_path("banners"), BANNER_FILES, id);
    }
}

const AVATAR_FILES: &[&str] = &["jpg", "png"];
const BANNER_FILES: &[&str] = &["webp"];

/// Milliseconds, not seconds: two uploads within one second must still get different URLs.
fn modified_millis(metadata: &std::fs::Metadata) -> Option<u64> {
    let since_epoch = metadata.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    u64::try_from(since_epoch.as_millis()).ok().filter(|&ms| ms > 0)
}

/// An avatar's version straight from disk, for callers without the app state (lazer chat JSON).
pub fn avatar_file_version(config: &Config, id: i64) -> u64 {
    file_version(&config.data_path("avatars"), AVATAR_FILES, id).unwrap_or(0)
}

fn file_version(dir: &std::path::Path, exts: &[&str], id: i64) -> Option<u64> {
    exts.iter().filter_map(|ext| modified_millis(&std::fs::metadata(dir.join(format!("{id}.{ext}"))).ok()?)).max()
}

fn refresh_version(versions: &IdMap<i64, u64>, dir: &std::path::Path, exts: &[&str], id: i64) {
    let newest = file_version(dir, exts, id);
    if let Some(version) = newest {
        versions.insert(id, version);
    } else {
        versions.remove(&id);
    }
}

fn load_versions(dir: &std::path::Path, exts: &[&str]) -> IdMap<i64, u64> {
    let versions = IdMap::default();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return versions;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.contains(&e)) {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse::<i64>().ok()) else { continue };
        let Some(version) = entry.metadata().ok().as_ref().and_then(modified_millis) else { continue };
        let mut slot = versions.entry(id).or_insert(version);
        *slot = (*slot).max(version);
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
        // Reads go straight to the kernel's file cache instead of being copied into each
        // connection's page cache: ~25% less CPU on query-heavy pages.
        .pragma("mmap_size", "268435456")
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
