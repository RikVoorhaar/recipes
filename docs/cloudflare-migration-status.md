# Cloudflare migration status and feasibility

Snapshot taken 2026-12-12 on `experiment/wasm-worker-app` (PR #86). Deployment
has been deliberately deferred, so everything below is either measured locally
or read from Cloudflare's documentation. Nothing has been run on a real
Cloudflare account.

This document records where the epic stands, the platform limits that decide
whether the current design can ship, and the options if the Free plan turns out
to be unusable for PDF rendering. It is a decision input, not a commitment.

## Summary

- The complete application runs locally in Wasm: public site, PDFs, images,
  authentication, MCP, search, drafts, history, cover generation, and a
  resumable full-book import.
- The local half of #69 is satisfied. The unresolved half is exactly the
  deferred part: real deployment plus bundle-size/CPU/limit measurement.
- Measured bundle size is **27,347,405 bytes uncompressed (26.1 MiB)**, well
  under the current **64 MiB** uncompressed Worker limit. Bundle size is not a
  blocker.
- The likely blocker is **Workers Free CPU: 10 ms per request**. Typst PDF
  rendering takes hundreds of milliseconds of wall time locally, and the Free
  plan also caps subrequests at 50 per request, which a collection PDF with
  one cover per recipe can exceed.
- If the 10 ms limit applies to the Durable Object as well (the documentation
  is ambiguous, see below), on-demand PDF rendering cannot work on the Free
  plan. The realistic paths are Workers Paid (~$5/month), pre-rendering PDFs
  outside the request path, or a different PDF strategy.
- No code change can remove a platform CPU limit. This needs a product decision
  before more migration work is committed.

## Epic and workstream state

Epic: #73 "Move the recipe app to Cloudflare Workers".

| Workstream | State | Notes |
| --- | --- | --- |
| #69 Build and run as a Wasm Worker | Local criteria met, platform checks blocked | Site, `/health`, authenticated MCP, PDF all work under `wrangler dev` |
| #70 Move persistence to D1 and R2 | Implemented with a deviation | Durable Object SQLite instead of D1; R2 for images |
| #71 Secrets, config and MCP auth | Partly implemented | Env vars, hashed tokens, bootstrap/import gating done; token CLI and rate limiting missing |
| #72 Deploy, backup, data migration, cutover | Not started | Import exists; export/backup does not |

PR stack (all draft, none merged, in dependency order):

#78 → #79 → #80 → #81 → #82 → #83 → #84 → #85 → #86.

#86 is the complete application and sits on top of the stack. It was
independently reviewed; migration-tooling blockers found in review were fixed
before the PR. CI for #86 was failing because the Worker Clippy step needs the
`wasm32-unknown-unknown` target; that is fixed in `a4da375` by installing the
target from the Makefile (the current GitHub token cannot edit workflow files).

## What runs locally today

Verified with local Wrangler smokes and native tests:

- Public browsing, filters, sorting, tags, ingredients, recipe detail, serving
  scaling, static assets.
- Single-recipe PDF, collection PDF, selected-recipes PDF, including covers.
- Image reads with draft-cover privacy: `dimg_` candidates stay private until
  publication.
- MCP over Streamable HTTP: protocol negotiation, drafts, publish, delete,
  restore, historical revisions, search, ingredient alias/rename/merge,
  validation, cover generation.
- Authentication with hashed bearer tokens; bootstrap only on an empty token
  table.
- Full-book import: read-only native export, digest-checked chunks, atomic
  chunk application with an advanced resume pointer, image upload gated to an
  in-progress import, referenced-image verification on finish.
- Persistence across Worker restarts.
- Two independent data paths: a small hand-built fixture and an exported
  populated database.

Not verified anywhere yet: real Cloudflare deployment, real CPU/memory
accounting, real subrequest counts, startup time on the platform.

## Measured bundle

| Artifact | Size |
| --- | --- |
| `recipe-worker/build/index_bg.wasm` | 27,347,405 bytes uncompressed (26.1 MiB) |
| same, gzip -9 | 9,751,783 bytes (9.3 MiB) |
| `build/worker/shim.mjs` | 164 bytes |

The current Worker limit is 64 MiB **uncompressed** on both Free and Paid; the
old compressed-size limit no longer applies. The bundle therefore fits, though
startup time (1 s limit) has not been measured.

The bundle is dominated by the Typst stack (`typst`, `typst-as-lib`,
`typst-pdf`, `typst-layout`, fonts and SVGs). Any future size work should start
there.

## Platform limits that matter

Source: Cloudflare Workers and Durable Objects limit pages (see References).

| Limit | Workers Free | Workers Paid |
| --- | --- | --- |
| CPU per HTTP request | **10 ms** | 30 s default, up to 5 min |
| Requests per day | 100,000 | No limit |
| Subrequests per request | **50** | 10,000 |
| Memory per isolate | 128 MB | 128 MB |
| Worker size (uncompressed) | 64 MiB | 64 MiB |
| Startup time | 1 s | 1 s |
| Durable Objects | SQLite only | SQLite (KV only for legacy namespaces) |
| DO storage | 5 GB per account | 10 GB per object, effectively unlimited per account |
| DO SQL statement length | 100 KB | 100 KB |
| DO SQL row/string/BLOB size | 8 MB | 8 MB |
| DO CPU per request | Documented as 30 s default, but DOs inherit the plan's Worker CPU limit | 30 s default, configurable to 5 min |

The DO CPU row is the ambiguity that matters. The Durable Objects page says
DOs have "the same per-invocation CPU limits as any Workers do" and then
describes a 30 s default. The Workers page says plan-based limits are
identified on the Workers page, where Free is 10 ms. The conservative reading,
and the one this document assumes, is **10 ms on Free**. This must be measured
first on a real account.

## The free-plan blocker

### CPU

A Typst render is the heaviest thing the app does. Local `wrangler dev` wall
times observed during the smokes:

- single-recipe PDF: roughly 170–250 ms
- collection PDF: roughly 125–330 ms

Wall time includes Wasm startup, SQL, and R2 reads, so CPU is a subset. It is
still far above 10 ms, and PDF rendering is a consistent, repeated workload, not
the kind of rare overage Cloudflare's CPU-limit flexibility is meant to absorb.
On the Free plan, requests that render a PDF would likely be terminated with
error 1102.

MCP calls that scale/validate a recipe also parse Cooklang, but those are much
cheaper and may fit. PDFs are the clear problem.

### Subrequests

The Free plan allows 50 subrequests per request. A collection PDF fetches one
R2 cover per recipe, so a book with more than ~50 recipes exceeds the limit even
before any other work. The owner's book is larger than that.

### Memory

The isolate limit is 128 MB. Typst rendering a large collection, including
images and fonts, could approach or exceed it; this is unverified and should be
measured with a large book.

### Startup

A 26 MiB Wasm module must instantiate within the 1 s startup limit. This is
plausible but unverified. `wrangler deploy --dry-run` reports size but not
startup; `wrangler versions upload` / `wrangler check startup` requires a real
account.

## Decision: Durable Object SQLite instead of D1

The epic text says D1. The implementation uses a single SQLite-backed Durable
Object because the app relies on transactional multi-statement writes and
single-writer semantics for drafts, revision publication, ingredient merges,
and image privacy guards. One Durable Object gives those semantics directly and
reuses the existing SQLx migration files and ledger.

Consequences:

- #70's acceptance text ("test suite against D1") no longer matches what was
  built and should be rewritten.
- The single DO is an intentional bottleneck. It is fine at this app's scale
  but its request throughput and storage limits are unmeasured on Cloudflare.
- Backup and restore need a Worker-specific export path (see below), because
  D1 tooling does not apply.

## Pivot options

### A. Workers Paid (recommended if the migration proceeds)

- $5/month minimum.
- CPU 30 s default and 10,000 subrequests remove the two concrete blockers.
- Architecture, behaviour, and code stay as they are; deployment and tests are
  unchanged.
- Remaining risks: 128 MB memory for large collection PDFs, cold-start time,
  and the single-DO throughput ceiling. All are measurable and likely
  addressable with caching and limits.
- This is the only option that preserves the epic's "behaviour stays the same"
  rule without a redesign.

### B. Stay on Free and pre-render PDFs outside the request path

- Generate PDFs in GitHub Actions after import/publish and store them in R2;
  the Worker only serves bytes.
- The Free CPU budget is then used for SQL, HTML, and MCP, not Typst.
- Behaviour changes: arbitrary `?servings=N` PDFs and on-the-fly
  selected-recipe PDFs cannot be produced on demand. They would need a fixed
  set of servings, a queue of pre-rendered variants, or removal.
- Publishing through MCP is immediate but PDF generation would lag by a CI run.
- Violates the epic's "no behaviour changes" constraint unless ad-hoc PDFs are
  explicitly dropped.

### C. Split the system

- Keep the site/MCP Worker small and Free, and move PDF rendering to a second
  Worker or a container.
- A second Worker on Free still has the 10 ms CPU limit, so it only helps if
  that Worker is Paid or the renderer moves off Cloudflare.
- Keeping any always-on server contradicts the "no server to maintain" goal.

### D. Replace Typst with a lighter renderer

- Would need to reproduce the exact print layout and still needs text shaping;
  a full page may still exceed 10 ms.
- Large implementation and parity risk for an uncertain payoff. Not recommended
  as a first move.

### E. External rendering service or Browser Rendering

- Adds a paid or third-party dependency and a data-egress path for recipe
  content and images.
- Could work, but is a bigger architectural change than paying $5/month.

## Recommendation

1. Treat #69's local half as done and split off the platform check into a new,
   explicitly blocked issue.
2. Decide the plan question before writing more migration code. If the goal is
   to actually replace the VPS, use Workers Paid; on-demand Typst PDFs are not a
   Free-plan workload.
3. While that decision is pending, do the work that is useful under every
   option: backup/export, PDF caching, token management, and parity tests.

## Work that can proceed without deploying

Ordered by value per risk:

1. **Worker export and backup path.** There is currently no way to get data out
   of the Durable Object. Implement a read-only export (SQLite dump or readable
   book) plus a round-trip test: native import → Worker import → Worker export
   → native import, comparing counts and checksums. This is required by #72 and
   is the strongest correctness check available without Cloudflare.
2. **PDF cache in R2.** The native app caches rendered PDFs; the Worker
   re-renders every time. Key by recipe revision, servings, and renderer version
   for singles, and by the current revision set for collections. This cuts CPU
   under every plan and gives parity.
3. **Tracking rewrite.** Split #69; rewrite #70 for DO SQLite + R2; add the
   bundle and limit findings to `docs/worker.md`; record the plan decision.
4. **Token administration.** Create/list/revoke tokens without SSH, so a fresh
   deployment only needs `wrangler secret put` plus one command (#71).
5. **HTTP parity suite.** Run the same scripted request sequences against a
   native instance and a Worker and diff normalized responses.
6. **Local resource harness.** Build, report bundle size, time the site/MCP/PDF
   paths under workerd, and fail on regressions. Not platform-accurate, but a
   useful baseline and CI guardrail.
7. **Rate limiting and body limits for `/mcp`.** The 10 MB body limit exists;
   the native Traefik rate limit has no Worker equivalent yet. Cloudflare rate
   limiting is configured outside Wrangler, so this may end up as a documented
   dashboard step or a Durable Object token bucket.

## Verification required on a real Cloudflare account

In order, once the deferral is lifted:

1. Deploy a trivial Durable Object endpoint with a deliberate busy loop and
   confirm whether Free-plan CPU is enforced at 10 ms or at the documented 30 s
   DO default.
2. Measure PDF CPU and memory for a single recipe and for a collection of the
   real book size, using Workers Logs CPU fields and Tail Workers.
3. Measure startup time for the 26 MiB bundle.
4. Confirm subrequest counts for a collection PDF larger than 50 recipes.
5. Confirm R2 object privacy and draft-cover guards on the real service.
6. Measure the import of the real book, including timeouts and retry/resume
   behaviour.

## Open questions for review

- Is the Durable Object really subject to the Free plan's 10 ms CPU limit, or
  does the 30 s DO default apply? The docs can be read both ways.
- Is Workers Paid acceptable, given it is the only option that keeps current
  behaviour?
- If Free is a hard requirement, are ad-hoc servings and selected-recipe PDFs
  negotiable enough for pre-rendering?
- Is a single Durable Object acceptable as the long-term data layer, or should
  #70 be revisited toward D1 despite the transaction work?
- Does the 128 MB isolate limit survive a collection PDF for the real book?

## References

- Workers limits: <https://developers.cloudflare.com/workers/platform/limits/>
- Durable Objects limits:
  <https://developers.cloudflare.com/durable-objects/platform/limits/>
- Worker implementation and import procedure: [worker.md](worker.md)
