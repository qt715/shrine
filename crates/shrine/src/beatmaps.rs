//! Beatmap metadata and `.osu` files, fetched from an osu!api v2 shaped
//! mirror and cached in the database / data directory.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use dashmap::DashMap;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, FromRow, SqlitePool};

use crate::config::{BeatmapConfig, Config};
use crate::crypto::md5_hex;
use crate::online::now;
use crate::webhooks::{Event, Kind, Webhooks};

/// osu!api v2 ranked status values.
pub mod status {
    pub const PENDING: i64 = 0;
    pub const RANKED: i64 = 1;
    pub const APPROVED: i64 = 2;
    pub const QUALIFIED: i64 = 3;
    pub const LOVED: i64 = 4;
}

/// Which status Shrine serves for a difficulty (see `[beatmaps] rank_all`).
#[derive(Debug, Clone, Copy)]
pub struct RankPolicy {
    /// `Some(cap)` when every difficulty up to `cap` nomod stars counts as ranked.
    rank_all_max_stars: Option<f64>,
}

impl RankPolicy {
    pub fn new(config: &BeatmapConfig) -> Self {
        Self { rank_all_max_stars: config.rank_all.then_some(config.rank_all_max_stars) }
    }

    pub fn ranks_all(self) -> bool {
        self.rank_all_max_stars.is_some()
    }

    pub fn status(self, official: i64, stars: f64) -> i64 {
        match self.rank_all_max_stars {
            Some(cap) if stars <= cap && !matches!(official, status::RANKED | status::APPROVED) => status::RANKED,
            _ => official,
        }
    }

    /// Rewrites the statuses of an osu!api v2 beatmapset (from the mirror) to the
    /// served ones. The set itself counts as ranked once any difficulty is.
    /// Converts share their difficulty's id and leaderboard, so they follow the
    /// original difficulty's star rating, not their own.
    pub fn apply_to_set(self, set: &mut Value) {
        if self.rank_all_max_stars.is_none() {
            return;
        }
        let mut promoted = Vec::new();
        for b in set.get_mut("beatmaps").and_then(Value::as_array_mut).into_iter().flatten() {
            let official = b["ranked"].as_i64().unwrap_or(status::PENDING);
            if self.status(official, b["difficulty_rating"].as_f64().unwrap_or(f64::INFINITY)) != official {
                b["ranked"] = json!(status::RANKED);
                b["status"] = json!("ranked");
                promoted.extend(b["id"].as_i64());
            }
        }
        for b in set.get_mut("converts").and_then(Value::as_array_mut).into_iter().flatten() {
            if b["id"].as_i64().is_some_and(|id| promoted.contains(&id)) {
                b["ranked"] = json!(status::RANKED);
                b["status"] = json!("ranked");
            }
        }
        let promoted = !promoted.is_empty();
        if promoted && !matches!(set["ranked"].as_i64(), Some(status::RANKED | status::APPROVED)) {
            set["ranked"] = json!(status::RANKED);
            set["status"] = json!("ranked");
            if set["ranked_date"].is_null() {
                set["ranked_date"] = set["last_updated"].clone();
            }
        }
    }
}

#[derive(Debug, Clone, FromRow)]
#[allow(dead_code, reason = "mirrors the beatmaps table")]
pub struct Beatmap {
    pub id: i64,
    pub set_id: i64,
    pub md5: String,
    pub status: i64,
    pub mode: i64,
    pub artist: String,
    pub title: String,
    pub version: String,
    pub creator: String,
    pub filename: String,
    pub total_length: i64,
    pub max_combo: i64,
    pub bpm: f64,
    pub cs: f64,
    pub ar: f64,
    pub od: f64,
    pub hp: f64,
    pub stars: f64,
    pub last_update: String,
    pub plays: i64,
    pub passes: i64,
    pub fetched_at: i64,
    /// The mirror's status; `status` is the served one (see [`RankPolicy`]).
    pub official_status: i64,
}

impl Beatmap {
    /// Status code used by stable's getscores/getbeatmapinfo.
    pub fn stable_status(&self) -> i64 {
        match self.status {
            status::RANKED => 2,
            status::APPROVED => 3,
            status::QUALIFIED => 4,
            status::LOVED => 5,
            _ => 0,
        }
    }

