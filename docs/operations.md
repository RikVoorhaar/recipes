# Operations

## Compose deployment

`deploy/docker-compose.yml` is the reference for a dedicated infrastructure
service directory. It assumes host-networked Traefik with Docker discovery,
the `web` (HTTP on port 80) and `websecure` (HTTPS) entrypoints, and a configured
certificate covering `recipes.rikvoorhaar.com`. It publishes no host ports;
Traefik reaches the container on its dedicated bridge network. The HTTP router
redirects only this hostname to HTTPS, keeping its path and query and never
forwarding to the app. The MCP router applies its own rate and request-body
limits. Verify the proxy entrypoints, certificate coverage and DNS before
deploying; the repository configures the site's routers, not the proxy's
listeners or the public edge. If a CDN fronts Traefik, verify that it sends
HTTPS traffic to `websecure`, not to the HTTP redirect router.

Copy the Compose file to the service directory and create `recipes-data` before
starting it. The image runs as UID/GID **10001:10001**; the directory and any
existing database, SQLite sidecar files and content must be writable by that
identity. For a fresh directory, an operator can use `install -d -m 700 -o
10001 -g 10001 recipes-data`. Do not blindly change ownership of existing data.
File-backed databases use SQLite WAL mode and a five-second busy timeout.
Writers still serialize and may fail if a lock lasts longer than that; the
database directory must allow SQLite to create its `-wal` and `-shm` files.

Create `.env` in that directory, restrict it to the deployment operator
(`chmod 600 .env`), and keep it out of version control:

```dotenv
# Select a verified published immutable digest; there is no latest tag.
RECIPES_IMAGE=ghcr.io/rikvoorhaar/recipes@sha256:replace-with-64-hex-digest
# Optional restored paths under the /data mount; omit for a fresh installation.
# RECIPES_DATABASE_PATH=/data/restore.sqlite3
# RECIPES_CONTENT_DIR=/data/restore-content
# Optional; enables cover generation.
APP__OPENROUTER_API_KEY=replace-with-provider-key
# Optional; exact trusted browser origins, comma-separated, no trailing slash.
APP__MCP_ALLOWED_ORIGINS=https://recipes.rikvoorhaar.com
```

Remove optional entries if not needed. Remove any old `APP__API_TOKENS`
entry after upgrading: existing database tokens are retained, but configuration
no longer provisions them. Protect the env file and Docker access. Empty origin
configuration rejects requests carrying Origin, while non-browser requests
without Origin remain usable. Do not put secrets in command arguments.
The Compose file configures the public base URL explicitly; it is used for MCP
links, never inferred from request headers. See `config.example.toml` for other
settings. Environment variables override the optional config file.

