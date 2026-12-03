//! Score storage, submission bookkeeping and leaderboards shared by both clients.

use anyhow::Result;
use sqlx::{AssertSqlSafe, FromRow, Row, SqlitePool, sqlite::SqliteRow};

use crate::fastdb;

use crate::beatmaps::Beatmap;
use crate::online::{ModeStats, now};
use crate::scoring::{self, Hits};
use crate::state::AppState;

pub const STABLE: &str = "stable";
pub const LAZER: &str = "lazer";

#[derive(Debug, Clone)]
#[allow(dead_code, reason = "mirrors the scores table")]
pub struct ScoreRow {
    pub id: i64,
    pub user_id: i64,
    pub beatmap_id: i64,
    pub beatmap_md5: String,
    pub mode: i64,
    pub client: String,
    pub score: i64,
    pub max_combo: i64,
    pub n300: i64,
    pub n100: i64,
    pub n50: i64,
    pub ngeki: i64,
    pub nkatu: i64,
    pub nmiss: i64,
    pub mods: i64,
    pub mods_json: Option<String>,
    pub statistics_json: Option<String>,
    pub max_statistics_json: Option<String>,
    pub accuracy: f64,
    pub grade: String,
    pub perfect: bool,
    pub passed: bool,
    pub pp: f64,
    pub has_replay: bool,
    pub unranked: bool,
    pub client_version: String,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub checksum: Option<String>,
    pub username: String,
    pub country: String,
}

/// Positional column reads, so one decoder serves sqlx rows and [`fastdb`] rows.
trait Columns {
    type Error;
    fn int(&self, i: usize) -> Result<i64, Self::Error>;
    fn real(&self, i: usize) -> Result<f64, Self::Error>;
    fn text(&self, i: usize) -> Result<String, Self::Error>;
    fn opt_int(&self, i: usize) -> Result<Option<i64>, Self::Error>;
    fn opt_text(&self, i: usize) -> Result<Option<String>, Self::Error>;
    fn bool(&self, i: usize) -> Result<bool, Self::Error> {
        self.int(i).map(|v| v != 0)
    }
}

impl Columns for SqliteRow {
    type Error = sqlx::Error;
    fn int(&self, i: usize) -> Result<i64, sqlx::Error> {
        self.try_get(i)
    }
    fn real(&self, i: usize) -> Result<f64, sqlx::Error> {
        self.try_get(i)
    }
    fn bool(&self, i: usize) -> Result<bool, sqlx::Error> {
        self.try_get(i)
    }
    fn text(&self, i: usize) -> Result<String, sqlx::Error> {
        self.try_get(i)
    }
    fn opt_int(&self, i: usize) -> Result<Option<i64>, sqlx::Error> {
        self.try_get(i)
    }
    fn opt_text(&self, i: usize) -> Result<Option<String>, sqlx::Error> {
        self.try_get(i)
    }
}

impl Columns for fastdb::Row<'_> {
    type Error = anyhow::Error;
    fn int(&self, i: usize) -> Result<i64> {
        Ok(fastdb::Row::int(self, i as i32))
    }
    fn real(&self, i: usize) -> Result<f64> {
        Ok(fastdb::Row::real(self, i as i32))
    }
    fn text(&self, i: usize) -> Result<String> {
        fastdb::Row::text(self, i as i32).map(str::to_owned)
    }
    fn opt_int(&self, i: usize) -> Result<Option<i64>> {
        Ok(fastdb::Row::opt_int(self, i as i32))
    }
    fn opt_text(&self, i: usize) -> Result<Option<String>> {
        Ok(fastdb::Row::opt_text(self, i as i32)?.map(str::to_owned))
    }
}

impl ScoreRow {
    /// Positional reads match `SELECT s.*, u.username, u.country` and avoid 31 column-name
    /// HashMap lookups per decoded row.
    fn decode<C: Columns>(row: &C) -> Result<Self, C::Error> {
        Ok(Self {
            id: row.int(0)?,
            user_id: row.int(1)?,
            beatmap_id: row.int(2)?,
            beatmap_md5: row.text(3)?,
            mode: row.int(4)?,
            client: row.text(5)?,
            score: row.int(6)?,
            max_combo: row.int(7)?,
            n300: row.int(8)?,
            n100: row.int(9)?,
            n50: row.int(10)?,
            ngeki: row.int(11)?,
            nkatu: row.int(12)?,
            nmiss: row.int(13)?,
            mods: row.int(14)?,
            mods_json: row.opt_text(15)?,
            statistics_json: row.opt_text(16)?,
            max_statistics_json: row.opt_text(17)?,
            accuracy: row.real(18)?,
            grade: row.text(19)?,
            perfect: row.bool(20)?,
            passed: row.bool(21)?,
            pp: row.real(22)?,
            has_replay: row.bool(23)?,
            unranked: row.bool(24)?,
            client_version: row.text(25)?,
            created_at: row.int(26)?,
            started_at: row.opt_int(27)?,
            checksum: row.opt_text(28)?,
            username: row.text(29)?,
            country: row.text(30)?,
        })
    }

    /// Every row of a `SELECT s.*, u.username, u.country …` query, read with [`fastdb`].
    pub fn query(app: &AppState, sql: &'static str, args: &[fastdb::Arg<'_>]) -> Result<Vec<Self>> {
        app.reader.query(sql, args, |row| Self::decode(row))
    }
}

impl<'r> FromRow<'r, SqliteRow> for ScoreRow {
    fn from_row(row: &'r SqliteRow) -> std::result::Result<Self, sqlx::Error> {
        Self::decode(row)
    }
}

/// Narrow projection of a score for stable's `getscores` wire format (avoids decoding unused
/// text/JSON columns on every leaderboard row).
#[derive(Debug, Clone)]
pub struct StableScoreRow {
    pub id: i64,
    pub username: String,
    pub score: i64,
    pub max_combo: i64,
    pub n50: i64,
    pub n100: i64,
    pub n300: i64,
    pub nmiss: i64,
    pub nkatu: i64,
    pub ngeki: i64,
    pub perfect: bool,
    pub mods: i64,
    pub user_id: i64,
    pub created_at: i64,
    pub has_replay: bool,
}

impl<'r> FromRow<'r, SqliteRow> for StableScoreRow {
    fn from_row(row: &'r SqliteRow) -> std::result::Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get(0)?,
            username: row.try_get(1)?,
            score: row.try_get(2)?,
            max_combo: row.try_get(3)?,
            n50: row.try_get(4)?,
            n100: row.try_get(5)?,
            n300: row.try_get(6)?,
            nmiss: row.try_get(7)?,
            nkatu: row.try_get(8)?,
            ngeki: row.try_get(9)?,
            perfect: row.try_get(10)?,
            mods: row.try_get(11)?,
            user_id: row.try_get(12)?,
            created_at: row.try_get(13)?,
            has_replay: row.try_get(14)?,
        })
    }
}

