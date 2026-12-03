# Benchmark

`bench/run.sh` measures Shrine under load on a synthetic public-server dataset: 2000 players, 600 ranked maps, 200k scores (3000 on the logged-in account `Bench`). No network access and no real data: the beatmap mirror is pointed at a dead port, and a run that reaches it prints a warning.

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

## Results on 2026-12-03 (`e11a6ed`, Ryzen 9 9950X3D, server on 2 cores)

| Endpoint | req/s | p50 | p99 |
|---|---|---|---|
| bancho-poll | 156,035 | 0.1 ms | 0.3 ms |
| stable-getscores | 1,692 | 9.1 ms | 14.9 ms |
| lazer-leaderboard | 1,480 | 10.6 ms | 17.3 ms |
| lazer-me | 137 | 116 ms | 149 ms |
| web-home | 67,249 | 0.2 ms | 0.6 ms |
| web-rankings | 1,305 | 12 ms | 19 ms |
| web-profile | 83 | 185 ms | 283 ms |
| web-beatmap | 1,549 | 10 ms | 16 ms |
| failed-logins (401s, Argon2id) | 205 | 77 ms | 100 ms |
| score-submit (sequential) | | 14.8 ms | p90 15.9 ms |

Peak RSS over the whole run: 214 MiB.

## On a real e2-micro (2026-12-03, v0.1.0, us-east1-b, Debian 12)

The same synthetic dataset on a GCP e2-micro, behind Caddy with Let's Encrypt, driven over the internet from ~35 ms away with 16 concurrent clients for 20 s per endpoint. CPU is Shrine's own user+system time per request; the e2-micro's shared cores are roughly 5–10× slower per request than the desktop numbers above, and long runs exhaust its burst credits.

| Endpoint | req/s | p50 | p99 | Shrine CPU/req | Caddy CPU/req |
|---|---|---|---|---|---|
| bancho-poll | 392 | 38 ms | 52 ms | 0.1 ms | 0.4 ms |
| stable-getscores | 287 | 50 ms | 74 ms | 2.2 ms | 0.5 ms |
| lazer-leaderboard | 88 | 104 ms | 523 ms | 11 ms | 2.0 ms |
| lazer-me | 104 | 195 ms | 267 ms | 9.6 ms | 2.3 ms |
| web-home | 271 | 55 ms | 73 ms | 0.2 ms | 0.5 ms |
| web-rankings | 145 | 60 ms | 263 ms | 5.0 ms | 1.3 ms |
| web-profile | 31 | 508 ms | 1.3 s | 49 ms | 4.3 ms |
| web-beatmap | 52 | 255 ms | 1.2 s | 26 ms | 4.0 ms |
| failed-logins (throttled after 40) | 393 | 38 ms | 46 ms | 0.2 ms | 0.4 ms |

Shrine's peak RSS was 83 MiB (40 MiB afterwards); the VM had ~560 MiB available throughout.

## Rules for optimisation work

- Responses stay byte-compatible: the clients are stock osu!stable and osu!lazer.
- `cargo fmt --check`, `cargo clippy --locked --all-targets --workspace -- -D warnings` and `cargo test --locked --workspace` pass after every change.
- Schema changes only through new files in `crates/shrine/migrations/`; existing migrations never change.
- Shrine never sends requests to osu.ppy.sh or osu.direct.
- Password hashing stays Argon2id with the current parameters; the concurrency bound in `users.rs` may change, not the cost.
- One improvement per commit, with before/after numbers from this benchmark in the commit message.
