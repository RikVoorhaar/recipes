# Worker application (work in progress)

This Worker is not complete and must not be deployed. It is being connected to
the production MCP dispatcher and the Durable Object and R2 persistence
implementations. Use only disposable local data while development continues.

```sh
cd recipe-worker
npx wrangler@4.173.1 dev --local --persist-to /tmp/opencode/recipes-worker-app-test --port 8793 --var BOOTSTRAP_TOKEN:test-secret
python3 smoke.py
```

The local bootstrap token is only used if the token table is empty. The smoke
test writes and changes recipes: never point it at real data. Successful smoke
tests do not establish full application functionality or deployment readiness.
