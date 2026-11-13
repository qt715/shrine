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
    pub password_bcrypt: String,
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

pub async fn create(db: &SqlitePool, username: &str, email: &str, password_plain: &str, country: &str) -> Result<i64> {
    let hash = crypto::hash_password_md5(&crypto::md5_hex(password_plain))?;
    let now = chrono::Utc::now().timestamp();
    let id = sqlx::query(
        "INSERT INTO users (username, username_safe, email, password_bcrypt, country, created_at, last_seen) VALUES (?, ?, ?, ?, ?, ?, ?)",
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

/// Caches successful bcrypt checks: stable re-sends the password md5 with
/// most web requests and bcrypt is deliberately slow.
#[derive(Default)]
pub struct AuthCache {
    verified: DashMap<i64, (String, String)>,
}

impl AuthCache {
    pub async fn verify(&self, user: &User, password_md5: &str) -> bool {
        let md5 = password_md5.to_ascii_lowercase();
        if let Some(entry) = self.verified.get(&user.id)
            && entry.0 == user.password_bcrypt
            && entry.1 == md5
        {
            return true;
        }
        let hash = user.password_bcrypt.clone();
        let candidate = md5.clone();
        let ok = tokio::task::spawn_blocking(move || crypto::verify_password_md5(&candidate, &hash)).await.unwrap_or(false);
        if ok {
            self.verified.insert(user.id, (user.password_bcrypt.clone(), md5));
        }
        ok
    }

    /// Looks up `name` and checks its password md5. `None` on any failure.
    pub async fn login(&self, db: &SqlitePool, name: &str, password_md5: &str) -> Result<Option<User>> {
        let Some(user) = by_name(db, name).await? else {
            return Ok(None);
        };
        Ok(self.verify(&user, password_md5).await.then_some(user))
    }
}
