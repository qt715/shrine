#!/usr/bin/env bash
# Measures how much load a deployed Shrine (behind its reverse proxy) sustains, from a separate
# load-generator host.
#
#   LOAD='ssh load-vm' SERVER='ssh shrine-vm' bench/remote.sh bench.example.com
#
# The argument is the bench instance's domain (clients use osu.<domain> and c.<domain>), seeded
# with bench/seed.py as user `Bench`. LOAD runs a command on the load generator, which needs oha
# and jq and should be in the same zone as the server. SERVER runs a command on the server host;
# its Shrine and proxy are the systemd units SHRINE_UNIT (default shrine-bench) and PROXY_UNIT
# (default caddy), and the seed database is SEED_DB.
#
# Why this shape: a fixed number of closed-loop clients measures round trips when the server is
# far away (16 clients over 35 ms top out near 450 req/s whatever the server does), and hides
# stalls, because a client waiting on a slow response sends nothing (coordinated omission). So
# each endpoint gets open-loop fixed request rates with oha's latency correction, doubling from
# START_RATE until p99 exceeds SLO_MS or a request fails, then bisecting twice. The result is the
# highest rate that met the SLO for STEP_SECS seconds, with the CPU each request cost there.
#
# Shared-core VMs (GCP e2-micro: 2 vCPUs sustaining a quarter of one core) burst far above their
# baseline while they have credits, and the light steps of the search earn credits back, so on
# them the req/s column swings between runs. The CPU per request is the stable number: with
# BASELINE_CORES set (0.25 for an e2-micro), the last column is the rate that CPU budget
# sustains for Shrine and the proxy together. DRAIN_SECS of saturating load first spends the
# credits the VM started with.
set -euo pipefail
D=$1
U=https://osu.$D
STEP_SECS=${STEP_SECS:-15}
SLO_MS=${SLO_MS:-100}
START_RATE=${START_RATE:-20}
DRAIN_SECS=${DRAIN_SECS:-120}
CONC=${CONC:-256}
BASELINE_CORES=${BASELINE_CORES:-}
SHRINE_UNIT=${SHRINE_UNIT:-shrine-bench}
PROXY_UNIT=${PROXY_UNIT:-caddy}
SEED_DB=${SEED_DB:-/var/lib/shrine-bench/seed/data/shrine.db}
load() { $LOAD "$1"; }
server() { $SERVER "$1"; }

# Shrine and proxy utime+stime, in clock ticks.
cpu() {
  server "for u in $SHRINE_UNIT $PROXY_UNIT; do p=\$(systemctl show -p MainPID --value \$u); awk '{print \$14+\$15}' /proc/\$p/stat; done" | tr '\n' ' '
  echo
}

read -r MD5 MAP SET BENCH < <(server "sudo -u shrine python3 -c \"import sqlite3; d=sqlite3.connect('$SEED_DB'); m=d.execute('SELECT beatmap_md5 FROM scores GROUP BY beatmap_md5 ORDER BY COUNT(*) DESC LIMIT 1').fetchone()[0]; b=d.execute('SELECT id,set_id FROM beatmaps WHERE md5=?',(m,)).fetchone(); u=d.execute(\\\"SELECT id FROM users WHERE username='Bench'\\\").fetchone()[0]; print(m,b[0],b[1],u)\"")
PW=$(printf benchbench1 | md5sum | cut -d' ' -f1)
TOKEN=$(load "curl -sf -X POST $U/oauth/token -d grant_type=password -d username=Bench -d password=benchbench1 -d client_id=5 -d client_secret=x -d 'scope=*'" | jq -r .access_token)
CHO=$(load "curl -s -D - -o /dev/null -A osu! --data-binary \$'Bench\n$PW\nb20250107|0|0|x:y:z:w:v:|0\n' https://c.$D/" | tr -d '\r' | awk 'tolower($1)=="cho-token:"{print $2}')

