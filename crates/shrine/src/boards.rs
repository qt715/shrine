//! In-memory leaderboards: song select and map pages read these instead of querying SQLite.
//!
//! The database stays the record (`best_scores`, kept by triggers); a [`Board`] is a copy of one
//! map's `best_scores` for one mode and client, loaded on first use and dropped whenever a write
//! could change it. Every request for a hot map then costs a scan of a few small arrays instead
//! of an indexed join, a correlated `COUNT(*)` for the personal best, and a row decode per column.
//!
//! Layout: the fields every request scans (score, player, country, visibility) are separate
//! arrays, so a country filter or a rank lookup walks a handful of cache lines; what a stable
//! leaderboard row shows lives in a separate array that only the returned rows touch.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use dashmap::DashMap;
use parking_lot::RwLock;
use sqlx::{FromRow, Row, sqlite::SqliteRow};

use crate::scores::{STABLE, Scope, StableScoreRow};

/// Changes made by another process (`shrine user …` while the server runs) don't reach this
/// cache, so boards are reloaded at least this often.
const MAX_AGE: Duration = Duration::from_secs(60);
/// Loaded boards kept before the cache starts over; bounds memory on a server with many maps.
const MAX_BOARDS: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    md5: [u8; 16],
    mode: u8,
    stable: bool,
}

impl Key {
    fn new(md5: &str, mode: u8, client: &str) -> Option<Self> {
        let mut bytes = [0; 16];
        hex::decode_to_slice(md5, &mut bytes).ok()?;
        Some(Self { md5: bytes, mode, stable: client == STABLE })
    }
}

#[derive(Default)]
pub struct Boards {
    boards: DashMap<Key, Arc<Board>>,
    ranks: [RwLock<Option<Arc<PpRanks>>>; 4],
    rank_updates: tokio::sync::Mutex<()>,
    /// Bumped by every invalidation, so a board loaded while one happened isn't cached.
    generation: AtomicU64,
}

impl Boards {
    /// The board for a map, loading it on a miss. `None` when the checksum isn't an MD5 (the
    /// caller then queries SQLite as before).
    pub async fn get(&self, conn: &mut sqlx::SqliteConnection, md5: &str, mode: u8, client: &str) -> Result<Option<Arc<Board>>> {
        let Some(key) = Key::new(md5, mode, client) else { return Ok(None) };
        if let Some(board) = self.boards.get(&key)
            && board.loaded.elapsed() < MAX_AGE
        {
            return Ok(Some(board.clone()));
        }
        let generation = self.generation.load(Ordering::Acquire);
        let board = Arc::new(Board::load(conn, md5, mode, client).await?);
        if self.generation.load(Ordering::Acquire) == generation {
            if self.boards.len() >= MAX_BOARDS {
                self.boards.clear();
            }
            self.boards.insert(key, board.clone());
        }
        Ok(Some(board))
    }