    pub fn has_leaderboard(&self) -> bool {
        self.status >= status::RANKED
    }

    pub fn awards_pp(&self, config: &BeatmapConfig) -> bool {
        matches!(self.status, status::RANKED | status::APPROVED) || (self.status == status::LOVED && config.pp_for_loved)
    }

    pub fn full_name(&self) -> String {
        format!("{} - {} [{}]", self.artist, self.title, self.version)
    }

    /// Officially final statuses never change, so their metadata isn't refreshed.
    fn is_frozen(&self) -> bool {
        matches!(self.official_status, status::RANKED | status::APPROVED | status::LOVED)
    }
}

pub struct Beatmaps {
    db: SqlitePool,
    pub http: reqwest::Client,
    pub mirror: String,
    /// `mirror`, then `[beatmaps] metadata_mirrors`: tried in order for metadata and `.osu` files.
    metadata_mirrors: Vec<String>,
    osu_dir: PathBuf,
    refresh_secs: i64,
    /// Lookups that recently 404'd, to avoid hammering the mirror from song select.
    missing: DashMap<String, Instant>,
    /// Serialises fetches per key so concurrent requests share one download.
    inflight: DashMap<String, Arc<tokio::sync::Mutex<()>>>,
    /// Bounded in-memory cache of frozen beatmaps by id and by md5.
    by_id_cache: DashMap<i64, Beatmap>,
    by_md5_cache: DashMap<String, Beatmap>,
    /// Bounded in-memory cache of frozen beatmapset JSON (with `policy` applied).
    set_json_cache: DashMap<i64, Arc<Value>>,
    /// Bounded in-memory cache of parsed `rosu_pp::Beatmap` keyed by `(beatmap_id, md5)`.
    pp_map_cache: DashMap<(i64, String), Arc<rosu_pp::Beatmap>>,
    pub policy: RankPolicy,
    pub(crate) webhooks: Webhooks,
}

const NEGATIVE_TTL: Duration = Duration::from_secs(600);
const BEATMAP_CACHE_CAP: usize = 512;
const SET_CACHE_CAP: usize = 256;
const PP_MAP_CACHE_CAP: usize = 16;

impl Beatmaps {
    pub fn new(db: SqlitePool, http: reqwest::Client, config: &Config) -> Self {
        Self {
            db,
            http,
            mirror: config.beatmaps.mirror.trim_end_matches('/').to_owned(),
            metadata_mirrors: std::iter::once(&config.beatmaps.mirror)
                .chain(&config.beatmaps.metadata_mirrors)
                .map(|m| m.trim_end_matches('/').to_owned())
                .collect(),
            osu_dir: config.data_path("osu"),
            refresh_secs: config.beatmaps.unranked_refresh_secs,
            missing: DashMap::new(),
            inflight: DashMap::new(),
            by_id_cache: DashMap::new(),
            by_md5_cache: DashMap::new(),
            set_json_cache: DashMap::new(),
            pp_map_cache: DashMap::new(),
            policy: RankPolicy::new(&config.beatmaps),
            webhooks: Webhooks::default(),
        }
    }

    pub fn cached_by_md5(&self, md5: &str) -> Option<Beatmap> {
        self.by_md5_cache.get(md5).map(|m| m.clone())
    }

    pub fn cache_beatmap(&self, map: &Beatmap) {
        if !map.is_frozen() {
            return;
        }
        if self.by_id_cache.len() >= BEATMAP_CACHE_CAP {
            self.by_id_cache.clear();
            self.by_md5_cache.clear();
        }
        self.by_id_cache.insert(map.id, map.clone());
        self.by_md5_cache.insert(map.md5.clone(), map.clone());
    }

