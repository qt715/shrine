//! Formatting helpers and small components shared by every page.

use std::collections::HashMap;

use maud::{Markup, html};
use serde_json::Value;
use sqlx::AssertSqlSafe;

use crate::beatmaps::{Beatmap, status};
use crate::scores::ScoreRow;
use crate::state::AppState;

pub const MODE_SLUGS: [&str; 4] = ["osu", "taiko", "fruits", "mania"];
pub const MODE_NAMES: [&str; 4] = ["osu!", "osu!taiko", "osu!catch", "osu!mania"];

pub fn mode_slug(mode: i64) -> &'static str {
    MODE_SLUGS.get(mode as usize).copied().unwrap_or("osu")
}

pub fn mode_name(mode: i64) -> &'static str {
    MODE_NAMES.get(mode as usize).copied().unwrap_or("osu!")
}

/// Accepts slugs (`osu`, `fruits`, `catch`…) and ruleset ids (`0`..`3`).
pub fn parse_mode(value: &str) -> Option<i64> {
    match value {
        "osu" | "0" => Some(0),
        "taiko" | "1" => Some(1),
        "fruits" | "catch" | "2" => Some(2),
        "mania" | "3" => Some(3),
        _ => None,
    }
}

/// `1234567` → `1,234,567`.
pub fn number(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if value < 0 {
        out.push('-');
    }
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn pp(value: f64) -> String {
    format!("{}pp", number(value.round() as i64))
}

/// Accuracy given as a fraction (`0.9876`) or a percentage (`98.76`).
pub fn accuracy(value: f64) -> String {
    let percent = if value <= 1.0 { value * 100.0 } else { value };
    format!("{percent:.2}%")
}

/// `125` → `2:05`; hours appear once needed.
pub fn duration(seconds: i64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// Playtime the way osu-web shows it: `12d 3h 4m`.
pub fn playtime(seconds: i64) -> String {
    let (d, h, m) = (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60);
    if d > 0 { format!("{d}d {h}h {m}m") } else { format!("{h}h {m}m") }
}

/// A `<time>` element showing relative time, with the exact UTC time on hover.
pub fn ago(ts: i64) -> Markup {
    let Some(at) = chrono::DateTime::from_timestamp(ts, 0) else { return html! {} };
    let diff = crate::online::now() - ts;
    let text = match diff {
        ..60 => "just now".to_owned(),
        60..3600 => plural(diff / 60, "minute"),
        3600..86400 => plural(diff / 3600, "hour"),
        86400..2_592_000 => plural(diff / 86400, "day"),
        2_592_000..31_536_000 => plural(diff / 2_592_000, "month"),
        _ => plural(diff / 31_536_000, "year"),
    };
    html! { time datetime=(at.to_rfc3339()) title=(at.format("%Y-%m-%d %H:%M UTC")) { (text) } }
}

fn plural(n: i64, unit: &str) -> String {
    if n == 1 { format!("1 {unit} ago") } else { format!("{n} {unit}s ago") }
}

pub fn date(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0).map(|d| d.format("%-d %B %Y").to_string()).unwrap_or_default()
}

/// Flag emoji from regional indicators, with the code as tooltip.
pub fn flag(country: &str) -> Markup {
    let bytes = country.as_bytes();
    if bytes.len() != 2 || !bytes[0].is_ascii_alphabetic() || !bytes[1].is_ascii_alphabetic() {
        // No emoji: the white flag is missing from many fonts and renders as a box.
        return html! { span.flag.flag-unknown title="Unknown country" { "?" } };
    }
    let code_bytes = [bytes[0].to_ascii_uppercase(), bytes[1].to_ascii_uppercase()];
    let code = std::str::from_utf8(&code_bytes).unwrap_or("XX");
    if code == "XX" {
        return html! { span.flag.flag-unknown title="Unknown country" { "?" } };
    }
    let c0 = char::from_u32(0x1F1E6 + u32::from(code_bytes[0] - b'A')).unwrap_or('?');
    let c1 = char::from_u32(0x1F1E6 + u32::from(code_bytes[1] - b'A')).unwrap_or('?');
    let mut emoji = [0u8; 8];
    let n0 = c0.encode_utf8(&mut emoji[..4]).len();
    let n1 = c1.encode_utf8(&mut emoji[n0..n0 + 4]).len();
    let emoji = std::str::from_utf8(&emoji[..n0 + n1]).unwrap_or("?");
    html! { span.flag title=(code) { (emoji) } }
}

pub fn avatar(user_id: i64, size: u32) -> Markup {
    html! { img.avatar src={ "/a/" (user_id) } width=(size) height=(size) loading="lazy" alt=""; }
}

/// Flag + linked username.
pub fn user_link(user_id: i64, username: &str, country: &str) -> Markup {
    html! { span.user { (flag(country)) " " a href={ "/users/" (user_id) } { (username) } } }
}

pub fn beatmap_url(map: &Beatmap) -> String {
    format!("/beatmapsets/{}?b={}", map.set_id, map.id)
}

/// `Artist - Title [Version]`, linked.
pub fn beatmap_title(map: &Beatmap) -> Markup {
    html! {
        a.map href=(beatmap_url(map)) {
            span.map-artist { (map.artist) } " – " span.map-title { (map.title) } " " span.map-version { "[" (map.version) "]" }
        }
    }
}

pub fn status_name(value: i64) -> &'static str {
    match value {
        status::RANKED => "ranked",
        status::APPROVED => "approved",
        status::QUALIFIED => "qualified",
        status::LOVED => "loved",
        -1 => "wip",
        -2 => "graveyard",
        _ => "pending",
    }
}