    /// The pp ranking of one mode (0-3), loading it on a miss.
    pub async fn ranks<'e>(&self, db: impl sqlx::SqliteExecutor<'e>, mode: u8) -> Result<Arc<PpRanks>> {
        let slot = &self.ranks[usize::from(mode & 3)];
        if let Some(ranks) = &*slot.read()
            && ranks.loaded.elapsed() < MAX_AGE
        {
            return Ok(ranks.clone());
        }
        let generation = self.generation.load(Ordering::Acquire);
        let ranks = Arc::new(PpRanks::load(db, mode).await?);
        if self.generation.load(Ordering::Acquire) == generation {
            *slot.write() = Some(ranks.clone());
        }
        Ok(ranks)
    }

    /// After a score on this map, mode and client was stored or changed.
    pub fn invalidate(&self, md5: &str, mode: u8, client: &str) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Some(key) = Key::new(md5, mode, client) {
            self.boards.remove(&key);
        }
    }

    /// After `user`'s pp in `mode` may have changed: moves their entry in a loaded ranking
    /// instead of dropping it, since a reload decodes every ranked player and this only copies
    /// the arrays. Sets the entry from the database rather than applying a difference, so a
    /// ranking loaded meanwhile is left as it is.
    pub async fn update_rank(&self, db: &sqlx::SqlitePool, mode: u8, user: i64) -> Result<()> {
        let slot = &self.ranks[usize::from(mode & 3)];
        if slot.read().is_none() {
            return Ok(());
        }
        // One at a time: the last of two updates for the same player then reads the later pp.
        let _turn = self.rank_updates.lock().await;
        let row: Option<(f64, String, bool)> = sqlx::query_as(
            "SELECT s.pp, u.country, (u.privileges & 1) = 1 AND NOT u.is_bot FROM user_stats s JOIN users u ON u.id = s.user_id
             WHERE s.user_id = ? AND s.mode = ?",
        )
        .bind(user)
        .bind(i64::from(mode))
        .fetch_optional(db)
        .await?;
        let entry = row.and_then(|(pp, country, ranked)| (ranked && pp > 0.0).then(|| (pp, country_key(&country))));
        let mut slot = slot.write();
        // A load that read the database before this update must not replace the patched copy.
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Some(ranks) = slot.as_ref() {
            *slot = Some(Arc::new(ranks.with_player(user, entry)));
        }
        Ok(())
    }

    /// After a change that can touch any board or ranking: a player restricted, renamed,
    /// moved country or made a bot, or scores or statistics changed in bulk.
    pub fn clear(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.boards.clear();
        for slot in &self.ranks {
            *slot.write() = None;
        }
    }
}

/// Every ranked player's pp in one mode, best first: a global rank is a binary search, a
/// country rank a count over the players ahead. Players with no pp are left out (they have no
/// rank), as are restricted players and bots (they don't count towards anyone's).
pub struct PpRanks {
    loaded: Instant,
    pp: Box<[f64]>,
    country: Box<[u16]>,
    user: Box<[u32]>,
}

impl PpRanks {
    async fn load<'e>(db: impl sqlx::SqliteExecutor<'e>, mode: u8) -> Result<Self> {
        let rows: Vec<(f64, String, i64)> = sqlx::query_as(
            "SELECT s.pp, u.country, u.id FROM user_stats s JOIN users u ON u.id = s.user_id
             WHERE s.mode = ? AND s.pp > 0 AND (u.privileges & 1) = 1 AND NOT u.is_bot
             ORDER BY s.pp DESC",
        )
        .bind(i64::from(mode))
        .fetch_all(db)
        .await?;
        Ok(Self {
            loaded: Instant::now(),
            pp: rows.iter().map(|row| row.0).collect(),
            country: rows.iter().map(|row| country_key(&row.1)).collect(),
            user: rows.iter().map(|row| user_key(row.2)).collect(),
        })
    }

    /// A copy with `user`'s entry replaced by `entry` (pp, country key), or removed.
    fn with_player(&self, user: i64, entry: Option<(f64, u16)>) -> Self {
        let (mut pp, mut country, mut users) = (self.pp.to_vec(), self.country.to_vec(), self.user.to_vec());
        if let Some(i) = position(&users, user_key(user)) {
            pp.remove(i);
            country.remove(i);
            users.remove(i);
        }
        if let Some((value, key)) = entry {
            let at = pp.partition_point(|&p| p > value);
            pp.insert(at, value);
            country.insert(at, key);
            users.insert(at, user_key(user));
        }
        Self { loaded: self.loaded, pp: pp.into(), country: country.into(), user: users.into() }
    }

    /// Ranked players ahead of a player with `pp`.
    fn ahead(&self, pp: f64) -> usize {
        self.pp.partition_point(|&p| p > pp)
    }

    /// One more than the ranked players with strictly more pp (ties share a rank).
    pub fn global(&self, pp: f64) -> i64 {
        self.ahead(pp) as i64 + 1
    }

    /// [`Self::global`] among the players of `country`.
    pub fn country(&self, pp: f64, country: &str) -> i64 {
        let want = country_key(country);
        let ahead = &self.country[..self.ahead(pp)];
        let (chunks, rest) = ahead.as_chunks::<16>();
        let hits: u32 = chunks.iter().map(|lanes| mask16(lanes, |k| k == want).count_ones()).sum();
        i64::from(hits) + rest.iter().filter(|&&k| k == want).count() as i64 + 1
    }
}

