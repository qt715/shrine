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

## Rules for optimisation work

- Responses stay byte-compatible: the clients are stock osu!stable and osu!lazer.
- `cargo fmt --check`, `cargo clippy --locked --all-targets --workspace -- -D warnings` and `cargo test --locked --workspace` pass after every change.
- Schema changes only through new files in `crates/shrine/migrations/`; existing migrations never change.
- Shrine never sends requests to osu.ppy.sh or osu.direct.
- Password hashing stays Argon2id with the current parameters; the concurrency bound in `users.rs` may change, not the cost.
- One improvement per commit, with before/after numbers from this benchmark in the commit message.
