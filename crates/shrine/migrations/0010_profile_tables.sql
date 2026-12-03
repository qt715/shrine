-- Best pp score per (user_id, mode, beatmap_md5) across clients, for profile best lists,
-- best counts, and weighted pp recalculation.
CREATE TABLE user_best_pp (
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    mode INTEGER NOT NULL,
    beatmap_md5 TEXT NOT NULL,
    score_id INTEGER NOT NULL,
    pp REAL NOT NULL,
    accuracy REAL NOT NULL,
    PRIMARY KEY (user_id, mode, beatmap_md5)
) WITHOUT ROWID;

CREATE INDEX user_best_pp_rank ON user_best_pp(user_id, mode, pp DESC, score_id ASC, beatmap_md5, accuracy);

INSERT INTO user_best_pp (user_id, mode, beatmap_md5, score_id, pp, accuracy)
SELECT user_id, mode, beatmap_md5, id, pp, accuracy
FROM (
    SELECT user_id, mode, beatmap_md5, id, pp, accuracy,
           ROW_NUMBER() OVER (PARTITION BY user_id, mode, beatmap_md5 ORDER BY pp DESC, id ASC) AS rn
    FROM scores
    WHERE passed = 1 AND unranked = 0 AND pp > 0
) WHERE rn = 1;

CREATE TRIGGER user_best_pp_after_insert
AFTER INSERT ON scores
WHEN NEW.passed = 1 AND NEW.unranked = 0 AND NEW.pp > 0
BEGIN
    INSERT INTO user_best_pp (user_id, mode, beatmap_md5, score_id, pp, accuracy)
    VALUES (NEW.user_id, NEW.mode, NEW.beatmap_md5, NEW.id, NEW.pp, NEW.accuracy)
    ON CONFLICT (user_id, mode, beatmap_md5) DO UPDATE SET
        score_id = excluded.score_id,
        pp = excluded.pp,
        accuracy = excluded.accuracy
    WHERE excluded.pp > user_best_pp.pp
       OR (excluded.pp = user_best_pp.pp AND excluded.score_id < user_best_pp.score_id);
END;

CREATE TRIGGER user_best_pp_after_update
AFTER UPDATE OF user_id, beatmap_md5, mode, pp, accuracy, passed, unranked ON scores
BEGIN
    DELETE FROM user_best_pp
    WHERE user_id = OLD.user_id AND mode = OLD.mode AND beatmap_md5 = OLD.beatmap_md5
      AND score_id = OLD.id;
    INSERT OR IGNORE INTO user_best_pp (user_id, mode, beatmap_md5, score_id, pp, accuracy)
    SELECT user_id, mode, beatmap_md5, id, pp, accuracy
    FROM scores
    WHERE user_id = OLD.user_id AND mode = OLD.mode AND beatmap_md5 = OLD.beatmap_md5
      AND passed = 1 AND unranked = 0 AND pp > 0
    ORDER BY pp DESC, id ASC LIMIT 1;
    INSERT INTO user_best_pp (user_id, mode, beatmap_md5, score_id, pp, accuracy)
    SELECT NEW.user_id, NEW.mode, NEW.beatmap_md5, NEW.id, NEW.pp, NEW.accuracy
    WHERE NEW.passed = 1 AND NEW.unranked = 0 AND NEW.pp > 0
    ON CONFLICT (user_id, mode, beatmap_md5) DO UPDATE SET
        score_id = excluded.score_id,
        pp = excluded.pp,
        accuracy = excluded.accuracy
    WHERE excluded.pp > user_best_pp.pp
       OR (excluded.pp = user_best_pp.pp AND excluded.score_id < user_best_pp.score_id);
END;

CREATE TRIGGER user_best_pp_after_delete
AFTER DELETE ON scores
WHEN OLD.passed = 1 AND OLD.unranked = 0 AND OLD.pp > 0
BEGIN
    DELETE FROM user_best_pp
    WHERE user_id = OLD.user_id AND mode = OLD.mode AND beatmap_md5 = OLD.beatmap_md5
      AND score_id = OLD.id;
    INSERT OR IGNORE INTO user_best_pp (user_id, mode, beatmap_md5, score_id, pp, accuracy)
    SELECT user_id, mode, beatmap_md5, id, pp, accuracy
    FROM scores
    WHERE user_id = OLD.user_id AND mode = OLD.mode AND beatmap_md5 = OLD.beatmap_md5
      AND passed = 1 AND unranked = 0 AND pp > 0
    ORDER BY pp DESC, id ASC LIMIT 1;
END;

-- Current #1 unrestricted score per (beatmap_md5, mode, client), derived from best_scores.
CREATE TABLE map_firsts (
    beatmap_md5 TEXT NOT NULL,
    mode INTEGER NOT NULL,
    client TEXT NOT NULL,
    score_id INTEGER NOT NULL,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    score INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (beatmap_md5, mode, client)
) WITHOUT ROWID;

CREATE INDEX map_firsts_user ON map_firsts(user_id, mode, created_at DESC, client, score_id);
CREATE INDEX map_firsts_user_client ON map_firsts(user_id, mode, client, score_id);

INSERT INTO map_firsts (beatmap_md5, mode, client, score_id, user_id, score, created_at)
SELECT beatmap_md5, mode, client, score_id, user_id, score, created_at
FROM (
    SELECT b.beatmap_md5, b.mode, b.client, b.score_id, b.user_id, b.score, b.created_at,
           ROW_NUMBER() OVER (PARTITION BY b.beatmap_md5, b.mode, b.client ORDER BY b.score DESC, b.score_id ASC) AS rn
    FROM best_scores b
    JOIN users u ON u.id = b.user_id
    WHERE (u.privileges & 1) = 1
) WHERE rn = 1;

