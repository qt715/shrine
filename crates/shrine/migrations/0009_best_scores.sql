-- Best passed, ranked score per (beatmap_md5, mode, client, user_id), ordered by (score DESC, id ASC).
-- Eliminates per-request window functions on leaderboards, personal-best rank scans, and stat recalculation.
CREATE TABLE best_scores (
    beatmap_md5 TEXT NOT NULL,
    mode INTEGER NOT NULL,
    client TEXT NOT NULL,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    score_id INTEGER NOT NULL,
    score INTEGER NOT NULL,
    grade TEXT NOT NULL,
    max_combo INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (beatmap_md5, mode, client, user_id)
) WITHOUT ROWID;

CREATE INDEX best_scores_lb ON best_scores(beatmap_md5, mode, client, score DESC, score_id ASC, user_id);
CREATE INDEX best_scores_user ON best_scores(user_id, mode, beatmap_md5, client, score, grade, max_combo);

INSERT INTO best_scores (beatmap_md5, mode, client, user_id, score_id, score, grade, max_combo, created_at)
SELECT beatmap_md5, mode, client, user_id, id, score, grade, max_combo, created_at
FROM (
    SELECT beatmap_md5, mode, client, user_id, id, score, grade, max_combo, created_at,
           ROW_NUMBER() OVER (PARTITION BY beatmap_md5, mode, client, user_id ORDER BY score DESC, id ASC) AS rn
    FROM scores
    WHERE passed = 1 AND unranked = 0
) WHERE rn = 1;

CREATE TRIGGER best_scores_after_insert
AFTER INSERT ON scores
WHEN NEW.passed = 1 AND NEW.unranked = 0
BEGIN
    INSERT INTO best_scores (beatmap_md5, mode, client, user_id, score_id, score, grade, max_combo, created_at)
    VALUES (NEW.beatmap_md5, NEW.mode, NEW.client, NEW.user_id, NEW.id, NEW.score, NEW.grade, NEW.max_combo, NEW.created_at)
    ON CONFLICT (beatmap_md5, mode, client, user_id) DO UPDATE SET
        score_id = excluded.score_id,
        score = excluded.score,
        grade = excluded.grade,
        max_combo = excluded.max_combo,
        created_at = excluded.created_at
    WHERE excluded.score > best_scores.score
       OR (excluded.score = best_scores.score AND excluded.score_id < best_scores.score_id);
END;

CREATE TRIGGER best_scores_after_update
AFTER UPDATE OF user_id, beatmap_md5, mode, client, score, grade, max_combo, passed, unranked, created_at ON scores
BEGIN
    DELETE FROM best_scores
    WHERE beatmap_md5 = OLD.beatmap_md5 AND mode = OLD.mode AND client = OLD.client AND user_id = OLD.user_id
      AND score_id = OLD.id;
    INSERT OR IGNORE INTO best_scores (beatmap_md5, mode, client, user_id, score_id, score, grade, max_combo, created_at)
    SELECT beatmap_md5, mode, client, user_id, id, score, grade, max_combo, created_at
    FROM scores
    WHERE beatmap_md5 = OLD.beatmap_md5 AND mode = OLD.mode AND client = OLD.client AND user_id = OLD.user_id
      AND passed = 1 AND unranked = 0
    ORDER BY score DESC, id ASC LIMIT 1;
    INSERT INTO best_scores (beatmap_md5, mode, client, user_id, score_id, score, grade, max_combo, created_at)
    SELECT NEW.beatmap_md5, NEW.mode, NEW.client, NEW.user_id, NEW.id, NEW.score, NEW.grade, NEW.max_combo, NEW.created_at
    WHERE NEW.passed = 1 AND NEW.unranked = 0
    ON CONFLICT (beatmap_md5, mode, client, user_id) DO UPDATE SET
        score_id = excluded.score_id,
        score = excluded.score,
        grade = excluded.grade,
        max_combo = excluded.max_combo,
        created_at = excluded.created_at
    WHERE excluded.score > best_scores.score
       OR (excluded.score = best_scores.score AND excluded.score_id < best_scores.score_id);
END;

CREATE TRIGGER best_scores_after_delete
AFTER DELETE ON scores
WHEN OLD.passed = 1 AND OLD.unranked = 0
BEGIN
    DELETE FROM best_scores
    WHERE beatmap_md5 = OLD.beatmap_md5 AND mode = OLD.mode AND client = OLD.client AND user_id = OLD.user_id
      AND score_id = OLD.id;
    INSERT OR IGNORE INTO best_scores (beatmap_md5, mode, client, user_id, score_id, score, grade, max_combo, created_at)
    SELECT beatmap_md5, mode, client, user_id, id, score, grade, max_combo, created_at
    FROM scores
    WHERE beatmap_md5 = OLD.beatmap_md5 AND mode = OLD.mode AND client = OLD.client AND user_id = OLD.user_id
      AND passed = 1 AND unranked = 0
    ORDER BY score DESC, id ASC LIMIT 1;
END;
