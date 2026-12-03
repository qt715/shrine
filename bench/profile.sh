#!/usr/bin/env bash
# CPU profile of one endpoint under load, on the bench/run.sh dataset.
#
#   bench/profile.sh <binary> <endpoint> [stat|record]
#
# stat (default) prints CPU time and instructions per request with IPC, branch and L1 miss
# rates from the hardware counters; record writes $WORK/<endpoint>.data for `perf report`.
# Endpoints: bancho-poll stable-getscores lazer-leaderboard lazer-me web-home web-rankings web-profile
# web-beatmap. Needs perf (PERF, default `perf`), oha, jq and python3, and a seeded $WORK from
# bench/run.sh. Counting your own processes' user-space events works at the default
# kernel.perf_event_paranoid=2; build with `-C force-frame-pointers=yes` and pass
# `--call-graph fp --user-callchains` in PERF_RECORD_ARGS for call graphs.
#
# For symbols, keep debug info: CARGO_PROFILE_RELEASE_DEBUG=line-tables-only
# CARGO_PROFILE_RELEASE_STRIP=none cargo build --release.
set -euo pipefail
BIN=$(realpath "$1"); EP=$2; MODE=${3:-stat}
PERF=${PERF:-perf}
WORK=${WORK:-/tmp/shrine-bench}
SERVER_CPUS=${SERVER_CPUS:-0,1}
LOAD_CPUS=${LOAD_CPUS:-2-5}
SECS=${SECS:-8}
RUN=$WORK/profile-run
[ -f "$WORK/seed/data/shrine.db" ] || { echo "run bench/run.sh first to seed $WORK" >&2; exit 1; }
rm -rf "$RUN" && cp -r "$WORK/seed" "$RUN"
if [ "$MODE" = record ]; then
  # shellcheck disable=SC2086
  taskset -c "$SERVER_CPUS" "$PERF" record -e cycles:u -F 1999 ${PERF_RECORD_ARGS:-} -o "$WORK/$EP.data" -- \
    "$BIN" -c "$RUN/shrine.toml" serve > "$WORK/profile-server.log" 2> "$WORK/profile-perf.log" &
else
  taskset -c "$SERVER_CPUS" "$BIN" -c "$RUN/shrine.toml" serve > "$WORK/profile-server.log" 2>&1 &
fi
PID=$!
trap 'kill -INT $PID 2>/dev/null; wait $PID 2>/dev/null || true' EXIT
U=http://127.0.0.1:18100
H='Host: osu.bench.localhost'
for _ in $(seq 100); do curl -sf -o /dev/null -H "$H" $U/ && break; sleep 0.1; done
q() { python3 -c "import sqlite3,sys; print(sqlite3.connect('$RUN/data/shrine.db').execute(sys.argv[1]).fetchone()[0])" "$1"; }
MD5=$(q "SELECT beatmap_md5 FROM scores GROUP BY beatmap_md5 ORDER BY COUNT(*) DESC LIMIT 1")
MAP=$(q "SELECT id FROM beatmaps WHERE md5='$MD5'")
SET=$(q "SELECT set_id FROM beatmaps WHERE md5='$MD5'")
BENCH=$(q "SELECT id FROM users WHERE username='Bench'")
PW=$(printf benchbench1 | md5sum | cut -d' ' -f1)
TOKEN=$(curl -sf -H "$H" -X POST $U/oauth/token -d grant_type=password -d username=Bench -d password=benchbench1 \
  -d client_id=5 -d client_secret=x -d 'scope=*' | jq -r .access_token)
case $EP in
  bancho-poll)
    CHO=$(curl -s -D - -o /dev/null -H 'Host: c.bench.localhost' -A osu! \
      --data-binary "$(printf 'Bench\n%s\nb20250107|0|0|x:y:z:w:v:|0\n' "$PW")" $U/ | tr -d '\r' | awk 'tolower($1)=="cho-token:"{print $2}')
    ARGS=(-m POST -H 'Host: c.bench.localhost' -H "osu-token: $CHO" -A osu! "$U/") ;;
  stable-getscores) ARGS=(-H "$H" "$U/web/osu-osz2-getscores.php?us=Bench&ha=$PW&c=$MD5&m=0&v=1&f=x") ;;
  lazer-leaderboard) ARGS=(-H "$H" -H "Authorization: Bearer $TOKEN" "$U/api/v2/beatmaps/$MAP/scores?type=global&mode=osu") ;;
  lazer-me) ARGS=(-H "$H" -H "Authorization: Bearer $TOKEN" "$U/api/v2/me") ;;
  web-home) ARGS=(-H "$H" "$U/") ;;
  web-rankings) ARGS=(-H "$H" "$U/rankings/osu/performance") ;;
  web-profile) ARGS=(-H "$H" "$U/users/$BENCH") ;;
  web-beatmap) ARGS=(-H "$H" "$U/beatmapsets/$SET?b=$MAP") ;;
  *) echo "unknown endpoint $EP" >&2; exit 1 ;;
esac
# One warm-up request (bancho-poll's login already was one, and its args are oha's).
[ "$EP" = bancho-poll ] || curl -s -o /dev/null "${ARGS[@]}"
if [ "$MODE" = stat ]; then
  "$PERF" stat -x, -e task-clock,cycles:u,instructions:u,branches:u,branch-misses:u,L1-dcache-loads:u,L1-dcache-load-misses:u \
    -p $PID -- sleep "$SECS" 2> "$WORK/$EP.stat" &
else
  sleep "$SECS" &
fi
WAITER=$!
R=$(taskset -c "$LOAD_CPUS" oha -z "${SECS}s" -c 16 --no-tui --output-format json "${ARGS[@]}" 2>/dev/null)
wait $WAITER
N=$(jq '[.statusCodeDistribution[]] | add' <<<"$R")
echo "$EP: $(jq -r '"\(.summary.requestsPerSec | floor) req/s, p50 \(.latencyPercentiles.p50 * 1000 * 10 | floor / 10) ms, p99 \(.latencyPercentiles.p99 * 1000 * 10 | floor / 10) ms"' <<<"$R")"
if [ "$MODE" = stat ]; then
  awk -F, -v n="$N" '{v[$3] = $1} END {
    printf "  CPU %.3f ms/req, %.2fM instructions/req, IPC %.2f, branch misses %.2f%%, L1d misses %.2f%%\n",
      v["task-clock:u"] / n, v["instructions:u"] / n / 1e6, v["instructions:u"] / v["cycles:u"],
      100 * v["branch-misses:u"] / v["branches:u"], 100 * v["L1-dcache-load-misses:u"] / v["L1-dcache-loads:u"] }' "$WORK/$EP.stat"
fi
