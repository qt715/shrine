-- The mirror's status. `status` is what Shrine serves, which `[beatmaps] rank_all` may raise to ranked.
ALTER TABLE beatmaps ADD COLUMN official_status INTEGER NOT NULL DEFAULT 0;
UPDATE beatmaps SET official_status = status;