quote() { printf '%q ' "$@"; }
# One open-loop step: prints "<ok 0|1> <p50 ms> <p99 ms> <requests> <shrine ticks> <proxy ticks>".
step() {
  local rate=$1 args=$2 expect=$3
  local s0 p0 s1 p1 r
  read -r s0 p0 < <(cpu)
  # A connection per ten requests per second (2 to CONC): enough that a slow response doesn't
  # hold back the next request, few enough that the new connections' TLS handshakes stay under
  # 1% of a step's requests and out of its p99.
  local conns=$((rate / 10 < 2 ? 2 : rate / 10 > CONC ? CONC : rate / 10))
  r=$(load "oha --no-tui --output-format json -z ${STEP_SECS}s -c $conns -q $rate --latency-correction $args")
  read -r s1 p1 < <(cpu)
  jq -r --argjson slo "$SLO_MS" --arg expect "$expect" --argjson s $((s1 - s0)) --argjson p $((p1 - p0)) '
    ([.statusCodeDistribution | to_entries[] | select(.key != $expect) | .value] | add // 0) as $bad
    | ([.statusCodeDistribution[]] | add // 0) as $n
    | (.latencyPercentiles.p99 * 1000) as $p99
    | "\(if $bad == 0 and $n > 0 and $p99 <= $slo and (.summary.successRate == 1) then 1 else 0 end) \(.latencyPercentiles.p50 * 1000) \($p99) \($n) \($s) \($p)"' <<<"$r"
}

printf '%-18s %9s %9s %9s %11s %11s %11s\n' endpoint "req/s" p50 p99 shrine-ms proxy-ms "${BASELINE_CORES:+sustained}"
run() {
  local name=$1 expect=$2; shift 2
  local args best="" bad rate lo hi mid out
  args=$(quote "$@")
  rate=$START_RATE
  while :; do
    out=$(step "$rate" "$args" "$expect")
    if [ "${out%% *}" = 1 ]; then best="$rate $out"; rate=$((rate * 2)); else bad=$rate; break; fi
    [ "$rate" -gt 50000 ] && { bad=""; break; }
  done
  if [ -n "${bad:-}" ] && [ -n "$best" ]; then
    lo=${best%% *}; hi=$bad
    for _ in 1 2; do
      mid=$(((lo + hi) / 2))
      [ "$mid" -le "$lo" ] && break
      out=$(step "$mid" "$args" "$expect")
      if [ "${out%% *}" = 1 ]; then best="$mid $out"; lo=$mid; else hi=$mid; fi
    done
  fi
  if [ -z "$best" ]; then printf '%-18s %9s\n' "$name" "<$START_RATE"; return; fi
  read -r rate _ p50 p99 n s p <<<"$best"
  awk -v name="$name" -v rate="$rate" -v p50="$p50" -v p99="$p99" -v n="$n" -v s="$s" -v p="$p" -v cores="$BASELINE_CORES" \
    'BEGIN { ms = (s + p) * 10 / n; printf "%-18s %9d %7.1fms %7.1fms %11.2f %11.2f", name, rate, p50, p99, s * 10 / n, p * 10 / n
      if (cores != "" && ms > 0) printf " %11d", cores * 1000 / ms; printf "\n" }'
}

if [ "$DRAIN_SECS" -gt 0 ]; then
  load "oha --no-tui -z ${DRAIN_SECS}s -c 64 $U/rankings/osu/performance" >/dev/null
fi
run bancho-poll 200 -m POST -H "osu-token: $CHO" -A osu! "https://c.$D/"
run stable-getscores 200 "$U/web/osu-osz2-getscores.php?us=Bench&ha=$PW&c=$MD5&m=0&v=1&f=x"
run lazer-leaderboard 200 -H "Authorization: Bearer $TOKEN" "$U/api/v2/beatmaps/$MAP/scores?type=global&mode=osu"
run lazer-me 200 -H "Authorization: Bearer $TOKEN" "$U/api/v2/me"
run web-home 200 "$U/"
run web-rankings 200 "$U/rankings/osu/performance"
run web-profile 200 "$U/users/$BENCH"
run web-beatmap 200 "$U/beatmapsets/$SET?b=$MAP"
# Wrong passwords: after 40 per address they are refused without hashing, and that throttled
# state is what a flood sees, so 60 attempts go first; 401 is the expected answer. The throttle
# lasts 15 minutes: restart SHRINE_UNIT before running this script again, or it can't log in.
LOGIN=(-m POST -T application/x-www-form-urlencoded -d 'grant_type=password&username=Bench&password=wrong&client_id=5&client_secret=x&scope=*' "$U/oauth/token")
load "oha --no-tui -n 60 -c 4 $(quote "${LOGIN[@]}")" >/dev/null
run failed-logins 401 "${LOGIN[@]}"
# RssAnon is Shrine's own memory. RssFile is mostly the memory-mapped database: page cache the
# kernel can drop, counted once per connection that maps it.
echo "shrine MiB: $(server "p=\$(systemctl show -p MainPID --value $SHRINE_UNIT); awk '/RssAnon|RssFile/{printf \"%s %d  \", \$1, \$2/1024}' /proc/\$p/status")"
