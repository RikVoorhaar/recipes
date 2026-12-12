# Local Wasm object-storage contract test

This test Worker exercises the actual `recipe-storage` R2 adapter against
Wrangler's isolated local R2 implementation. It creates and deletes a test
object. **Do not deploy it or point it at a bucket containing data.**

```sh
cd experiments/storage-worker
npx wrangler@4.173.1 dev --persist-to /tmp/opencode/recipes-storage-test
curl -fsS http://localhost:8787/
```

The expected response is `storage contract passed`. The local test is not a
Cloudflare deployment or a full application test.

On 2026-12-12, the contract passed against Wrangler's local R2 emulator,
including invalid and missing keys and repeated deletion.
