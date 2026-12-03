# Shrine

A private osu! server in Rust. One binary serves:

- **osu!stable** through the bancho protocol plus the `osu.<domain>/web/*` endpoints. You connect with stable's built-in `-devserver` flag.
- **osu!lazer** through an osu-web style API v2, OAuth, the chat notification socket and SignalR (MessagePack) hubs. lazer has no devserver flag, so it needs a launcher that points it at the server; see [osu!lazer](#osulazer) for what that means today.

Both clients share accounts, friends, chat, presence and pp. A stable player sees lazer players online and can chat with them, and the reverse works too.

## Status

| Area | stable | lazer |
|---|---|---|
| Login, presence, stats, friends | ✅ | ✅ (OAuth password + refresh grants) |
| Public chat, PMs, `/np`, bot commands | ✅ | ✅ (REST + notification WebSocket, shared with stable) |
| Score submission, pp (rosu-pp), stats, rank | ✅ (Rijndael-256 decrypted) | ✅ (solo score tokens) |
| Leaderboards (global / mods / friends / country) | ✅ | ✅ |
| Replays | ✅ (upload + download) | ✅ (recorded from the spectator hub, served as `.osr`) |
| Spectating | ✅ | ✅ (lazer → lazer) |
| Multiplayer | ✅ | ✅ (rooms, teams, playlists, quick play and ranked play) |
| Beatmap search / download | ✅ osu!direct via mirror | ✅ mirror listing; streamed archives with ordered fallback mirrors |
| In-game registration | ✅ | ✅ |
| Avatars | ✅ (cropped on the website, stored as 256×256 in `data/avatars/`) | ✅ (served from Shrine; the launcher trusts the server's host) |
| Profile banners | website profile only (stable has no profile cover) | ✅ (profile cover, `data/banners/`) |

Leaderboards are kept per client, because stable's classic score and lazer's standardised score can't be compared. pp and statistics are shared: the best pp play on each map counts, whichever client set it.

Server owners can send [outgoing webhooks](docs/self-hosting.md#outgoing-webhooks) to Discord or a JSON receiver for registrations, score milestones, map status changes, admin actions and server startup.

## Layout

```
crates/shrine-bancho   bancho wire protocol: framing, client packet decoding, server packet builders
crates/shrine          the server
  bancho/              c.<domain>: login, packet loop, spectating
  multiplayer.rs       stable matches
  web/                 host routing, stable /web/*.php, registration, avatars
  web/site/            the website (server-rendered HTML): profiles, rankings, beatmaps, scores, rooms, account, admin
  lazer/               API v2, OAuth, chat + notification socket, solo scores
  signalr/             SignalR MessagePack transport + spectator/metadata/multiplayer hubs
  beatmaps.rs          mirror client + cache (osu!api v2 shaped JSON, .osu files)
  scoring.rs scores.rs pp (rosu-pp), accuracy, statistics, leaderboards
  crypto.rs            Rijndael-256 (stable score encryption), password hashing
  certs.rs             local CA for HTTPS
```

```mermaid
flowchart LR
  stable[osu!stable -devserver] -->|HTTPS c./osu./a.| shrine
  lazer[osu!lazer] --> launcher[lazer-server launcher<br/>CLR profiler swaps EndpointConfiguration] -->|HTTPS API v2, WSS, SignalR| shrine
  shrine[(Shrine)] --> db[(SQLite)]
  shrine --> mirror[beatmap mirror<br/>catboy.best]
```

## Setup

**Hosting a server for others?** Follow [docs/self-hosting.md](docs/self-hosting.md): a VPS with Caddy, Cloudflare Tunnel or Tailscale, in four steps. A free-tier GCP e2-micro is enough; see [docs/performance.md](docs/performance.md). The rest of this section runs Shrine on your own PC under `shrine.localhost`.

You need Rust 1.100 (`rust-toolchain.toml` selects it).

```sh
cargo build --release
./target/release/shrine init          # writes shrine.toml
./target/release/shrine certs         # data/certs/{ca.crt,server.crt,server.key}
SHRINE_PASSWORD='…' ./target/release/shrine user add YourName you@example.com --country DE
./target/release/shrine user role YourName owner
./target/release/shrine serve
```

`shrine.toml` sets the domain (default `shrine.localhost`), the listen addresses, the data directory and the beatmap mirror. stable talks to `c.`, `osu.`, `a.` and `b.<domain>`. On a systemd machine every `*.localhost` name already resolves to loopback, so no hosts entries are needed. Those names resolve to `::1` first, which is why the example config listens on both `127.0.0.1` and `[::1]`.

stable needs HTTPS on port 443. To let an unprivileged process bind it, use either:

```sh
sudo setcap cap_net_bind_service=+ep target/release/shrine
# or: sudo sysctl net.ipv4.ip_unprivileged_port_start=443
```

`shrine certs` creates a local CA once and reuses it. It issues `server.crt` for `<domain>` and `*.<domain>`. Re-run it if you change the domain; you only import the CA once.

### Trusting the CA

- **stable on Windows:** `certutil -user -addstore Root data\certs\ca.crt`
- **stable under Wine:** `shrine ca-reg shrine-ca.reg`, then `WINEPREFIX=… wine regedit shrine-ca.reg`. This trusts the CA inside that prefix only; the host's system store stays untouched. (osu-winello: `osu-wine --wine regedit shrine-ca.reg`.)
- **lazer on Linux:** the launcher handles it with no system change (below).
- **Browsers on Linux** (Chrome, Chromium, Brave, Helium, Vivaldi): `certutil -d sql:$HOME/.pki/nssdb -A -t "C,," -n "Shrine local CA" -i data/certs/ca.crt`, then restart the browser. Firefox: Settings → Privacy & Security → Certificates → Import.

The CA is name-constrained to your Shrine domain, so even a leaked CA key can't impersonate any other site.

### osu!stable

```
osu!.exe -devserver shrine.localhost
```

Registration from the login screen works, or use `shrine user add`.

### osu!lazer

> **Experimental, and the launcher isn't public yet.** lazer removed its devserver switch, so it can only reach Shrine through a separate launcher, `lazer-server` (lazer-devserver-patcher). That launcher is private for now and has only been tested on its author's Linux machine. It may not work on yours, and nothing about it is guaranteed. The server side of lazer support is complete and covered by tests; stable is the supported way to play.

With the launcher, lazer is started like this:

```sh
lazer-server --ca-cert /path/to/shrine/data/certs/ca.crt https://osu.shrine.localhost
# arguments after -- go to lazer, e.g. a beatmap to import:
lazer-server --ca-cert …/ca.crt https://osu.shrine.localhost -- ~/Downloads/map.osz
```

The launcher starts the stock, unmodified lazer with a CoreCLR startup profiler attached. The profiler rewrites the IL of `OsuGameBase.CreateEndpoints` and a few session-local hooks (trusted image hosts, a separate saved login per server, disabled update checks and official metadata cache); the launcher documents them. It refuses to start if a patched method's contract changes. `--ca-cert` builds a private CA bundle and points only the child's `SSL_CERT_FILE` at it, so nothing is installed system-wide. Shrine has no beatmap submission service, so set `beatmap_submission = false` in the launcher profile (or pass `--no-beatmap-submission`) to hide the editor's upload entry.

Why not `LD_PRELOAD`? lazer's endpoints live in managed .NET code that CoreCLR JIT-compiles. An `LD_PRELOAD` library could only reach it by hooking CoreCLR internals at unstable native offsets. The profiler API is CoreCLR's supported, environment-variable-activated injection point, the same idea done properly. It also works on Windows, which `LD_PRELOAD` can't. Startup hooks are disabled in lazer's runtimeconfig, so that route is closed. The launcher's documentation goes into more detail.

lazer notes:

- **Avatars:** stock lazer only loads images from `*.ppy.sh`; the launcher additionally trusts the configured server's own host, so Shrine avatars show in lazer.
- **Beatmap metadata cache:** the launcher disables lazer's official `online.db` cache for the session, so local maps get their ranked status from Shrine's `beatmaps/lookup`.
- **Matchmaking:** quick play requires two players by default (`quick_play_players`, configurable down to one); ranked play requires exactly two. Pools are generated from ranked mirror maps for each ruleset and configured star band. `[matchmaking]` defaults work without configuration; `star_bands`, `pool_maps`, `quick_play_rounds` and `stage_seconds` customise pool selection and pacing. Duels are unrated.
- **Cross-client spectating:** stable and lazer use different replay frame formats, so spectating works stable↔stable and lazer↔lazer only.

Non-room lazer endpoints and upstream restrictions are documented in [the endpoint inventory](docs/lazer-endpoints.md).
`[beatmaps].fallback_mirrors` lists archive mirrors tried after `mirror`, as URL templates with `{id}` and optional `{no_video}` (defaults: nerinyan, beatconnect.io, sayobot). `[beatmaps].metadata_mirrors` lists mirrors with the same `/api/v2/{b,s,md5}` JSON, tried for beatmap metadata and `.osu` files when `mirror` fails (default: mirror.hinamizawa.ai). A 404 from the first mirror that answers is final. Search has no fallback, because its query grammar is catboy's. Shrine never contacts osu.ppy.sh or osu.direct, not even through redirects or the lazer image proxy; lazer's news and changelog are therefore empty.

## Website

`https://osu.<domain>/` serves the website from the same binary: server-rendered HTML, no JavaScript build, one stylesheet. It lives at the URLs both clients already open, so in-game links land on real pages:

| Page | URL |
|---|---|
| Front page: online players, this week's top plays, how to connect | `/` |
| Profiles: per-mode stats with global and country rank, best/first/recent/pinned plays, favourites, multiplayer history | `/users/{id}`, `/users/{id}/{mode}`, `/u/{id}` |
| Player search | `/users?q=` |
| Rankings by pp or ranked score, per mode and country | `/rankings/{mode}/performance`, `/rankings/{mode}/score` |
| Beatmaps known to the server, and set pages with per-client leaderboards | `/beatmapsets`, `/beatmapsets/{id}`, `/b/{id}`, `/s/{id}` |
| Scores with replay download | `/scores/{id}`, `/scores/{id}/download` |
| Multiplayer, playlist and ranked-play history | `/multiplayer/rooms`, `/multiplayer/rooms/{id}` |
| Log in, register, account settings (avatar and banner with cropping, username, password, email, country, about me, sessions) | `/login`, `/register`, `/account` |
| Admin: server stats, roles, restrictions, silences, renames, password resets, score wipes, bot accounts, audit log | `/admin` |

Sharing a public profile, beatmap set or score link in Discord, Slack or X shows a preview with its stats and player avatar or beatmap cover.

Website sessions are cookies (`HttpOnly`, `SameSite=Lax`, `Secure` on HTTPS). Every form carries an anti-CSRF token: the session's token once logged in, and a double-submit cookie token on the login and registration forms, so another site can't log a visitor into an account of its choosing. Logins are throttled per username and per client address. There is no email delivery, so a forgotten password is reset by an admin, who gets a one-time temporary password to pass on.

Restricted players disappear from public pages; admins still see them. Restricting someone ends their website sessions and lazer tokens at once; stable is turned away at its next poll. stable multiplayer matches aren't stored, so only lazer rooms have history pages.

## Commands

```
shrine user add <name> <email> [--password …] [--country XX]
shrine user password <name>
shrine user role <name> player|supporter|moderator|admin|owner|restricted
shrine user country <name> <CC>
shrine user recalc                 # recompute pp/statistics from stored scores
```

Chat bot commands (PM `Shrine` or use them in a channel): `!help`, `!roll`, `!stats [user]`, `!last`, `!with <mods/acc>` after `/np`. Staff also get `!alert <text>`.

For your own chat integrations, create a [bot account](docs/bots.md) in `/admin/bots` or with `shrine bot add <name>`. Managed bots use a dedicated chat API, not a game login.

## Scoring rules

- Leaderboards and pp exist for ranked, approved, qualified and loved maps. pp is only awarded on ranked and approved maps, unless `pp_for_loved = true`.
- `[beatmaps] rank_all = true` ranks every difficulty up to `rank_all_max_stars` (default 20.00, nomod, inclusive) whatever its official status: graveyard, WIP, pending, qualified and loved maps get leaderboards and pp in both clients, on the website and in lazer's default "has leaderboard" listing. Above the cap, maps keep their official status, so officially ranked maps stay ranked. Converts follow their original difficulty. The official status is kept separately, so turning `rank_all` off or changing the cap applies at the next start and takes the pp of those maps away again. Plays set before the switch on maps that weren't pp-eligible then aren't re-scored.
- Relax, Autopilot, ScoreV2, Target, Cinema and non-allowlisted lazer mods are stored but unranked: they never appear on leaderboards or count towards statistics.
- lazer's DT, NC, HT and DC count only at their default speed, as on osu!. `[beatmaps] rank_custom_rates = true` ranks them at any speed, with pp calculated at the played rate. Changing it re-scores stored custom-rate plays at the next start, in either direction. stable plays at a custom rate (below) follow the same rule.
- stable plays at custom DT/NC/HT speeds, song-select practice rates or with Difficulty Adjust, as the (separate, optional) osu-stable-qol-patcher allows, are recorded when the submission carries a `lazer_mods` form field: lazer `APIMod` JSON such as `[{"acronym":"DT","settings":{"speed_change":1.18}},{"acronym":"DA","settings":{"overall_difficulty":6.6}}]`. Only the rate mod's `speed_change` (lazer's ranges: DT/NC above 1.0 up to 2.0, HT 0.5 up to below 1.0) and DA settings (lazer's extended limits: -10 to 11, mania OD -15 to 15) are taken from it, plus mania's Invert (`IN`) or Hold Off (`HO`), which stable has no bit for (mania plays only, one of the two, no settings); the other mods come from the score's bitmask, and a sent mod the bitmask lacks, a rate mod contradicting it or an out-of-range value refuses the play. A practice rate without DT/HT stores the play as DT/HT. pp is calculated at the played rate and DA values with stable's scoring, DA, IN and HO plays are unranked as in lazer (stored without pp), the website shows the settings and lazer replays play at the real rate. stable itself shows and replays these plays at its own DT/HT rate.
- pp weighting follows osu!: best play per map, ×0.95 per position over the top 100, plus the bonus for the number of ranked plays.

## Development

```sh
cargo fmt --check
cargo clippy --locked --all-targets --workspace -- -D warnings
cargo test --locked --workspace
```

CI runs the same three commands. Pushing a `v*` tag publishes a static x86_64 Linux binary as a GitHub release.

Unit tests cover the bancho framing and packets, Rijndael-256 against py3rijndael (the implementation bancho.py uses), MessagePack mod-settings decoding, `.osr` replay encoding, accuracy and mod conversion.

`docs/research/` has the lazer API and SignalR contracts, transcribed from the lazer source with file:line citations.

## License

MIT, see [LICENSE](LICENSE). osu! is a trademark of ppy Pty Ltd; Shrine is not affiliated with ppy.
