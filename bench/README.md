# Benchmark

`bench/run.sh` measures Shrine under load on a synthetic public-server dataset: 2000 players, 600 ranked maps, 200k scores (3000 on the logged-in account `Bench`, which ranks mid-table in osu! pp). No network access and no real data: the beatmap mirror is pointed at a dead port, and a run that reaches it prints a warning.

```sh
cargo build --release
bench/run.sh target/release/shrine baseline      # results in /tmp/shrine-bench/results-baseline.txt
```

The server runs on two cores (`SERVER_CPUS`, default `0,1`) to stand in for a GCP e2-micro; the load generator uses `LOAD_CPUS` (default `2-5`). Each endpoint gets `CONCURRENCY` (16) clients for `SECONDS_PER_ENDPOINT` (8) seconds. The dataset is generated once into `$WORK/seed` (default `/tmp/shrine-bench`); delete it after changing `seed.py` or adding a migration that the copy needs from scratch. Every run starts from a fresh copy of it.

Needs python3, curl, jq and [oha](https://github.com/hatoo/oha) (`cargo install oha`).

## Target

GCP e2-micro: 2 vCPUs that share 0.25 of a core sustained (bursting higher), 1 GB RAM, standard persistent disk. What matters, in order:

1. Never run out of memory: bursts of any request must keep peak RSS far below 1 GB.
2. Little CPU per request, since sustained CPU is a quarter core. Throughput on two dedicated cores is a proxy; per-request CPU time is the real cost. To emulate the quota: `systemd-run --user --scope -p CPUQuota=25% -p MemoryMax=1G bench/run.sh …`.
3. Latency of what players wait on: stable song select (`stable-getscores`), lazer leaderboards, score submission, bancho polling.

## Results on 2026-12-03 (Ryzen 9 9950X3D, server on 2 cores)

| Endpoint | req/s | p50 | p99 |
|---|---|---|---|
| bancho-poll | 172,526 | 0 ms | 0.2 ms |
| stable-getscores | 45,476 | 0.3 ms | 0.6 ms |
| lazer-leaderboard | 15,099 | 0.9 ms | 2.4 ms |
| lazer-me | 11,069 | 1.4 ms | 2.3 ms |
| web-home | 71,072 | 0.2 ms | 0.3 ms |
| web-rankings | 14,477 | 1.0 ms | 1.7 ms |
| web-profile | 5,505 | 2.4 ms | 6.0 ms |
| web-beatmap | 9,526 | 1.7 ms | 3.0 ms |
| failed-logins (401s, Argon2id) | 229 | 70 ms | 73 ms |
| score-submit (sequential) | | 2.3 ms | p90 5.5 ms |

Peak RSS 311 MiB, most of it the memory-mapped database counted once per connection; Shrine's own memory (RssAnon) was 86 MiB at the end. Closed-loop req/s on a shared desktop moves by 10-20% between runs (bancho-poll most); `bench/profile.sh <binary> <endpoint>` gives CPU time per request, which doesn't.

These closed-loop numbers are fair only because client and server share a machine. From farther away, 16 clients that each wait for an answer measure the round trip instead (16 / 38 ms ≈ 420 req/s), whatever the server does.

## A deployed server: `remote.sh`

`bench/remote.sh` drives a deployed bench instance (behind its reverse proxy) from a load generator in the same zone, with open-loop request rates and latency correction, and reads the server's and proxy's CPU time over SSH. See the comment at its top for setup. On a GCP e2-micro (2026-12-03, us-east1-b, Caddy, load from a second VM 1.4 ms away, `BASELINE_CORES=0.25`):

| Endpoint | Shrine CPU/req | Caddy CPU/req | sustained on 0.25 core | p50 | p99 |
|---|---|---|---|---|---|
| bancho-poll | 0.24 ms | 0.85 ms | 230 req/s | 2.0 ms | 4.9 ms |
| stable-getscores | 2.0 ms | 1.2 ms | 78 req/s | 3.5 ms | 7.2 ms |
| lazer-leaderboard | 2.4 ms | 1.3 ms | 69 req/s | 4.0 ms | 6.6 ms |
| lazer-me | 2.1 ms | 1.1 ms | 79 req/s | 3.9 ms | 7.1 ms |
| web-home | 0.47 ms | 1.1 ms | 160 req/s | 2.3 ms | 5.8 ms |
| web-rankings | 1.4 ms | 1.2 ms | 94 req/s | 3.2 ms | 5.8 ms |
| web-profile | 4.3 ms | 1.4 ms | 44 req/s | 6.0 ms | 10.6 ms |
| web-beatmap | 2.3 ms | 1.2 ms | 70 req/s | 4.2 ms | 8.4 ms |
| failed-logins (throttled) | 0.30 ms | 0.83 ms | 220 req/s | 1.8 ms | 3.6 ms |

## Profiling: `profile.sh`

`bench/profile.sh <binary> <endpoint>` loads one endpoint and reads the server's hardware counters with `perf stat`; `record` instead of `stat` samples cycles for `perf report`. Per request, before and after the SQLite and allocator changes of 2026-12-03 (same machine, server on 2 cores):

| Endpoint | Instructions | IPC | Branch misses | L1d misses |
|---|---|---|---|---|
| stable-getscores | 2.02M → 1.48M | 2.16 → 2.62 | 0.93% → 0.47% | 4.10% → 2.20% |
| lazer-leaderboard | 4.01M → 2.85M | 2.29 → 2.76 | 0.89% → 0.47% | 3.78% → 2.03% |
| web-rankings | 1.64M → 1.24M | 1.61 → 2.92 | 0.53% → 0.28% | 2.78% → 2.28% |
| web-profile | 10.9M → 5.78M | 1.34 → 2.84 | 1.21% → 0.55% | 3.98% → 2.12% |
| web-beatmap | 3.82M → 2.22M | 1.74 → 2.62 | 1.01% → 0.50% | 3.26% → 2.32% |

Most of the gain is IPC, not instruction count: a fifth of the cycles went to uncontended mutexes (SQLite's memory statistics and shared page cache, glibc's allocator arenas), whose atomic instructions stall the pipeline.

## Rules for optimisation work

- Responses stay byte-compatible: the clients are stock osu!stable and osu!lazer.
- `cargo fmt --check`, `cargo clippy --locked --all-targets --workspace -- -D warnings` and `cargo test --locked --workspace` pass after every change.
- Schema changes only through new files in `crates/shrine/migrations/`; existing migrations never change.
- Shrine never sends requests to osu.ppy.sh or osu.direct.
- Password hashing stays Argon2id with the current parameters; the concurrency bound in `users.rs` may change, not the cost.
- One improvement per commit, with before/after numbers from this benchmark in the commit message.
