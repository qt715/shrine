//! Formatting helpers and small components shared by every page.

use std::collections::HashMap;
use std::fmt::Write as _;

use chrono::{Datelike, Timelike};
use maud::{Markup, PreEscaped, Render, html};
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

/// CSS class for a star rating's colour, in 0.1★ steps (`sr-0` … `sr-100`); see [`star_css`].
pub fn star_class(stars: f64) -> String {
    format!("sr-{}", star_step(stars))
}

fn star_step(stars: f64) -> u32 {
    (stars * 10.0).round().clamp(0.0, 100.0) as u32
}

fn star_rgb(step: u32) -> [u8; 3] {
    const STOPS: [(f64, [u8; 3]); 11] = [
        (0.1, [0x42, 0x90, 0xfb]),
        (1.25, [0x4f, 0xc0, 0xff]),
        (2.0, [0x4f, 0xff, 0xd5]),
        (2.5, [0x7c, 0xff, 0x4f]),
        (3.3, [0xf6, 0xf0, 0x5c]),
        (4.2, [0xff, 0x80, 0x68]),
        (4.9, [0xff, 0x4e, 0x6f]),
        (5.8, [0xc6, 0x45, 0xb8]),
        (6.7, [0x65, 0x63, 0xde]),
        (7.7, [0x18, 0x15, 0x8e]),
        (9.0, [0x00, 0x00, 0x00]),
    ];
    let stars = f64::from(step) / 10.0;
    if stars < 0.1 {
        return [0xaa, 0xaa, 0xaa];
    }
    if stars >= 9.0 {
        return [0, 0, 0];
    }
    let i = STOPS.iter().rposition(|(s, _)| *s <= stars).unwrap_or(0);
    let ((s0, a), (s1, b)) = (STOPS[i], STOPS[i + 1]);
    let t = (stars - s0) / (s1 - s0);
    let mix = |x: u8, y: u8| {
        let (x, y) = ((f64::from(x) / 255.0).powf(2.2), (f64::from(y) / 255.0).powf(2.2));
        ((x + (y - x) * t).powf(1.0 / 2.2) * 255.0).round() as u8
    };
    [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2])]
}

