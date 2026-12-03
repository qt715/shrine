//! Per-key counters over fixed windows, for login failures and account creation.
//!
//! A window starts at a key's first event and is never extended by later ones, so a blocked
//! client is let back in on schedule however often it retries.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{LazyLock, Mutex};

use crate::online::now;

pub struct Throttle {
    window_secs: i64,
    entries: Mutex<HashMap<String, (i64, u32)>>,
}

/// Keys above this many live entries aren't tracked, so a flood of distinct keys can't grow memory
/// without bound; the keys already tracked stay limited.
const MAX_KEYS: usize = 100_000;

impl Throttle {
    fn new(window_secs: i64) -> Self {
        Self { window_secs, entries: Mutex::new(HashMap::new()) }
    }

    /// Whether any key has reached its limit in its current window.
    pub fn blocked(&self, keys: &[(String, u32)]) -> bool {
        let now = now();
        let mut entries = self.entries.lock().unwrap();
        entries.retain(|_, (start, _)| now - *start < self.window_secs);
        keys.iter().any(|(key, limit)| entries.get(key).is_some_and(|(_, count)| count >= limit))
    }

    /// Counts one event for every key.
    pub fn record(&self, keys: &[(String, u32)]) {
        let now = now();
        let mut entries = self.entries.lock().unwrap();
        for (key, _) in keys {
            if let Some(entry) = entries.get_mut(key) {
                entry.1 += 1;
            } else if entries.len() < MAX_KEYS {
                entries.insert(key.clone(), (now, 1));
            }
        }
    }
}

/// Failed logins, by client address and username, in 15-minute windows.
pub static LOGINS: LazyLock<Throttle> = LazyLock::new(|| Throttle::new(15 * 60));
/// Accounts created, by client address, in 1-hour windows.
pub static REGISTRATIONS: LazyLock<Throttle> = LazyLock::new(|| Throttle::new(60 * 60));

/// Login keys for `name` from `ip`: 8 failures per address and name, 40 per address. Usernames
/// alone aren't keyed, or anyone could lock a player out by failing logins as them.
pub fn login_keys(ip: Option<IpAddr>, name: &str) -> Vec<(String, u32)> {
    match ip {
        Some(ip) => vec![(format!("{ip}|{}", crate::users::safe_name(name)), 8), (ip.to_string(), 40)],
        None => Vec::new(),
    }
}

/// Registration keys from `ip`: 5 accounts per address per hour.
pub fn registration_keys(ip: Option<IpAddr>) -> Vec<(String, u32)> {
    ip.map(|ip| vec![(ip.to_string(), 5)]).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_apply_per_key_and_spare_others() {
        let throttle = Throttle::new(60);
        let ip: IpAddr = "203.0.113.7".parse().unwrap();
        let victim = login_keys(Some(ip), "Victim");
        for _ in 0..8 {
            assert!(!throttle.blocked(&victim));
            throttle.record(&victim);
        }
        assert!(throttle.blocked(&victim));
        // The same address may still log in as someone else, and other addresses as the victim.
        assert!(!throttle.blocked(&login_keys(Some(ip), "Other")));
        assert!(!throttle.blocked(&login_keys(Some("198.51.100.1".parse().unwrap()), "Victim")));
        // Without an address (CLI, tests) nothing is limited.
        assert!(login_keys(None, "Victim").is_empty());
    }

    #[test]
    fn an_address_is_limited_across_names() {
        let throttle = Throttle::new(60);
        let ip: IpAddr = "203.0.113.8".parse().unwrap();
        for i in 0..40 {
            throttle.record(&login_keys(Some(ip), &format!("name{i}")));
        }
        assert!(throttle.blocked(&login_keys(Some(ip), "fresh")));
    }
}
