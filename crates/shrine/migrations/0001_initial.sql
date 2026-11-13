CREATE TABLE users (
    id INTEGER PRIMARY KEY,
    username TEXT NOT NULL,
    username_safe TEXT NOT NULL UNIQUE,
    email TEXT NOT NULL UNIQUE,
    -- bcrypt(md5(password)): stable only ever sends the md5, lazer sends plaintext.
    password_bcrypt TEXT NOT NULL,
    country TEXT NOT NULL DEFAULT 'XX',
    -- Bitflags, see `crate::users::Privileges`.
    privileges INTEGER NOT NULL DEFAULT 3,
    silence_end INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    userpage TEXT NOT NULL DEFAULT ''
);

-- The chat bot. Real users get ids from 2 upwards.
INSERT INTO users (id, username, username_safe, email, password_bcrypt, country, privileges, created_at, last_seen)
VALUES (1, 'Shrine', 'shrine', 'bot@shrine.invalid', '*', 'XX', 3, 0, 0);

CREATE TABLE user_stats (
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    mode INTEGER NOT NULL,
    ranked_score INTEGER NOT NULL DEFAULT 0,
    total_score INTEGER NOT NULL DEFAULT 0,
    playcount INTEGER NOT NULL DEFAULT 0,
    playtime INTEGER NOT NULL DEFAULT 0,
    total_hits INTEGER NOT NULL DEFAULT 0,
    max_combo INTEGER NOT NULL DEFAULT 0,
    accuracy REAL NOT NULL DEFAULT 0,
    pp REAL NOT NULL DEFAULT 0,
    count_xh INTEGER NOT NULL DEFAULT 0,
    count_x INTEGER NOT NULL DEFAULT 0,
    count_sh INTEGER NOT NULL DEFAULT 0,
    count_s INTEGER NOT NULL DEFAULT 0,
    count_a INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (user_id, mode)
);

CREATE TABLE friends (
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    friend_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, friend_id)
);

CREATE TABLE beatmapsets (
    id INTEGER PRIMARY KEY,
    -- osu!api v2 shaped beatmapset JSON (including `beatmaps`) from the mirror.
    data TEXT NOT NULL,
    fetched_at INTEGER NOT NULL
);

CREATE TABLE beatmaps (
    id INTEGER PRIMARY KEY,
    set_id INTEGER NOT NULL,
    md5 TEXT NOT NULL UNIQUE,
    -- osu!api v2 ranked status: -2 graveyard .. 4 loved.
    status INTEGER NOT NULL,
    mode INTEGER NOT NULL,
    artist TEXT NOT NULL,
    title TEXT NOT NULL,
    version TEXT NOT NULL,
    creator TEXT NOT NULL,
    filename TEXT NOT NULL,
    total_length INTEGER NOT NULL,
    max_combo INTEGER NOT NULL,
    bpm REAL NOT NULL,
    cs REAL NOT NULL,
    ar REAL NOT NULL,
    od REAL NOT NULL,
    hp REAL NOT NULL,
    stars REAL NOT NULL,
    last_update TEXT NOT NULL,
    plays INTEGER NOT NULL DEFAULT 0,
    passes INTEGER NOT NULL DEFAULT 0,
    fetched_at INTEGER NOT NULL
);
CREATE INDEX beatmaps_set ON beatmaps(set_id);
CREATE INDEX beatmaps_filename ON beatmaps(filename);

CREATE TABLE scores (
    id INTEGER PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    beatmap_id INTEGER NOT NULL,
    beatmap_md5 TEXT NOT NULL,
    mode INTEGER NOT NULL,
    -- 'stable' or 'lazer': their score values are not comparable, so leaderboards are per client.
    client TEXT NOT NULL,
    score INTEGER NOT NULL,
    max_combo INTEGER NOT NULL,
    n300 INTEGER NOT NULL,
    n100 INTEGER NOT NULL,
    n50 INTEGER NOT NULL,
    ngeki INTEGER NOT NULL,
    nkatu INTEGER NOT NULL,
    nmiss INTEGER NOT NULL,
    -- Legacy mod bitmask (lazer mods without a legacy bit are only in mods_json).
    mods INTEGER NOT NULL,
    -- lazer APIMod list as JSON, NULL for stable scores.
    mods_json TEXT,
    -- lazer statistics/maximum_statistics JSON objects, NULL for stable scores.
    statistics_json TEXT,
    max_statistics_json TEXT,
    accuracy REAL NOT NULL,
    grade TEXT NOT NULL,
    perfect INTEGER NOT NULL,
    passed INTEGER NOT NULL,
    pp REAL NOT NULL DEFAULT 0,
    has_replay INTEGER NOT NULL DEFAULT 0,
    -- Relax/autopilot/unranked lazer mods: stored, but excluded from leaderboards and stats.
    unranked INTEGER NOT NULL DEFAULT 0,
    client_version TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    -- stable's online checksum; resubmissions of the same play are ignored.
    checksum TEXT
);
CREATE INDEX scores_map ON scores(beatmap_md5, mode, client, passed);
CREATE INDEX scores_user ON scores(user_id, mode, passed);
CREATE UNIQUE INDEX scores_checksum ON scores(checksum) WHERE checksum IS NOT NULL;

-- lazer solo score tokens (CreateSoloScoreRequest) awaiting submission.
CREATE TABLE score_tokens (
    id INTEGER PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    beatmap_id INTEGER NOT NULL,
    ruleset_id INTEGER NOT NULL,
    score_id INTEGER,
    created_at INTEGER NOT NULL
);

CREATE TABLE messages (
    id INTEGER PRIMARY KEY,
    sender_id INTEGER NOT NULL,
    -- Public: channel name (e.g. '#osu'). Private: NULL with target_id set.
    channel TEXT,
    target_id INTEGER,
    content TEXT NOT NULL,
    is_action INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    read INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX messages_channel ON messages(channel, id);
CREATE INDEX messages_private ON messages(target_id, read);

CREATE TABLE oauth_tokens (
    access_token TEXT PRIMARY KEY,
    refresh_token TEXT NOT NULL UNIQUE,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);
