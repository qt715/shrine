use anyhow::Result;
use dashmap::DashMap;
use sqlx::{FromRow, SqlitePool};

use crate::crypto;

pub const BOT_ID: i32 = 1;

/// Server-side privilege bits stored in `users.privileges`.
pub mod privileges {
    /// Not banned/restricted; required to log in.
    pub const UNRESTRICTED: i64 = 1;
    pub const VERIFIED: i64 = 2;
    pub const SUPPORTER: i64 = 4;
    pub const MODERATOR: i64 = 8;
    pub const ADMIN: i64 = 16;
    pub const OWNER: i64 = 32;
}

#[derive(Debug, Clone, FromRow)]
#[allow(dead_code, reason = "mirrors the users table")]
pub struct User {
    pub id: i64,
    pub username: String,
    pub username_safe: String,
    pub email: String,
    pub password_hash: String,
    pub country: String,
    pub privileges: i64,
    pub silence_end: i64,
    pub created_at: i64,
    pub last_seen: i64,
    pub userpage: String,
    pub is_bot: bool,
}

impl User {
    pub fn id32(&self) -> i32 {
        self.id as i32
    }

    pub fn can_login(&self) -> bool {
        self.privileges & privileges::UNRESTRICTED != 0 && !self.is_bot
    }

    pub fn is_staff(&self) -> bool {
        self.privileges & (privileges::MODERATOR | privileges::ADMIN | privileges::OWNER) != 0
    }

    /// Privilege bits as shown by stable. Everyone gets supporter: on a
    /// private server it only unlocks client features such as osu!direct.
    pub fn client_privileges(&self) -> i32 {
        use shrine_bancho::types::client_privileges as cp;
        let mut bits = cp::PLAYER | cp::SUPPORTER;
        if self.privileges & privileges::MODERATOR != 0 {
            bits |= cp::MODERATOR;
        }
        if self.privileges & (privileges::ADMIN | privileges::OWNER) != 0 {
            bits |= cp::OWNER;
        }
        if self.privileges & privileges::OWNER != 0 {
            bits |= cp::DEVELOPER;
        }
        bits
    }
}

pub fn safe_name(name: &str) -> String {
    name.trim().to_lowercase().replace(' ', "_")
}

pub async fn by_id(db: &SqlitePool, id: i64) -> Result<Option<User>> {
    Ok(sqlx::query_as("SELECT * FROM users WHERE id = ?").bind(id).fetch_optional(db).await?)
}

pub async fn by_name(db: &SqlitePool, name: &str) -> Result<Option<User>> {
    Ok(sqlx::query_as("SELECT * FROM users WHERE username_safe = ?").bind(safe_name(name)).fetch_optional(db).await?)
}

/// Validation shared by in-game registration and the CLI.
///
/// Any letter, number, punctuation mark or symbol that osu!lazer's bundled fonts draw is allowed
/// (`username_chars.rs`); stable draws text with system fonts, which cover at least as much.
/// Emoji aren't: lazer has no glyphs for them and would show boxes. The only combining marks are
/// Thai vowels and tones, at most two on a letter, so marks can't be stacked into a tall smear.
pub fn validate_username(name: &str) -> Result<(), &'static str> {
    let len = name.chars().count();
    if !(2..=15).contains(&len) {
        return Err("Username must be 2-15 characters long.");
    }
    if let Some(bad) = name.chars().find(|&c| c != ' ' && !renderable(c)) {
        return Err(if bad.is_whitespace() {
            "Username may not contain tabs, line breaks or other special spaces."
        } else {
            "Username contains a character osu! can't display, such as an emoji."
        });
    }
    let (mut marks, mut prev) = (0, ' ');
    for c in name.chars() {
        marks = if is_mark(c) { marks + 1 } else { 0 };
        if marks > 2 || (marks == 1 && prev == ' ') {
            return Err("Username has a vowel or tone mark without a letter to sit on.");
        }
        prev = c;
    }
    // safe_name trims and maps spaces to underscores, so these would look different on screen
    // from the name the account is found and deduplicated by.
    if name.starts_with(' ') || name.ends_with(' ') || name.contains("  ") {
        return Err("Username may not start or end with a space or contain two in a row.");
    }
    if name.contains(' ') && name.contains('_') {
        return Err("Username may not contain both spaces and underscores.");
    }
    Ok(())
}