struct StablePersonalBestRow {
    score: StableScoreRow,
    pb_rank: i64,
}

impl<'r> FromRow<'r, SqliteRow> for StablePersonalBestRow {
    fn from_row(row: &'r SqliteRow) -> std::result::Result<Self, sqlx::Error> {
        Ok(Self { score: StableScoreRow::from_row(row)?, pb_rank: row.try_get(15)? })
    }
}

const SELECT_STABLE: &str = "SELECT s.id, u.username, s.score, s.max_combo, s.n50, s.n100, s.n300, s.nmiss, s.nkatu, s.ngeki, s.perfect, s.mods, s.user_id, s.created_at, s.has_replay";

const SELECT: &str = "SELECT s.*, u.username, u.country FROM scores s JOIN users u ON u.id = s.user_id";

pub struct NewScore {
    pub user_id: i64,
    pub mode: u8,
    pub client: &'static str,
    pub score: i64,
    pub max_combo: i64,
    pub hits: Hits,
    pub mods: u32,
    pub mods_json: Option<serde_json::Value>,
    pub statistics: Option<std::collections::HashMap<String, u32>>,
    pub max_statistics: Option<std::collections::HashMap<String, u32>>,
    pub accuracy: f64,
    pub grade: String,
    pub perfect: bool,
    pub passed: bool,
    pub unranked: bool,
    pub client_version: String,
    pub checksum: Option<String>,
    pub started_at: Option<i64>,
    /// Seconds of the map played, for playtime statistics.
    pub playtime: i64,
}

pub struct Submitted {
    pub id: i64,
    pub pp: f64,
    pub previous_best: Option<(ScoreRow, i64)>,
    pub new_best: Option<(ScoreRow, i64)>,
    pub stats_before: ModeStats,
    pub stats_after: ModeStats,
}

/// Leaderboard filter.
#[derive(Debug, Clone)]
pub enum Scope {
    Global,
    Mods(u32),
    Friends(i64),
    Country(String),
}

fn scope_sql(scope: &Scope, alias: &str) -> (&'static str, Option<String>) {
    match scope {
        Scope::Global => ("", None),
        Scope::Mods(m) => (" AND s.mods = ?", Some(m.to_string())),
        Scope::Friends(uid) => {
            if alias == "b" {
                (" AND (b.user_id = ?1x OR b.user_id IN (SELECT friend_id FROM friends WHERE user_id = ?1x))", Some(uid.to_string()))
            } else {
                (" AND (s.user_id = ?1x OR s.user_id IN (SELECT friend_id FROM friends WHERE user_id = ?1x))", Some(uid.to_string()))
            }
        }
        Scope::Country(c) => (" AND u.country = ?", Some(c.clone())),
    }
}

/// Best score per user on a beatmap for one client family, ordered by score.
#[cfg(test)]
pub async fn leaderboard(db: &SqlitePool, md5: &str, mode: u8, client: &str, scope: &Scope, limit: i64) -> Result<Vec<ScoreRow>> {
    let mut conn = db.acquire().await?;
    leaderboard_sql(&mut conn, md5, mode, client, scope, limit).await
}

/// [`leaderboard_sql`], answered from the in-memory board where it covers the scope.
pub async fn leaderboard_conn(
    app: &AppState,
    conn: &mut sqlx::SqliteConnection,
    md5: &str,
    mode: u8,
    client: &str,
    scope: &Scope,
    limit: i64,
) -> Result<Vec<ScoreRow>> {
    if let Some(board) = app.boards.get(conn, md5, mode, client).await?
        && let Some(top) = board.top(scope, limit.max(0) as usize)
    {
        let ids: Vec<i64> = top.into_iter().map(|i| board.id(i)).collect();
        return rows_by_id(app, &ids);
    }
    leaderboard_sql(conn, md5, mode, client, scope, limit).await
}

/// Full rows for `ids`, in that order (ids no longer stored are skipped): one primary-key
/// lookup each on a single connection, which also keeps the order without a sort.
fn rows_by_id(app: &AppState, ids: &[i64]) -> Result<Vec<ScoreRow>> {
    const BY_ID: &str = "SELECT s.*, u.username, u.country FROM scores s JOIN users u ON u.id = s.user_id WHERE s.id = ?1";
    app.reader.with(|conn| {
        let mut rows = Vec::with_capacity(ids.len());
        for &id in ids {
            rows.extend(conn.query(BY_ID, &[fastdb::Arg::Int(id)], |row| ScoreRow::decode(row))?);
        }
        Ok(rows)
    })
}

pub async fn leaderboard_sql(
    conn: &mut sqlx::SqliteConnection,
    md5: &str,
    mode: u8,
    client: &str,
    scope: &Scope,
    limit: i64,
) -> Result<Vec<ScoreRow>> {
    if matches!(scope, Scope::Mods(_)) {
        let (filter, arg) = scope_sql(scope, "s");
        let sql = format!(
            "SELECT * FROM (
                {SELECT}, ROW_NUMBER() OVER (PARTITION BY s.user_id ORDER BY s.score DESC, s.id) AS rn
                FROM scores s JOIN users u ON u.id = s.user_id
                WHERE s.beatmap_md5 = ? AND s.mode = ? AND s.client = ? AND s.passed = 1 AND s.unranked = 0 AND (u.privileges & 1) = 1 AND NOT u.is_bot{filter}
             ) WHERE rn = 1 ORDER BY score DESC, id LIMIT ?",
            SELECT = "SELECT s.*, u.username, u.country"
        );
        let mut q = sqlx::query_as::<_, ScoreRow>(AssertSqlSafe(sql)).bind(md5).bind(i64::from(mode)).bind(client);
        if let Some(a) = &arg {
            q = q.bind(a);
        }
        return Ok(q.bind(limit).fetch_all(&mut *conn).await?);
    }
    let (filter, arg) = scope_sql(scope, "b");
    let filter = filter.replace("?1x", "?");
    let sql = format!(
        "SELECT s.*, u.username, u.country
         FROM best_scores b
         JOIN users u ON u.id = b.user_id
         JOIN scores s ON s.id = b.score_id
         WHERE b.beatmap_md5 = ? AND b.mode = ? AND b.client = ? AND (u.privileges & 1) = 1 AND NOT u.is_bot{filter}
         ORDER BY b.score DESC, b.score_id ASC
         LIMIT ?"
    );
    let mut q = sqlx::query_as::<_, ScoreRow>(AssertSqlSafe(sql)).bind(md5).bind(i64::from(mode)).bind(client);
    if let Some(a) = &arg {
        q = q.bind(a);
        if matches!(scope, Scope::Friends(_)) {
            q = q.bind(a);
        }
    }
    Ok(q.bind(limit).fetch_all(&mut *conn).await?)
}