/// One map's best score per player for one mode and client, best first (score descending, then
/// the earlier score). Bots are left out; restricted players are kept for their own personal
/// best but never shown to others.
pub struct Board {
    loaded: Instant,
    score: Box<[i64]>,
    /// Who may see entry `i` and where it's from, in two bytes: the country code's ASCII bytes
    /// (never zero), or 0 for a restricted player. One array answers both the global tab
    /// (`!= 0`) and a country tab (`== code`), 32 entries per cache line.
    key: Box<[u16]>,
    user: Box<[u32]>,
    /// `visible_before[i]`: visible entries ahead of entry `i`, for ranks without a scan.
    visible_before: Box<[u32]>,
    id: Box<[i64]>,
    /// Stable's leaderboard line for every entry, rendered at load:
    /// `text[start..rank_at]` + rank + `text[rank_at..end]`.
    text: Box<str>,
    spans: Box<[[u32; 3]]>,
}

struct Loaded {
    row: StableScoreRow,
    country: String,
    visible: bool,
}

impl<'r> FromRow<'r, SqliteRow> for Loaded {
    fn from_row(row: &'r SqliteRow) -> std::result::Result<Self, sqlx::Error> {
        Ok(Self { row: StableScoreRow::from_row(row)?, country: row.try_get(15)?, visible: row.try_get(16)? })
    }
}

fn country_key(code: &str) -> u16 {
    let code = code.as_bytes();
    u16::from_le_bytes([code.first().copied().unwrap_or(b'X'), code.get(1).copied().unwrap_or(b'X')])
}

/// Bit `j` of the result is `hit(lanes[j])`. Fixed-width lanes with no early exit, so the
/// compiler emits one vector compare and a move-mask instead of 16 branches.
#[inline(always)]
fn mask16(lanes: &[u16; 16], hit: impl Fn(u16) -> bool) -> u32 {
    let mut mask = 0;
    for (j, &lane) in lanes.iter().enumerate() {
        mask |= u32::from(hit(lane)) << j;
    }
    mask
}

#[inline(always)]
fn mask8(lanes: &[u32; 8], hit: impl Fn(u32) -> bool) -> u32 {
    let mut mask = 0;
    for (j, &lane) in lanes.iter().enumerate() {
        mask |= u32::from(hit(lane)) << j;
    }
    mask
}

/// A user id as stored in the boards' `u32` arrays. Ids beyond u32 can't occur (SQLite rowids
/// handed out one by one); one that did would only never be found.
fn user_key(id: i64) -> u32 {
    u32::try_from(id).unwrap_or(u32::MAX)
}

/// Index of the first `target` in `users`, eight lanes per compare.
fn position(users: &[u32], target: u32) -> Option<usize> {
    let (chunks, rest) = users.as_chunks::<8>();
    chunks
        .iter()
        .enumerate()
        .find_map(|(c, lanes)| {
            let mask = mask8(lanes, |u| u == target);
            (mask != 0).then(|| c * 8 + mask.trailing_zeros() as usize)
        })
        .or_else(|| rest.iter().position(|&u| u == target).map(|j| chunks.len() * 8 + j))
}

impl Board {
    async fn load(conn: &mut sqlx::SqliteConnection, md5: &str, mode: u8, client: &str) -> Result<Self> {
        let rows: Vec<Loaded> = sqlx::query_as(
            "SELECT s.id, u.username, s.score, s.max_combo, s.n50, s.n100, s.n300, s.nmiss, s.nkatu, s.ngeki, s.perfect, s.mods,
                    s.user_id, s.created_at, s.has_replay, u.country, (u.privileges & 1) = 1
             FROM best_scores b JOIN users u ON u.id = b.user_id JOIN scores s ON s.id = b.score_id
             WHERE b.beatmap_md5 = ? AND b.mode = ? AND b.client = ? AND NOT u.is_bot
             ORDER BY b.score DESC, b.score_id ASC",
        )
        .bind(md5)
        .bind(i64::from(mode))
        .bind(client)
        .fetch_all(&mut *conn)
        .await?;
        Ok(Self::from_rows(rows))
    }