    async fn cached<F>(&self, column: &str, key: &str, fetch: F) -> Result<Option<Beatmap>>
    where
        F: AsyncFnOnce() -> Result<Option<i64>>,
    {
        let query = format!("SELECT * FROM beatmaps WHERE {column} = ?");
        let local: Option<Beatmap> = sqlx::query_as(AssertSqlSafe(query.as_str())).bind(key).fetch_optional(&self.db).await?;
        if let Some(map) = &local
            && (map.is_frozen() || now() - map.fetched_at < self.refresh_secs)
        {
            self.cache_beatmap(map);
            return Ok(local);
        }
        let miss_key = format!("{column}:{key}");
        if local.is_none() && self.missing.get(&miss_key).is_some_and(|t| t.elapsed() < NEGATIVE_TTL) {
            return Ok(None);
        }
        let lock = self.inflight.entry(miss_key.clone()).or_default().clone();
        let _guard = lock.lock().await;
        // Another request may have filled the cache while we waited.
        if local.is_none()
            && let Some(map) = sqlx::query_as::<_, Beatmap>(AssertSqlSafe(query.as_str())).bind(key).fetch_optional(&self.db).await?
        {
            return Ok(Some(map));
        }
        let result = match fetch().await {
            Ok(Some(set_id)) => self.fetch_set(set_id).await.map(|_| ()),
            Ok(None) => {
                self.missing.insert(miss_key.clone(), Instant::now());
                Ok(())
            }
            Err(e) => Err(e),
        };
        self.inflight.remove(&miss_key);
        if let Err(e) = result {
            // A stale row beats no row when the mirror is down.
            if local.is_some() {
                tracing::warn!("refreshing beatmap {key} failed, serving cached data: {e:#}");
                return Ok(local);
            }
            return Err(e);
        }
        let found: Option<Beatmap> = sqlx::query_as(AssertSqlSafe(query.as_str())).bind(key).fetch_optional(&self.db).await?;
        if let Some(map) = &found {
            self.cache_beatmap(map);
        }
        Ok(found)
    }

    pub async fn by_md5(&self, md5: &str) -> Result<Option<Beatmap>> {
        if md5.len() != 32 {
            return Ok(None);
        }
        let md5 = md5.to_ascii_lowercase();
        if let Some(map) = self.by_md5_cache.get(&md5) {
            return Ok(Some(map.clone()));
        }
        self.cached("md5", &md5, async || self.lookup_set_id(&format!("api/v2/md5/{md5}")).await).await
    }

    pub async fn by_id(&self, id: i64) -> Result<Option<Beatmap>> {
        if let Some(map) = self.by_id_cache.get(&id) {
            return Ok(Some(map.clone()));
        }
        self.cached("id", &id.to_string(), async || self.lookup_set_id(&format!("api/v2/b/{id}")).await).await
    }

    /// Local-only lookup by `.osu` filename (stable sends it with getscores).
    pub async fn by_filename(&self, filename: &str) -> Result<Option<Beatmap>> {
        Ok(sqlx::query_as("SELECT * FROM beatmaps WHERE filename = ? ORDER BY fetched_at DESC LIMIT 1")
            .bind(filename)
            .fetch_optional(&self.db)
            .await?)
    }

    /// osu!api v2 shaped beatmapset JSON (with `beatmaps`), fetched if unknown.
    /// Statuses are the served ones (see [`RankPolicy`]).
    pub async fn set_json(&self, set_id: i64) -> Result<Option<Value>> {
        Ok(self.set_json_arc(set_id).await?.map(|v| (*v).clone()))
    }

    /// Shared read-only variant of [`set_json`] backed by an in-memory cache for frozen sets.
    pub async fn set_json_arc(&self, set_id: i64) -> Result<Option<Arc<Value>>> {
        if let Some(cached) = self.set_json_cache.get(&set_id) {
            return Ok(Some(cached.clone()));
        }
        let row: Option<(String, i64)> =
            sqlx::query_as("SELECT data, fetched_at FROM beatmapsets WHERE id = ?").bind(set_id).fetch_optional(&self.db).await?;
        if let Some((data, fetched_at)) = &row {
            let mut json: Value = serde_json::from_str(data)?;
            let frozen = matches!(json["ranked"].as_i64(), Some(status::RANKED | status::APPROVED | status::LOVED));
            if frozen || now() - fetched_at < self.refresh_secs {
                self.policy.apply_to_set(&mut json);
                let arc = Arc::new(json);
                if frozen {
                    if self.set_json_cache.len() >= SET_CACHE_CAP {
                        self.set_json_cache.clear();
                    }
                    self.set_json_cache.insert(set_id, arc.clone());
                }
                return Ok(Some(arc));
            }
        }
        match self.fetch_set(set_id).await {
            Ok(json) => Ok(json.map(Arc::new)),
            Err(e) if row.is_some() => {
                tracing::warn!("refreshing beatmapset {set_id} failed, serving cached data: {e:#}");
                let mut json: Value = serde_json::from_str(&row.unwrap().0)?;
                self.policy.apply_to_set(&mut json);
                Ok(Some(Arc::new(json)))
            }
            Err(e) => Err(e),
        }
    }

