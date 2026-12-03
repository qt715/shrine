-- Leaderboards and "is this play #1 on its map?": seek a map's ranked scores by score.
DROP INDEX scores_map;
CREATE INDEX scores_map ON scores(beatmap_md5, mode, client, passed, unranked, score);
-- A player's best play per map and their distinct maps.
CREATE INDEX scores_user_map ON scores(user_id, mode, beatmap_md5, pp);
-- Recent plays (home page, last 24 hours).
CREATE INDEX scores_created ON scores(created_at);
-- Global and country rank: count players above a pp value in one mode.
CREATE INDEX user_stats_mode_pp ON user_stats(mode, pp);
