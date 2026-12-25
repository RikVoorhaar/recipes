# Recipe printing

The recipe PDF is an initial print design: each recipe occupies one landscape
A4 sheet, divided into two portrait A5 panels. The left panel has the title,
image (if present), description, serving count, and consolidated ingredients;
the right panel has the method and notes. Ingredient badges identify the steps
where each ingredient is used. Source references and tags remain on the web
page and are not printed.
The collection download at `/recipes.pdf` contains all currently published
recipes in title order, at their original serving counts, regardless of browse
filters. If there are no published recipes, it returns a `not_found` error
(HTTP 404). The individual download uses the serving count selected on the
recipe page.
**Print** links open the PDF in a new browser tab. On touch devices that can
share files, a tap opens the system share sheet instead, which has Print in it
(`recipe-app/assets/pdf-share.js`). The page fetches the PDF beforehand, because
Safari only opens the share sheet directly from a tap. For the same reason,
printing a selection takes two taps: "Prepare to print", then "Print". Sharing
needs HTTPS, so a plain HTTP preview only shows the new-tab behaviour.
Filenames use the recipe title for a single recipe. For multiple
recipes they use the first title in print order and the number of remaining
recipes, for example `apple-pie-and-2-more.pdf`.

Selection mode caches each original-serving recipe PDF under
`APP__CONTENT_DIR/.cache/recipe-pdf/`. The directory and filenames are hashes of
the release version and immutable recipe revision. The cache survives restarts;
new releases and revisions use different entries. Missing or damaged entries are
regenerated, and an unwritable cache does not prevent rendering. The files are
disposable and need not be backed up. Older release directories are not removed
automatically; operators may delete the cache directory when reclaiming space.
On a cache miss, an export renders the requested recipe immediately and stores
the result. Background population and export preparation use blocking workers,
not the async request threads. All PDF renders share two permits. At most one
background worker runs, and it starts a render only when both permits are free,
leaving one available to foreground requests. If foreground work occupies a
permit, warming waits and retries without joining the foreground permit queue.
A failed disk write still leaves the rendered PDF in memory; warming retries
persistence on a later visit. Other transient warming failures are retried on
a later visit after a 30-second cooldown; permanent recipe fit errors are not
retried for the same immutable revision while the app is running.
Selected exports accept up to 64 MiB of input PDFs and produce at most 128 MiB
of stitched output. Exports exceeding either limit ask for fewer recipes.
Release builds use their embedded `RELEASE_VERSION` (the release tag), not the
commit hash. Local builds without it use the Cargo package version, currently
`0.1.0`, so the cache normally survives rebuilds and branch changes. While
developing PDF rendering, stop the app and clear all version namespaces with:

```sh
make clear-pdf-cache
```

This runs `cargo run -p recipe-app -- clear-pdf-cache`. It uses the configured
`APP__CONTENT_DIR`, is safe to repeat, and does
not touch recipes or images. Stop and restart the app because it also holds PDFs
in memory and a running background render could repopulate the disk cache. Set
`APP_CONFIG_FILE` and `APP__CONTENT_DIR` as usual if using a nondefault preview.

Print single-sided on landscape A4 at actual size, then fold down the center
with the printed side outward: the left panel becomes the front and the right
panel the back. The 14 mm outer side margins, 13 mm top and bottom margins,
and 10 mm on either side of the fold leave room for handling and perforation.
Check the printable area, fold, and hole positions on the actual printer and
binder before printing the collection. Driver scaling and page orientation
can shift the fold, so test one sheet first.

The design borrows the web view's Lora type, ruled ingredient rows, colored
step numbers and ingredient highlights. Each panel independently adjusts its
font size to fit: the ingredient panel starts at 11 pt, and the method starts
at 12 pt; both can shrink to 8 pt, which is not large print. Before reducing
ingredient type size, the layout shortens the cropped image, down to 30 mm.
Long highlighted phrases wrap; an individual word too wide to fit at 8 pt
returns a fit error. An oversized
recipe returns a fit error instead of silently clipping content or adding pages. The collection download
fails if any recipe cannot fit rather than omitting it. Titles shrink to fit
one line down to 9 pt; a title that cannot fit returns a specific fit error
instead of wrapping or shrinking further.

## Kitchen guides

The charts at `/guides` print from `recipe-app/templates/guide.typ`. Their
content lives in `recipe-app/assets/guides.yaml`, which also drives the web
pages, so a value is changed in one place. Each entry in a guide's `panels` is
one A5 panel: one panel prints on A5, two print on a landscape A4 sheet that
folds like a recipe. Each panel uses the largest text and row spacing that fits,
and a test fails if a guide no longer fits on its sheet.

Temperatures are in °C only. Take every value from a source listed with the
guide. Storage places and times follow the Voedingscentrum Bewaarwijzer unless
the guide names another source for them.
