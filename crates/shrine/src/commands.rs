//! Chat bot commands (`!help` etc.) and `/np` pp replies.

use shrine_bancho::server as packets;

use crate::online::Session;
use crate::scoring::{self, mods};
use crate::state::AppState;

const MOD_NAMES: &[(&str, &str, u32)] = &[
    ("NF", "NoFail", mods::NO_FAIL),
    ("EZ", "Easy", mods::EASY),
    ("HD", "Hidden", mods::HIDDEN),
    ("HR", "HardRock", mods::HARD_ROCK),
    ("DT", "DoubleTime", mods::DOUBLE_TIME),
    ("NC", "Nightcore", mods::NIGHTCORE | mods::DOUBLE_TIME),
    ("HT", "HalfTime", mods::HALF_TIME),
    ("FL", "Flashlight", mods::FLASHLIGHT),
    ("RX", "Relax", mods::RELAX),
    ("SO", "SpunOut", 4096),
    ("TD", "TouchDevice", 4),
];

/// Runs a command or `/np` and returns the bot's reply, if any.
pub async fn run(app: &AppState, sender: &Session, text: &str) -> Option<String> {
    if let Some(np) = text.strip_prefix("\x01ACTION ") {
        return now_playing(app, sender, np.trim_end_matches('\x01')).await;
    }
    let text = text.strip_prefix('!')?;
    let mut args = text.split_whitespace();
    let command = args.next()?.to_ascii_lowercase();
    let args: Vec<&str> = args.collect();
    let reply = match command.as_str() {
        "help" | "h" => Ok("Commands: !roll [max], !stats [user], !last, !with <mods/acc> (after /np), !help".to_owned()),
        "roll" => {
            let max = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(100).max(1);
            Ok(format!("{} rolls {}!", sender.identity.username, rand::random_range(0..=max)))
        }
        "stats" => stats(app, sender, args.first().copied()).await,
        "last" | "r" | "recent" => last(app, sender).await,
        "with" => with(app, sender, &args).await,
        "alert" if sender.identity.is_staff => {
            let msg = args.join(" ");
            app.online.broadcast_stable(&packets::notification(&msg), None);
            Ok("Alert sent.".to_owned())
        }
        _ => return None,
    };
    Some(reply.unwrap_or_else(|e| {
        tracing::warn!("command !{command} failed: {e:#}");
        "Something went wrong.".to_owned()
    }))
}

async fn stats(app: &AppState, sender: &Session, name: Option<&str>) -> anyhow::Result<String> {
    let user = match name {
        Some(n) => crate::users::by_name(&app.db, n).await?,
        None => crate::users::by_id(&app.db, i64::from(sender.id())).await?,
    };
    let Some(user) = user else { return Ok("No such user.".to_owned()) };
    let mode = sender.state.lock().status.mode.min(3) as usize;
    let s = &scoring::load_stats(&app.db, user.id).await?[mode];
    Ok(format!(
        "{} | #{} | {:.0}pp | {:.2}% | {} plays | ranked score {}",
        user.username, s.rank, s.pp, s.accuracy, s.playcount, s.ranked_score
    ))
}

async fn last(app: &AppState, sender: &Session) -> anyhow::Result<String> {
    let Some(s) = crate::scores::latest_by_user(&app.db, i64::from(sender.id())).await? else {
        return Ok("No scores yet.".to_owned());
    };
    let name = app.beatmaps.by_id(s.beatmap_id).await?.map(|b| b.full_name()).unwrap_or_else(|| format!("beatmap {}", s.beatmap_id));
    Ok(format!(
        "{name} +{} | {} | {:.2}% | {}x | {} | {:.2}pp ({})",
        mod_string(s.mods as u32),
        s.grade,
        s.accuracy * 100.0,
        s.max_combo,
        s.score,
        s.pp,
        s.client
    ))
}

fn mod_string(bits: u32) -> String {
    let s = scoring::acronyms(bits).concat();
    if s.is_empty() { "NM".into() } else { s }
}

