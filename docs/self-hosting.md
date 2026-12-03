# Self-hosting Shrine

Shrine is one binary with an SQLite database in its data folder. Players connect with stable's `-devserver <domain>` (lazer needs an [experimental launcher](../README.md#osulazer) that isn't public yet). Clients need valid HTTPS on these names:

`c.<domain>` `ce.<domain>` `c4.<domain>` `osu.<domain>` `a.<domain>` `b.<domain>`

Pick one way to put HTTPS in front of Shrine:

| Option | Good for | Players trust the certificate? |
|---|---|---|
| [Caddy on a VPS](#quickstart-vps--caddy) | public server, e.g. a GCP free-tier e2-micro | yes (Let's Encrypt) |
| [Cloudflare Tunnel](#cloudflare-tunnel) | home machine, no open ports | yes (Cloudflare) |
| [Tailscale](#tailscale) | friends on your tailnet only | no, they import Shrine's CA |

Running everything on your own PC instead is covered in the [README](../README.md#setup).

## Quickstart: VPS + Caddy

Any small Linux VPS works; Shrine uses well under 1 GB of RAM ([measured on an e2-micro](performance.md)). These steps assume Debian or Ubuntu and a domain you control. `example.com` stands for your domain throughout.

**1. DNS.** Add an `A` record `*.example.com` pointing at the VPS's public IP (or one record per name above). On GCP, also tick *Allow HTTP traffic* and *Allow HTTPS traffic* on the VM.

**2. Install Shrine** (as root, on the VPS):

```sh
curl -fsSL https://github.com/qt715/shrine/releases/latest/download/shrine-x86_64-linux.tar.gz | tar -xz -C /usr/local/bin shrine
useradd --system --create-home --home-dir /var/lib/shrine shrine
cd /var/lib/shrine && sudo -u shrine shrine init --domain example.com --behind-proxy
curl -fsSL -o /etc/systemd/system/shrine.service https://raw.githubusercontent.com/qt715/shrine/main/deploy/shrine.service
systemctl enable --now shrine
```

**3. Install Caddy** ([other distros](https://caddyserver.com/docs/install)):

```sh
apt install -y caddy
curl -fsSL https://raw.githubusercontent.com/qt715/shrine/main/deploy/Caddyfile | sed 's/example\.com/YOUR-DOMAIN/g' > /etc/caddy/Caddyfile
systemctl reload caddy
```

**4. Create your account:**

```sh
cd /var/lib/shrine
sudo -u shrine SHRINE_PASSWORD='choose-a-password' shrine user add YourName you@example.com --country US
sudo -u shrine shrine user role YourName owner
```

Done: `https://osu.example.com` shows the website. Players start stable with `osu!.exe -devserver example.com`.

## Cloudflare Tunnel

Use this when the machine can't accept incoming connections (home network, CGNAT). Your domain's DNS must be on Cloudflare.

1. Install Shrine as in steps 2 and 4 above (skip Caddy).
2. Install [`cloudflared`](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/downloads/), then:

   ```sh
   cloudflared tunnel login
   cloudflared tunnel create shrine
   cloudflared tunnel route dns shrine '*.example.com'
   ```

3. Write `~/.cloudflared/config.yml` (the tunnel ID is printed by `create`):

   ```yaml
   tunnel: <tunnel-id>
   credentials-file: /root/.cloudflared/<tunnel-id>.json
   ingress:
     - hostname: "*.example.com"
       service: http://127.0.0.1:8080
     - service: http_status:404
   ```

4. `cloudflared service install && systemctl start cloudflared`.

Cloudflare's free certificate covers one subdomain level, so `example.com` must be the zone's own domain (`osu.example.com`, not `osu.shrine.example.com`). If players can't connect, turn off *Bot Fight Mode*: osu! isn't a browser.

## Tailscale

Tailscale has no wildcard names, so Shrine keeps its own CA and every player imports it once, as in the local setup.

1. Install Shrine as in step 2, but run `shrine init --domain shrine.example.com` (without `--behind-proxy`), then `shrine certs`.
2. In `shrine.toml`, set both `listen` entries to the machine's Tailscale IP: `["100.x.y.z:8080"]` and `["100.x.y.z:443"]`. Shrine needs to bind port 443: add `AmbientCapabilities=CAP_NET_BIND_SERVICE` under `[Service]` in the unit.
3. DNS: `A` record `*.shrine.example.com` pointing at that `100.x.y.z` address. It only answers inside your tailnet.
4. Players trust `/var/lib/shrine/data/certs/ca.crt` ([how](../README.md#trusting-the-ca)) and connect with `-devserver shrine.example.com`.

## Operating it

| Task | Command |
|---|---|
| Logs | `journalctl -u shrine -f` |
| Update | download the new release as in step 2, then `systemctl restart shrine` |
| Backup | `sqlite3 /var/lib/shrine/data/shrine.db ".backup /root/shrine.db"`, plus `data/replays`, `data/avatars` and `data/banners` |
| Settings | edit `/var/lib/shrine/shrine.toml`, then `systemctl restart shrine` |
| Close sign-ups | `allow_registration = false` under `[server]`; then create accounts with `shrine user add` |

Abuse limits are built in: each address gets 8 failed logins per account and 40 overall per 15 minutes (website and both clients), and 5 new accounts per hour. Password checks run at most two at a time, so login floods can't exhaust memory.

`behind_proxy = true` (set by `--behind-proxy`) makes Shrine link to `https://` and take the player's IP from the last `X-Forwarded-For` entry. Only use it with a proxy in front: the port must not be reachable directly. Other architectures: build with `cargo build --release` (Rust 1.100) and copy `target/release/shrine`.