pub fn status_badge(value: i64) -> Markup {
    let name = status_name(value);
    html! { span class={ "badge status-" (name) } { (name) } }
}

/// Grade badge; `passed = false` shows F regardless of the stored grade.
pub fn grade(grade: &str, passed: bool) -> Markup {
    let (label, class) = match (passed, grade) {
        (false, _) => ("F", "f"),
        (_, "XH") => ("SS", "xh"),
        (_, "X") => ("SS", "x"),
        (_, "SH") => ("S", "sh"),
        (_, "S") => ("S", "s"),
        (_, "A") => ("A", "a"),
        (_, "B") => ("B", "b"),
        (_, "C") => ("C", "c"),
        (_, "D") => ("D", "d"),
        _ => ("F", "f"),
    };
    html! { span class={ "grade grade-" (class) } { (label) } }
}

/// Mod acronyms. lazer scores show their settings (e.g. `DT 1.3x`) on hover.
pub fn mods(score: &ScoreRow) -> Markup {
    if let Some(Value::Array(mods)) = score.mods_json.as_deref().and_then(|j| serde_json::from_str::<Value>(j).ok()) {
        let list: Vec<(String, String)> = mods
            .iter()
            .filter_map(|m| {
                let acronym = m["acronym"].as_str()?.to_owned();
                let settings = match m.get("settings") {
                    Some(Value::Object(s)) if !s.is_empty() => s.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join(", "),
                    _ => String::new(),
                };
                Some((acronym, settings))
            })
            .collect();
        return html! {
            span.mods {
                @for (acronym, settings) in &list {
                    span.mod title=[(!settings.is_empty()).then_some(settings)] { (acronym) }
                }
            }
        };
    }
    let bits = score.mods as u32;
    if bits == 0 {
        return html! { span.mods {} };
    }
    let mods = rosu_mods::GameModsIntermode::from_bits(bits);
    html! {
        span.mods {
            @for m in mods.iter() {
                span.mod { (m.acronym().as_str()) }
            }
        }
    }
}

pub fn client_badge(client: &str) -> Markup {
    html! { span class={ "badge client-" (client) } { (client) } }
}

/// Previous/next links; `href(page)` builds the URL for a 1-based page.
pub fn pagination(page: i64, has_next: bool, href: impl Fn(i64) -> String) -> Markup {
    html! {
        @if page > 1 || has_next {
            nav.pagination {
                @if page > 1 { a href=(href(page - 1)) rel="prev" { "← Previous" } } @else { span {} }
                span.page { "Page " (page) }
                @if has_next { a href=(href(page + 1)) rel="next" { "Next →" } } @else { span {} }
            }
        }
    }
}

/// Mode tabs linking to `href(slug)`.
pub fn mode_tabs(current: i64, href: impl Fn(&str) -> String) -> Markup {
    html! {
        nav.tabs {
            @for (i, slug) in MODE_SLUGS.iter().enumerate() {
                a href=(href(slug)) class=[(i as i64 == current).then_some("active")] { (MODE_NAMES[i]) }
            }
        }
    }
}

/// Hidden anti-CSRF field for forms posted by a logged-in user.
pub fn csrf_field(session: &super::session::SessionUser) -> Markup {
    html! { input type="hidden" name="csrf" value=(session.csrf); }
}

/// Loads the beatmaps referenced by `md5s`, using `Beatmaps`' frozen cache first and
/// fetching only uncached hashes from SQLite in one query.
pub async fn maps_for<'a>(app: &AppState, md5s: impl IntoIterator<Item = &'a str>) -> anyhow::Result<HashMap<String, Beatmap>> {
    let mut unique: Vec<&'a str> = md5s.into_iter().collect();
    unique.sort_unstable();
    unique.dedup();
    let mut out = HashMap::with_capacity(unique.len());
    let mut missing = Vec::new();
    for md5 in unique {
        if let Some(map) = app.beatmaps.cached_by_md5(md5) {
            out.insert(map.md5.clone(), map);
        } else {
            missing.push(md5);
        }
    }
    if !missing.is_empty() {
        let placeholders = vec!["?"; missing.len()].join(",");
        let mut query = sqlx::query_as::<_, Beatmap>(AssertSqlSafe(format!("SELECT * FROM beatmaps WHERE md5 IN ({placeholders})")));
        for md5 in missing {
            query = query.bind(md5);
        }
        for map in query.fetch_all(&app.db).await? {
            app.beatmaps.cache_beatmap(&map);
            out.insert(map.md5.clone(), map);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_get_thousands_separators() {
        assert_eq!(number(0), "0");
        assert_eq!(number(999), "999");
        assert_eq!(number(1000), "1,000");
        assert_eq!(number(-1234567), "-1,234,567");
    }

    #[test]
    fn flags_reject_non_letters() {
        assert_eq!(flag("de").into_string(), r#"<span class="flag" title="DE">🇩🇪</span>"#);
        assert!(flag("1<").into_string().contains("Unknown"));
    }
}
