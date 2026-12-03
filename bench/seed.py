#!/usr/bin/env python3
"""Builds a synthetic public-server dataset for bench/run.sh, with no network access and no real data.

Usage: bench/seed.py <shrine binary> <work dir>

Creates <work dir>/seed/: shrine.toml, data/shrine.db (migrated by the binary) and data/osu/*.osu.
Population: 2000 players, 600 ranked osu! maps in 300 sets, 200k scores (3000 on the account
"Bench", password "benchbench1"). The beatmap mirror is unreachable on purpose: a request that
reaches it fails fast and shows up in the server log.
"""
import hashlib
import json
import os
import random
import shutil
import sqlite3
import subprocess
import sys
import time

binary, work = sys.argv[1], sys.argv[2]
seed = os.path.join(work, "seed")
shutil.rmtree(seed, ignore_errors=True)
os.makedirs(os.path.join(seed, "data", "osu"))
with open(os.path.join(seed, "shrine.toml"), "w") as f:
    f.write("""domain = "bench.localhost"
data_dir = "data"
[http]
listen = "127.0.0.1:18100"
behind_proxy = true
[beatmaps]
mirror = "http://127.0.0.1:9"
metadata_mirrors = []
fallback_mirrors = []
""")
env = {**os.environ, "SHRINE_CONFIG": os.path.join(seed, "shrine.toml"), "SHRINE_PASSWORD": "benchbench1"}
subprocess.run([binary, "user", "add", "Bench", "bench@bench.invalid", "--country", "DE"], env=env, check=True, stdout=subprocess.DEVNULL)

random.seed(7)
now = int(time.time())
db = sqlite3.connect(os.path.join(seed, "data", "shrine.db"))


def osu_file(set_id, version, objects, spacing):
    lines = ["osu file format v14", "", "[General]", "Mode: 0", "", "[Metadata]", f"Title:Bench {set_id}", f"Artist:Shrine",
             "Creator:bench", f"Version:{version}", f"BeatmapSetID:{set_id}", "", "[Difficulty]", "HPDrainRate:5", "CircleSize:4",
             "OverallDifficulty:8", "ApproachRate:9", "SliderMultiplier:1.4", "SliderTickRate:1", "", "[TimingPoints]",
             "0,300,4,2,0,100,1,0", "", "[HitObjects]"]
    for i in range(objects):
        lines.append(f"{random.randint(0, 512)},{random.randint(0, 384)},{1000 + i * spacing},1,0,0:0:0:0:")
    return "\n".join(lines) + "\n"


maps = []
sets = []
for s in range(300):
    set_id = 100000 + s
    difficulties = []
    for d in range(2):
        map_id = 1000000 + s * 2 + d
        objects = random.randint(300, 1500)
        text = osu_file(set_id, f"Diff {d}", objects, random.choice([90, 120, 150, 200]))
        md5 = hashlib.md5(text.encode()).hexdigest()
        with open(os.path.join(seed, "data", "osu", f"{map_id}.osu"), "w") as f:
            f.write(text)
        stars = round(random.uniform(2, 8), 2)
        maps.append((map_id, set_id, md5, objects, stars))
        difficulties.append({"id": map_id, "beatmapset_id": set_id, "checksum": md5, "mode": "osu", "mode_int": 0, "version": f"Diff {d}",
                             "ranked": 1, "status": "ranked", "difficulty_rating": stars, "total_length": 180, "hit_length": 170,
                             "max_combo": objects, "bpm": 200, "cs": 4, "ar": 9, "accuracy": 8, "drain": 5, "count_circles": objects,
                             "count_sliders": 0, "count_spinners": 0, "convert": False, "is_scoreable": True,
                             "last_updated": "2024-01-01T00:00:00Z", "passcount": 0, "playcount": 0, "user_id": 2, "url": ""})
    sets.append((set_id, json.dumps({"id": set_id, "artist": "Shrine", "artist_unicode": "Shrine", "title": f"Bench {set_id}",
                                     "title_unicode": f"Bench {set_id}", "creator": "bench", "user_id": 2, "ranked": 1, "status": "ranked",
                                     "ranked_date": "2024-01-01T00:00:00Z", "submitted_date": "2024-01-01T00:00:00Z",
                                     "last_updated": "2024-01-01T00:00:00Z", "bpm": 200, "covers": {}, "source": "", "tags": "",
                                     "video": False, "storyboard": False, "nsfw": False, "play_count": 0, "favourite_count": 0,
                                     "preview_url": "", "beatmaps": difficulties}), now))
