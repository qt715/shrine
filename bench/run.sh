#!/usr/bin/env bash
# Load benchmark for Shrine on a synthetic dataset. See bench/README.md.
#
#   bench/run.sh [binary] [label]
#
# Environment: SERVER_CPUS (default 0,1: two cores, like a GCP e2-micro), LOAD_CPUS (default 2-5),
# WORK (default /tmp/shrine-bench), SECONDS_PER_ENDPOINT (default 8), CONCURRENCY (default 16).
# Needs python3, curl, jq and oha (`cargo install oha`).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=$(realpath "${1:-$ROOT/target/release/shrine}")
LABEL=${2:-run}
WORK=${WORK:-/tmp/shrine-bench}
SERVER_CPUS=${SERVER_CPUS:-0,1}
LOAD_CPUS=${LOAD_CPUS:-2-5}
SECS=${SECONDS_PER_ENDPOINT:-8}
CONC=${CONCURRENCY:-16}
mkdir -p "$WORK"
[ -f "$WORK/seed/data/shrine.db" ] || python3 "$ROOT/bench/seed.py" "$BIN" "$WORK"

# Every run starts from the same seeded copy.
RUN=$WORK/run
rm -rf "$RUN" && cp -r "$WORK/seed" "$RUN"
OUT=$WORK/results-$LABEL.txt
LOG=$WORK/server-$LABEL.log
taskset -c "$SERVER_CPUS" "$BIN" -c "$RUN/shrine.toml" serve > "$LOG" 2>&1 &
PID=$!
trap 'kill $PID 2>/dev/null || true' EXIT
U=http://127.0.0.1:18100
H='Host: osu.bench.localhost'
for _ in $(seq 100); do curl -sf -o /dev/null -H "$H" $U/ && break; sleep 0.1; done

query() { python3 -c "import sqlite3,sys; print(sqlite3.connect('$RUN/data/shrine.db').execute(sys.argv[1]).fetchone()[0])" "$1"; }
MD5=$(query "SELECT beatmap_md5 FROM scores GROUP BY beatmap_md5 ORDER BY COUNT(*) DESC LIMIT 1")
MAP=$(query "SELECT id FROM beatmaps WHERE md5='$MD5'")
SET=$(query "SELECT set_id FROM beatmaps WHERE md5='$MD5'")
BENCH=$(query "SELECT id FROM users WHERE username='Bench'")
PW=$(printf benchbench1 | md5sum | cut -d' ' -f1)
TOKEN=$(curl -sf -H "$H" -X POST $U/oauth/token -d grant_type=password -d username=Bench -d password=benchbench1 \
  -d client_id=5 -d client_secret=x -d 'scope=*' | jq -r .access_token)
CHO=$(curl -s -D - -o /dev/null -H 'Host: c.bench.localhost' -A osu! \
  --data-binary "$(printf 'Bench\n%s\nb20250107|0|0|x:y:z:w:v:|0\n' "$PW")" $U/ | tr -d '\r' | awk 'tolower($1)=="cho-token:"{print $2}')

: > "$OUT"
run() {
  local name=$1; shift
  taskset -c "$LOAD_CPUS" oha -z "${SECS}s" -c "$CONC" --no-tui --output-format json "$@" 2>/dev/null | jq -r --arg n "$name" \
    '"\($n|.+"                    "|.[0:20]) \(.summary.requestsPerSec|floor) rps  p50 \(.latencyPercentiles.p50*1000|.*10|floor/10)ms  p99 \(.latencyPercentiles.p99*1000|.*10|floor/10)ms  non-200 \([.statusCodeDistribution|to_entries[]|select(.key!="200")|.value]|add // 0)"' \
    | tee -a "$OUT"
}
run bancho-poll -m POST -H 'Host: c.bench.localhost' -H "osu-token: $CHO" -A osu! $U/
run stable-getscores -H "$H" "$U/web/osu-osz2-getscores.php?us=Bench&ha=$PW&c=$MD5&m=0&v=1&f=x"
run lazer-leaderboard -H "$H" -H "Authorization: Bearer $TOKEN" "$U/api/v2/beatmaps/$MAP/scores?type=global&mode=osu"
run lazer-me -H "$H" -H "Authorization: Bearer $TOKEN" $U/api/v2/me
run web-home -H "$H" $U/
run web-rankings -H "$H" $U/rankings/osu/performance
run web-profile -H "$H" $U/users/$BENCH
run web-beatmap -H "$H" "$U/beatmapsets/$SET?b=$MAP"
run failed-logins -m POST -H "$H" -T application/x-www-form-urlencoded \
  -d 'grant_type=password&username=Bench&password=wrong&client_id=5&client_secret=x&scope=*' $U/oauth/token
python3 "$ROOT/bench/submit.py" $U "$TOKEN" "$RUN/data/osu" | tee -a "$OUT"
# Peak RSS includes the memory-mapped database, counted once per connection; RssAnon is
# Shrine's own memory.
printf '%-20s %s MiB (own memory now %s MiB)\n' peak-rss "$(( $(awk '/VmHWM/{print $2}' /proc/$PID/status) / 1024 ))" \
  "$(( $(awk '/RssAnon/{print $2}' /proc/$PID/status) / 1024 ))" | tee -a "$OUT"
if grep -q 'mirror failed\|127.0.0.1:9' "$LOG"; then echo "warning: the server tried to reach the beatmap mirror; see $LOG" | tee -a "$OUT"; fi