For the automated host, use the one root-owned
`/etc/recipes/docker-compose.yml` and `/etc/recipes/.env` for every operation.
Run the commands below as root from `/etc/recipes`, after
`unset RECIPES_IMAGE RECIPES_DATABASE_PATH RECIPES_CONTENT_DIR COMPOSE_FILE COMPOSE_ENV_FILES COMPOSE_PROJECT_NAME`.
Shell variables override `.env`; do not export these values. Coordinate manual
Compose operations with the same lock described in
[release recovery](release-automation-recovery.md#verification-and-recovery).
The image selection must be exactly one unquoted `RECIPES_IMAGE=...` line.
Do not run Compose while a deployment is pending recovery.

After reviewing the file and provisioning secrets and storage, use
`docker compose config --quiet`, then `docker compose up -d`. Check
`docker compose ps` and `docker compose logs recipes`. From outside the host,
request the HTTP homepage and an existing recipe URL with a query string. Each
should return a single redirect to the same path and query on HTTPS, followed
by a 200 for the expected page. Check that HTTPS `/health` returns 200. An
unauthenticated HTTPS POST to `/mcp` should return 401; use a configured MCP
client over HTTPS to verify an authenticated read-only operation. The
`recipe-app healthcheck` command probes the configured local listener without
opening or modifying the database. Migrations run on startup.

Create tokens after startup from the host (never via MCP). Each client or
purpose can have its own token and label:

```sh
docker compose exec -T recipes /app/recipe-app token create --label my-client
docker compose exec -T recipes /app/recipe-app token list
docker compose exec -T recipes /app/recipe-app token rotate --label my-client
docker compose exec -T recipes /app/recipe-app token revoke --label my-client
```

`list` includes stable token IDs. If migrated credentials share a label,
`--label` refuses to select ambiguously; use `token rotate --id ID` or
`token revoke --id ID` to manage each credential without transferring drafts.

Create and rotate print the new `rcp_` secret once; copy it securely to the
client. It cannot be recovered from the database. Never put secrets in command
arguments, environment variables, configuration files, logs or chat. List
shows labels, creation and best-effort last-use timestamps, and status only.
Last-use updates are best effort, attempted at most once per token per minute
per server process, with at most one activity write in flight. They may lag or
be missed during contention. Changes are
effective immediately without restart. Rotation invalidates the old secret and
retains its private drafts and cover candidates. Revocation preserves those
drafts but makes them inaccessible; creating another token does not transfer
them. Existing tokens and drafts migrate automatically, including orphaned
drafts, which remain inaccessible. Back up before upgrading.

Each new request is authenticated against the database, and each message in an
MCP batch is rechecked immediately before dispatch. Revocation or rotation
does not cancel a tool already dispatched: it may finish, including writes,
after the credential changes. If a batch loses authorization between messages,
the server returns 401 and does not dispatch the remaining messages; earlier
messages may already have taken effect.
Publishing a stable GitHub release tagged `vMAJOR.MINOR.PATCH` runs checks and
builds that same commit to GHCR. When explicitly enabled after provisioning, it
deploys the resulting digest over restricted SSH. See [release automation](release-automation.md)
for bootstrap, backup, and recovery. PR and main CI do not build or deploy images.
For local image verification use `make container-build` (optionally override
`IMAGE`); this only builds locally.
Before schema-affecting upgrades, make and verify a consistent backup.

For a derived-data rebuild, stop the service and use the same Compose config
and mounted data: `docker compose stop recipes`, then
`docker compose run --rm --no-deps recipes rebuild-derived`, followed by
`docker compose up -d`. Check command exit status before restarting.

## Logs

The server writes one JSON object per line to stdout and to `recipes.log` in the
log directory: `logs` next to the database (`/data/logs` in the container),
unless `APP__LOG_DIR` is set. In the reference deployment that is on the data
volume, so logs survive restarts and new releases. At 5 MB the file becomes
`recipes.log.1`, older files move up, and at most 10 files are kept, so logs
never use more than about 50 MB. There is no age limit. If the directory cannot
be written, the app logs an error and continues with stdout only. Commands such
as `token` and `export` log to stdout only. The Compose file also limits
Docker's own copy of stdout to 30 MB.

Read the logs with the [`get_logs` MCP tool](mcp.md#reading-logs), or on the
host with `docker compose logs recipes` or from the files.

`RUST_LOG` sets the level, `info` by default:

- `error`: the server or the cover provider failed.
- `warn`: a tool call failed, authentication was rejected, or a client
  disconnected before its response was ready.
- `info`: startup settings, completed requests and tool calls, and cover
  generation. Other client errors, such as a 404, are here too.
- `debug`: also successful requests for `/health`, `/assets/` and `/images/`,
  which would otherwise crowd out the rest.

Every line has `timestamp`, `level`, `message` and `target` (the module). The
other fields depend on the event:

- `span.request_id` is on every line written while handling a request. Clients
  get the same ID in the `X-Request-Id` response header, and in the
  `internal_error` and `cover_generation_failed` errors of tools.
- Requests have `method`, `path` (without the query string), `status` and
  `duration_ms`.
- Tool calls have `tool`, `token` (the label), `duration_ms`, the `id`,
  `draft_id` or `recipe_id` argument, and `error` if they failed.
- Cover generation has `target_id` (the draft or recipe), `model` and
  `duration_ms`. A failure also has `kind` (`timeout`, `connection`,
  `http_status`, `invalid_output` or `oversized_output`), and where available
  `error` with its causes, `status` and `provider_message`.

Request and response bodies are not logged, so neither is recipe text, although
an error message can quote a small part of it. Authorization headers are never
logged. Before a line is written, anything that looks like a bearer credential
or an access token, and the configured OpenRouter key, is replaced by
`[redacted]`.

## Backup, restore, and development copies

The scheduled readable-book backup is described in
[release automation](release-automation.md); there is no borg integration.
Maintainers changing the export manifest must follow the
[format-change and host-helper rollout checklist](release-automation-recovery.md#maintainer-manifest-format-changes);
application releases do not update the installed helper.

### Readable book export and import

With an appropriately mounted export directory, run `recipe-app export --dest
/export/book`. The destination parent must exist. The command manages only
paths in its manifest and refuses to overwrite unrelated files. It preserves
`.git` and other unowned files. The versioned tree contains current published
and soft-deleted recipes, their current public images, and the ingredient
registry. Original publication dates and current revision timestamps are
preserved, but revision IDs are regenerated on import. It does not contain old revisions, credentials, drafts, private
images, or ingredient history. Keep the existing `scripts/ops.py` procedure
below as a fallback until a fresh-instance restore has been verified and the
VPS cutover completed.

A published cover can retain its `dimg_` reference after its private guard is
removed on publication. Such a current public image is exported to preserve its
URL; private guarded candidates and unselected draft images are not exported.

For import, the database path must not exist; the content directory must be
absent or empty, and both parent directories must exist. The import checks
hashes, validates references and rebuilds into temporary storage before
publishing either target. Configure credentials separately after import.

An existing SQLite database is refused even if it appears empty. SQLite can
have an active WAL reader while permitting a separate process to inspect its
tables, so an emptiness check cannot prove that replacing its file is safe;
tokens and other non-book state also make a database non-empty. Stop the app
and select a **new, nonexistent** database filename and an absent or empty
content directory. Verify these paths and their parents first; do not remove or
overwrite an existing database to make the command pass.

For the automated deployment, the one persistent base Compose file gets both
database and content paths from `/etc/recipes/.env`. To restore, first disable
release automation and hold `/var/lib/recipes/operations.lock` as described in
the recovery runbook. Stop the service, then set these two lines in the
root-owned mode-600 `/etc/recipes/.env` (leave `RECIPES_IMAGE` unchanged):

```dotenv
RECIPES_DATABASE_PATH=/data/restore.sqlite3
RECIPES_CONTENT_DIR=/data/restore-content
```

These paths persist for imports, restarts, and automated deploys. In
`/etc/recipes`, create this **temporary import-only** `restore.compose.yml`:

```yaml
services:
  recipes:
    volumes:
      - ./book-export:/restore:ro
```

Place the verified readable tree at `./book-export/book`, readable by UID 10001. Ensure `./recipes-data` is writable by UID 10001, and that
`./recipes-data/restore.sqlite3` and its SQLite sidecars do not exist and
`./recipes-data/restore-content` is absent or empty. With the service stopped,
use both files only for the import; use the base file alone for every startup:

```sh
docker compose -f docker-compose.yml stop recipes
docker compose -f docker-compose.yml --env-file .env config --quiet
docker compose -f docker-compose.yml --env-file .env -f restore.compose.yml run --rm --no-deps recipes import --src /restore/book
docker compose -f docker-compose.yml --env-file .env up -d --no-deps --wait recipes
```

Before importing and again before enabling automation, validate the effective
base configuration without printing its secrets:

```sh
docker compose -f docker-compose.yml --env-file .env config --format json |
  python3 -c 'import json,sys; s=json.load(sys.stdin)["services"]["recipes"]; e=s["environment"]; print("database:",e["APP__DATABASE_PATH"],"content:",e["APP__CONTENT_DIR"]); [print("mount:",v.get("source"),"->",v["target"]) for v in s["volumes"]]'
```

Confirm the expected restored paths and `/data` and `/export` mounts, then
verify the restored book and health. The temporary `/restore` mount is read-only
and is not part of the ongoing service. Never start with the temporary override
as the only place where database paths are configured; automation does not use
it. Keep the prior data and backup intact for recovery.

The two target paths cannot be published atomically together. The content
directory is populated first and the database is installed last. A process or
machine crash during publication can leave content files without a database:
inspect and clear only that incomplete fresh target before retrying. Export
stages files and rolls back completed replacements on a returned publication
error; if rollback itself fails, the error reports a retained private staging
directory containing `before/` and `plan.json` for manual recovery. Do not
delete it until the old tree is recovered. After correcting the filesystem
problem, compare `plan.json` with the destination: restore remaining files
from `before/` to their matching relative paths, remove only newly created
paths listed in `new_paths` but not `old_paths`, and restore
`before/manifest.json` last. Previously restored files may already be absent
from `before/`; verify the complete tree against the old manifest before
removing the staging directory. For a failed first export there is no old
manifest; remove only the listed new paths after checking them.
Individual file replacements and
the manifest update are not an atomic group: a crash or forced interruption
can still leave an inconsistent tree. Restore the prior managed files and
manifest from a verified Git revision before retrying (or inspect and remove
only partial managed files after an interrupted first export). Run these commands without concurrent filesystem
modification of their target paths; the path checks do not defend against a
hostile process racing them.
Copying a live SQLite database, especially in WAL mode, is not a consistent
backup. `scripts/ops.py` remains available on the operator's checkout; it uses
SQLite's online backup API and includes the content directory. Stop **all**
writers before backup or dev-copy to keep the database and image files
consistent with one another. Protect backups off-host; they contain private data.
For example, after stopping the Compose service and checking it stopped, run
the existing host script as root (or another identity explicitly authorized to
traverse and read the UID 10001 data). Root can read the recommended mode-700
directory without changing its permissions. Use absolute paths and a trusted
checkout; ensure every parent directory is traversable by the chosen identity.
Create protected, writable backup and restore parent directories in advance.
The final backup and restore paths must not already exist:

```sh
sudo install -d -m 700 -o root -g root /secure/backup /secure/restore
sudo python3 /path/to/trusted/checkout/scripts/ops.py backup \
  --database /path/to/recipes-data/recipes.sqlite3 \
  --content /path/to/recipes-data/content --output /secure/backup/new-directory
sudo python3 /path/to/trusted/checkout/scripts/ops.py restore \
  --backup /secure/backup/new-directory \
  --destination /secure/restore/new-directory
```

Restore verifies checksums and SQLite integrity and refuses an existing
destination. A root-run restore produces root-owned files; before using the
restored directory as `/data`, ensure its database, content and directories are
owned by UID/GID 10001 and writable by that identity, while keeping the data
private. Adjust ownership only on the verified restored copy, not on the
backup or a running service. Verify restored data and permissions before using
it with a stopped service; never merge into live data. Restart with
`docker compose up -d` and check health. `ops.py dev-copy` similarly requires
a nonexistent destination and clears copied API tokens. Readable export/import
(#8) and private Git backup/scheduling (#17) serve different purposes.

## Verification

Run `make ci` for formatting, all-target Clippy, Rust workspace tests, and
Python operations tests. These use isolated fixtures. The real VPS certificate,
proxy setup, and restoration from its backups require separate operator
verification.
