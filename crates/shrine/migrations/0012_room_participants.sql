-- Who took part in each multiplayer room, so a profile can list a player's rooms without
-- parsing every stored room. Kept in step with the room JSON by multiplayer::persist.
CREATE TABLE lazer_room_participants (
    user_id INTEGER NOT NULL,
    room_id INTEGER NOT NULL REFERENCES lazer_rooms(id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, room_id)
) WITHOUT ROWID;

INSERT OR IGNORE INTO lazer_room_participants (user_id, room_id)
SELECT p.value, r.id FROM lazer_rooms r, json_each(r.data, '$.participants') p WHERE json_valid(r.data)
UNION
SELECT json_extract(u.value, '$.id'), r.id FROM lazer_rooms r, json_each(r.data, '$.users') u WHERE json_valid(r.data)
UNION
SELECT CAST(m.key AS INTEGER), r.id FROM lazer_rooms r, json_each(r.data, '$.matchmaking.players') m
WHERE json_valid(r.data) AND json_type(r.data, '$.matchmaking.players') = 'object';

-- The website's room list pages in start order through an index instead of parsing every
-- stored room.
ALTER TABLE lazer_rooms ADD COLUMN starts INTEGER GENERATED ALWAYS AS (CASE WHEN json_valid(data) THEN json_extract(data, '$.starts') END) VIRTUAL;
CREATE INDEX lazer_rooms_starts ON lazer_rooms(starts DESC, id DESC);

-- The profile's overall tab lists best plays across modes by pp.
CREATE INDEX user_best_pp_overall ON user_best_pp(user_id, pp DESC, score_id ASC);
