# Notes for coding agents

- Toolchain: Rust 1.100, pinned in `rust-toolchain.toml`.
- Check: `cargo fmt --check && cargo clippy --locked --all-targets --workspace -- -D warnings && cargo test --locked --workspace` (the same as CI).
- Layout and protocol notes: `README.md`. lazer API and SignalR contracts: `docs/research/`. Deployment: `docs/self-hosting.md`.
- Performance: `bench/run.sh` (synthetic data, no network); see `bench/README.md` for the target and rules.
- Tests that need a beatmap serve a fake mirror from an in-process axum router; they never touch the network.
- Shrine must not send requests to osu.ppy.sh or osu.direct (`state::avoided_host`).
- Config is `shrine.toml` (path from `-c` or `SHRINE_CONFIG`). Unknown keys are errors, so a new key needs a default.
