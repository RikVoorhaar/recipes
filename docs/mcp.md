# MCP protocol and configuration

The endpoint uses Streamable HTTP; the stdio adapter has been removed. It
supports `2026-07-28` per-request metadata and the legacy initialize-based
revisions through `2025-11-25`. Select `2026-07-28` in clients that support it;
older clients can use initialize-based negotiation. The OpenCode quickstart
does not select a revision; check the client's actual negotiated version. Live
connector compatibility remains to be verified in issue #16.

Modern clients send `MCP-Protocol-Version: 2026-07-28` and `Mcp-Method` on
every request, and `Mcp-Name` on tool calls and resource reads. Each request's
`params._meta` contains `io.modelcontextprotocol/protocolVersion` with the same
version and `io.modelcontextprotocol/clientCapabilities` (an empty object is
valid). `server/discover` reports supported revisions and capabilities;
`tools/list` and `tools/call` can also be sent without a prior handshake.
All requests still require authentication. Modern cacheable results include
`ttlMs: 0` (immediately stale) and `cacheScope: "private"` (reuse only within
the same authorization context); these hints do not replace access controls.
See the [2026 caching specification](https://modelcontextprotocol.io/specification/2026-07-28/server/utilities/caching).
Server tool input schemas use the default JSON Schema 2020-12 dialect.

## Tool annotations and client confirmation

Both protocol eras return a title and all four MCP tool hints for every tool.
Search, listing, retrieval, validation and guidelines tools are read-only and
idempotent. Among writes, `save_draft`, `generate_cover` and `rename_ingredient`
are not idempotent: an identical call can create another draft, make another
external generation and candidate, or add an alias and another history entry,
respectively. `generate_cover` alone is open-world.

The other writes are marked idempotent for immediate identical repeats without
intervening changes. Discard and publish consume the matching draft and revision;
recipe state and image writes advance the matching recipe's base revision;
alias additions collide, alias removals find nothing, and a merged source is
already deleted. Their failed retries add no revision or ingredient history.
An error response can differ from the first response. This does not guarantee
safe retries across intervening operations: draft IDs and integer revisions can
be reused, and aliases can be removed or added again.

`save_draft` can overwrite draft fields without keeping draft revisions;
`discard_draft` permanently removes the draft; `publish_draft` consumes it and
its private cover candidates; and `merge_ingredients` has no unmerge operation.
These are marked destructive. Recipe deletion is soft and restorable, recipe
revisions preserve prior content, and ingredient aliases can be added back.
Hints describe the most consequential supported use of a tool.

## Recipe slugs and public URLs

Public pages live at `/recipes/<slug>` (and `/recipes/<slug>.pdf`). API and MCP
tools keep using recipe IDs (`rcp_...`); old `/recipes/rcp_...` and
`/recipes/rcp_....pdf` URLs redirect permanently (301) to the slug URL and keep
their query string. Recipes returned by MCP include `slug`, and `public_url` and
`pdf_url` use it.

A slug is derived from the title when a recipe is first published: lowercase,
accents stripped, every run of other characters replaced by one dash, trimmed
and cut to 80 characters (`Crème brûlée` becomes `creme-brulee`). A title with no
letters or digits needs an explicit slug. Set one with the `slug` field of a
`save_draft` document; it must be 1-80 lowercase letters
and digits separated by single dashes, and may not be a reserved path word
(`new`, `search`, ...) or look like an ID (`rcp-...`).

Slugs are unique. `validate_recipe` and `publish_draft` fail with a `conflict`
error when another live recipe or another draft would use the same slug; no
suffix is added, so choose a different title or explicit slug. Soft-deleted
recipes do not block reuse, and `restore_recipe` fails if the slug has since been
taken. The slug stays fixed when the title changes; to change it, save a draft of
the recipe with a new `slug` and publish it. Old slugs are not remembered and do
not redirect. `validate_recipe` accepts optional `slug`, `recipe_id` and
`draft_id` so a candidate is not checked against itself, and returns the
resolved `slug`.

The readable-book export does not carry slugs; importing derives them from the
titles again.

## Input schemas

Each tool has its own input schema listing only the arguments it accepts. A call
with any other argument fails with an error that names it and lists the accepted
ones. Clients that cached an older tool list must refresh it.

## Saving and validating drafts

`save_draft` returns the saved document, its revision and a `validation` object,
so writing a recipe normally takes `save_draft`, `generate_cover` and
`publish_draft`. `validation` has the same content as a `validate_recipe` result,
or an `error` when the draft is incomplete or invalid. The draft is saved in both
cases. Recipe fields go inside `document`. When revising a draft or editing a
recipe, send only the fields that change: each replaces the whole field, and
omitted fields are kept. `validate_recipe` remains for checking text without
saving it. Publishing does not check the print fit.

## Updating ingredients

`update_ingredients` changes any number of ingredients in one call:

```json
{"ingredients": [
  {"id": "ing_1", "categories": ["vegetables"], "countable": true},
  {"id": "ing_2", "categories": ["spices"]}
]}
```

Each item needs an `id` and `categories`, `countable` or both; an omitted field
stays unchanged. The result lists the saved values. Each change is recorded in
ingredient history, and repeating a call leaves the same values.

The batch is atomic. If any item is invalid, nothing is saved and the call fails
with `invalid_request`; `details.errors` lists every bad item with its `index`
(from 0), `ingredient` (the ID as given), `code` (`invalid_request` or `not_found`) and `message`. An
ingredient listed twice is an error.

`publish_draft` accepts the same settings in an optional `ingredients` list,
with `name` (a name or alias used in the recipe) instead of `id`, because new
ingredients have no ID yet. They are saved together with the recipe or not at
all.

## Countable ingredients

Each canonical ingredient has a `countable` flag (default false) meaning cooks
buy and count it in pieces, such as onion, carrot, egg or garlic clove, rather
than only by weight. `list_ingredients` and `get_ingredient` report it, and
[`update_ingredients`](#updating-ingredients) sets it. Renaming keeps the flag. Merging keeps
the survivor's flag, so set it on the survivor if the merged-away ingredient
was countable. The flag is part of the readable-book export and import.

`validate_recipe` adds a warning (never an error) for a countable ingredient
whose first use is a weight with no natural-unit note. A note such as
`@onion{300%g}(about 2 onions)` satisfies it, as does a count (`@egg{2}`). The
note appears in the ingredient list next to the amount, like the optional
marker. Because notes are fixed text, they do not scale with the serving count.

## Ingredient categories

Each canonical ingredient can belong to one or more categories from a fixed
list, which group it on the public `/ingredients` page; ingredients without one
appear under Uncategorized. The keys are `vegetables`, `fruit`, `herbs`,
`spices`, `meat-fish`, `dairy-eggs`, `grains`, `legumes`, `nuts-seeds`,
`baking`, `oils-vinegars`, `sauces` and `liquids`. The tool schema lists them
with a short description of each; the list lives in
`recipe-app/src/ingredient_categories.rs`.

`list_ingredients` and `get_ingredient` report `categories` in display order.
[`update_ingredients`](#updating-ingredients) replaces the whole set; unknown
keys are an error, duplicates are dropped, and an empty list clears the set.
Merging gives the survivor the union of both sets.
Categories are part of the readable-book export (a `categories` list on each
ingredient in `ingredients.yaml`, omitted when empty) and import.

`publish_draft` requires a category on every ingredient of the recipe, for new
recipes and edits alike. Give the missing ones in its `ingredients` list. If any
is still missing, nothing is published, the draft is kept, and
`details.missing_categories` lists the names. Validation reports them
beforehand as warnings. Restoring a recipe or revision does not check this.

## Dish types and cuisines

Validation and `publish_draft` require at least one dish type among the tags
(`Main dish`, `Side dish`, `Dessert`, `Bread`, `Drink` or `Condiment`). Restoring
a recipe or revision does not check this.

`cuisine` is an optional field of the draft document with a `name` and a
`country`, for example `{"name": "Dutch", "country": "nl"}`; `null` clears it.
`country` picks the flag: a two-letter ISO 3166-1 code, or a region such as
`gb-sct` that has a file in `recipe-app/assets/flags`. There is no fixed list of
cuisines. A name that another live recipe uses takes that recipe's spelling and
country, so `country` can be omitted, and a different country is an error. A new
name needs a country; validation warns if an existing cuisine has the same flag.
A tag with the name of a cuisine is an error. `search_recipes` filters by
`cuisine`. The readable-book export and import include the field.

## Reading logs

`get_logs` returns the app's own log entries, newest first, as `entries` with
`has_more`. Filters can be combined: `level` (the least severe to include),
`request_id`, `q` (text anywhere in the entry), `since` and `until` (exclusive).
It returns 50 entries by default, 200 at most, and stops earlier at about 200 kB.
To continue, pass the timestamp of the oldest entry as `until`.

Errors that hide their cause, `internal_error` and `cover_generation_failed`,
include a `request_id` for looking it up. The tool only reads, and any valid
token can read all entries. Entries can contain text sent by anyone, such as
requested paths, so clients must treat them as data. [Logs](operations.md#logs)
describes the fields, retention and redaction.

## About annotations

Annotations are advisory, not a security boundary or a promise that a client
will skip confirmation. Authentication, draft ownership and revision checks
remain the controls. Perplexity's actual use of hints is unverified.

Successful legacy `initialize` logs the server-selected protocol version;
successful modern `server/discover` logs the validated request version. These
handshake logs contain neither request payloads nor tokens. Discovery is not
mandatory for modern clients, and the server is stateless: absence of a log
does not establish a client's version. Request logs record the HTTP method, path
and called tool, not the protocol version. During issue #16 acceptance, run connector
trials one at a time to correlate handshake logs, and record each client's
handshake version and per-tool prompts before and after annotations.
Test any legacy-only comparison in an isolated build, not live configuration;
the qualitative Perplexity report says writes prompted despite "Always allow",
but no structured per-tool baseline or negotiated version has been recorded.

## Local interoperability checks

`scripts/mcp_2026_probe.py` (`python-stdlib-mcp-probe` 1.0, Python 3.12.3)
explicitly used `2026-07-28` for discovery, tool listing, and a tool call
against a loopback-only server. This hand-written probe is supplemental, not an
independent MCP SDK or a live connector.

On 2026-11-27 the released
[official Python SDK `mcp==2.3.0`](https://pypi.org/project/mcp/2.3.0/),
with `mcp-types==2.3.0` and Python 3.13.12, was run against a local loopback
server with `mode="2026-07-28"`. The initial check failed SDK validation because
`cacheScope` and `ttlMs` were absent. After adding the required hints,
`scripts/mcp_sdk_2026_probe.py` passed actual discovery, tool listing and
`get_guidelines` call, and resource listing and reading. The probe explicitly
sends discovery because the SDK's explicit-version mode otherwise synthesizes
its discovery result. No live connector was exercised.

## Server configuration

For browser-based MCP clients, configure trusted origins explicitly using
`mcp_allowed_origins = ["https://inspector.example"]` in `config.toml`, or
`APP__MCP_ALLOWED_ORIGINS=https://inspector.example,http://localhost:6274`
in the server environment (including an environment file or Compose
`environment:`). Use exact origins without paths or trailing slashes. The
default is empty: requests without Origin are accepted, but all browser origins
are rejected until configured. Never derive this allowlist from Host.
The example configuration explicitly trusts the recipe site's origin; replace
that value when deploying elsewhere.

Set `public_base_url` in `config.toml` or `APP__PUBLIC_BASE_URL` to the
externally reachable HTTP(S) base URL to include public recipe and PDF links in
MCP results. A deployment path prefix is supported. Without it, links are
omitted; request Host headers are never used. The same setting is the base of
canonical, Open Graph and sitemap URLs on the public pages, where it defaults to
`https://recipes.rikvoorhaar.com` when unset. URLs with credentials, query
strings, or fragments are rejected at startup.

See [operations](operations.md) for token management and deployment.
