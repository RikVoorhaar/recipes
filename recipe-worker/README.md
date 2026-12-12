# Worker application (work in progress)

This Worker runs the public cookbook, recipe PDFs, images, and the MCP endpoint
on a SQLite-backed Durable Object with R2 image storage. See
[`docs/worker.md`](../docs/worker.md) for architecture, migration, local checks
and known limitations. Do not deploy it yet: Cloudflare resource-limit and
deployment testing are still outstanding.

```sh
cd recipe-worker
npx wrangler@4.173.1 dev --local \
  --persist-to /tmp/opencode/recipes-worker-app-test \
  --port 8793 \
  --var BOOTSTRAP_TOKEN:test-secret
python3 smoke.py
python3 site_smoke.py
```

The smoke tests write and change recipes in isolated local storage. Never point
them at a populated bucket or the live book.
