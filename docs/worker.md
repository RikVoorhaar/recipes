# Cloudflare Worker application

> For the current migration status, the measured bundle, and the Free-plan CPU
> and subrequest limits, see
> [cloudflare-migration-status.md](cloudflare-migration-status.md).

The Worker implementation runs the cookbook from a single SQLite-backed Durable
Object and stores immutable images in R2. It serves the public site, recipe
PDFs, images and the MCP endpoint. Local Wrangler checks cover the complete
application flow; Cloudflare deployment and platform-limit testing are
deliberately still outstanding.

## Architecture

- `recipe-core` holds transport- and backend-neutral recipe parsing, scaling,
  rendering, validation, authentication hashes and MCP protocol negotiation.
- `recipe-persistence` contains the Durable Object SQLite operations. They use
  the same `recipe-app/migrations/*.sql` files and SQLx migration ledger as the
  native server, so one schema definition and migration history serve both.
- `recipe-storage` defines asynchronous image storage with a native filesystem
  backend and an R2 backend.
- `recipe-worker` wires the shared `recipe-app/src/mcp.rs` dispatcher and
  `mcp_http.rs` transport to Worker persistence, R2, PDF rendering and the
  public site.
- Every request runs inside one Durable Object named `book`. Durable Object
  transactions serialize writes, which preserves the native single-writer
  semantics for drafts, revisions, publication and ingredient merges.

The migrations runner verifies the SQLx ledger checksums and rejects unknown or
failed migrations. A migration-parity test fails when a new SQLx migration is
not added to the Worker list.

## Local development

```sh
make worker-check  # Wasm compile check; run separately from make ci
cd recipe-worker
npx wrangler@4.173.1 dev --local \
  --persist-to /tmp/opencode/recipes-worker \
  --port 8793 \
  --var BOOTSTRAP_TOKEN:test-secret
python3 smoke.py
python3 site_smoke.py
```

`BOOTSTRAP_TOKEN` creates one owner token only when the token table is empty.
It is not a way to reset or replace tokens. The smoke tests write recipes and
must never target live data.

Cover generation uses the OpenRouter image API. For local tests, run a loopback
provider stub (see `smoke.py` usage of `COVER_ENDPOINT`) and set
`OPENROUTER_API_KEY`, `COVER_ENDPOINT=http://127.0.0.1:8799`, and optionally
`COVER_MODEL`/`COVER_PROMPT`.

## Migrating an existing book

The native server remains the source of truth until an imported book is
verified. Take a normal backup first with `scripts/ops.py`; the Worker import is
not a backup format.

1. Keep the native app stopped, or use a copied SQLite file, so the export is a
   consistent read.
2. Export INSERT-only chunks and a manifest:

   ```sh
   python3 scripts/worker_import.py export \
     --database data/book.sqlite \
     --output /tmp/opencode/book-import
   ```

3. Start an **empty** Worker database with `IMPORT_TOKEN` set and without
   `BOOTSTRAP_TOKEN`. When `IMPORT_TOKEN` is present, automatic token bootstrap
   is disabled so the import target stays empty. `IMPORT_TOKEN` is an
   administrative credential: treat it like a root secret and remove it after
   the import.
4. Upload the manifest, chunks and image files:

   ```sh
   python3 scripts/worker_import.py upload \
     --directory /tmp/opencode/book-import \
     --url http://localhost:8793 \
     --token "$IMPORT_TOKEN" \
     --content-dir data/content
   ```

   Each chunk carries a SHA-256 digest and is applied in one transaction that
   also advances the stored chunk index. Re-running the upload resumes from that
   index; already-applied chunks are treated as replays. Chunks contain at most
   4 MiB of SQL and 5,000 statements, and a single row over 90 KB aborts the
   export because it would exceed the Durable Object SQL statement limit. The
   final step verifies per-table row counts, requires an imported token, checks
   that every referenced image exists in R2, and marks the import complete.
   Image upload is accepted only while an import is in progress.
5. Verify the public pages, PDFs, MCP `list_recipes`, a private draft, and the
   image routes against the imported book. In particular, a `dimg_` draft
   candidate must remain unreadable through `/images/:ref` until publication.

The importer preserves token hashes, drafts, revision history, ingredient
resolution provenance, private image guards and `app_metadata`. Its ordered
table list is `TABLES` in `scripts/worker_import.py`; add new application tables
there when the schema changes. It refuses to
run against a non-empty book, so a failed or partial import must be discarded
and restarted from an empty Durable Object.

## Known limitations

- Only one Durable Object serves the book. This is intentional for transactional
  consistency, but its storage, CPU and request limits still need measurement on
  Cloudflare before deployment.
- PDF rendering runs in the Worker request and is CPU-intensive. Long recipe
  collections may exceed Worker CPU limits; the native PDF cache is not used.
- The Worker does not expose the native readable-book archive CLI or token
  management CLI. Use the native app for those operations, or the import path
  above.
- The import endpoint accepts INSERT-only statements and is guarded by
  `IMPORT_TOKEN`; it is an administrative surface, not part of the user API.