    fn from_rows(rows: Vec<Loaded>) -> Self {
        let n = rows.len();
        let mut score = Vec::with_capacity(n);
        let mut key = Vec::with_capacity(n);
        let mut user = Vec::with_capacity(n);
        let mut visible_before = Vec::with_capacity(n);
        let mut id = Vec::with_capacity(n);
        let mut text = String::with_capacity(n * 72);
        let mut spans = Vec::with_capacity(n);
        let mut seen = 0u32;
        for loaded in rows {
            let row = &loaded.row;
            score.push(row.score);
            key.push(if loaded.visible { country_key(&loaded.country) } else { 0 });
            user.push(user_key(row.user_id));
            visible_before.push(seen);
            seen += u32::from(loaded.visible);
            id.push(row.id);
            let start = text.len() as u32;
            crate::scores::write_stable_line_head(&mut text, row);
            let rank_at = text.len() as u32;
            crate::scores::write_stable_line_tail(&mut text, row);
            spans.push([start, rank_at, text.len() as u32]);
        }
        Self {
            loaded: Instant::now(),
            score: score.into(),
            key: key.into(),
            user: user.into(),
            visible_before: visible_before.into(),
            id: id.into(),
            text: text.into(),
            spans: spans.into(),
        }
    }

    /// Positions of the first `limit` entries others may see in `scope` (global or country).
    /// `None` for scopes boards don't serve (mods, friends).
    pub fn top(&self, scope: &Scope, limit: usize) -> Option<Vec<usize>> {
        let want = match scope {
            Scope::Global => None,
            Scope::Country(code) => Some(country_key(code)),
            Scope::Mods(_) | Scope::Friends(_) => return None,
        };
        let hit = |k: u16| match want {
            None => k != 0,
            Some(w) => k == w,
        };
        let mut out = Vec::with_capacity(limit.min(self.key.len()));
        let (chunks, rest) = self.key.as_chunks::<16>();
        for (c, lanes) in chunks.iter().enumerate() {
            let mut mask = mask16(lanes, hit);
            while mask != 0 {
                if out.len() == limit {
                    return Some(out);
                }
                out.push(c * 16 + mask.trailing_zeros() as usize);
                mask &= mask - 1;
            }
        }
        let base = chunks.len() * 16;
        out.extend(rest.iter().enumerate().filter(|&(_, &k)| hit(k)).map(|(j, _)| base + j));
        out.truncate(limit);
        Some(out)
    }

    /// The player's entry and its global rank: one more than the visible players with a
    /// strictly higher score (ties share a rank).
    pub fn personal_best(&self, user_id: i64) -> Option<(usize, i64)> {
        let i = position(&self.user, u32::try_from(user_id).ok()?)?;
        let above = self.score.partition_point(|&s| s > self.score[i]);
        Some((i, i64::from(self.visible_before[above]) + 1))
    }

    pub fn id(&self, i: usize) -> i64 {
        self.id[i]
    }

