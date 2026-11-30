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
from the Cooklang body. The current exporter writes **format version 3**, including
the original publication date. It can read and update version 1 and 2 exports in
place, and the importer accepts all three versions; unknown versions are rejected.
Older exports do not contain the original publication date, so their current
revision timestamp is used as the best available date on import.
Publication timestamps must be RFC 3339 with a timezone and at most nanosecond
precision. Imports normalize them to UTC; exports use nine fractional digits.

Older version 1 and 2 readers and exporters reject version 3 before modifying the
archive, preventing a rollback from silently erasing metadata. After downgrading
the application, retain the version 3 archive and use a separate destination
for any older exporter; do not change the manifest version by hand. To restore
version 3 data, use a version 3-capable importer. The archive captures current
published state rather than revision history; stable recipe IDs survive a round
trip. An older application database also cannot preserve the new metadata, so
keep a compatible backup when rolling back.
