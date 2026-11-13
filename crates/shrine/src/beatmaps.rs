//! Beatmap metadata and `.osu` files, fetched from an osu!api v2 shaped
//! mirror and cached in the database / data directory.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use dashmap::DashMap;
use serde_json::Value;
use sqlx::{AssertSqlSafe, FromRow, SqlitePool};

use crate::config::{BeatmapConfig, Config};
use crate::crypto::md5_hex;
use crate::online::now;

/// osu!api v2 ranked status values.
pub mod status {
    pub const PENDING: i64 = 0;
    pub const RANKED: i64 = 1;
    pub const APPROVED: i64 = 2;
    pub const QUALIFIED: i64 = 3;
    pub const LOVED: i64 = 4;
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

    fn is_frozen(&self) -> bool {
        matches!(self.status, status::RANKED | status::APPROVED | status::LOVED)
    }
}

pub struct Beatmaps {
    db: SqlitePool,
    pub http: reqwest::Client,
    pub mirror: String,
    osu_dir: PathBuf,
    refresh_secs: i64,
    /// Lookups that recently 404'd, to avoid hammering the mirror from song select.
    missing: DashMap<String, Instant>,
    /// Serialises fetches per key so concurrent requests share one download.
    inflight: DashMap<String, Arc<tokio::sync::Mutex<()>>>,
}

const NEGATIVE_TTL: Duration = Duration::from_secs(600);

impl Beatmaps {
    pub fn new(db: SqlitePool, http: reqwest::Client, config: &Config) -> Self {
        Self {
            db,
            http,
            mirror: config.beatmaps.mirror.trim_end_matches('/').to_owned(),
            osu_dir: config.data_path("osu"),
            refresh_secs: config.beatmaps.unranked_refresh_secs,
            missing: DashMap::new(),
            inflight: DashMap::new(),
        }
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
        Ok(sqlx::query_as(AssertSqlSafe(query.as_str())).bind(key).fetch_optional(&self.db).await?)
    }

    pub async fn by_md5(&self, md5: &str) -> Result<Option<Beatmap>> {
        if md5.len() != 32 {
            return Ok(None);
        }
        let md5 = md5.to_ascii_lowercase();
        self.cached("md5", &md5, async || self.lookup_set_id(&format!("api/v2/md5/{md5}")).await).await
    }

    pub async fn by_id(&self, id: i64) -> Result<Option<Beatmap>> {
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
    pub async fn set_json(&self, set_id: i64) -> Result<Option<Value>> {
        let row: Option<(String, i64)> =
            sqlx::query_as("SELECT data, fetched_at FROM beatmapsets WHERE id = ?").bind(set_id).fetch_optional(&self.db).await?;
        if let Some((data, fetched_at)) = &row {
            let json: Value = serde_json::from_str(data)?;
            let frozen = matches!(json["ranked"].as_i64(), Some(status::RANKED | status::APPROVED | status::LOVED));
            if frozen || now() - fetched_at < self.refresh_secs {
                return Ok(Some(json));
            }
        }
        match self.fetch_set(set_id).await {
            Ok(json) => Ok(json),
            Err(e) if row.is_some() => {
                tracing::warn!("refreshing beatmapset {set_id} failed, serving cached data: {e:#}");
                Ok(Some(serde_json::from_str(&row.unwrap().0)?))
            }
            Err(e) => Err(e),
        }
    }

    async fn get_json(&self, path: &str) -> Result<Option<Value>> {
        let url = format!("{}/{path}", self.mirror);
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
            // A re-uploaded difficulty keeps its id but changes md5; the old
            // md5 row must go or the UNIQUE(md5) of another id could collide.
            sqlx::query("DELETE FROM beatmaps WHERE md5 = ? AND id != ?").bind(md5).bind(id).execute(&mut *tx).await?;
            sqlx::query(
                "INSERT INTO beatmaps (id, set_id, md5, status, mode, artist, title, version, creator, filename, total_length, max_combo, bpm, cs, ar, od, hp, stars, last_update, fetched_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(id) DO UPDATE SET set_id = excluded.set_id, md5 = excluded.md5, status = excluded.status, mode = excluded.mode,
                   artist = excluded.artist, title = excluded.title, version = excluded.version, creator = excluded.creator, filename = excluded.filename,
                   total_length = excluded.total_length, max_combo = excluded.max_combo, bpm = excluded.bpm, cs = excluded.cs, ar = excluded.ar,
                   od = excluded.od, hp = excluded.hp, stars = excluded.stars, last_update = excluded.last_update, fetched_at = excluded.fetched_at",
            )
            .bind(id)
            .bind(set_id)
            .bind(md5)
            .bind(b["ranked"].as_i64().unwrap_or(status::PENDING))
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
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(Some(set))
    }

    /// Path to the verified `.osu` file for `map`, downloading it if needed.
    pub async fn osu_file(&self, map: &Beatmap) -> Result<PathBuf> {
        let path = self.osu_dir.join(format!("{}.osu", map.id));
        if let Ok(data) = tokio::fs::read(&path).await
            && md5_hex(&data) == map.md5
        {
            return Ok(path);
        }
        let url = format!("{}/osu/{}", self.mirror, map.id);
        let resp = self.http.get(&url).send().await.with_context(|| format!("GET {url}"))?.error_for_status()?;
        let data = resp.bytes().await?;
        if md5_hex(&data) != map.md5 {
            bail!("mirror returned a .osu for beatmap {} that does not match md5 {}", map.id, map.md5);
        }
        let tmp = path.with_extension("osu.tmp");
        tokio::fs::write(&tmp, &data).await?;
        tokio::fs::rename(&tmp, &path).await?;
        Ok(path)
    }

    pub async fn add_play(&self, map_id: i64, passed: bool) -> Result<()> {
        sqlx::query("UPDATE beatmaps SET plays = plays + 1, passes = passes + ? WHERE id = ?")
            .bind(i64::from(passed))
            .bind(map_id)
            .execute(&self.db)
            .await?;
        Ok(())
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
        Ok(json.as_array().cloned().unwrap_or_default())
    }

    pub async fn search_lazer(&self, params: &[(String, String)], offset: i64, limit: i64) -> Result<Vec<Value>> {
        let mut url = reqwest::Url::parse(&format!("{}/api/v2/search", self.mirror))?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("offset", &offset.max(0).to_string()).append_pair("limit", &limit.to_string());
            if !params.iter().any(|(key, _)| key == "s") {
                query.append_pair("status", "1,2,3,4");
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
                            "leaderboard" => Some("1,2,3,4"),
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
        response.as_array().cloned().ok_or_else(|| anyhow::anyhow!("Mirror returned a non-array search response"))
    }

    /// Stream archives through Shrine, avoiding client trusted-domain restrictions.
    pub async fn download(&self, set_id: i64, no_video: bool, fallbacks: &[String]) -> axum::response::Response {
        use axum::response::IntoResponse;
        for mirror in std::iter::once(&self.mirror).chain(fallbacks) {
            let base = mirror.trim_end_matches('/');
            let url = if base.contains("nerinyan") {
                format!("{base}/d/{set_id}?noVideo={}", u8::from(no_video))
            } else {
                format!("{base}/d/{set_id}{}", if no_video { "n" } else { "" })
            };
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
}
