CREATE TABLE lazer_rooms (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    data TEXT NOT NULL
);
CREATE TABLE lazer_room_scores (
    token_id INTEGER PRIMARY KEY REFERENCES score_tokens(id),
    room_id INTEGER NOT NULL REFERENCES lazer_rooms(id),
    item_id INTEGER NOT NULL,
    score_id INTEGER REFERENCES scores(id),
    UNIQUE(room_id, item_id, score_id)
);
CREATE INDEX lazer_room_scores_item ON lazer_room_scores(room_id, item_id);
CREATE TABLE lazer_matchmaking_ratings (
    user_id INTEGER NOT NULL REFERENCES users(id),
    pool_id INTEGER NOT NULL,
    rating REAL NOT NULL DEFAULT 1500,
    sigma REAL NOT NULL DEFAULT 150,
    contests INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(user_id, pool_id)
);