    /// Asks each metadata mirror in turn until one answers. A 404 from the first that answers
    /// is final, so song-select misses don't fan out to every mirror.
    async fn get_json(&self, path: &str) -> Result<Option<Value>> {
        let mut last_error = None;
        for base in &self.metadata_mirrors {
            match self.get_json_from(base, path).await {
                Ok(found) => return Ok(found),
                Err(e) => {
                    tracing::warn!("beatmap mirror failed: {e:#}");
                    last_error = Some(e);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow::anyhow!("no beatmap mirror configured")))
    }

    async fn get_json_from(&self, base: &str, path: &str) -> Result<Option<Value>> {
        let url = format!("{base}/{path}");
        let resp = self.http.get(&url).send().await.with_context(|| format!("GET {url}"))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            bail!("GET {url}: HTTP {}", resp.status());
        }
        let json: Value = resp.json().await.with_context(|| format!("decoding {url}"))?;
        if json.get("error").is_some() && json.get("id").is_none() {
            return Ok(None);
        }
        Ok(Some(json))
    }

    async fn lookup_set_id(&self, path: &str) -> Result<Option<i64>> {
        Ok(self.get_json(path).await?.and_then(|b| b["beatmapset_id"].as_i64()))
    }

    /// Fetches a set from the mirror and upserts it plus all its beatmaps.
    /// Returns it with served statuses.
    pub async fn fetch_set(&self, set_id: i64) -> Result<Option<Value>> {
        let Some(set) = self.get_json(&format!("api/v2/s/{set_id}")).await? else {
            return Ok(None);
        };
        let ts = now();
        let mut tx = self.db.begin().await?;
        sqlx::query("INSERT INTO beatmapsets (id, data, fetched_at) VALUES (?, ?, ?) ON CONFLICT(id) DO UPDATE SET data = excluded.data, fetched_at = excluded.fetched_at")
            .bind(set_id)
            .bind(set.to_string())
            .bind(ts)
            .execute(&mut *tx)
            .await?;
        let notify = self.webhooks.enabled(Kind::RankedStatus);
        let mut changes = Vec::new();
        let empty = Vec::new();
        for b in set["beatmaps"].as_array().unwrap_or(&empty) {
            let (Some(id), Some(md5)) = (b["id"].as_i64(), b["checksum"].as_str()) else {
                continue;
            };
            let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
            let f = |v: &Value| v.as_f64().unwrap_or_default();
            let artist = s(&set["artist"]);
            let title = s(&set["title"]);
            let creator = s(&set["creator"]);
            let version = s(&b["version"]);
            let filename = osu_filename(&artist, &title, &creator, &version);
            let official = b["ranked"].as_i64().unwrap_or(status::PENDING);
            let served = self.policy.status(official, f(&b["difficulty_rating"]));
            if notify {
                let previous: Option<i64> =
                    sqlx::query_scalar("SELECT status FROM beatmaps WHERE id = ?").bind(id).fetch_optional(&mut *tx).await?;
                if let Some(previous) = previous.filter(|&previous| previous != served) {
                    changes.push(Event::RankedStatus { beatmap_id: id, beatmapset_id: set_id, old_status: previous, new_status: served });
                }
            }
            // A re-uploaded difficulty keeps its id but changes md5; the old
            // md5 row must go or the UNIQUE(md5) of another id could collide.
            sqlx::query("DELETE FROM beatmaps WHERE md5 = ? AND id != ?").bind(md5).bind(id).execute(&mut *tx).await?;
            sqlx::query(
                "INSERT INTO beatmaps (id, set_id, md5, status, mode, artist, title, version, creator, filename, total_length, max_combo, bpm, cs, ar, od, hp, stars, last_update, fetched_at, official_status)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(id) DO UPDATE SET set_id = excluded.set_id, md5 = excluded.md5, status = excluded.status, mode = excluded.mode,
                   artist = excluded.artist, title = excluded.title, version = excluded.version, creator = excluded.creator, filename = excluded.filename,
                   total_length = excluded.total_length, max_combo = excluded.max_combo, bpm = excluded.bpm, cs = excluded.cs, ar = excluded.ar,
                   od = excluded.od, hp = excluded.hp, stars = excluded.stars, last_update = excluded.last_update, fetched_at = excluded.fetched_at,
                   official_status = excluded.official_status",
            )
            .bind(id)
            .bind(set_id)
            .bind(md5)
            .bind(served)
            .bind(b["mode_int"].as_i64().unwrap_or(0))
            .bind(&artist)
            .bind(&title)
            .bind(&version)
            .bind(&creator)
            .bind(&filename)
            .bind(b["total_length"].as_i64().unwrap_or(0))
            .bind(b["max_combo"].as_i64().unwrap_or(0))
            .bind(f(&b["bpm"]))
            .bind(f(&b["cs"]))
            .bind(f(&b["ar"]))
            .bind(f(&b["accuracy"]))
            .bind(f(&b["drain"]))
            .bind(f(&b["difficulty_rating"]))
            .bind(s(&b["last_updated"]))
            .bind(ts)
            .bind(official)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        self.set_json_cache.remove(&set_id);
        self.by_id_cache.retain(|_, m| m.set_id != set_id);
        self.by_md5_cache.retain(|_, m| m.set_id != set_id);
        for event in changes {
            self.webhooks.emit(event);
        }
        let mut set = set;
        self.policy.apply_to_set(&mut set);
        Ok(Some(set))
    }

    /// Re-derives served statuses of every cached difficulty after `rank_all` or
    /// its cap changed. Returns how many difficulties changed status.
    pub async fn apply_rank_policy(&self) -> Result<u64> {
        let rows: Vec<(i64, i64, i64, f64, i64)> =
            sqlx::query_as("SELECT id, set_id, official_status, stars, status FROM beatmaps").fetch_all(&self.db).await?;
        let mut tx = self.db.begin().await?;
        let mut changed = 0;
        for &(id, _, official, stars, current) in &rows {
            let served = self.policy.status(official, stars);
            if served != current {
                sqlx::query("UPDATE beatmaps SET status = ? WHERE id = ?").bind(served).bind(id).execute(&mut *tx).await?;
                changed += 1;
            }
        }
        tx.commit().await?;
        if changed > 0 {
            self.by_id_cache.clear();
            self.by_md5_cache.clear();
            self.set_json_cache.clear();
            if self.webhooks.enabled(Kind::RankedStatus) {
                for (beatmap_id, beatmapset_id, official, stars, old_status) in rows {
                    let new_status = self.policy.status(official, stars);
                    if old_status != new_status {
                        self.webhooks.emit(Event::RankedStatus { beatmap_id, beatmapset_id, old_status, new_status });
                    }
                }
            }
        }
        Ok(changed)
    }

    /// Path to the verified `.osu` file for `map`, downloading it if needed.
    pub async fn osu_file(&self, map: &Beatmap) -> Result<PathBuf> {
        let _ = self.osu_bytes(map).await?;
        Ok(self.osu_dir.join(format!("{}.osu", map.id)))
    }

    /// Contents of the verified `.osu` file for `map`, downloading it if needed.
    pub async fn osu_bytes(&self, map: &Beatmap) -> Result<Vec<u8>> {
        let path = self.osu_dir.join(format!("{}.osu", map.id));
        if let Ok(data) = tokio::fs::read(&path).await
            && md5_hex(&data) == map.md5
        {
            return Ok(data);
        }
        // catboy serves `/osu/{id}`, osu.direct `/api/osu/{id}`; the md5 check makes a wrong file harmless.
        let mut last_error = None;
        for base in &self.metadata_mirrors {
            for route in ["osu", "api/osu"] {
                let url = format!("{base}/{route}/{}", map.id);
                let data = match self.http.get(&url).send().await.and_then(reqwest::Response::error_for_status) {
                    Ok(resp) => resp.bytes().await.with_context(|| format!("GET {url}")),
                    Err(e) => Err(anyhow::Error::new(e).context(format!("GET {url}"))),
                };
                match data {
                    Ok(data) if md5_hex(&data) == map.md5 => {
                        let tmp = path.with_extension("osu.tmp");
                        tokio::fs::write(&tmp, &data).await?;
                        tokio::fs::rename(&tmp, &path).await?;
                        return Ok(data.to_vec());
                    }
                    Ok(_) => last_error = Some(anyhow::anyhow!("{url} returned a .osu that does not match md5 {}", map.md5)),
                    Err(e) => last_error = Some(e),
                }
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow::anyhow!("no beatmap mirror configured")))
    }

    /// Returns a cached parsed `rosu_pp::Beatmap` if present, otherwise returns the verified `.osu`
    /// bytes so the caller can parse and calculate pp in a single blocking task.
    pub async fn pp_map_or_bytes(&self, map: &Beatmap) -> Result<std::result::Result<Arc<rosu_pp::Beatmap>, Vec<u8>>> {
        let key = (map.id, map.md5.clone());
        if let Some(cached) = self.pp_map_cache.get(&key) {
            return Ok(Ok(cached.clone()));
        }
        Ok(Err(self.osu_bytes(map).await?))
    }

    pub fn cache_pp_map(&self, id: i64, md5: String, map: Arc<rosu_pp::Beatmap>) {
        if self.pp_map_cache.len() >= PP_MAP_CACHE_CAP {
            self.pp_map_cache.clear();
        }
        self.pp_map_cache.insert((id, md5), map);
    }

    pub fn record_play_in_cache(&self, map_id: i64, passed: bool) {
        if let Some(mut m) = self.by_id_cache.get_mut(&map_id) {
            m.plays += 1;
            m.passes += i64::from(passed);
            if let Some(mut by_md5) = self.by_md5_cache.get_mut(&m.md5) {
                by_md5.plays = m.plays;
                by_md5.passes = m.passes;
            }
        }
    }

    /// Searches the mirror; returns osu!api v2 shaped beatmapsets.
    pub async fn search(&self, query: &str, status: Option<i64>, mode: Option<i64>, offset: i64, limit: i64) -> Result<Vec<Value>> {
        let mut url = reqwest::Url::parse(&format!("{}/api/v2/search", self.mirror))?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("q", query).append_pair("limit", &limit.to_string()).append_pair("offset", &offset.to_string());
            if let Some(s) = status {
                q.append_pair("status", &s.to_string());
            }
            if let Some(m) = mode {
                q.append_pair("mode", &m.to_string());
            }
        }
        let resp = self.http.get(url.clone()).send().await.with_context(|| format!("GET {url}"))?.error_for_status()?;
        let json: Value = resp.json().await?;
        Ok(self.with_policy(json.as_array().cloned().unwrap_or_default()))
    }