fn parse_mod_acronyms(s: &str) -> Option<u32> {
    let s = s.trim_start_matches('+').to_ascii_uppercase();
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut bits = 0;
    for chunk in s.as_bytes().chunks(2) {
        let acronym = std::str::from_utf8(chunk).ok()?;
        bits |= MOD_NAMES.iter().find(|(a, _, _)| *a == acronym)?.2;
    }
    Some(bits)
}

/// Extracts the beatmap id from a stable/lazer `/np` action.
fn np_beatmap_id(text: &str) -> Option<i64> {
    let start = text.find("[http")?;
    let url = text[start + 1..].split_whitespace().next()?;
    let digits: String = url.chars().rev().take_while(char::is_ascii_digit).collect::<Vec<_>>().into_iter().rev().collect();
    let after = &url[..url.len() - digits.len()];
    // .../b/123, .../beatmaps/123, ...#/123, ...#osu/123
    (after.ends_with('/')).then_some(())?;
    digits.parse().ok()
}

async fn now_playing(app: &AppState, sender: &Session, text: &str) -> Option<String> {
    let map_id = np_beatmap_id(text)?;
    let mut bits = 0;
    for (_, name, bit) in MOD_NAMES {
        if text.contains(&format!("+{name}")) {
            bits |= bit;
        }
    }
    let mode = sender.state.lock().status.mode.min(3);
    sender.state.lock().last_np = Some((map_id, mode));
    Some(pp_reply(app, map_id, mode, bits, None).await.unwrap_or_else(|e| {
        tracing::warn!("/np pp for {map_id} failed: {e:#}");
        "Could not calculate pp for that map.".to_owned()
    }))
}

async fn with(app: &AppState, sender: &Session, args: &[&str]) -> anyhow::Result<String> {
    let Some((map_id, mode)) = sender.state.lock().last_np else {
        return Ok("/np a map to me first.".to_owned());
    };
    let mut bits = 0;
    let mut acc = None;
    for arg in args {
        if let Some(a) = arg.trim_end_matches('%').parse::<f64>().ok().filter(|a| (0.0..=100.0).contains(a)) {
            acc = Some(a);
        } else if let Some(b) = parse_mod_acronyms(arg) {
            bits |= b;
        } else {
            return Ok(format!("Unknown argument '{arg}'."));
        }
    }
    pp_reply(app, map_id, mode, bits, acc).await
}

async fn pp_reply(app: &AppState, map_id: i64, mode: u8, bits: u32, acc: Option<f64>) -> anyhow::Result<String> {
    let Some(map) = app.beatmaps.by_id(map_id).await? else {
        return Ok("Unknown beatmap.".to_owned());
    };
    let path = app.beatmaps.osu_file(&map).await?;
    let accs: Vec<f64> = match acc {
        Some(a) => vec![a],
        None => vec![95.0, 98.0, 99.0, 100.0],
    };
    let mode = if map.mode != 0 { map.mode as u8 } else { mode };
    let (stars, pps) = tokio::task::spawn_blocking({
        let accs = accs.clone();
        move || scoring::pp_table(&path, mode, bits, &accs)
    })
    .await??;
    let table: Vec<String> = accs.iter().zip(&pps).map(|(a, pp)| format!("{a}%: {pp:.2}pp")).collect();
    Ok(format!("{} +{} | {} | {stars:.2}★", map.full_name(), mod_string(bits), table.join(" | ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_np_links() {
        let stable = "is listening to [https://osu.shrine.localhost/b/75 Kenji Ninuma - DISCO PRINCE [Normal]]";
        assert_eq!(np_beatmap_id(stable), Some(75));
        let modern = "is playing [https://osu.ppy.sh/beatmapsets/1#osu/75 Kenji Ninuma - DISCO PRINCE [Normal]] +Hidden";
        assert_eq!(np_beatmap_id(modern), Some(75));
        assert_eq!(np_beatmap_id("is listening to nothing"), None);
    }

    #[test]
    fn parses_mod_strings() {
        assert_eq!(parse_mod_acronyms("+HDDT"), Some(mods::HIDDEN | mods::DOUBLE_TIME));
        assert_eq!(parse_mod_acronyms("XX"), None);
    }
}