fn renderable(c: char) -> bool {
    let c = c as u32;
    crate::username_chars::RANGES
        .binary_search_by(|&(lo, hi)| {
            if hi < c {
                std::cmp::Ordering::Less
            } else if lo > c {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Thai vowel and tone marks: the only combining characters the generated set includes.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{E31}' | '\u{E34}'..='\u{E3A}' | '\u{E47}'..='\u{E4E}')
}

pub fn validate_password(password: &str) -> Result<(), &'static str> {
    let len = password.chars().count();
    if !(8..=72).contains(&len) {
        return Err("Password must be 8-72 characters long.");
    }
    Ok(())
}

/// Fixed pool of dedicated threads for password hashing, each reusing a single 19 MiB Argon2id
/// scratch buffer (released after idle). Avoiding tokio's blocking pool prevents mimalloc from
/// retaining 19+ MiB segments across many short-lived worker threads during failed-login bursts.
const HASH_WORKERS: usize = 2;

type HashJob = Box<dyn FnOnce(&mut Vec<argon2::Block>) + Send + 'static>;

struct HashPool {
    queue: std::sync::Mutex<std::collections::VecDeque<HashJob>>,
    ready: std::sync::Condvar,
}

static HASH_POOL: std::sync::LazyLock<std::sync::Arc<HashPool>> = std::sync::LazyLock::new(|| {
    let pool =
        std::sync::Arc::new(HashPool { queue: std::sync::Mutex::new(std::collections::VecDeque::new()), ready: std::sync::Condvar::new() });
    for i in 0..HASH_WORKERS {
        let pool = pool.clone();
        std::thread::Builder::new()
            .name(format!("argon2-{i}"))
            .spawn(move || {
                let mut memory = Vec::new();
                loop {
                    let job = {
                        let mut q = pool.queue.lock().unwrap();
                        if q.is_empty() {
                            if memory.is_empty() {
                                while q.is_empty() {
                                    q = pool.ready.wait(q).unwrap();
                                }
                            } else {
                                let (guard, _) = pool.ready.wait_timeout(q, std::time::Duration::from_secs(10)).unwrap();
                                q = guard;
                                if q.is_empty() {
                                    memory = Vec::new();
                                    continue;
                                }
                            }
                        }
                        q.pop_front()
                    };
                    if let Some(job) = job {
                        job(&mut memory);
                    }
                }
            })
            .expect("spawning password-hash worker thread");
    }
    pool
});

/// Runs a password hash or check on the fixed [`HASH_POOL`], reusing each worker's Argon2id memory.
async fn hashing<T: Send + 'static>(work: impl FnOnce(&mut Vec<argon2::Block>) -> T + Send + 'static) -> Result<T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let job: HashJob = Box::new(move |memory| {
        let _ = tx.send(work(memory));
    });
    {
        let mut q = HASH_POOL.queue.lock().unwrap();
        q.push_back(job);
    }
    HASH_POOL.ready.notify_one();
    Ok(rx.await?)
}

/// Argon2id hash of a password md5 (see [`crypto::hash_password_md5_with_memory`]).
pub async fn hash_password(password_md5: &str) -> Result<String> {
    let md5 = password_md5.to_owned();
    hashing(move |mem| crypto::hash_password_md5_with_memory(&md5, mem)).await?
}