    fn with_policy(&self, mut sets: Vec<Value>) -> Vec<Value> {
        for set in &mut sets {
            self.policy.apply_to_set(set);
        }
        sets
    }

    pub async fn search_lazer(&self, params: &[(String, String)], offset: i64, limit: i64) -> Result<Vec<Value>> {
        // With `rank_all` any set can have a leaderboard, so that listing asks the
        // mirror for every status; the caller filters on the served status.
        let leaderboard = if self.policy.ranks_all() { None } else { Some("1,2,3,4") };
        let mut url = reqwest::Url::parse(&format!("{}/api/v2/search", self.mirror))?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("offset", &offset.max(0).to_string()).append_pair("limit", &limit.to_string());
            if !params.iter().any(|(key, _)| key == "s")
                && let Some(status) = leaderboard
            {
                query.append_pair("status", status);
            }
            for (key, value) in params {
                match key.as_str() {
                    "q" | "sort" | "nsfw" | "played" | "r" | "c" | "e" => {
                        query.append_pair(key, value);
                    }
                    "g" => {
                        query.append_pair("genre", value);
                    }
                    "l" => {
                        query.append_pair("language", value);
                    }
                    "m" if value != "-1" => {
                        query.append_pair("mode", value);
                    }
                    "s" => {
                        let status = match value.as_str() {
                            "leaderboard" => leaderboard,
                            "ranked" => Some("1"),
                            "approved" => Some("2"),
                            "qualified" => Some("3"),
                            "loved" => Some("4"),
                            "pending" => Some("-1,0"),
                            "wip" => Some("-1"),
                            "graveyard" => Some("-2"),
                            _ => None,
                        };
                        if let Some(status) = status {
                            query.append_pair("status", status);
                        }
                    }
                    _ => {}
                }
            }
        }
        normalise_search_query(&mut url);
        let response: Value = self.http.get(url).send().await?.error_for_status()?.json().await?;
        let sets = response.as_array().cloned().ok_or_else(|| anyhow::anyhow!("Mirror returned a non-array search response"))?;
        Ok(self.with_policy(sets))
    }

    /// Stream archives through Shrine, avoiding client trusted-domain restrictions.
    pub async fn download(&self, set_id: i64, no_video: bool, fallbacks: &[String]) -> axum::response::Response {
        use axum::response::IntoResponse;
        for mirror in std::iter::once(&self.mirror).chain(fallbacks) {
            let url = archive_url(mirror, set_id, no_video);
            match self.http.get(&url).timeout(Duration::from_secs(300)).send().await {
                Ok(response)
                    if response.status().is_success()
                        && !response
                            .headers()
                            .get(reqwest::header::CONTENT_TYPE)
                            .and_then(|v| v.to_str().ok())
                            .is_some_and(|v| v.contains("text/html") || v.contains("application/json")) =>
                {
                    let mut builder = axum::http::Response::builder()
                        .header("content-type", "application/octet-stream")
                        .header("content-disposition", format!("attachment; filename=\"{set_id}.osz\""));
                    if let Some(length) = response.content_length() {
                        builder = builder.header("content-length", length);
                    }
                    return builder.body(axum::body::Body::from_stream(response.bytes_stream())).unwrap();
                }
                Ok(response) => tracing::warn!(%url, status=%response.status(), "Archive mirror rejected download"),
                Err(e) => tracing::warn!(%url, error=%e, "Archive mirror failed"),
            }
        }
        (axum::http::StatusCode::BAD_GATEWAY, "No archive mirror is currently available.").into_response()
    }
}

