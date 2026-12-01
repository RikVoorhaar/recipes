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

The selection-mode prototype caches each original-serving recipe PDF under
`APP__CONTENT_DIR/.cache/recipe-pdf/`. The directory and filenames are hashes of
the release version and immutable recipe revision. The cache survives restarts;
new releases and revisions use different entries. Missing or damaged entries are
regenerated, and an unwritable cache does not prevent rendering. The files are
disposable and need not be backed up. Older release directories are not removed
automatically; operators may delete the cache directory when reclaiming space.
On a cache miss, an export renders the requested recipe immediately and stores
the result. Background population and export preparation use blocking workers,
not the async request threads, and share bounded PDF-rendering permits.
For local builds without `RELEASE_VERSION`, the Cargo package version is used,
so clear the cache after changing PDF rendering code without changing that version.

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