/// The rows of stable's `getscores` answer after its header: the personal-best line (empty
/// when there is none), a newline, then one line per leaderboard entry. Returns the number of
/// entries and the text. From the in-memory board for the global and country tabs, from SQLite
/// for mods and friends.
pub async fn stable_getscores(app: &AppState, md5: &str, mode: u8, scope: &Scope, user_id: i64, limit: i64) -> Result<(usize, String)> {
    let mut conn = app.db.acquire().await?;
    if let Some(board) = app.boards.get(&mut conn, md5, mode, STABLE).await?
        && let Some(top) = board.top(scope, limit.max(0) as usize)
    {
        let mut out = String::with_capacity((top.len() + 1) * 80);
        if let Some((i, rank)) = board.personal_best(user_id) {
            board.write_stable_line(&mut out, i, rank);
        }
        out.push('\n');
        for (rank, &i) in top.iter().enumerate() {
            board.write_stable_line(&mut out, i, rank as i64 + 1);
            out.push('\n');
        }
        return Ok((top.len(), out));
    }
    let (rows, pb) = stable_getscores_sql(&mut conn, md5, mode, scope, user_id, limit).await?;
    let mut out = String::with_capacity((rows.len() + 1) * 80);
    if let Some((row, rank)) = &pb {
        write_stable_line(&mut out, row, *rank);
    }
    out.push('\n');
    for (rank, row) in rows.iter().enumerate() {
        write_stable_line(&mut out, row, rank as i64 + 1);
        out.push('\n');
    }
    Ok((rows.len(), out))
}

/// `id|name|score|combo|50|100|300|miss|katu|geki|perfect|mods|user|rank|time|replay`, the part
/// before the rank. Integers go through itoa: `fmt` machinery was a quarter of the request.
pub fn write_stable_line_head(out: &mut String, s: &StableScoreRow) {
    let mut num = itoa::Buffer::new();
    out.push_str(num.format(s.id));
    out.push('|');
    out.push_str(&s.username);
    for n in [s.score, s.max_combo, s.n50, s.n100, s.n300, s.nmiss, s.nkatu, s.ngeki, i64::from(s.perfect), s.mods, s.user_id] {
        out.push('|');
        out.push_str(num.format(n));
    }
    out.push('|');
}

/// The part of a stable leaderboard line after the rank.
pub fn write_stable_line_tail(out: &mut String, s: &StableScoreRow) {
    out.push('|');
    out.push_str(itoa::Buffer::new().format(s.created_at));
    out.push_str(if s.has_replay { "|1" } else { "|0" });
}

pub fn write_stable_line(out: &mut String, s: &StableScoreRow, rank: i64) {
    write_stable_line_head(out, s);
    out.push_str(itoa::Buffer::new().format(rank));
    write_stable_line_tail(out, s);
}

pub(crate) async fn stable_getscores_sql(
    conn: &mut sqlx::SqliteConnection,
    md5: &str,
    mode: u8,
    scope: &Scope,
    user_id: i64,
    limit: i64,
) -> Result<(Vec<StableScoreRow>, Option<(StableScoreRow, i64)>)> {
    let rows = if matches!(scope, Scope::Mods(_)) {
        let (filter, arg) = scope_sql(scope, "s");
        let sql = format!(
            "SELECT id, username, score, max_combo, n50, n100, n300, nmiss, nkatu, ngeki, perfect, mods, user_id, created_at, has_replay FROM (
                {SELECT_STABLE}, ROW_NUMBER() OVER (PARTITION BY s.user_id ORDER BY s.score DESC, s.id) AS rn
                FROM scores s JOIN users u ON u.id = s.user_id
                WHERE s.beatmap_md5 = ? AND s.mode = ? AND s.client = 'stable' AND s.passed = 1 AND s.unranked = 0 AND (u.privileges & 1) = 1 AND NOT u.is_bot{filter}
             ) WHERE rn = 1 ORDER BY score DESC, id LIMIT ?"
        );
        let mut q = sqlx::query_as::<_, StableScoreRow>(AssertSqlSafe(sql)).bind(md5).bind(i64::from(mode));
        if let Some(a) = &arg {
            q = q.bind(a);
        }
        q.bind(limit).fetch_all(&mut *conn).await?
    } else {
        let (filter, arg) = scope_sql(scope, "b");
        let filter = filter.replace("?1x", "?");
        let sql = format!(
            "{SELECT_STABLE}
             FROM best_scores b
             JOIN users u ON u.id = b.user_id
             JOIN scores s ON s.id = b.score_id
             WHERE b.beatmap_md5 = ? AND b.mode = ? AND b.client = 'stable' AND (u.privileges & 1) = 1 AND NOT u.is_bot{filter}
             ORDER BY b.score DESC, b.score_id ASC
             LIMIT ?"
        );
        let mut q = sqlx::query_as::<_, StableScoreRow>(AssertSqlSafe(sql)).bind(md5).bind(i64::from(mode));
        if let Some(a) = &arg {
            q = q.bind(a);
            if matches!(scope, Scope::Friends(_)) {
                q = q.bind(a);
            }
        }
        q.bind(limit).fetch_all(&mut *conn).await?
    };

    let pb = if let Scope::Mods(m) = scope {
        let sql = format!(
            "{SELECT_STABLE} FROM scores s JOIN users u ON u.id = s.user_id
             WHERE s.beatmap_md5 = ? AND s.mode = ? AND s.client = 'stable' AND s.user_id = ? AND s.passed = 1 AND s.unranked = 0 AND s.mods = ? AND NOT u.is_bot
             ORDER BY s.score DESC, s.id LIMIT 1"
        );
        if let Some(best) = sqlx::query_as::<_, StableScoreRow>(AssertSqlSafe(sql))
            .bind(md5)
            .bind(i64::from(mode))
            .bind(user_id)
            .bind(i64::from(*m))
            .fetch_optional(&mut *conn)
            .await?
        {
            let (rank,): (i64,) = sqlx::query_as(
                "SELECT COUNT(DISTINCT s.user_id) + 1 FROM scores s JOIN users u ON u.id = s.user_id
                 WHERE s.beatmap_md5 = ? AND s.mode = ? AND s.client = 'stable' AND s.passed = 1 AND s.unranked = 0 AND (u.privileges & 1) = 1 AND NOT u.is_bot
                   AND s.user_id != ? AND s.score > ? AND s.mods = ?",
            )
            .bind(md5)
            .bind(i64::from(mode))
            .bind(user_id)
            .bind(best.score)
            .bind(i64::from(*m))
            .fetch_one(&mut *conn)
            .await?;
            Some((best, rank))
        } else {
            None
        }
    } else {
        let sql = format!(
            "{SELECT_STABLE},
                (SELECT COUNT(*) + 1 FROM best_scores r JOIN users ru ON ru.id = r.user_id
                 WHERE r.beatmap_md5 = b.beatmap_md5 AND r.mode = b.mode AND r.client = b.client
                   AND (ru.privileges & 1) = 1 AND NOT ru.is_bot AND r.user_id != b.user_id AND r.score > b.score) AS pb_rank
             FROM best_scores b
             JOIN scores s ON s.id = b.score_id
             JOIN users u ON u.id = b.user_id
             WHERE b.beatmap_md5 = ? AND b.mode = ? AND b.client = 'stable' AND b.user_id = ? AND NOT u.is_bot"
        );
        sqlx::query_as::<_, StablePersonalBestRow>(AssertSqlSafe(sql))
            .bind(md5)
            .bind(i64::from(mode))
            .bind(user_id)
            .fetch_optional(&mut *conn)
            .await?
            .map(|r| (r.score, r.pb_rank))
    };
    Ok((rows, pb))
}