/// Archive URL from a `fallback_mirrors` template (`{id}`, optional `{no_video}` as 1/0), or from a
/// catboy-compatible base URL (`/d/{id}`, with an `n` suffix for no video).
fn archive_url(mirror: &str, set_id: i64, no_video: bool) -> String {
    if mirror.contains("{id}") {
        mirror.replace("{id}", &set_id.to_string()).replace("{no_video}", if no_video { "1" } else { "0" })
    } else {
        format!("{}/d/{set_id}{}", mirror.trim_end_matches('/'), if no_video { "n" } else { "" })
    }
}

/// osu!'s conventional `.osu` filename, with characters Windows forbids removed.
pub fn osu_filename(artist: &str, title: &str, creator: &str, version: &str) -> String {
    format!("{artist} - {title} ({creator}) [{version}].osu").chars().filter(|c| !"\\/:*?\"<>|".contains(*c)).collect()
}

fn normalise_search_query(url: &mut reqwest::Url) {
    // Mino's search grammar parses raw query values: escaped status commas yield no matches.
    let query = url.query().unwrap_or_default().replace("%2C", ",").replace('+', "%20");
    url.set_query(Some(&query));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_literal_plus_and_exposes_status_lists() {
        let mut url = reqwest::Url::parse("https://mirror.invalid/api/v2/search").unwrap();
        url.query_pairs_mut().append_pair("q", "song + title").append_pair("status", "1,2,3,4");
        normalise_search_query(&mut url);
        assert_eq!(url.query(), Some("q=song%20%2B%20title&status=1,2,3,4"));
    }

    fn rank_all(cap: f64) -> RankPolicy {
        RankPolicy::new(&BeatmapConfig { rank_all: true, rank_all_max_stars: cap, ..BeatmapConfig::default() })
    }

    #[test]
    fn rank_all_ranks_up_to_the_cap_inclusive() {
        let policy = rank_all(20.0);
        assert_eq!(policy.status(-2, 20.0), status::RANKED);
        assert_eq!(policy.status(status::LOVED, 7.5), status::RANKED);
        assert_eq!(policy.status(-2, 20.01), -2);
        assert_eq!(policy.status(status::LOVED, 25.0), status::LOVED);
        // Official ranked/approved maps keep their status above the cap.
        assert_eq!(policy.status(status::APPROVED, 30.0), status::APPROVED);
        let off = RankPolicy::new(&BeatmapConfig::default());
        assert_eq!(off.status(-2, 5.0), -2);
    }

    #[test]
    fn rank_all_rewrites_set_json_per_difficulty() {
        let mut set = json!({
            "ranked": -2, "status": "graveyard", "ranked_date": null, "last_updated": "2020-01-01T00:00:00Z",
            "beatmaps": [
                {"id": 1, "ranked": -2, "status": "graveyard", "difficulty_rating": 6.1},
                {"id": 2, "ranked": -2, "status": "graveyard", "difficulty_rating": 31.4}
            ],
            "converts": [
                {"id": 1, "ranked": -2, "difficulty_rating": 25.0},
                {"id": 2, "ranked": -2, "difficulty_rating": 4.0}
            ]
        });
        rank_all(20.0).apply_to_set(&mut set);
        assert_eq!((set["ranked"].as_i64(), set["ranked_date"].as_str()), (Some(1), Some("2020-01-01T00:00:00Z")));
        assert_eq!(set["beatmaps"][0]["ranked"], 1);
        assert_eq!(set["beatmaps"][1]["ranked"], -2);
        // Converts follow their original difficulty, whatever their own rating.
        assert_eq!((set["converts"][0]["ranked"].as_i64(), set["converts"][1]["ranked"].as_i64()), (Some(1), Some(-2)));

        // A set whose difficulties are all over the cap stays as it is, even with easy converts.
        let mut joke = json!({"ranked": -2, "beatmaps": [{"id": 3, "ranked": -2, "difficulty_rating": 25.8}],
            "converts": [{"id": 3, "ranked": -2, "difficulty_rating": 3.0}]});
        rank_all(20.0).apply_to_set(&mut joke);
        assert_eq!((joke["ranked"].as_i64(), joke["converts"][0]["ranked"].as_i64()), (Some(-2), Some(-2)));
    }

    #[tokio::test]
    async fn metadata_and_osu_files_fall_back_when_the_mirror_refuses() {
        use axum::routing::get;
        let serve = async |router: axum::Router| {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(listener, router).await });
            format!("http://{addr}")
        };
        let osu = "osu file format v14\n\n[Metadata]\nTitle:t\n";
        let md5 = md5_hex(osu);
        let set = json!({"id": 5, "artist": "a", "title": "t", "creator": "c", "ranked": 1,
            "beatmaps": [{"id": 9, "beatmapset_id": 5, "checksum": md5, "mode_int": 0, "version": "v", "ranked": 1, "difficulty_rating": 3.0}]});
        let refusing = serve(axum::Router::new().fallback(|| async { axum::http::StatusCode::FORBIDDEN })).await;
        let fallback = serve(
            axum::Router::new()
                .route("/api/v2/md5/{md5}", get(|| async { axum::Json(json!({"id": 9, "beatmapset_id": 5})) }))
                .route("/api/v2/s/{id}", get(move || async move { axum::Json(set) }))
                .route("/api/osu/{id}", get(move || async move { osu })),
        )
        .await;

        let dir = std::env::temp_dir().join(format!("shrine-test-mirror-fallback-{}", std::process::id()));
        let mut config = crate::config::Config::example();
        config.data_dir = dir.clone();
        config.beatmaps.mirror = refusing;
        config.beatmaps.metadata_mirrors = vec![fallback];
        std::fs::create_dir_all(config.data_path("osu")).unwrap();
        let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        let beatmaps = Beatmaps::new(db, reqwest::Client::new(), &config);

        let map = beatmaps.by_md5(&md5).await.unwrap().expect("found through the fallback mirror");
        assert_eq!((map.id, map.set_id), (9, 5));
        let path = beatmaps.osu_file(&map).await.unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), osu);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn archive_urls_follow_templates_or_catboy_bases() {
        assert_eq!(archive_url("https://api.nerinyan.moe/d/{id}?noVideo={no_video}", 5, true), "https://api.nerinyan.moe/d/5?noVideo=1");
        assert_eq!(archive_url("https://beatconnect.io/b/{id}", 5, true), "https://beatconnect.io/b/5");
        assert_eq!(archive_url("https://catboy.best/", 5, true), "https://catboy.best/d/5n");
        assert_eq!(archive_url("https://catboy.best", 5, false), "https://catboy.best/d/5");
    }
}
