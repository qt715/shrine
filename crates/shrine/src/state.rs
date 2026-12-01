use std::sync::Arc;

use anyhow::{Context, Result};
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

use crate::beatmaps::Beatmaps;
use crate::config::Config;
use crate::multiplayer::Matches;
use crate::online::Online;
use crate::users::AuthCache;

pub type AppState = Arc<App>;

pub struct App {
    pub config: Config,
    pub db: SqlitePool,
    pub online: Online,
    pub matches: Matches,
    pub auth: AuthCache,
    pub beatmaps: Beatmaps,
    pub lazer: crate::lazer::LazerState,
}

impl App {
    pub async fn new(config: Config) -> Result<AppState> {
        for dir in ["replays", "osu", "avatars", "screenshots"] {
            std::fs::create_dir_all(config.data_path(dir)).with_context(|| format!("creating {dir} directory"))?;
        }
        let db = open_db(&config).await?;
        let http = reqwest::Client::builder()
            // Not "private": catboy.best answers 403 to every User-Agent containing that word.
            .user_agent(concat!("shrine/", env!("CARGO_PKG_VERSION"), " (self-hosted osu! server)"))
            .timeout(std::time::Duration::from_secs(30))
            .build()?;
        let online = Online::new();
        for channel in &config.server.channels {
            online.create_channel(&channel.name, &channel.topic, channel.auto_join, false);
        }
        online.create_channel("#lobby", "Multiplayer lobby discussion", false, false);
        let beatmaps = Beatmaps::new(db.clone(), http, &config);
        Ok(Arc::new(App {
            config,
            db,
            online,
            matches: Matches::default(),
            auth: AuthCache::default(),
            beatmaps,
            lazer: crate::lazer::LazerState::default(),
        }))
    }
}

pub async fn open_db(config: &Config) -> Result<SqlitePool> {
    std::fs::create_dir_all(&config.data_dir).with_context(|| format!("creating {}", config.data_dir.display()))?;
    let options = SqliteConnectOptions::new()
        .filename(config.data_path("shrine.db"))
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true)
        .busy_timeout(std::time::Duration::from_secs(10));
    let db = SqlitePoolOptions::new().max_connections(8).connect_with(options).await?;
    sqlx::migrate!("./migrations").run(&db).await.context("running database migrations")?;
    Ok(db)
}
