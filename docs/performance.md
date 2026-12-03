# Performance

Shrine is built to run on the smallest VPS you can get. These numbers come from a synthetic public-server population (see [bench/README.md](../bench/README.md)): 2,000 players, 600 ranked maps and 200,000 scores, measured with the logged-in account holding 3,000 of them.

## GCP e2-micro (free tier)

An e2-micro in us-east1-b (2 shared vCPUs, 1 GB RAM, Debian 12) with Caddy and Let's Encrypt in front, installed with the [self-hosting quickstart](self-hosting.md). The load came from a second VM in the same zone (1.4 ms away), with [`bench/remote.sh`](../bench/remote.sh).

An e2-micro may use only a quarter of one core in the long run; it bursts to both vCPUs until its credits run out. What it can serve for good therefore follows from the CPU each request costs, Shrine and Caddy together:

| Endpoint | Shrine CPU per request | Caddy CPU per request | Sustained on a quarter core | p50 | p99 |
|---|---|---|---|---|---|
| Bancho poll (stable idle traffic) | 0.24 ms | 0.85 ms | 230 req/s | 2.0 ms | 4.9 ms |
| Wrong password (throttled) | 0.30 ms | 0.83 ms | 220 req/s | 1.8 ms | 3.6 ms |
| Website home | 0.47 ms | 1.1 ms | 160 req/s | 2.3 ms | 5.8 ms |
| Website rankings | 1.4 ms | 1.2 ms | 94 req/s | 3.2 ms | 5.8 ms |
| lazer profile (`/me`) | 2.1 ms | 1.1 ms | 79 req/s | 3.9 ms | 7.1 ms |
| stable leaderboard (song select) | 2.0 ms | 1.2 ms | 78 req/s | 3.5 ms | 7.2 ms |
| Website beatmap page | 2.3 ms | 1.2 ms | 70 req/s | 4.2 ms | 8.4 ms |
| lazer leaderboard | 2.4 ms | 1.3 ms | 69 req/s | 4.0 ms | 6.6 ms |
| Website profile | 4.3 ms | 1.4 ms | 44 req/s | 6.0 ms | 10.6 ms |

Latencies are at a fixed request rate near the sustained figure, after two minutes of full load had spent the VM's burst credits, with coordinated omission corrected: a stalled response counts against every request that should have gone out during the stall.

- **What it means for players:** an idle stable client polls bancho every few seconds, so a quarter core keeps hundreds of idle players connected; song select and leaderboards cost a few milliseconds each. A free-tier e2-micro has room for dozens of active players.
- **Caddy:** TLS and proxying cost as much as Shrine itself for small requests, and several times more for bancho polls.
- **Memory:** Shrine's own memory stayed under 60 MiB. It reads the database through a memory map, so its RSS also counts database pages that the kernel shares with its file cache and can drop at any time.
- **Login floods:** wrong passwords are limited per address, so a flood costs almost nothing after the first 40 attempts, and password hashing never runs more than two at a time.

Earlier versions of this page reported requests per second for 16 clients 35 ms away. Each client waited for its answer before sending the next request, so those figures were the round trip (16 / 38 ms ≈ 420 req/s), not the server.

## Desktop reference

`bench/run.sh` with the server limited to two cores of a Ryzen 9 9950X3D, load generated on the same machine:

| Endpoint | Requests/s | p50 | p99 |
|---|---|---|---|
| Bancho poll | 172,526 | 0 ms | 0.2 ms |
| stable leaderboard | 45,476 | 0.3 ms | 0.6 ms |
| lazer leaderboard | 15,099 | 0.9 ms | 2.4 ms |
| lazer profile (`/me`) | 11,069 | 1.4 ms | 2.3 ms |
| Website home | 71,072 | 0.2 ms | 0.3 ms |
| Website rankings | 14,477 | 1.0 ms | 1.7 ms |
| Website profile | 5,505 | 2.4 ms | 6.0 ms |
| Website beatmap page | 9,526 | 1.7 ms | 3.0 ms |
| Score submission (one at a time) | | 2.3 ms | 5.5 ms (p90) |

Shrine's own memory at the end of the run: 86 MiB. The e2-micro table above was measured before the in-memory pp rankings, raw SQLite reads and faster JSON output; on this machine and data, the version before them served 8,474 lazer leaderboards, 3,481 `/me` and 2,110 website profiles a second.

Run it yourself with `cargo build --release && bench/run.sh`; `bench/profile.sh` reads the CPU's hardware counters for one endpoint.
