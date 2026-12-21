# Documentation

Keep the main README readable and skimmable for ordinary users. Put detailed
protocol, implementation, and operator documentation in `docs/`, and link to
it from the README where helpful.

# Change policy

Work as a maintainer of this codebase. The owner is its only user. Do not ask
about hypothetical existing users or let imagined compatibility needs block a
requested change. Prefer a clean breaking change over legacy paths, compatibility
shims, fallbacks, or dead code kept solely for backward compatibility. Remove
superseded code instead of maintaining both versions. Preserve the owner's data
and honor any explicit migration or rollout requirements; don't silently discard
data in the name of cleanup.

Do not push directly to `main`. Push a branch and open a pull request.

# Branch names

Use type-prefixed branch names (the Conventional Branch style): `<type>/<short-kebab-description>`,
for example `feature/recipe-search-in-header` or `fix/ios-sort-button-colour`.

- `feature/`: new functionality.
- `fix/`: bug fixes.
- `chore/`: maintenance, dependencies, tooling, releases.
- `docs/`: documentation only.
- `refactor/`: restructuring without behaviour change.
- `spike/` or `experiment/`: throwaway or exploratory work that is not meant to be
  merged, such as mockups or screenshot hosting for an issue.

Never create a branch without one of these prefixes. A repository ruleset
("Branch naming convention") enforces this: GitHub rejects pushes that create any
other branch name except `main`.

# Worktree preview data

For a new worktree, pull the latest backup from the private
`RikVoorhaar/recipes-data` repository and import `book/current` into an isolated
database and content directory before previewing the app. Never overwrite the
backup or live data; follow the readable-book import instructions in
`docs/operations.md`.

Expose every local preview on the tailnet so the owner can open it from other
devices. Bind to this machine's Tailscale address (`tailscale ip -4`) rather
than `127.0.0.1`, set `public_base_url` to `http://<machine MagicDNS name>:<port>`
(the `DNSName` from `tailscale status --json`), and share that URL. Never bind a
preview to a public interface. Stop previews when they are no longer needed.

# PDF development

Recipe PDFs are cached across restarts. When changing PDF rendering, stop the
app and run `make clear-pdf-cache` with the same content-directory settings,
then restart it. See `docs/recipe-printing.md` for cache versioning and details.

# Database schema changes

Before changing the database schema, follow the
[schema and migration workflow](docs/database-schema.md). Keep the checked-in
Diesel schema in sync with the SQLite migrations. Add a new numbered SQLx
migration instead of editing an applied one. Run `make schema-check` and test
both a fresh database and an upgrade from a populated database.

# GitHub pull request comments

Start every agent-authored PR comment, review comment, and reply with
`[OpenCode bot — <model name>]`, using the name of the model writing the comment.
This also applies to standalone review summaries.
