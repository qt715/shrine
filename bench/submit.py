#!/usr/bin/env python3
"""Submits 40 passed lazer scores one after another and prints their latency. Usage: submit.py <base URL> <token> <osu dir>"""
import json
import os
import statistics
import sys
import time
import urllib.request

base, token, osu_dir = sys.argv[1], sys.argv[2], sys.argv[3]
maps = sorted(int(f[:-4]) for f in os.listdir(osu_dir) if f.endswith(".osu"))
headers = {"Host": "osu.bench.localhost", "Authorization": f"Bearer {token}"}


def call(method, path, data, content_type):
    req = urllib.request.Request(base + path, data=data, method=method, headers={**headers, "Content-Type": content_type})
    with urllib.request.urlopen(req) as response:
        return json.load(response)


times = []
for i in range(40):
    map_id = maps[i * 7 % len(maps)]
    token_id = call("POST", f"/api/v2/beatmaps/{map_id}/solo/scores", b"ruleset_id=0", "application/x-www-form-urlencoded")["id"]
    body = json.dumps({"ruleset_id": 0, "passed": True, "total_score": 900000 + i, "accuracy": 0.97, "max_combo": 300, "rank": "S",
                       "mods": [], "statistics": {"great": 300, "ok": 10}, "maximum_statistics": {"great": 310}}).encode()
    start = time.perf_counter()
    call("PUT", f"/api/v2/beatmaps/{map_id}/solo/scores/{token_id}", body, "application/json")
    times.append((time.perf_counter() - start) * 1000)
times.sort()
print(f"{'score-submit':<20} p50 {statistics.median(times):.1f}ms  p90 {times[int(len(times) * 0.9)]:.1f}ms  max {times[-1]:.1f}ms")
