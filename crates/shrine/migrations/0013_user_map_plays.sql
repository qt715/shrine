-- Scores per (player, beatmap), kept by triggers. A profile's played-beatmaps count is then a
-- count of this player's rows instead of a COUNT(DISTINCT) over every score they set, which
-- sorted them through a temporary B-tree on each /me and profile request.
CREATE TABLE user_map_plays (
    user_id INTEGER NOT NULL,
    beatmap_md5 TEXT NOT NULL,
    plays INTEGER NOT NULL,
    PRIMARY KEY (user_id, beatmap_md5)
) WITHOUT ROWID;

INSERT INTO user_map_plays (user_id, beatmap_md5, plays)
SELECT user_id, beatmap_md5, COUNT(*) FROM scores GROUP BY user_id, beatmap_md5;

CREATE TRIGGER user_map_plays_after_insert
AFTER INSERT ON scores
BEGIN
    INSERT INTO user_map_plays (user_id, beatmap_md5, plays) VALUES (NEW.user_id, NEW.beatmap_md5, 1)
    ON CONFLICT (user_id, beatmap_md5) DO UPDATE SET plays = plays + 1;
END;

-- Also runs for scores removed by a cascading user deletion.
CREATE TRIGGER user_map_plays_after_delete
AFTER DELETE ON scores
BEGIN
    UPDATE user_map_plays SET plays = plays - 1 WHERE user_id = OLD.user_id AND beatmap_md5 = OLD.beatmap_md5;
    DELETE FROM user_map_plays WHERE user_id = OLD.user_id AND beatmap_md5 = OLD.beatmap_md5 AND plays <= 0;
END;

CREATE TRIGGER user_map_plays_after_update
AFTER UPDATE OF user_id, beatmap_md5 ON scores
WHEN OLD.user_id IS NOT NEW.user_id OR OLD.beatmap_md5 IS NOT NEW.beatmap_md5
BEGIN
    UPDATE user_map_plays SET plays = plays - 1 WHERE user_id = OLD.user_id AND beatmap_md5 = OLD.beatmap_md5;
    DELETE FROM user_map_plays WHERE user_id = OLD.user_id AND beatmap_md5 = OLD.beatmap_md5 AND plays <= 0;
    INSERT INTO user_map_plays (user_id, beatmap_md5, plays) VALUES (NEW.user_id, NEW.beatmap_md5, 1)
    ON CONFLICT (user_id, beatmap_md5) DO UPDATE SET plays = plays + 1;
END;