pub async fn create(db: &SqlitePool, username: &str, email: &str, password_plain: &str, country: &str) -> Result<i64> {
    let hash = hash_password(&crypto::md5_hex(password_plain)).await?;
    let now = chrono::Utc::now().timestamp();
    let id = sqlx::query(
        "INSERT INTO users (username, username_safe, email, password_hash, country, created_at, last_seen) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(username.trim())
    .bind(safe_name(username))
    .bind(email.trim().to_lowercase())
    .bind(hash)
    .bind(country.to_ascii_uppercase())
    .bind(now)
    .bind(now)
    .execute(db)
    .await?
    .last_insert_rowid();
    for mode in 0..4 {
        sqlx::query("INSERT INTO user_stats (user_id, mode) VALUES (?, ?)").bind(id).bind(mode).execute(db).await?;
    }
    Ok(id)
}

/// Caches successful password checks: stable re-sends the password md5 with
/// most web requests and Argon2id is deliberately slow.
#[derive(Default)]
pub struct AuthCache {
    verified: DashMap<i64, (String, String)>,
}

impl AuthCache {
    pub async fn verify(&self, user: &User, password_md5: &str) -> bool {
        if user.is_bot {
            return false;
        }
        let md5 = password_md5.to_ascii_lowercase();
        if let Some(entry) = self.verified.get(&user.id)
            && entry.0 == user.password_hash
            && entry.1 == md5
        {
            return true;
        }
        let hash = user.password_hash.clone();
        let candidate = md5.clone();
        let ok = hashing(move |mem| crypto::verify_password_md5_with_memory(&candidate, &hash, mem)).await.unwrap_or(false);
        if ok {
            self.verified.insert(user.id, (user.password_hash.clone(), md5));
        }
        ok
    }

    /// Looks up `name` and checks its password md5. `None` on any failure, including when the
    /// client has failed too often recently (see [`crate::throttle::login_keys`]). A pre-Argon2id
    /// hash is replaced once the password is known to be right.
    pub async fn login(&self, db: &SqlitePool, name: &str, password_md5: &str) -> Result<Option<User>> {
        let keys = crate::throttle::login_keys(crate::web::client_ip(), name);
        if crate::throttle::LOGINS.blocked(&keys) {
            return Ok(None);
        }
        let user = match by_name(db, name).await? {
            Some(user) if self.verify(&user, password_md5).await => user,
            _ => {
                crate::throttle::LOGINS.record(&keys);
                return Ok(None);
            }
        };
        let mut user = user;
        if crypto::needs_rehash(&user.password_hash) {
            let hash = hash_password(password_md5).await?;
            sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?").bind(&hash).bind(user.id).execute(db).await?;
            self.verified.insert(user.id, (hash.clone(), password_md5.to_ascii_lowercase()));
            user.password_hash = hash;
        }
        Ok(Some(user))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames_accept_what_lazer_can_draw() {
        for ok in ["^-^", "owo~", "ω★♪", "ゆめ", "한글", "ภาษาไทย", "กี่คน", "Ünïcødé", "a b", "[x]_y", "!?.,"]
        {
            assert_eq!(validate_username(ok), Ok(()), "{ok}");
        }
        for bad in [
            "😀hi",
            "e\u{301}e",
            "a\tb",
            "a\u{3000}b",
            " ab",
            "ab ",
            "a  b",
            "a b_c",
            "a",
            "sixteen chars xx",
            "\u{E35}ab",
            "a \u{E35}b",
            "ก\u{E35}\u{E48}\u{E49}",
        ] {
            assert!(validate_username(bad).is_err(), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn passwords_use_salted_argon2id_and_old_bcrypt_hashes_upgrade_on_login() {
        let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        let md5 = crypto::md5_hex("correct horse");

        create(&db, "New", "n@x", "correct horse", "XX").await.unwrap();
        let fresh = by_name(&db, "New").await.unwrap().unwrap().password_hash;
        assert!(fresh.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{fresh}");
        create(&db, "Twin", "t@x", "correct horse", "XX").await.unwrap();
        assert_ne!(by_name(&db, "Twin").await.unwrap().unwrap().password_hash, fresh, "same password, different salt");

        let legacy = bcrypt::hash(&md5, 4).unwrap();
        sqlx::query("INSERT INTO users (username, username_safe, email, password_hash, created_at, last_seen) VALUES ('Old', 'old', 'o@x', ?, 0, 0)")
            .bind(&legacy)
            .execute(&db)
            .await
            .unwrap();
        let auth = AuthCache::default();
        assert!(auth.login(&db, "Old", &crypto::md5_hex("wrong")).await.unwrap().is_none());
        assert_eq!(by_name(&db, "Old").await.unwrap().unwrap().password_hash, legacy, "a wrong password changes nothing");
        let user = auth.login(&db, "Old", &md5.to_uppercase()).await.unwrap().expect("bcrypt hash still accepted");
        assert!(user.password_hash.starts_with("$argon2id$"));
        assert_eq!(by_name(&db, "Old").await.unwrap().unwrap().password_hash, user.password_hash);
        assert!(AuthCache::default().login(&db, "Old", &md5).await.unwrap().is_some(), "the new hash verifies");
    }
}
