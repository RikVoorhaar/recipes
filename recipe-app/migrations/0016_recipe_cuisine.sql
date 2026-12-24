-- A recipe's cuisine as {"name":"Dutch","country":"nl"}; NULL means none. The
-- country is a flag in `assets/flags`.
ALTER TABLE recipe_revisions ADD COLUMN cuisine TEXT;

-- Cuisines used to be ordinary tags. Move them to the new column on current
-- revisions only; older revisions keep the tags they were published with.
WITH known(name, country) AS (VALUES
    ('Dutch', 'nl'), ('Russian', 'ru'), ('Italian', 'it'), ('Japanese', 'jp'),
    ('Greek', 'gr'), ('Icelandic', 'is'), ('Indian', 'in'), ('Mexican', 'mx'),
    ('South African', 'za'), ('Thai', 'th'))
UPDATE recipe_revisions SET cuisine = (
    SELECT json_object('name', known.name, 'country', known.country)
    FROM json_each(recipe_revisions.tags) AS tag
    JOIN known ON lower(trim(tag.value)) = lower(known.name)
    ORDER BY tag.key LIMIT 1)
WHERE id IN (SELECT current_revision_id FROM recipes);

UPDATE recipe_revisions SET tags = (
    SELECT json_group_array(tag.value) FROM json_each(recipe_revisions.tags) AS tag
    WHERE lower(trim(tag.value)) != lower(json_extract(recipe_revisions.cuisine, '$.name')))
WHERE cuisine IS NOT NULL;
