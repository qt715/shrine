use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;

const LIMIT: usize = 10 * 1024 * 1024;
type CachedImage = (Instant, String, Bytes);
static CACHE: LazyLock<Mutex<HashMap<String, CachedImage>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub async fn proxy(Query(query): Query<HashMap<String, String>>) -> Response {
    let Some(raw) = query.get("url") else { return StatusCode::BAD_REQUEST.into_response() };
    if let Some((at, mime, data)) = CACHE.lock().unwrap().get(raw)
        && at.elapsed() < Duration::from_secs(300)
    {
        return ([("content-type", mime.clone())], data.clone()).into_response();
    }
    match tokio::time::timeout(Duration::from_secs(15), fetch(raw)).await {
        Ok(Ok((mime, bytes))) => {
            let mut cache = CACHE.lock().unwrap();
            // Bound total retained bytes, not only entry count.
            if cache.values().map(|(_, _, b)| b.len()).sum::<usize>() + bytes.len() > 32 * 1024 * 1024 {
                cache.clear();
            }
            cache.insert(raw.clone(), (Instant::now(), mime.clone(), bytes.clone()));
            ([("content-type", mime), ("cache-control", "public, max-age=300".to_owned())], bytes).into_response()
        }
        _ => StatusCode::BAD_GATEWAY.into_response(),
    }
}
fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_multicast()
                || ip.is_broadcast()
                || ip.is_unspecified()
                || ip.is_documentation()
                || ip.octets()[0] == 0
                || ip.octets()[0] >= 224
                || (ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1]))
                || (ip.octets()[0] == 198 && (18..=19).contains(&ip.octets()[1])))
        }
        IpAddr::V6(ip) => ip.to_ipv4_mapped().map(|v| public_ip(IpAddr::V4(v))).unwrap_or_else(|| {
            // Only globally routed unicast; excludes local, transition, multicast and documentation ranges.
            let segments = ip.segments();
            (segments[0] & 0xe000) == 0x2000
                && !(segments[0] == 0x2001 && (segments[1] < 0x200 || segments[1] == 0xdb8))
                && segments[0] != 0x2002
        }),
    }
}
async fn fetch(raw: &str) -> anyhow::Result<(String, Bytes)> {
    let mut url = reqwest::Url::parse(raw)?;
    for _ in 0..5 {
        anyhow::ensure!(
            matches!(url.scheme(), "http" | "https") && url.username().is_empty() && url.password().is_none(),
            "Invalid media URL"
        );
        let host = url.host_str().ok_or_else(|| anyhow::anyhow!("Missing host"))?;
        anyhow::ensure!(!crate::state::avoided_host(host), "Media host is avoided");
        let port = url.port_or_known_default().ok_or_else(|| anyhow::anyhow!("Missing port"))?;
        let addresses: Vec<_> = tokio::net::lookup_host((host.trim_matches(['[', ']']), port)).await?.collect();
        anyhow::ensure!(!addresses.is_empty() && addresses.iter().all(|a| public_ip(a.ip())), "Non-public media address");
        // Pin the checked resolution and revalidate every redirect, preventing DNS rebinding.
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(host, &addresses)
            .timeout(Duration::from_secs(10))
            .user_agent("Shrine image proxy")
            .build()?;
        let response = client.get(url.clone()).send().await?;
        if response.status().is_redirection() {
            let location = response.headers().get("location").ok_or_else(|| anyhow::anyhow!("Missing redirect"))?.to_str()?;
            url = url.join(location)?;
            continue;
        }
        let response = response.error_for_status()?;
        let mime = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
        anyhow::ensure!(mime.starts_with("image/") && !mime.starts_with("image/svg"), "Not a raster image");
        anyhow::ensure!(response.content_length().is_none_or(|n| n <= LIMIT as u64), "Image too large");
        let mut stream = response.bytes_stream();
        let mut data = BytesMut::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            anyhow::ensure!(data.len() + chunk.len() <= LIMIT, "Image too large");
            data.extend_from_slice(&chunk);
        }
        return Ok((mime, data.freeze()));
    }
    anyhow::bail!("Too many media redirects")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_internal_addresses() {
        for ip in
            ["127.0.0.1", "10.0.0.1", "169.254.169.254", "100.64.0.1", "::1", "::ffff:127.0.0.1", "fc00::1", "2001:db8::1", "2002:7f00:1::"]
        {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "8.8.8.8", "2606:4700:4700::1111"] {
            assert!(public_ip(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn avoided_hosts_are_never_fetched() {
        for host in ["osu.ppy.sh", "OSU.PPY.SH.", "osu.direct", "api.osu.direct"] {
            assert!(crate::state::avoided_host(host), "{host}");
        }
        for host in ["assets.ppy.sh", "catboy.best", "notosu.direct"] {
            assert!(!crate::state::avoided_host(host), "{host}");
        }
    }
}
