# Typst Worker feasibility probe

This is an isolated experiment for issue #69, not an app deployment. It compiles
the production `pdf.rs` directly, including its fit checks and repeated layouts,
and the production generated-image normalizer. The input structs are mirrors,
not the app's actual scaled recipe path. The included chicken soup print view is
hand-transcribed from the checked-in stage4 sample, with its checked-in cover;
it has no private recipe data or credentials. The normalizer and PDF endpoints
exercise separate operations, as they do in the app.

The probe does **not** exercise Cooklang parsing, persistence, authentication,
the app's routes, cache warming, PDF collection stitching, or external image
generation. Local success is not proof of free-plan viability.

With Rust, the `wasm32-unknown-unknown` target, Node, and `worker-build` 0.9.0
installed (tested with Rust 1.100.0 and Node 24.18.0):

```sh
cd experiments/typst-worker
npx wrangler@4.173.1 dev
curl -fsS http://localhost:8787/ -o /tmp/typst-probe.pdf
uv run --with pypdf==7.3.1 python -c 'from pypdf import PdfReader; p = PdfReader("/tmp/typst-probe.pdf"); t = " ".join(page.extract_text() for page in p.pages); assert len(p.pages) == 1 and "Tomato and lentil soup" in t and "red lentils" in t; print("PDF OK: one page, title and ingredient present")'
curl -fsS http://localhost:8787/chicken-soup -o /tmp/chicken-soup.pdf
uv run --with pypdf==7.3.1 python -c 'from pypdf import PdfReader; p = PdfReader("/tmp/chicken-soup.pdf"); t = " ".join(page.extract_text() for page in p.pages); assert len(p.pages) == 1 and "Chicken Soup" in t and "chicken thigh" in t and len(p.pages[0].images) > 0; print("PDF OK: one page, recipe text and image present")'
curl -fsS http://localhost:8787/normalize-image -o /tmp/normalized-soup.jpg
file /tmp/normalized-soup.jpg
```

The verification commands require `uv` and download `pypdf` if needed. The
last command should report a JPEG of 1600 × 1189 pixels.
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
the limits again when measuring. Exercise additional real-world recipes, cold
and warm requests, and worst-case image sizes before drawing conclusions.

## Local results

On 2026-12-12, Rust 1.100.0, worker-build 0.9.0, Node 24.18.0 and
Wrangler 4.173.1 compiled the probe for `wasm32-unknown-unknown`.
`wrangler dev` returned a one-page PDF containing the sample recipe and image;
the normalizer returned a 1600 × 1189 JPEG. A dry-run build reported
approximately 24.4 MiB uncompressed. No Worker was deployed and
no remote CPU, memory, or startup measurement was made: Wrangler was not
authenticated.
The production app itself currently fails to compile for this target at Tokio's
`mio` networking dependency. This Worker includes only the portable renderer
and image code, not the application.