pub(super) fn star_color(stars: f64) -> String {
    let [r, g, b] = star_rgb(star_step(stars));
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// One rule per [`star_class`] setting `--sr` (background) and `--sr-fg` (text on it): the
/// osu! star rating spectrum, interpolated like osu-web's (sRGB, gamma 2.2). The site's CSP
/// forbids inline styles, so the colour can't be set per element.
pub fn star_css() -> String {
    let mut css = String::new();
    for step in 0..=100 {
        let [r, g, b] = star_rgb(step);
        let fg = if step >= 65 { "#f6f05c" } else { "rgb(0 0 0/.75)" };
        let _ = writeln!(css, ".sr-{step}{{--sr:#{r:02x}{g:02x}{b:02x};--sr-fg:{fg}}}");
    }
    css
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

fn write_number(out: &mut String, value: i64) {
    if value < 0 {
        out.push('-');
    }
    let mut n = value.unsigned_abs();
    let mut buf = [0u8; 26];
    let mut pos = buf.len();
    let mut count = 0u8;
    loop {
        if count == 3 {
            pos -= 1;
            buf[pos] = b',';
            count = 0;
        }
        pos -= 1;
        buf[pos] = b'0' + (n % 10) as u8;
        n /= 10;
        count += 1;
        if n == 0 {
            break;
        }
    }
    out.push_str(std::str::from_utf8(&buf[pos..]).unwrap_or("0"));
}

/// `1234567` → `1,234,567`.
pub fn number(value: i64) -> String {
    let mut out = String::with_capacity(27);
    write_number(&mut out, value);
    out
}

pub fn pp(value: f64) -> String {
    let mut out = String::with_capacity(29);
    write_number(&mut out, value.round() as i64);
    out.push_str("pp");
    out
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
pub fn ago(ts: i64) -> impl Render {
    struct Ago(i64);
    impl Render for Ago {
        fn render_to(&self, out: &mut String) {
            let Some(at) = chrono::DateTime::from_timestamp(self.0, 0) else { return };
            let diff = crate::online::now() - self.0;
            let _ = write!(
                out,
                "<time datetime=\"{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00\" title=\"{:04}-{:02}-{:02} {:02}:{:02} UTC\">",
                at.year(),
                at.month(),
                at.day(),
                at.hour(),
                at.minute(),
                at.second(),
                at.year(),
                at.month(),
                at.day(),
                at.hour(),
                at.minute(),
            );
            match diff {
                ..60 => out.push_str("just now"),
                60..3600 => write_plural(out, diff / 60, "minute"),
                3600..86400 => write_plural(out, diff / 3600, "hour"),
                86400..2_592_000 => write_plural(out, diff / 86400, "day"),
                2_592_000..31_536_000 => write_plural(out, diff / 2_592_000, "month"),
                _ => write_plural(out, diff / 31_536_000, "year"),
            }
            out.push_str("</time>");
        }
    }
    Ago(ts)
}

fn write_plural(out: &mut String, n: i64, unit: &str) {
    let _ = write!(out, "{n} {unit}");
    if n != 1 {
        out.push('s');
    }
    out.push_str(" ago");
}

pub fn date(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0).map(|d| d.format("%-d %B %Y").to_string()).unwrap_or_default()
}

/// Flag emoji from regional indicators, with the code as tooltip.
pub fn flag(country: &str) -> impl Render + '_ {
    struct Flag<'a>(&'a str);
    impl Render for Flag<'_> {
        fn render_to(&self, out: &mut String) {
            let bytes = self.0.as_bytes();
            if bytes.len() != 2 || !bytes[0].is_ascii_alphabetic() || !bytes[1].is_ascii_alphabetic() {
                // No emoji: the white flag is missing from many fonts and renders as a box.
                out.push_str(r#"<span class="flag flag-unknown" title="Unknown country">?</span>"#);
                return;
            }
            let code_bytes = [bytes[0].to_ascii_uppercase(), bytes[1].to_ascii_uppercase()];
            let code = std::str::from_utf8(&code_bytes).unwrap_or("XX");
            if code == "XX" {
                out.push_str(r#"<span class="flag flag-unknown" title="Unknown country">?</span>"#);
                return;
            }
            let c0 = char::from_u32(0x1F1E6 + u32::from(code_bytes[0] - b'A')).unwrap_or('?');
            let c1 = char::from_u32(0x1F1E6 + u32::from(code_bytes[1] - b'A')).unwrap_or('?');
            out.push_str(r#"<span class="flag" title=""#);
            out.push_str(code);
            out.push_str(r#"">"#);
            out.push(c0);
            out.push(c1);
            out.push_str("</span>");
        }
    }
    Flag(country)
}

pub fn avatar(user_id: i64, size: u32) -> impl Render {
    struct Avatar(i64, u32);
    impl Render for Avatar {
        fn render_to(&self, out: &mut String) {
            // Unversioned (no app state here), so served with a short max-age and an ETag.
            let _ = write!(out, r#"<img class="avatar" src="/a/{}" width="{}" height="{}" loading="lazy" alt="">"#, self.0, self.1, self.1);
        }
    }
    Avatar(user_id, size)
}

/// Flag + linked username.
pub fn user_link(user_id: i64, username: &str, country: &str) -> Markup {
    html! { span.user { (flag(country)) " " a href={ "/users/" (user_id) } { (username) } } }
}

pub fn beatmap_url(map: &Beatmap) -> String {
    format!("/beatmapsets/{}?b={}", map.set_id, map.id)
}

pub(super) fn beatmap_cover(set_id: i64) -> String {
    format!("https://assets.ppy.sh/beatmaps/{set_id}/covers/cover.jpg")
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
pub fn grade(grade: &str, passed: bool) -> PreEscaped<&'static str> {
    PreEscaped(match (passed, grade) {
        (false, _) => r#"<span class="grade grade-f">F</span>"#,
        (_, "XH") => r#"<span class="grade grade-xh">SS</span>"#,
        (_, "X") => r#"<span class="grade grade-x">SS</span>"#,
        (_, "SH") => r#"<span class="grade grade-sh">S</span>"#,
        (_, "S") => r#"<span class="grade grade-s">S</span>"#,
        (_, "A") => r#"<span class="grade grade-a">A</span>"#,
        (_, "B") => r#"<span class="grade grade-b">B</span>"#,
        (_, "C") => r#"<span class="grade grade-c">C</span>"#,
        (_, "D") => r#"<span class="grade grade-d">D</span>"#,
        _ => r#"<span class="grade grade-f">F</span>"#,
    })
}

pub(super) fn grade_label(grade: &str, passed: bool) -> &'static str {
    match (passed, grade) {
        (true, "XH" | "X") => "SS",
        (true, "SH" | "S") => "S",
        (true, "A") => "A",
        (true, "B") => "B",
        (true, "C") => "C",
        (true, "D") => "D",
        _ => "F",
    }
}

fn mods_json(score: &ScoreRow) -> Option<Vec<Value>> {
    score.mods_json.as_deref().and_then(|j| serde_json::from_str(j).ok())
}

pub(super) fn mods_text(score: &ScoreRow) -> String {
    let mut text = String::from("+");
    if let Some(mods) = mods_json(score) {
        for acronym in mods.iter().filter_map(|m| m["acronym"].as_str()) {
            text.push_str(acronym);
        }
    } else {
        for m in rosu_mods::GameModsIntermode::from_bits(score.mods as u32).iter() {
            text.push_str(m.acronym().as_str());
        }
    }
    if text.len() == 1 { "No Mod".into() } else { text }
}

/// Mod acronyms. lazer scores show their settings (e.g. `DT 1.3x`) on hover.
pub fn mods(score: &ScoreRow) -> impl Render + '_ {
    struct Mods<'a>(&'a ScoreRow);
    impl Render for Mods<'_> {
        fn render_to(&self, out: &mut String) {
            if let Some(mods) = mods_json(self.0) {
                let list: Vec<(String, String)> = mods
                    .iter()
                    .filter_map(|m| {
                        let acronym = m["acronym"].as_str()?.to_owned();
                        let settings = match m.get("settings") {
                            Some(Value::Object(s)) if !s.is_empty() => {
                                s.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join(", ")
                            }
                            _ => String::new(),
                        };
                        Some((acronym, settings))
                    })
                    .collect();
                let rendered = html! {
                    span.mods {
                        @for (acronym, settings) in &list {
                            span.mod title=[(!settings.is_empty()).then_some(settings)] { (acronym) }
                        }
                    }
                };
                out.push_str(&rendered.0);
                return;
            }
            let bits = self.0.mods as u32;
            if bits == 0 {
                out.push_str(r#"<span class="mods"></span>"#);
                return;
            }
            out.push_str(r#"<span class="mods">"#);
            for m in rosu_mods::GameModsIntermode::from_bits(bits).iter() {
                out.push_str(r#"<span class="mod">"#);
                out.push_str(m.acronym().as_str());
                out.push_str("</span>");
            }
            out.push_str("</span>");
        }
    }
    Mods(score)
}

pub fn client_badge(client: &str) -> impl Render + '_ {
    struct ClientBadge<'a>(&'a str);
    impl Render for ClientBadge<'_> {
        fn render_to(&self, out: &mut String) {
            match self.0 {
                "stable" => out.push_str(r#"<span class="badge client-stable">stable</span>"#),
                "lazer" => out.push_str(r#"<span class="badge client-lazer">lazer</span>"#),
                other => out.push_str(&html! { span class={ "badge client-" (other) } { (other) } }.0),
            }
        }
    }
    ClientBadge(client)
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
        assert_eq!(flag("de").render().into_string(), r#"<span class="flag" title="DE">🇩🇪</span>"#);
        assert!(flag("1<").render().into_string().contains("Unknown"));
    }
}