db.executemany("INSERT INTO beatmapsets (id, data, fetched_at) VALUES (?, ?, ?)", sets)
db.executemany("""INSERT INTO beatmaps (id, set_id, md5, status, official_status, mode, artist, title, version, creator, filename,
                  total_length, max_combo, bpm, cs, ar, od, hp, stars, last_update, fetched_at)
                  VALUES (?, ?, ?, 1, 1, 0, 'Shrine', ?, ?, 'bench', ?, 180, ?, 200, 4, 9, 8, 5, ?, '2024-01-01', ?)""",
               [(m, s, md5, f"Bench {s}", f"Diff {m % 2}", f"Shrine - Bench {s} (bench) [Diff {m % 2}].osu", n, stars, now)
                for m, s, md5, n, stars in maps])

countries = ["US", "DE", "JP", "KR", "FR", "GB", "PL", "BR", "CA", "AU"]
db.executemany("INSERT INTO users (username, username_safe, email, password_hash, country, created_at, last_seen) VALUES (?,?,?,'*',?,?,?)",
               [(f"player{i}", f"player{i}", f"player{i}@bench.invalid", random.choice(countries), now, now) for i in range(2000)])
ids = [r[0] for r in db.execute("SELECT id FROM users WHERE username LIKE 'player%'")]
db.executemany("INSERT INTO user_stats (user_id, mode, pp, ranked_score, playcount) VALUES (?, ?, ?, ?, ?)",
               [(u, m, random.uniform(0, 8000) if m == 0 else 0, random.randint(0, 10**9), random.randint(0, 5000)) for u in ids for m in range(4)])
grades = ["XH", "X", "SH", "S", "A", "B", "C", "D"]
rows = []
for _ in range(200_000):
    map_id, _, md5, objects, _ = random.choice(maps)
    n300 = random.randint(objects // 2, objects)
    rows.append((random.choice(ids), map_id, md5, random.choice(["stable", "lazer"]), random.randint(10**5, 10**7), random.randint(10, objects),
                 n300, random.randint(0, 60), random.randint(0, 10), random.randint(0, 20), random.choice([0, 8, 16, 64, 72]),
                 random.uniform(0.8, 1.0), random.choice(grades), 1 if random.random() < 0.85 else 0, random.uniform(0, 600),
                 now - random.randint(0, 10**7)))
db.executemany("""INSERT INTO scores (user_id, beatmap_id, beatmap_md5, mode, client, score, max_combo, n300, n100, n50, ngeki, nkatu,
                  nmiss, mods, accuracy, grade, perfect, passed, pp, unranked, created_at)
                  VALUES (?,?,?,0,?,?,?,?,?,?,0,0,?,?,?,?,0,?,?,0,?)""", rows)
bench = db.execute("SELECT id FROM users WHERE username = 'Bench'").fetchone()[0]
db.executemany("UPDATE scores SET user_id = ? WHERE id = ?", [(bench, i) for i in random.sample(range(1, 200_000), 3000)])
# Mid-table, so profile and /me pages compute a real rank.
db.execute("UPDATE user_stats SET pp = 4000 WHERE user_id = ? AND mode = 0", (bench,))
db.commit()
db.execute("ANALYZE")
db.close()
print(f"seeded {seed}: 2000 players, {len(maps)} maps, 200000 scores")
