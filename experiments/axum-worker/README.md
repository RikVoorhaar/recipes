# Axum Worker transport probe

This experiment runs the app's shared health response and actual public static
asset handlers through an Axum router under workers-rs without enabling Axum's
Tokio networking feature. It is not the application: persistence,
authentication, and all other routes remain native-only. It does not expose a
TCP listener. Tokio remains in the Worker dependency tree, but `mio` and Tokio's
networking feature are absent from this probe.
Disabling Axum's defaults in the app alone is insufficient: the app also
enables Tokio networking directly, and its native SQLx and reqwest dependency
features enable it independently. Those dependencies and the native entry
point need target-specific separation or replacement.

With the Wasm target, Node, Wrangler 4.173.1 and worker-build 0.9.0 installed:

```sh
cd experiments/axum-worker
npx wrangler@4.173.1 dev
python3 smoke.py
```

The smoke check verifies the health JSON, all asset bytes and content types, and
an unknown route. The expected health version is `0.1.0`. This probe's
package version currently matches the app's; a real Worker must use the app
release version. No Cloudflare deployment is necessary for the local check.

On 2026-12-12, Wrangler 4.173.1 locally returned the expected health response
and byte-identical CSS and font with the production content types. The native
health and public-page integration tests also passed. This transport proof does
not establish that SQLx, Diesel, the stateful handlers, or other dependencies
work on Wasm.