    /// Appends entry `i`'s stable leaderboard line with `rank`.
    pub fn write_stable_line(&self, out: &mut String, i: usize, rank: i64) {
        let [start, rank_at, end] = self.spans[i].map(|x| x as usize);
        out.push_str(&self.text[start..rank_at]);
        out.push_str(itoa::Buffer::new().format(rank));
        out.push_str(&self.text[rank_at..end]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scores;

    /// Random players (some restricted, some bots, several countries) with random scores, ties
    /// included, on a few maps and both clients; every board answer must equal the SQL one.
    #[tokio::test]
    async fn boards_match_sql_leaderboards() {
        let mut config = crate::config::Config::example();
        config.data_dir = std::env::temp_dir().join(format!("shrine-test-boards-{}", uuid::Uuid::new_v4()));
        let app = crate::state::App::new(config).await.unwrap();
        let maps = ["0123456789abcdef0123456789abcdef", "fedcba9876543210fedcba9876543210"];
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for id in 2..60 {
            let privileges = if next(8) == 0 { 0 } else { 1 };
            let bot = next(15) == 0;
            let country = ["DE", "JP", "US"][next(3) as usize];
            sqlx::query("INSERT INTO users (id, username, username_safe, email, password_hash, country, privileges, is_bot, created_at, last_seen) VALUES (?, ?, ?, ?, '*', ?, ?, ?, 0, 0)")
                .bind(id).bind(format!("P{id}")).bind(format!("p{id}")).bind(format!("{id}@x")).bind(country).bind(privileges).bind(bot)
                .execute(&app.db).await.unwrap();
        }
        let insert = async |user: i64, md5: &str, client: &str, score: i64, passed: bool| {
            sqlx::query("INSERT INTO scores (user_id, beatmap_id, beatmap_md5, mode, client, score, max_combo, n300, n100, n50, ngeki, nkatu, nmiss, mods, accuracy, grade, perfect, passed, pp, has_replay, unranked, client_version, created_at)
                         VALUES (?, 1, ?, 0, ?, ?, 100, 50, 2, 1, 0, 0, 3, 8, 0.97, 'A', 0, ?, 10, 1, 0, '', ?)")
                .bind(user).bind(md5).bind(client).bind(score).bind(passed).bind(score % 1000)
                .execute(&app.db).await.unwrap();
        };
        for _ in 0..600 {
            let user = 2 + next(58) as i64;
            // Few distinct values, so ties happen.
            let score = 1000 * (1 + next(40) as i64);
            insert(user, maps[next(2) as usize], ["stable", "lazer"][next(2) as usize], score, next(6) != 0).await;
        }

        let check = async || {
            let mut conn = app.db.acquire().await.unwrap();
            for md5 in maps {
                for client in ["stable", "lazer"] {
                    let board = app.boards.get(&mut conn, md5, 0, client).await.unwrap().unwrap();
                    for scope in [Scope::Global, Scope::Country("DE".into()), Scope::Country("JP".into())] {
                        for limit in [5, 50] {
                            let sql = scores::leaderboard_sql(&mut conn, md5, 0, client, &scope, limit).await.unwrap();
                            let ids: Vec<i64> = board.top(&scope, limit as usize).unwrap().into_iter().map(|i| board.id(i)).collect();
                            assert_eq!(ids, sql.iter().map(|s| s.id).collect::<Vec<_>>(), "{md5} {client} {scope:?} {limit}");
                            // Rows read by fastdb decode exactly as sqlx decodes them.
                            let fast = scores::leaderboard_conn(&app, &mut conn, md5, 0, client, &scope, limit).await.unwrap();
                            assert_eq!(format!("{fast:?}"), format!("{sql:?}"));
                        }
                    }
                    for user in 2..60 {
                        let sql = scores::personal_best_sql(&mut conn, md5, 0, client, user, None).await.unwrap();
                        let mem = board.personal_best(user).map(|(i, rank)| (board.id(i), rank));
                        assert_eq!(mem, sql.map(|(s, rank)| (s.id, rank)), "{md5} {client} user {user}");
                    }
                    if client == "stable" {
                        // The pre-rendered lines must be byte for byte what the SQL rows render to.
                        for (scope, user) in [(Scope::Global, 5), (Scope::Country("US".into()), 7), (Scope::Global, 999)] {
                            let (count, body) = scores::stable_getscores(&app, md5, 0, &scope, user, 50).await.unwrap();
                            let (rows, pb) = scores::stable_getscores_sql(&mut conn, md5, 0, &scope, user, 50).await.unwrap();
                            let mut expected = String::new();
                            if let Some((row, rank)) = &pb {
                                scores::write_stable_line(&mut expected, row, *rank);
                            }
                            expected.push('\n');
                            for (rank, row) in rows.iter().enumerate() {
                                scores::write_stable_line(&mut expected, row, rank as i64 + 1);
                                expected.push('\n');
                            }
                            assert_eq!((count, body), (rows.len(), expected), "{md5} {scope:?} user {user}");
                        }
                    }
                }
            }
        };
        check().await;

        // A better score replaces a player's entry once the board is invalidated.
        insert(5, maps[0], "stable", 999_999, true).await;
        app.boards.invalidate(maps[0], 0, "stable");
        check().await;
        // Restricting a player hides them from everyone but themselves.
        sqlx::query("UPDATE users SET privileges = 0 WHERE id = 5").execute(&app.db).await.unwrap();
        app.boards.clear();
        check().await;
    }
}

#[cfg(test)]
mod rank_tests {
    /// Random pp (ties included) for players of several countries, some restricted or bots;
    /// every global and country rank must equal the SQL count it replaced.
    #[tokio::test]
    async fn ranks_match_sql_counts() {
        let mut config = crate::config::Config::example();
        config.data_dir = std::env::temp_dir().join(format!("shrine-test-ranks-{}", uuid::Uuid::new_v4()));
        let app = crate::state::App::new(config).await.unwrap();
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for id in 2..400 {
            let country = ["DE", "JP", "US", "PL"][next(4) as usize];
            sqlx::query("INSERT INTO users (id, username, username_safe, email, password_hash, country, privileges, is_bot, created_at, last_seen) VALUES (?, ?, ?, ?, '*', ?, ?, ?, 0, 0)")
                .bind(id).bind(format!("P{id}")).bind(format!("p{id}")).bind(format!("{id}@x")).bind(country)
                .bind(i64::from(next(10) != 0)).bind(next(20) == 0)
                .execute(&app.db).await.unwrap();
            // Few distinct values, so ties happen; some players have none.
            sqlx::query("INSERT INTO user_stats (user_id, mode, pp) VALUES (?, 0, ?)")
                .bind(id)
                .bind(next(60) as f64 * 12.5)
                .execute(&app.db)
                .await
                .unwrap();
        }
        let check = async || {
            let ranks = app.boards.ranks(&app.db, 0).await.unwrap();
            let players: Vec<(i64, f64, String, bool)> = sqlx::query_as(
                "SELECT s.user_id, s.pp, u.country, u.is_bot FROM user_stats s JOIN users u ON u.id = s.user_id WHERE s.mode = 0 AND s.pp > 0",
            )
            .fetch_all(&app.db)
            .await
            .unwrap();
            for (id, pp, country, bot) in players {
                let (global, local): (i64, i64) = sqlx::query_as(
                    "SELECT COUNT(*) + 1, COUNT(*) FILTER (WHERE u.country = ?2) + 1 FROM user_stats s JOIN users u ON u.id = s.user_id
                     WHERE s.mode = 0 AND s.pp > ?1 AND (u.privileges & 1) = 1 AND NOT u.is_bot",
                )
                .bind(pp)
                .bind(&country)
                .fetch_one(&app.db)
                .await
                .unwrap();
                assert_eq!((ranks.global(pp), ranks.country(pp, &country)), (global, local), "player {id} pp {pp} {country}");
                // Bots get no statistics at all.
                let stats = crate::scoring::load_mode_stats(&app, id, 0).await.unwrap();
                assert_eq!(stats.rank, if bot { 0 } else { global });
            }
        };
        check().await;
        // Moves up, drops out (no pp left) and comes in (first pp), each patched in place.
        sqlx::query("UPDATE user_stats SET pp = 10000 WHERE user_id IN (7, 8, 9)").execute(&app.db).await.unwrap();
        sqlx::query("UPDATE user_stats SET pp = 0 WHERE user_id = 10").execute(&app.db).await.unwrap();
        sqlx::query(
            "UPDATE user_stats SET pp = 777 WHERE user_id IN (SELECT user_id FROM user_stats WHERE pp = 0 AND user_id <> 10 LIMIT 1)",
        )
        .execute(&app.db)
        .await
        .unwrap();
        let before = app.boards.ranks(&app.db, 0).await.unwrap();
        for user in 2..400 {
            app.boards.update_rank(&app.db, 0, user).await.unwrap();
        }
        // Still the patched copy, not a reload.
        assert_eq!(app.boards.ranks(&app.db, 0).await.unwrap().loaded, before.loaded);
        check().await;
        sqlx::query("UPDATE users SET privileges = 0 WHERE id = 7").execute(&app.db).await.unwrap();
        app.boards.clear();
        check().await;
    }
}
