# Local Durable Object migration contract

This local-only harness exercises the production Worker migration runner with
fresh SQLite storage, a populated pre-token-identity database, repeated startup,
and a corrupted ledger. It also checks rollback of a failed upgrade. Each
request creates a disposable Durable Object.
**Do not deploy this test Worker or connect it to live data.**
The harness also checks token authentication and owner-scoped draft reads and
deletion; these are persistence operations, not a complete Worker application.

```sh
cd experiments/persistence-worker
npx wrangler@4.173.1 dev --persist-to /tmp/opencode/recipes-persistence-test
curl -fsS http://localhost:8787/fresh
curl -fsS http://localhost:8787/upgrade
curl -fsS http://localhost:8787/gap
curl -fsS http://localhost:8787/invalid
curl -fsS http://localhost:8787/rollback
curl -fsS http://localhost:8787/auth
curl -fsS http://localhost:8787/drafts
curl -fsS http://localhost:8787/save
curl -fsS http://localhost:8787/publish
curl -fsS http://localhost:8787/history
curl -fsS http://localhost:8787/search
```

On 2026-12-12 all of these paths passed against Wrangler's local emulator.
