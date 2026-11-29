# Recipe references

Recipe documents may contain a `references` array, for example:

```json
{"references":[{"name":"Family notebook"},{"name":"Original recipe","url":"https://example.com/recipe"},{"name":"Our bread","recipe_id":"rcp_123"}]}
```

Each entry requires a nonempty name and may have an HTTP(S) URL or a stable
recipe ID, but not both. No relationship type is required. The name is stored
in the revision and displayed even if a referenced recipe is later deleted or
is unavailable; links to recipe IDs appear only while the target is published
and not deleted. References never expose private drafts. They are visible on
the web, not in the Cooklang body or printable PDF.

The legacy `source_url` field remains supported and displayed on the web. A
reference with the same URL suppresses its redundant legacy link. Edits,
image changes, deletion and restoration preserve reference metadata in immutable
revisions. Authors can set or replace the array in an MCP draft and validate it
with `validate_recipe`.

Readable book exports store references in recipe YAML front matter separately
from the Cooklang body. The current exporter always writes **format version 2**,
even when no references exist. It can read and update version 1 exports in place,
and the importer accepts both versions; unknown versions are rejected.

Older version 1 readers and exporters reject version 2 before modifying the
archive, preventing a rollback from silently erasing credits. After downgrading
the application, retain the version 2 archive and use a separate destination
for any older exporter; do not change the manifest version by hand. To restore
version 2 data, use a version 2-capable importer. The archive captures current
published state rather than revision history; stable recipe IDs survive a round
trip. An older application database also cannot preserve the new metadata, so
keep a compatible backup when rolling back.