struct PersonalBestRow {
    score: ScoreRow,
    pb_rank: i64,
}

impl<'r> FromRow<'r, SqliteRow> for PersonalBestRow {
    fn from_row(row: &'r SqliteRow) -> std::result::Result<Self, sqlx::Error> {
        Ok(Self { score: ScoreRow::from_row(row)?, pb_rank: row.try_get(31)? })
    }
}

/// A user's best score on a map and its leaderboard position.
pub async fn personal_best(
    db: &SqlitePool,
    md5: &str,
    mode: u8,
    client: &str,
    user_id: i64,
    mods: Option<u32>,
) -> Result<Option<(ScoreRow, i64)>> {
    let mut conn = db.acquire().await?;
    personal_best_sql(&mut conn, md5, mode, client, user_id, mods).await
}

/// [`personal_best_sql`], ranked from the in-memory board when no mods filter applies.
pub async fn personal_best_conn(
    app: &AppState,
    conn: &mut sqlx::SqliteConnection,
    md5: &str,
    mode: u8,
    client: &str,
    user_id: i64,
    mods: Option<u32>,
) -> Result<Option<(ScoreRow, i64)>> {
    if mods.is_none()
        && let Some(board) = app.boards.get(conn, md5, mode, client).await?
    {
        let Some((i, rank)) = board.personal_best(user_id) else { return Ok(None) };
        return Ok(rows_by_id(app, &[board.id(i)])?.pop().map(|row| (row, rank)));
    }
    personal_best_sql(conn, md5, mode, client, user_id, mods).await
}

pub async fn personal_best_sql(
    conn: &mut sqlx::SqliteConnection,
    md5: &str,
    mode: u8,
    client: &str,
    user_id: i64,
    mods: Option<u32>,
) -> Result<Option<(ScoreRow, i64)>> {
    if mods.is_none() {
        let row: Option<PersonalBestRow> = sqlx::query_as(
            "SELECT s.*, u.username, u.country,
                (SELECT COUNT(*) + 1 FROM best_scores r JOIN users ru ON ru.id = r.user_id
                 WHERE r.beatmap_md5 = b.beatmap_md5 AND r.mode = b.mode AND r.client = b.client
                   AND (ru.privileges & 1) = 1 AND NOT ru.is_bot AND r.user_id != b.user_id AND r.score > b.score) AS pb_rank
             FROM best_scores b
             JOIN scores s ON s.id = b.score_id
             JOIN users u ON u.id = b.user_id
             WHERE b.beatmap_md5 = ? AND b.mode = ? AND b.client = ? AND b.user_id = ? AND NOT u.is_bot",
        )
        .bind(md5)
        .bind(i64::from(mode))
        .bind(client)
        .bind(user_id)
        .fetch_optional(&mut *conn)
        .await?;
        return Ok(row.map(|r| (r.score, r.pb_rank)));
    }
    let m = mods.unwrap();
    let sql = format!(
        "{SELECT} WHERE s.beatmap_md5 = ? AND s.mode = ? AND s.client = ? AND s.user_id = ? AND s.passed = 1 AND s.unranked = 0 AND s.mods = ? AND NOT u.is_bot
         ORDER BY s.score DESC, s.id LIMIT 1"
    );
    let Some(best) = sqlx::query_as::<_, ScoreRow>(AssertSqlSafe(sql))
        .bind(md5)
        .bind(i64::from(mode))
        .bind(client)
        .bind(user_id)
        .bind(i64::from(m))
        .fetch_optional(&mut *conn)
        .await?
    else {
        return Ok(None);
    };
    let (rank,): (i64,) = sqlx::query_as(
        "SELECT COUNT(DISTINCT s.user_id) + 1 FROM scores s JOIN users u ON u.id = s.user_id
         WHERE s.beatmap_md5 = ? AND s.mode = ? AND s.client = ? AND s.passed = 1 AND s.unranked = 0 AND (u.privileges & 1) = 1 AND NOT u.is_bot
           AND s.user_id != ? AND s.score > ? AND s.mods = ?",
    )
    .bind(md5)
    .bind(i64::from(mode))
    .bind(client)
    .bind(user_id)
    .bind(best.score)
    .bind(i64::from(m))
    .fetch_one(&mut *conn)
    .await?;
    Ok(Some((best, rank)))
}

pub async fn by_id(db: &SqlitePool, id: i64) -> Result<Option<ScoreRow>> {
    Ok(sqlx::query_as(AssertSqlSafe(format!("{SELECT} WHERE s.id = ?"))).bind(id).fetch_optional(db).await?)
}

pub async fn by_checksum(db: &SqlitePool, checksum: &str) -> Result<Option<ScoreRow>> {
    Ok(sqlx::query_as(AssertSqlSafe(format!("{SELECT} WHERE s.checksum = ?"))).bind(checksum).fetch_optional(db).await?)
}

pub async fn latest_by_user(db: &SqlitePool, user_id: i64) -> Result<Option<ScoreRow>> {
    Ok(sqlx::query_as(AssertSqlSafe(format!("{SELECT} WHERE s.user_id = ? ORDER BY s.id DESC LIMIT 1")))
        .bind(user_id)
        .fetch_optional(db)
        .await?)
}

