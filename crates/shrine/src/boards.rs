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

    /// After a score on this map, mode and client was stored or changed.
    pub fn invalidate(&self, md5: &str, mode: u8, client: &str) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Some(key) = Key::new(md5, mode, client) {
            self.boards.remove(&key);
        }
    }

    /// After a change that can touch any board: a player restricted, renamed, moved country or
    /// made a bot, or scores changed in bulk.
    pub fn clear(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.boards.clear();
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
            // Ids beyond u32 can't occur (SQLite rowids handed out one by one); one that did
            // would only never match a personal-best lookup.
            user.push(u32::try_from(row.user_id).unwrap_or(u32::MAX));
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
        let target = u32::try_from(user_id).ok()?;
        let (chunks, rest) = self.user.as_chunks::<8>();
        let i = chunks
            .iter()
            .enumerate()
            .find_map(|(c, lanes)| {
                let mask = mask8(lanes, |u| u == target);
                (mask != 0).then(|| c * 8 + mask.trailing_zeros() as usize)
            })
            .or_else(|| rest.iter().position(|&u| u == target).map(|j| chunks.len() * 8 + j))?;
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
