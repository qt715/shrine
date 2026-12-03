ALTER TABLE users ADD COLUMN is_bot INTEGER NOT NULL DEFAULT 0 CHECK (is_bot IN (0, 1));
UPDATE users SET is_bot = 1 WHERE id = 1;

CREATE TABLE bot_tokens (
    bot_id INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    owner_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
    token_hash BLOB NOT NULL UNIQUE CHECK (length(token_hash) = 32)
);