pub fn replay_path(app: &AppState, score_id: i64) -> std::path::PathBuf {
    app.config.data_path(format!("replays/{score_id}.osr"))
}

/// Complete replay file, shared by the public website and the authenticated API.
/// Stable stores compressed frames; lazer stores a complete `.osr`.
pub async fn replay_bytes(app: &AppState, score: &ScoreRow) -> Result<Option<Vec<u8>>> {
    if !score.has_replay {
        return Ok(None);
    }
    let data = match tokio::fs::read(replay_path(app, score.id)).await {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if score.client == STABLE { Ok(Some(crate::replay::build_osr(score, &data)?)) } else { Ok(Some(data)) }
}

/// An owned play to calculate pp for (sent to a blocking thread).
struct Play {
    mode: u8,
    stable: bool,
    legacy_mods: u32,
    mods_json: Option<serde_json::Value>,
    statistics: Option<std::collections::HashMap<String, u32>>,
    hits: Hits,
    combo: u32,
}

/// pp of a play from a cached parsed `rosu_pp::Beatmap`, or parsing verified `.osu` bytes once
/// on the same blocking task and caching the result.
async fn calculate_pp(app: &AppState, map: &Beatmap, play: Play) -> Result<f64> {
    let source = app.beatmaps.pp_map_or_bytes(map).await?;
    let id = map.id;
    let md5 = map.md5.clone();
    let app = app.clone();
    tokio::task::spawn_blocking(move || -> Result<f64> {
        let pp_map = match source {
            Ok(cached) => cached,
            Err(bytes) => {
                let parsed = std::sync::Arc::new(rosu_pp::Beatmap::from_bytes(&bytes)?);
                app.beatmaps.cache_pp_map(id, md5, parsed.clone());
                parsed
            }
        };
        Ok(scoring::calculate_from_map(
            &pp_map,
            &scoring::PpInput {
                mode: play.mode,
                legacy_mods: play.legacy_mods,
                lazer_mods: play.mods_json.as_ref(),
                stable: play.stable,
                lazer_statistics: play.statistics.as_ref(),
                combo: play.combo,
                hits: play.hits,
                passed_objects: None,
            },
        )
        .pp)
    })
    .await?
}

/// Re-applies `rank_custom_rates` to stored custom-rate plays (lazer's, and stable's sent
/// through osu-stable-qol-patcher): newly ranked ones get their pp calculated, newly
/// unranked ones lose it. Returns how many scores changed.
pub async fn apply_custom_rate_rule(app: &AppState) -> Result<u64> {
    let rows: Vec<ScoreRow> =
        sqlx::query_as(AssertSqlSafe(format!("{SELECT} WHERE s.mods_json LIKE '%speed_change%'"))).fetch_all(&app.db).await?;
    let mut changed = 0;
    for row in rows {
        let mods: serde_json::Value = row.mods_json.as_deref().and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default();
        let stable = row.client == STABLE;
        let rank_custom_rates = app.config.beatmaps.rank_custom_rates;
        let unranked = if stable {
            !scoring::stable_mods_ranked(row.mods as u32, &mods, rank_custom_rates)
        } else {
            !scoring::lazer_mods_ranked(&mods, rank_custom_rates)
        };
        if unranked == row.unranked {
            continue;
        }
        let pp = match app.beatmaps.by_id(row.beatmap_id).await? {
            Some(map) if !unranked && row.passed && map.md5 == row.beatmap_md5 && map.awards_pp(&app.config.beatmaps) => {
                let play = Play {
                    mode: row.mode as u8,
                    stable,
                    legacy_mods: row.mods as u32,
                    mods_json: Some(mods),
                    statistics: row.statistics_json.as_deref().and_then(|j| serde_json::from_str(j).ok()),
                    hits: Hits {
                        n300: row.n300 as u32,
                        n100: row.n100 as u32,
                        n50: row.n50 as u32,
                        ngeki: row.ngeki as u32,
                        nkatu: row.nkatu as u32,
                        nmiss: row.nmiss as u32,
                    },
                    combo: row.max_combo as u32,
                };
                // Unlike a new submission, a stored play is left as it is when pp can't be
                // calculated: storing 0pp with the new flag would stop later starts retrying.
                match calculate_pp(app, &map, play).await {
                    Ok(pp) => pp,
                    Err(e) => {
                        tracing::warn!(score = row.id, "can't calculate pp for custom-rate score, retrying at the next start: {e:#}");
                        continue;
                    }
                }
            }
            _ => 0.0,
        };
        sqlx::query("UPDATE scores SET unranked = ?, pp = ? WHERE id = ?").bind(unranked).bind(pp).bind(row.id).execute(&app.db).await?;
        changed += 1;
    }
    if changed > 0 {
        app.boards.clear();
    }
    Ok(changed)
}

/// Stores a score, its pp and replay, and updates statistics.
/// When `need_charts` is false (lazer submissions), skips loading pre-submission stats and
/// previous-best rank, and only computes the new leaderboard position if this score is a new PB.
pub async fn submit(app: &AppState, map: &Beatmap, new: NewScore, replay: Option<&[u8]>, need_charts: bool) -> Result<Submitted> {
    let mode = new.mode;
    let pp = if new.passed && !new.unranked && map.awards_pp(&app.config.beatmaps) {
        let play = Play {
            mode,
            stable: new.client == STABLE,
            legacy_mods: new.mods,
            mods_json: new.mods_json.clone(),
            statistics: new.statistics.clone(),
            hits: new.hits,
            combo: new.max_combo as u32,
        };
        match calculate_pp(app, map, play).await {
            Ok(pp) => pp,
            Err(e) => {
                tracing::warn!("no .osu for beatmap {}: {e:#}; storing score without pp", map.id);
                0.0
            }
        }
    } else {
        0.0
    };

    let stats_before =
        if need_charts { crate::scoring::load_mode_stats(app, new.user_id, i64::from(mode)).await? } else { ModeStats::default() };
    let previous_best = if need_charts { personal_best(&app.db, &map.md5, mode, new.client, new.user_id, None).await? } else { None };

    let json = |v: &Option<std::collections::HashMap<String, u32>>| v.as_ref().map(|m| serde_json::to_string(m).unwrap_or_default());
    let hits = i64::from(new.hits.n300 + new.hits.n100 + new.hits.n50 + if mode >= 2 { new.hits.ngeki + new.hits.nkatu } else { 0 });

    let mut tx = app.db.begin().await?;
    let id = sqlx::query(
        "INSERT INTO scores (user_id, beatmap_id, beatmap_md5, mode, client, score, max_combo, n300, n100, n50, ngeki, nkatu, nmiss,
            mods, mods_json, statistics_json, max_statistics_json, accuracy, grade, perfect, passed, pp, has_replay, unranked,
            client_version, created_at, started_at, checksum)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(new.user_id)
    .bind(map.id)
    .bind(&map.md5)
    .bind(i64::from(mode))
    .bind(new.client)
    .bind(new.score)
    .bind(new.max_combo)
    .bind(new.hits.n300)
    .bind(new.hits.n100)
    .bind(new.hits.n50)
    .bind(new.hits.ngeki)
    .bind(new.hits.nkatu)
    .bind(new.hits.nmiss)
    .bind(i64::from(new.mods))
    .bind(new.mods_json.as_ref().map(|v| v.to_string()))
    .bind(json(&new.statistics))
    .bind(json(&new.max_statistics))
    .bind(new.accuracy)
    .bind(&new.grade)
    .bind(new.perfect)
    .bind(new.passed)
    .bind(pp)
    .bind(replay.is_some())
    .bind(new.unranked)
    .bind(&new.client_version)
    .bind(now())
    .bind(new.started_at)
    .bind(&new.checksum)
    .execute(&mut *tx)
    .await?
    .last_insert_rowid();

    sqlx::query(
        "UPDATE user_stats SET playcount = playcount + 1, total_score = total_score + ?, playtime = playtime + ?, total_hits = total_hits + ?
         WHERE user_id = ? AND mode = ?",
    )
    .bind(new.score)
    .bind(new.playtime)
    .bind(hits)
    .bind(new.user_id)
    .bind(i64::from(mode))
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE beatmaps SET plays = plays + 1, passes = passes + ? WHERE id = ?")
        .bind(i64::from(new.passed))
        .bind(map.id)
        .execute(&mut *tx)
        .await?;
    if new.passed {
        scoring::recalculate_stats_conn(&mut tx, &app.config.beatmaps, new.user_id, i64::from(mode)).await?;
    }
    let events = match score_webhooks(&mut tx, app, map, &new, id, pp).await {
        Ok(events) => events,
        Err(error) => {
            tracing::warn!(id, %error, "could not determine score webhook events");
            None
        }
    };
    tx.commit().await?;
    app.boards.invalidate(&map.md5, mode, new.client);
    if new.passed {
        app.boards.update_rank(&app.db, mode, new.user_id).await?;
    }
    app.beatmaps.record_play_in_cache(map.id, new.passed);
    if let Some((score, first_place, position)) = events {
        use crate::webhooks::Event;
        match (first_place, position) {
            (true, Some(position)) => {
                app.webhooks.emit(Event::FirstPlace(score.clone()));
                app.webhooks.emit(Event::TopPlay { score, position });
            }
            (true, None) => app.webhooks.emit(Event::FirstPlace(score)),
            (false, Some(position)) => app.webhooks.emit(Event::TopPlay { score, position }),
            (false, None) => unreachable!("no qualifying event"),
        }
    }

    if let Some(data) = replay {
        tokio::fs::write(replay_path(app, id), data).await?;
    }

    let stable_session = app.online.stable(new.user_id as i32);
    let lazer_session = app.online.lazer(new.user_id as i32);
    let stats_after = if need_charts || stable_session.is_some() || lazer_session.is_some() {
        let mode_stats = crate::scoring::load_mode_stats(app, new.user_id, i64::from(mode)).await?;
        for session in [&stable_session, &lazer_session].into_iter().flatten() {
            session.state.lock().stats[mode as usize] = mode_stats.clone();
        }
        if let Some(session) = stable_session.as_ref().or(lazer_session.as_ref()) {
            app.online.broadcast_stable(&shrine_bancho::server::user_stats(&session.stats()), None);
        }
        mode_stats
    } else {
        ModeStats::default()
    };

    let new_best = if need_charts {
        // When the new play cannot beat `previous_best`, avoid re-querying personal_best.
        if !new.passed || new.unranked || previous_best.as_ref().is_some_and(|(prev, _)| new.score <= prev.score) {
            previous_best.clone()
        } else {
            personal_best(&app.db, &map.md5, mode, new.client, new.user_id, None).await?
        }
    } else if new.passed && !new.unranked {
        // Lazer submit only uses `new_best` when this submission is itself the new PB.
        let is_pb: Option<i64> =
            sqlx::query_scalar("SELECT score_id FROM best_scores WHERE beatmap_md5 = ? AND mode = ? AND client = ? AND user_id = ?")
                .bind(&map.md5)
                .bind(i64::from(mode))
                .bind(new.client)
                .bind(new.user_id)
                .fetch_optional(&app.db)
                .await?;
        if is_pb == Some(id) { personal_best(&app.db, &map.md5, mode, new.client, new.user_id, None).await? } else { None }
    } else {
        None
    };
    Ok(Submitted { id, pp, previous_best, new_best, stats_before, stats_after })
}

async fn score_webhooks(
    conn: &mut sqlx::SqliteConnection,
    app: &AppState,
    map: &Beatmap,
    new: &NewScore,
    id: i64,
    pp: f64,
) -> Result<Option<(crate::webhooks::Score, bool, Option<i64>)>> {
    use crate::{beatmaps::status, webhooks::Kind};
    let first_place =
        app.webhooks.enabled(Kind::FirstPlace) && new.passed && !new.unranked && matches!(map.status, status::RANKED | status::APPROVED);
    let top_play = app.webhooks.enabled(Kind::TopPlay) && pp > 0.0;
    // The score triggers update both projections in this transaction. Checking after commit
    // could miss a qualifying score if another submission overtakes it first.
    let first = first_place
        && sqlx::query_scalar::<_, i64>("SELECT score_id FROM map_firsts WHERE beatmap_md5 = ? AND mode = ? AND client = ?")
            .bind(&map.md5)
            .bind(new.mode)
            .bind(new.client)
            .fetch_optional(&mut *conn)
            .await?
            == Some(id);
    let position: Option<i64> = if top_play {
        sqlx::query_scalar(
            "SELECT position FROM (
                SELECT bp.score_id, ROW_NUMBER() OVER (ORDER BY bp.pp DESC, bp.score_id) AS position
                FROM user_best_pp bp
                JOIN beatmaps b ON b.md5 = bp.beatmap_md5
                WHERE bp.user_id = ? AND bp.mode = ? AND (b.status IN (1, 2) OR (b.status = 4 AND ?))
                ORDER BY bp.pp DESC, bp.score_id LIMIT 10
            ) WHERE score_id = ?",
        )
        .bind(new.user_id)
        .bind(new.mode)
        .bind(app.config.beatmaps.pp_for_loved)
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?
    } else {
        None
    };
    if !first && position.is_none() {
        return Ok(None);
    }
    let name: Option<String> = sqlx::query_scalar("SELECT username FROM users WHERE id = ? AND privileges & 1 != 0")
        .bind(new.user_id)
        .fetch_optional(conn)
        .await?;
    Ok(name.map(|username| {
        (
            crate::webhooks::Score {
                score_id: id,
                user_id: new.user_id,
                username,
                beatmap_id: map.id,
                beatmap_name: map.full_name(),
                mode: new.mode,
                client: new.client,
                score: new.score,
                pp,
            },
            first,
            position,
        )
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    use super::*;

    fn osu_file() -> String {
        let mut text = String::from(
            "osu file format v14\n\n[General]\nMode: 0\n\n[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\n\
             SliderMultiplier:1.4\nSliderTickRate:1\n\n[TimingPoints]\n0,300,4,2,0,100,1,0\n\n[HitObjects]\n",
        );
        for i in 0..40 {
            text.push_str(&format!("{},192,{},1,0,0:0:0:0:\n", if i % 2 == 0 { 100 } else { 400 }, 1000 + i * 150));
        }
        text
    }

    #[tokio::test]
    async fn custom_rate_backfill_retries_after_a_failed_osu_download() {
        // A mirror whose first `.osu` download fails.
        let calls = Arc::new(AtomicUsize::new(0));
        let mirror = {
            let calls = calls.clone();
            axum::Router::new().route(
                "/osu/{id}",
                axum::routing::get(move || {
                    let calls = calls.clone();
                    async move {
                        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                            StatusCode::BAD_GATEWAY.into_response()
                        } else {
                            osu_file().into_response()
                        }
                    }
                }),
            )
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, mirror).await });

        let dir = std::env::temp_dir().join(format!("shrine-test-backfill-{}", std::process::id()));
        let mut config = crate::config::Config::example();
        config.data_dir = dir.clone();
        config.beatmaps.mirror = format!("http://{addr}");
        config.beatmaps.rank_custom_rates = true;
        let app = crate::state::App::new(config).await.unwrap();
        let md5 = crate::crypto::md5_hex(osu_file());
        for (sql, bind_md5) in [
            ("INSERT INTO users (id, username, username_safe, email, password_hash, created_at, last_seen) VALUES (2, 'p', 'p', 'p@x', '*', 0, 0)", false),
            (
                "INSERT INTO beatmaps (id, set_id, md5, status, official_status, mode, artist, title, version, creator, filename, total_length,
                    max_combo, bpm, cs, ar, od, hp, stars, last_update, fetched_at) VALUES (7, 7, ?, 1, 1, 0, '', '', '', '', '', 10, 40, 200, 4, 9, 8, 5, 3, '', unixepoch())",
                true,
            ),
            (
                "INSERT INTO scores (id, user_id, beatmap_id, beatmap_md5, mode, client, score, max_combo, n300, n100, n50, ngeki, nkatu, nmiss,
                    mods, mods_json, statistics_json, accuracy, grade, perfect, passed, pp, unranked, created_at)
                 VALUES (1, 2, 7, ?, 0, 'lazer', 1000000, 40, 40, 0, 0, 0, 0, 0, 64,
                    '[{\"acronym\":\"DT\",\"settings\":{\"speed_change\":1.3}}]', '{\"great\":40}', 1.0, 'X', 1, 1, 0, 1, 0)",
                true,
            ),
        ] {
            let query = sqlx::query(sql);
            let query = if bind_md5 { query.bind(&md5) } else { query };
            query.execute(&app.db).await.unwrap();
        }
        let state =
            async || sqlx::query_as::<_, (bool, f64)>("SELECT unranked, pp FROM scores WHERE id = 1").fetch_one(&app.db).await.unwrap();

        // The download fails: the play must stay as it was, so the next start retries it.
        assert_eq!(apply_custom_rate_rule(&app).await.unwrap(), 0);
        assert_eq!(state().await, (true, 0.0));

        assert_eq!(apply_custom_rate_rule(&app).await.unwrap(), 1);
        let (unranked, pp) = state().await;
        assert!(!unranked && pp > 0.0, "re-scored play: unranked={unranked} pp={pp}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn best_scores_triggers_stay_in_sync_across_insert_update_delete() {
        let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        for sql in [
            "INSERT INTO users (id, username, username_safe, email, password_hash, country, created_at, last_seen) VALUES (2, 'a', 'a', 'a@x', '*', 'DE', 0, 0)",
            "INSERT INTO users (id, username, username_safe, email, password_hash, country, created_at, last_seen) VALUES (3, 'b', 'b', 'b@x', '*', 'US', 0, 0)",
            "INSERT INTO scores (id, user_id, beatmap_id, beatmap_md5, mode, client, score, max_combo, n300, n100, n50, ngeki, nkatu, nmiss, mods, accuracy, grade, perfect, passed, pp, unranked, created_at)
             VALUES (1, 2, 1, 'm', 0, 'stable', 1000, 10, 10, 0, 0, 0, 0, 0, 0, 1.0, 'S', 0, 1, 50.0, 0, 10)",
            // Higher score replaces lower; equal score with larger id does not replace smaller id.
            "INSERT INTO scores (id, user_id, beatmap_id, beatmap_md5, mode, client, score, max_combo, n300, n100, n50, ngeki, nkatu, nmiss, mods, accuracy, grade, perfect, passed, pp, unranked, created_at)
             VALUES (2, 2, 1, 'm', 0, 'stable', 2000, 20, 20, 0, 0, 0, 0, 0, 0, 1.0, 'X', 0, 1, 80.0, 0, 20)",
            "INSERT INTO scores (id, user_id, beatmap_id, beatmap_md5, mode, client, score, max_combo, n300, n100, n50, ngeki, nkatu, nmiss, mods, accuracy, grade, perfect, passed, pp, unranked, created_at)
             VALUES (3, 2, 1, 'm', 0, 'stable', 2000, 20, 20, 0, 0, 0, 0, 0, 0, 1.0, 'A', 0, 1, 80.0, 0, 30)",
            // Unranked higher score must be ignored.
            "INSERT INTO scores (id, user_id, beatmap_id, beatmap_md5, mode, client, score, max_combo, n300, n100, n50, ngeki, nkatu, nmiss, mods, accuracy, grade, perfect, passed, pp, unranked, created_at)
             VALUES (4, 2, 1, 'm', 0, 'stable', 9999, 20, 20, 0, 0, 0, 0, 0, 128, 1.0, 'X', 0, 1, 0.0, 1, 40)",
            "INSERT INTO scores (id, user_id, beatmap_id, beatmap_md5, mode, client, score, max_combo, n300, n100, n50, ngeki, nkatu, nmiss, mods, accuracy, grade, perfect, passed, pp, unranked, created_at)
             VALUES (5, 3, 1, 'm', 0, 'stable', 3000, 30, 30, 0, 0, 0, 0, 0, 0, 1.0, 'S', 0, 1, 90.0, 0, 50)",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        let lb = leaderboard(&db, "m", 0, STABLE, &Scope::Global, 50).await.unwrap();
        assert_eq!(lb.iter().map(|s| (s.user_id, s.id, s.score)).collect::<Vec<_>>(), vec![(3, 5, 3000), (2, 2, 2000)]);
        let (pb, rank) = personal_best(&db, "m", 0, STABLE, 2, None).await.unwrap().unwrap();
        assert_eq!((pb.id, rank), (2, 2));

        // Unranking score 2 promotes score 3 (same 2000); deleting score 3 promotes score 1 (1000).
        sqlx::query("UPDATE scores SET unranked = 1 WHERE id = 2").execute(&db).await.unwrap();
        assert_eq!(personal_best(&db, "m", 0, STABLE, 2, None).await.unwrap().unwrap().0.id, 3);
        sqlx::query("DELETE FROM scores WHERE id = 3").execute(&db).await.unwrap();
        assert_eq!(personal_best(&db, "m", 0, STABLE, 2, None).await.unwrap().unwrap().0.id, 1);
        // Re-ranking score 4 makes user 2 #1.
        sqlx::query("UPDATE scores SET unranked = 0 WHERE id = 4").execute(&db).await.unwrap();
        let (pb, rank) = personal_best(&db, "m", 0, STABLE, 2, None).await.unwrap().unwrap();
        assert_eq!((pb.id, rank), (4, 1));

        // Verify map_firsts tracks #1 and handles user restrict/unrestrict.
        let first = async || {
            sqlx::query_as::<_, (i64, i64)>(
                "SELECT user_id, score_id FROM map_firsts WHERE beatmap_md5 = 'm' AND mode = 0 AND client = 'stable'",
            )
            .fetch_optional(&db)
            .await
            .unwrap()
        };
        assert_eq!(first().await, Some((2, 4)));
        sqlx::query("UPDATE users SET privileges = 0 WHERE id = 2").execute(&db).await.unwrap();
        assert_eq!(first().await, Some((3, 5)));
        sqlx::query("UPDATE users SET privileges = 1 WHERE id = 2").execute(&db).await.unwrap();
        assert_eq!(first().await, Some((2, 4)));

        // Verify user_best_pp tracks best pp per (user, mode, map) across unrank/delete.
        let best_pp = async || {
            sqlx::query_as::<_, (i64, f64)>("SELECT score_id, pp FROM user_best_pp WHERE user_id = 2 AND mode = 0 AND beatmap_md5 = 'm'")
                .fetch_optional(&db)
                .await
                .unwrap()
        };
        assert_eq!(best_pp().await, Some((1, 50.0)));
        sqlx::query("UPDATE scores SET unranked = 0 WHERE id = 2").execute(&db).await.unwrap();
        assert_eq!(best_pp().await, Some((2, 80.0)));
        sqlx::query("DELETE FROM scores WHERE id = 2").execute(&db).await.unwrap();
        assert_eq!(best_pp().await, Some((1, 50.0)));
    }

    #[tokio::test]
    async fn user_map_plays_counts_distinct_maps_through_every_change() {
        let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        for id in 2..5 {
            sqlx::query("INSERT INTO users (id, username, username_safe, email, password_hash, created_at, last_seen) VALUES (?, ?, ?, ?, '*', 0, 0)")
                .bind(id).bind(format!("u{id}")).bind(format!("u{id}")).bind(format!("{id}@x"))
                .execute(&db).await.unwrap();
        }
        let check = async || {
            let (kept, distinct): (Vec<(i64, i64)>, Vec<_>) = (
                sqlx::query_as("SELECT user_id, COUNT(*) FROM user_map_plays GROUP BY user_id ORDER BY user_id")
                    .fetch_all(&db)
                    .await
                    .unwrap(),
                sqlx::query_as("SELECT user_id, COUNT(DISTINCT beatmap_md5) FROM scores GROUP BY user_id ORDER BY user_id")
                    .fetch_all(&db)
                    .await
                    .unwrap(),
            );
            assert_eq!(kept, distinct);
        };
        // The same map in two modes and twice in one mode counts once.
        for (user, md5, mode) in [(2, "a", 0), (2, "a", 1), (2, "a", 0), (2, "b", 0), (3, "a", 0), (4, "c", 2)] {
            sqlx::query("INSERT INTO scores (user_id, beatmap_id, beatmap_md5, mode, client, score, max_combo, n300, n100, n50, ngeki, nkatu, nmiss, mods, accuracy, grade, perfect, passed, pp, created_at)
                         VALUES (?, 1, ?, ?, 'lazer', 1, 1, 1, 0, 0, 0, 0, 0, 0, 1.0, 'X', 1, 1, 1.0, 0)")
                .bind(user).bind(md5).bind(mode)
                .execute(&db).await.unwrap();
        }
        check().await;
        sqlx::query("DELETE FROM scores WHERE id = 1").execute(&db).await.unwrap();
        check().await;
        sqlx::query("UPDATE scores SET beatmap_md5 = 'd' WHERE id = 4").execute(&db).await.unwrap();
        check().await;
        sqlx::query("UPDATE scores SET user_id = 3 WHERE id = 2").execute(&db).await.unwrap();
        check().await;
        sqlx::query("DELETE FROM users WHERE id = 4").execute(&db).await.unwrap();
        check().await;
    }

    #[tokio::test]
    async fn positional_score_rows_match_the_scores_table() {
        // ScoreRow and StableScoreRow decode by position; a migration that adds or reorders
        // a `scores` column must update them.
        let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('scores') ORDER BY cid").fetch_all(&db).await.unwrap();
        assert_eq!(
            columns,
            [
                "id",
                "user_id",
                "beatmap_id",
                "beatmap_md5",
                "mode",
                "client",
                "score",
                "max_combo",
                "n300",
                "n100",
                "n50",
                "ngeki",
                "nkatu",
                "nmiss",
                "mods",
                "mods_json",
                "statistics_json",
                "max_statistics_json",
                "accuracy",
                "grade",
                "perfect",
                "passed",
                "pp",
                "has_replay",
                "unranked",
                "client_version",
                "created_at",
                "started_at",
                "checksum",
            ]
        );
    }
}
