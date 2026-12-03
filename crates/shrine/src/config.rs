use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Base domain. stable is launched with `-devserver <domain>` and then
    /// talks to `c.<domain>`, `osu.<domain>`, `a.<domain>`, `b.<domain>`.
    pub domain: String,
    /// Directory for the database, replays, beatmap cache, avatars, certs.
    pub data_dir: PathBuf,
    #[serde(default)]
    pub http: Option<HttpConfig>,
    #[serde(default)]
    pub https: Option<HttpsConfig>,
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub beatmaps: BeatmapConfig,
    #[serde(default)]
    pub matchmaking: MatchmakingConfig,
    #[serde(default, deserialize_with = "crate::webhooks::deserialize_endpoints", skip_serializing_if = "Vec::is_empty")]
    pub webhooks: Vec<crate::webhooks::Endpoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MatchmakingConfig {
    pub enabled: bool,
    pub quick_play_players: usize,
    pub quick_play_rounds: usize,
    pub stage_seconds: u64,
    pub pool_maps: usize,
    pub star_bands: Vec<f64>,
}

impl Default for MatchmakingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            quick_play_players: 2,
            quick_play_rounds: 3,
            stage_seconds: 15,
            pool_maps: 50,
            star_bands: vec![2.0, 3.0, 4.0, 5.0, 6.0],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpConfig {
    /// One address or a list. `*.localhost` names resolve to `::1` before
    /// `127.0.0.1`, so local setups should listen on both.
    #[serde(deserialize_with = "one_or_many")]
    pub listen: Vec<SocketAddr>,
    /// A reverse proxy or tunnel (Caddy, Cloudflare Tunnel, ...) terminates HTTPS on port 443
    /// and forwards here: public links use `https://` without a port, and the client address is
    /// the last `X-Forwarded-For` entry. Only enable it when the port isn't reachable directly.
    #[serde(default)]
    pub behind_proxy: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpsConfig {
    #[serde(deserialize_with = "one_or_many")]
    pub listen: Vec<SocketAddr>,
    /// PEM certificate chain; relative paths are resolved against `data_dir`.
    pub cert: PathBuf,
    pub key: PathBuf,
}

fn one_or_many<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<SocketAddr>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(SocketAddr),
        Many(Vec<SocketAddr>),
    }
    let addrs = match OneOrMany::deserialize(d)? {
        OneOrMany::One(a) => vec![a],
        OneOrMany::Many(v) => v,
    };
    if addrs.is_empty() {
        return Err(serde::de::Error::custom("listen needs at least one address"));
    }
    Ok(addrs)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ServerConfig {
    pub name: String,
    /// Shown as a notification to stable clients and as a bot PM on login.
    pub welcome_message: String,
    /// Allow account creation from the game clients (`POST /users`).
    pub allow_registration: bool,
    /// Channels every client auto-joins: (name, topic).
    pub channels: Vec<ChannelConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelConfig {
    pub name: String,
    pub topic: String,
    #[serde(default = "yes")]
    pub auto_join: bool,
}

fn yes() -> bool {
    true
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            name: "Shrine".into(),
            welcome_message: "Welcome to Shrine!".into(),
            allow_registration: true,
            channels: vec![
                ChannelConfig { name: "#osu".into(), topic: "General discussion".into(), auto_join: true },
                ChannelConfig { name: "#announce".into(), topic: "Server announcements".into(), auto_join: true },
                // lazer joins #lazer by default (#osu is joined by stable).
                ChannelConfig { name: "#lazer".into(), topic: "osu!lazer discussion".into(), auto_join: false },
            ],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BeatmapConfig {
    /// Mirror exposing osu!api v2 shaped `/api/v2/{b,s,md5}/..`, `/osu/{id}`,
    /// `/d/{set}` and `/api/v2/search` (catboy.best / Mino compatible).
    pub mirror: String,
    /// Archive mirrors tried after the primary mirror, in order: URL templates with `{id}` (the
    /// set) and optionally `{no_video}` (`1` or `0`), or catboy-compatible base URLs.
    pub fallback_mirrors: Vec<String>,
    /// Mirrors with the same `/api/v2/{b,s,md5}/..` JSON, tried in order for beatmap metadata
    /// and `.osu` files when `mirror` fails (not when it answers 404).
    pub metadata_mirrors: Vec<String>,
    /// Award pp for loved maps (osu! itself does not).
    pub pp_for_loved: bool,
    /// Re-fetch metadata of maps that can still change status after this many seconds.
    pub unranked_refresh_secs: i64,
    /// Treat every difficulty up to `rank_all_max_stars` as ranked (leaderboards
    /// and pp), whatever its official status. Officially ranked and approved maps
    /// stay ranked above the cap; everything else above it keeps its status.
    pub rank_all: bool,
    /// Nomod star rating cap for `rank_all`, inclusive.
    pub rank_all_max_stars: f64,
    /// Count lazer's DT/NC/HT/DC at custom speeds as ranked (osu! only ranks the
    /// default rates). pp is calculated at the played rate.
    pub rank_custom_rates: bool,
}

impl Default for BeatmapConfig {
    fn default() -> Self {
        Self {
            mirror: "https://catboy.best".into(),
            fallback_mirrors: vec![
                "https://api.nerinyan.moe/d/{id}?noVideo={no_video}".into(),
                "https://beatconnect.io/b/{id}".into(),
                "https://dl.sayobot.cn/beatmaps/download/full/{id}".into(),
            ],
            metadata_mirrors: vec!["https://mirror.hinamizawa.ai".into()],
            pp_for_loved: false,
            unranked_refresh_secs: 24 * 3600,
            rank_all: false,
            rank_all_max_stars: 20.0,
            rank_custom_rates: false,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut config: Self = toml::from_str(&text).map_err(|e: toml::de::Error| {
            // The full TOML diagnostic includes source lines that may contain webhook credentials.
            let line = e.span().map_or(1, |span| text.as_bytes()[..span.start].iter().filter(|&&b| b == b'\n').count() + 1);
            anyhow::anyhow!("parsing {} at line {line}: {}", path.display(), e.message())
        })?;
        if config.data_dir.is_relative()
            && let Some(dir) = path.parent()
        {
            config.data_dir = dir.join(&config.data_dir);
        }
        config.domain = config.domain.trim().trim_end_matches('.').to_ascii_lowercase();
        if config.http.is_none() && config.https.is_none() {
            anyhow::bail!("configure at least one of [http] or [https]");
        }
        Ok(config)
    }

    /// Local setup: own CA, HTTPS on 443 and plain HTTP on 8080, both on loopback.
    pub fn example() -> Self {
        Self {
            domain: "shrine.localhost".into(),
            data_dir: "data".into(),
            http: Some(HttpConfig { listen: vec!["127.0.0.1:8080".parse().unwrap(), "[::1]:8080".parse().unwrap()], behind_proxy: false }),
            https: Some(HttpsConfig {
                listen: vec!["127.0.0.1:443".parse().unwrap(), "[::1]:443".parse().unwrap()],
                cert: "certs/server.crt".into(),
                key: "certs/server.key".into(),
            }),
            server: ServerConfig::default(),
            beatmaps: BeatmapConfig::default(),
            matchmaking: MatchmakingConfig::default(),
            webhooks: Vec::new(),
        }
    }

    /// Hosted setup: plain HTTP on loopback behind a proxy that holds the public certificate.
    pub fn hosted(domain: &str) -> Self {
        Self {
            domain: domain.trim().trim_end_matches('.').to_ascii_lowercase(),
            http: Some(HttpConfig { listen: vec!["127.0.0.1:8080".parse().unwrap()], behind_proxy: true }),
            https: None,
            ..Self::example()
        }
    }

    pub fn data_path(&self, rel: impl AsRef<Path>) -> PathBuf {
        self.data_dir.join(rel)
    }

    /// Public base URL for the web/API host, preferring HTTPS when configured.
    pub fn web_base(&self) -> String {
        match (&self.https, &self.http) {
            (Some(https), _) => format!("https://osu.{}{}", self.domain, port_suffix(https.listen[0], 443)),
            (None, Some(http)) if http.behind_proxy => format!("https://osu.{}", self.domain),
            (None, Some(http)) => format!("http://osu.{}{}", self.domain, port_suffix(http.listen[0], 80)),
            (None, None) => unreachable!("validated at load"),
        }
    }

    pub fn behind_proxy(&self) -> bool {
        self.http.as_ref().is_some_and(|h| h.behind_proxy)
    }
}

/// The client's address: the peer, or with `behind_proxy` the last `X-Forwarded-For` entry
/// (the one the proxy added; earlier entries come from the client and can be forged).
pub fn client_ip(config: &Config, headers: &axum::http::HeaderMap, peer: Option<SocketAddr>) -> Option<std::net::IpAddr> {
    if config.behind_proxy() {
        let forwarded = headers.get_all("x-forwarded-for").iter().filter_map(|v| v.to_str().ok()).collect::<Vec<_>>().join(",");
        forwarded.rsplit(',').next().and_then(|ip| ip.trim().parse().ok())
    } else {
        peer.map(|p| p.ip())
    }
}

fn port_suffix(addr: SocketAddr, default: u16) -> String {
    if addr.port() == default { String::new() } else { format!(":{}", addr.port()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosted_config_links_https_and_trusts_only_the_proxy_hop() {
        let hosted = Config::hosted("Example.COM.");
        assert_eq!(hosted.web_base(), "https://osu.example.com");
        assert_eq!(Config::example().web_base(), "https://osu.shrine.localhost");
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-forwarded-for", "6.6.6.6, 203.0.113.7".parse().unwrap());
        let peer = Some("127.0.0.1:5000".parse().unwrap());
        assert_eq!(client_ip(&hosted, &headers, peer), Some("203.0.113.7".parse().unwrap()));
        // Without a proxy the header is the client's own claim and ignored.
        assert_eq!(client_ip(&Config::example(), &headers, peer), Some("127.0.0.1".parse().unwrap()));
        let written: Config = toml::from_str(&toml::to_string_pretty(&hosted).unwrap()).unwrap();
        assert!(written.behind_proxy() && written.https.is_none());
    }
}