CREATE TRIGGER map_firsts_after_best_insert
AFTER INSERT ON best_scores
WHEN (SELECT privileges & 1 FROM users WHERE id = NEW.user_id) = 1
BEGIN
    INSERT INTO map_firsts (beatmap_md5, mode, client, score_id, user_id, score, created_at)
    VALUES (NEW.beatmap_md5, NEW.mode, NEW.client, NEW.score_id, NEW.user_id, NEW.score, NEW.created_at)
    ON CONFLICT (beatmap_md5, mode, client) DO UPDATE SET
        score_id = excluded.score_id,
        user_id = excluded.user_id,
        score = excluded.score,
        created_at = excluded.created_at
    WHERE excluded.score > map_firsts.score
       OR (excluded.score = map_firsts.score AND excluded.score_id < map_firsts.score_id);
END;

CREATE TRIGGER map_firsts_after_best_update
AFTER UPDATE ON best_scores
WHEN (SELECT privileges & 1 FROM users WHERE id = NEW.user_id) = 1
BEGIN
    INSERT INTO map_firsts (beatmap_md5, mode, client, score_id, user_id, score, created_at)
    VALUES (NEW.beatmap_md5, NEW.mode, NEW.client, NEW.score_id, NEW.user_id, NEW.score, NEW.created_at)
    ON CONFLICT (beatmap_md5, mode, client) DO UPDATE SET
        score_id = excluded.score_id,
        user_id = excluded.user_id,
        score = excluded.score,
        created_at = excluded.created_at
    WHERE excluded.score > map_firsts.score
       OR (excluded.score = map_firsts.score AND excluded.score_id < map_firsts.score_id)
       OR map_firsts.score_id = OLD.score_id;
END;

CREATE TRIGGER map_firsts_after_best_delete
AFTER DELETE ON best_scores
WHEN EXISTS (
    SELECT 1 FROM map_firsts
    WHERE beatmap_md5 = OLD.beatmap_md5 AND mode = OLD.mode AND client = OLD.client AND score_id = OLD.score_id
)
BEGIN
    DELETE FROM map_firsts
    WHERE beatmap_md5 = OLD.beatmap_md5 AND mode = OLD.mode AND client = OLD.client;
    INSERT INTO map_firsts (beatmap_md5, mode, client, score_id, user_id, score, created_at)
    SELECT b.beatmap_md5, b.mode, b.client, b.score_id, b.user_id, b.score, b.created_at
    FROM best_scores b
    JOIN users u ON u.id = b.user_id
    WHERE b.beatmap_md5 = OLD.beatmap_md5 AND b.mode = OLD.mode AND b.client = OLD.client
      AND (u.privileges & 1) = 1
    ORDER BY b.score DESC, b.score_id ASC LIMIT 1;
END;

CREATE TRIGGER map_firsts_after_user_restrict
AFTER UPDATE OF privileges ON users
WHEN (OLD.privileges & 1) = 1 AND (NEW.privileges & 1) = 0
BEGIN
    DELETE FROM map_firsts WHERE user_id = OLD.id;
    INSERT INTO map_firsts (beatmap_md5, mode, client, score_id, user_id, score, created_at)
    SELECT beatmap_md5, mode, client, score_id, user_id, score, created_at
    FROM (
        SELECT b.beatmap_md5, b.mode, b.client, b.score_id, b.user_id, b.score, b.created_at,
               ROW_NUMBER() OVER (PARTITION BY b.beatmap_md5, b.mode, b.client ORDER BY b.score DESC, b.score_id ASC) AS rn
        FROM best_scores b
        JOIN users u ON u.id = b.user_id
        WHERE (u.privileges & 1) = 1
          AND NOT EXISTS (
              SELECT 1 FROM map_firsts f
              WHERE f.beatmap_md5 = b.beatmap_md5 AND f.mode = b.mode AND f.client = b.client
          )
          AND EXISTS (
              SELECT 1 FROM best_scores ob
              WHERE ob.user_id = OLD.id AND ob.beatmap_md5 = b.beatmap_md5 AND ob.mode = b.mode AND ob.client = b.client
          )
    ) WHERE rn = 1;
END;

CREATE TRIGGER map_firsts_after_user_unrestrict
AFTER UPDATE OF privileges ON users
WHEN (OLD.privileges & 1) = 0 AND (NEW.privileges & 1) = 1
BEGIN
    INSERT INTO map_firsts (beatmap_md5, mode, client, score_id, user_id, score, created_at)
    SELECT b.beatmap_md5, b.mode, b.client, b.score_id, b.user_id, b.score, b.created_at
    FROM best_scores b
    WHERE b.user_id = NEW.id
    ON CONFLICT (beatmap_md5, mode, client) DO UPDATE SET
        score_id = excluded.score_id,
        user_id = excluded.user_id,
        score = excluded.score,
        created_at = excluded.created_at
    WHERE excluded.score > map_firsts.score
       OR (excluded.score = map_firsts.score AND excluded.score_id < map_firsts.score_id);
END;

-- Recent plays per user and mode (24h window).
CREATE INDEX scores_user_mode_created ON scores(user_id, mode, created_at);
-- Active comments per user (profile counts).
CREATE INDEX lazer_comments_user ON lazer_comments(user_id) WHERE deleted_at IS NULL;
