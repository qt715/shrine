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
}

impl User {
    pub fn id32(&self) -> i32 {
        self.id as i32
    }

    pub fn can_login(&self) -> bool {
        self.privileges & privileges::UNRESTRICTED != 0 && self.id != i64::from(BOT_ID)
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
pub fn validate_username(name: &str) -> Result<(), &'static str> {
    let len = name.chars().count();
    if !(2..=15).contains(&len) {
        return Err("Username must be 2-15 characters long.");
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || " _-[]".contains(c)) {
        return Err("Username may only contain letters, numbers, spaces, '_', '-', '[' and ']'.");
    }
    if name.contains(' ') && name.contains('_') {
        return Err("Username may not contain both spaces and underscores.");
    }
    Ok(())
}

pub fn validate_password(password: &str) -> Result<(), &'static str> {
    let len = password.chars().count();
    if !(8..=72).contains(&len) {
        return Err("Password must be 8-72 characters long.");
    }
    Ok(())
}

/// Password hashes computed at once. Each Argon2id run takes 19 MiB, and failed logins aren't
/// cached, so without a bound a burst of 64 wrong passwords used 1.3 GiB: more than a small VPS has.
static HASHING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// Runs a password hash or check on the blocking pool, at most [`HASHING`] at a time.
async fn hashing<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    let _permit = HASHING.acquire().await?;
    Ok(tokio::task::spawn_blocking(work).await?)
}

/// Argon2id hash of a password md5 (see [`crypto::hash_password_md5`]).
pub async fn hash_password(password_md5: &str) -> Result<String> {
    let md5 = password_md5.to_owned();
    hashing(move || crypto::hash_password_md5(&md5)).await?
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
        let md5 = password_md5.to_ascii_lowercase();
        if let Some(entry) = self.verified.get(&user.id)
            && entry.0 == user.password_hash
            && entry.1 == md5
        {
            return true;
        }
        let hash = user.password_hash.clone();
        let candidate = md5.clone();
        let ok = hashing(move || crypto::verify_password_md5(&candidate, &hash)).await.unwrap_or(false);
        if ok {
            self.verified.insert(user.id, (user.password_hash.clone(), md5));
        }
        ok
    }

    /// Looks up `name` and checks its password md5. `None` on any failure. A pre-Argon2id
    /// hash is replaced once the password is known to be right.
    pub async fn login(&self, db: &SqlitePool, name: &str, password_md5: &str) -> Result<Option<User>> {
        let Some(mut user) = by_name(db, name).await? else {
            return Ok(None);
        };
        if !self.verify(&user, password_md5).await {
            return Ok(None);
        }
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
