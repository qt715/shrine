CREATE TABLE lazer_favourites (user_id INTEGER NOT NULL REFERENCES users(id), set_id INTEGER NOT NULL, PRIMARY KEY(user_id, set_id));
CREATE TABLE lazer_blocks (user_id INTEGER NOT NULL REFERENCES users(id), target_id INTEGER NOT NULL REFERENCES users(id), PRIMARY KEY(user_id, target_id));
CREATE TABLE lazer_options (user_id INTEGER PRIMARY KEY REFERENCES users(id), pm_friends_only INTEGER NOT NULL DEFAULT 0);
CREATE TABLE lazer_pins (user_id INTEGER NOT NULL REFERENCES users(id), score_id INTEGER NOT NULL REFERENCES scores(id), PRIMARY KEY(user_id, score_id));
CREATE TABLE lazer_reports (id INTEGER PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id), body TEXT NOT NULL, created_at INTEGER NOT NULL DEFAULT (unixepoch()));
CREATE TABLE lazer_tag_votes (user_id INTEGER NOT NULL REFERENCES users(id), beatmap_id INTEGER NOT NULL, tag_id INTEGER NOT NULL, PRIMARY KEY(user_id, beatmap_id, tag_id));
CREATE TABLE lazer_comments (id INTEGER PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id), commentable_type TEXT NOT NULL, commentable_id INTEGER NOT NULL, parent_id INTEGER REFERENCES lazer_comments(id), message TEXT NOT NULL, created_at INTEGER NOT NULL DEFAULT (unixepoch()), deleted_at INTEGER);
CREATE INDEX lazer_comments_target ON lazer_comments(commentable_type,commentable_id,parent_id);
CREATE TABLE lazer_comment_votes (user_id INTEGER NOT NULL REFERENCES users(id), comment_id INTEGER NOT NULL REFERENCES lazer_comments(id), PRIMARY KEY(user_id,comment_id));
