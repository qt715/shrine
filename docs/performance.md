# Performance

Shrine is built to run on the smallest VPS you can get. These numbers come from `bench/run.sh` (see [bench/README.md](../bench/README.md)) on a synthetic public-server population: 2,000 players, 600 ranked maps and 200,000 scores, measured with the logged-in account holding 3,000 of them.

## GCP e2-micro (free tier)

v0.1.0 on an e2-micro in us-east1-b (2 shared vCPUs, 1 GB RAM, Debian 12), installed with the [self-hosting quickstart](self-hosting.md): Caddy with Let's Encrypt in front. The load came over the internet from about 35 ms away, 16 clients at once for 20 seconds per endpoint.

| Endpoint | Requests/s | p50 | p99 | Shrine CPU per request |
|---|---|---|---|---|
| Bancho poll (stable idle traffic) | 392 | 38 ms | 52 ms | 0.1 ms |
| stable leaderboard (song select) | 287 | 50 ms | 74 ms | 2.2 ms |
| lazer leaderboard | 88 | 104 ms | 523 ms | 11 ms |
| lazer profile (`/me`) | 104 | 195 ms | 267 ms | 9.6 ms |
| Website home | 271 | 55 ms | 73 ms | 0.2 ms |
| Website rankings | 145 | 60 ms | 263 ms | 5.0 ms |
| Website profile | 31 | 508 ms | 1.3 s | 49 ms |
| Website beatmap page | 52 | 255 ms | 1.2 s | 26 ms |
| Failed logins (blocked after 40) | 393 | 38 ms | 46 ms | 0.2 ms |

- **Memory:** Shrine peaked at 83 MiB and settled at 40 MiB. The VM kept around 560 MiB free; the OS and Google's agents use more than Shrine does.
- **What it means for players:** most real traffic is bancho polling and song-select leaderboards, which cost under 3 ms of CPU each. A free-tier e2-micro has room for dozens of active players. The slow rows above are 16 clients requesting heavy pages nonstop, far more than people browsing do.
- **Caveat:** an e2-micro's shared cores run on burst credits. Sustained full load uses them up and the VM slows to its baseline share of CPU; everyday load stays well below that.
- **Login floods:** wrong passwords are limited per address, so a flood costs almost nothing after the first 40 attempts, and password hashing never runs more than two at a time.

## Desktop reference

The same benchmark with the server limited to two cores of a Ryzen 9 9950X3D, load generated on the same machine:

| Endpoint | Requests/s | p50 | p99 |
|---|---|---|---|
| Bancho poll | 172,519 | 0 ms | 0.3 ms |
| stable leaderboard | 4,631 | 3.3 ms | 7 ms |
| lazer leaderboard | 2,408 | 6.4 ms | 11 ms |
| lazer profile (`/me`) | 4,828 | 3.1 ms | 5.5 ms |
| Website home | 72,834 | 0.2 ms | 0.7 ms |
| Website rankings | 6,789 | 2.2 ms | 3.9 ms |
| Website profile | 1,419 | 11 ms | 17 ms |
| Website beatmap page | 2,696 | 5.9 ms | 9 ms |
| Score submission (one at a time) | | 2.4 ms | 6.2 ms (p90) |

Peak memory over the whole run: 102 MiB.

Run it yourself with `cargo build --release && bench/run.sh`.
