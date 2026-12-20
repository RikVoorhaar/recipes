-- Readable public URL slug (/recipes/<slug>). Existing rows are backfilled from
-- their titles by `database::migrate` right after this migration (slugs need
-- accent stripping, which SQL cannot do). A slug is unique among live recipes;
-- soft-deleted recipes keep theirs without blocking reuse.
ALTER TABLE recipes ADD COLUMN slug TEXT;
CREATE UNIQUE INDEX recipes_live_slug ON recipes(slug) WHERE deleted = 0 AND slug IS NOT NULL;
