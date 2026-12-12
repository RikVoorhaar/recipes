# Typst Worker feasibility probe

This is an isolated experiment for issue #69, not an app deployment. It
compiles the production recipe template and embedded Lora font to one PDF from
a synthetic, image-free recipe. It does **not** exercise the production fit
checks, repeated layout passes, image resizing, persistence, authentication, or
the app's routes. A successful response is therefore only a minimal-workload
baseline, not evidence that the migration is viable.
It contains no real recipe data or credentials.

With Rust, the `wasm32-unknown-unknown` target, Node, and `worker-build` 0.9.0
installed (tested with Rust 1.100.0 and Node 24.18.0):

```sh
cd experiments/typst-worker
npx wrangler@4.173.1 dev
curl -fsS http://localhost:8787/ -o /tmp/typst-probe.pdf
uv run --with pypdf==7.3.1 python -c 'from pypdf import PdfReader; p = PdfReader("/tmp/typst-probe.pdf"); t = " ".join(page.extract_text() for page in p.pages); assert len(p.pages) == 1 and "Tomato and lentil soup" in t and "red lentils" in t; print("PDF OK: one page, title and ingredient present")'
```

The verification command requires `uv` and downloads `pypdf` if needed.
Use `npx wrangler@4.173.1 deploy --dry-run` to report the bundle size. Local timings are not
Cloudflare CPU measurements and local development does not establish free-plan
limit compliance. Measure CPU, memory, startup time and repeated requests on
the actual free plan before treating the gate as passed. Use only a separate,
disposable Worker for remote tests. Before deployment, verify the Worker name
does not already exist and restrict access: this handler renders on every
request without authentication or rate limiting. `workers_dev = false` is not
an access control. Remove the disposable Worker after testing; this probe does
not configure a route or deploy itself.

The [Workers limits](https://developers.cloudflare.com/workers/platform/limits/)
currently specify 10 ms CPU per HTTP request on the free plan, 128 MB per
isolate, 64 MiB uncompressed bundle size, and 1 second startup time. Verify
the limits again when measuring. Even a successful single-pass probe would need
to be followed by the real fitting and image pipeline on representative recipes.

## Initial local result

On 2026-12-12, Rust 1.100.0, worker-build 0.9.0, Node 24.18.0 and
Wrangler 4.173.1 compiled the pinned probe for `wasm32-unknown-unknown`.
`wrangler dev` returned HTTP 200 and a one-page PDF with the expected text.
`wrangler deploy --dry-run` reported 24,136.93 KiB uncompressed and
8,775.89 KiB gzipped. These measurements exclude the rest of the application.
No Worker was deployed and no remote CPU, memory, or startup measurement was
made. The production app itself currently fails to compile for this target at
Tokio's `mio` networking dependency.
