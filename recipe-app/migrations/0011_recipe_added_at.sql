-- Only readable-book imports need an override: their original revisions are
-- intentionally absent. Ordinary recipes derive this from revision history.
ALTER TABLE recipes ADD COLUMN added_at TEXT;
