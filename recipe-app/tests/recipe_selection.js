// Run with: node --test recipe-app/tests/recipe_selection.js
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");

test("export posts to a hidden frame without opening a tab or navigating the cookbook", () => {
  const handlers = {};
  const elements = {};
  for (const name of ["toggle", "all", "none", "export", "print", "prepared"]) {
    elements[name] = { addEventListener: (_, fn) => { handlers[name] = fn; }, setAttribute() {} };
  }
  const count = {}, status = {}, menu = {};
  const controls = {
    querySelector(selector) {
      return {
        "[data-select-all]": elements.all,
        "[data-select-none]": elements.none, "[data-export]": elements.export,
        "[data-print]": elements.print, "[data-print-prepared]": elements.prepared,
        "[data-selection-count]": count, "[data-export-status]": status,
        ".recipe-selection-menu": menu,
      }[selector];
    },
  };
  const link = { href: "https://example.test/recipes/a", dataset: {}, setAttribute() {}, removeAttribute() {} };
  const card = { querySelector: () => link, classList: { toggle() {} }, addEventListener() {} };
  link.addEventListener = () => {};
  const grid = { classList: { toggle() {} } };
  let submitted;
  let frame;
  const sortForm = { append(element) { assert.equal(element, elements.toggle); } };
  const document = {
    querySelectorAll: () => [card],
    querySelector: selector => selector === ".browse-panel" ? { append() {} } : selector === ".sort-form" ? sortForm : grid,
    body: { append() {} },
    createElement: tag => tag === "section" ? controls : tag === "button" ? elements.toggle : tag === "input" ? {} : tag === "iframe" ? (frame = {
      addEventListener(_, fn) { this.load = fn; },
      contentWindow: { location: { pathname: "blank" } },
      remove() { this.removed = true; },
    }) : {
      append(input) { this.input = input; },
      submit() { submitted = this; },
      remove() {},
    },
  };
  const window = { location: { href: "https://example.test/recipes" }, addEventListener() {}, open() { assert.fail("must not open a tab"); } };
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, "../assets/recipe-selection.js"), "utf8"),
    { document, window, URL, Date });
  handlers.toggle();
  handlers.all();
  handlers.export();
  assert.equal(submitted.method, "post");
  assert.equal(submitted.action, "/recipes.pdf");
  assert.equal(submitted.target, frame.name);
  assert.equal(frame.hidden, true);
  assert.equal(submitted.input.name, "selected");
  assert.equal(submitted.input.value, "a");
  assert.equal(window.location.href, "https://example.test/recipes");
  assert.match(status.textContent, /Stay on this page/);
  frame.load();
  assert.match(status.textContent, /Stay on this page/);
  frame.contentWindow.location.pathname = "/recipes.pdf";
  frame.load();
  assert.match(status.textContent, /Could not prepare/);
  assert.equal(frame.removed, true);
  handlers.none();
  assert.equal(count.textContent, "0 selected");
});

function printFixture(fetch) {
  const handlers = {}, elements = {};
  for (const name of ["toggle", "all", "none", "export", "print", "prepared"]) {
    elements[name] = { addEventListener: (_, fn) => { handlers[name] = fn; }, setAttribute() {} };
  }
  const status = {}, count = {};
  const controls = { querySelector: selector => ({
    "[data-select-all]": elements.all, "[data-select-none]": elements.none,
    "[data-export]": elements.export, "[data-print]": elements.print,
    "[data-print-prepared]": elements.prepared, "[data-selection-count]": count,
    "[data-export-status]": status, ".recipe-selection-menu": {},
  })[selector] };
  const link = { href: "https://example.test/recipes/a", dataset: {}, setAttribute() {}, removeAttribute() {}, addEventListener() {} };
  const card = { querySelector: () => link, classList: { toggle() {} }, addEventListener() {} };
  const frames = [], revoked = [];
  const document = {
    querySelectorAll: () => [card],
    querySelector: selector => selector === ".browse-panel" || selector === ".sort-form"
      ? { append() {} } : { classList: { toggle() {} } },
    body: { append() {} },
    createElement: tag => tag === "section" ? controls : tag === "button" ? elements.toggle : (() => {
      const frame = {
        style: {}, addEventListener(_, fn) { this.load = fn; },
        contentWindow: { focus() {}, print() { frame.prints++; } },
        prints: 0, remove() { this.removed = true; },
      };
      frames.push(frame);
      return frame;
    })(),
  };
  class BlobURL extends URL {}
  BlobURL.createObjectURL = () => "blob:pdf";
  BlobURL.revokeObjectURL = url => revoked.push(url);
  const window = { addEventListener(event, fn) { handlers[event] = fn; }, open() { assert.fail("must not open a tab"); } };
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, "../assets/recipe-selection.js"), "utf8"),
    { document, window, URL: BlobURL, URLSearchParams, AbortController, fetch });
  handlers.toggle();
  handlers.all();
  return { handlers, elements, status, frames, revoked };
}

test("print prepares selected PDF, attempts printing and allows retry and cleanup", async () => {
  let request;
  const fixture = printFixture(async (url, options) => {
    request = { url, options };
    return { ok: true, headers: { get: () => "application/pdf" }, blob: async () => ({ size: 10 }) };
  });
  await fixture.handlers.print();
  assert.equal(request.url, "/recipes.pdf");
  assert.equal(request.options.method, "POST");
  assert.equal(request.options.body.get("selected"), "a");
  assert.equal(fixture.frames[0].src, "blob:pdf");
  fixture.frames[0].load();
  assert.equal(fixture.frames[0].prints, 1);
  assert.equal(fixture.elements.prepared.hidden, false);
  fixture.handlers.prepared();
  assert.equal(fixture.frames[0].prints, 2);
  assert.match(fixture.status.textContent, /If the print dialog did not open/);
  fixture.handlers.none();
  assert.equal(fixture.frames[0].removed, true);
  assert.deepEqual(fixture.revoked, ["blob:pdf"]);
  assert.equal(fixture.elements.prepared.hidden, true);
});

test("print errors and stale responses do not create a prepared PDF", async () => {
  const bad = printFixture(async () => ({ ok: false, headers: { get: () => "text/html" } }));
  await bad.handlers.print();
  assert.match(bad.status.textContent, /Could not prepare/);
  assert.equal(bad.frames.length, 0);

  let resolve, signal, blobRead = false;
  const stale = printFixture((url, options) => {
    signal = options.signal;
    return new Promise(r => { resolve = r; });
  });
  const pending = stale.handlers.print();
  stale.handlers.none();
  assert.equal(signal.aborted, false);
  resolve({ ok: true, headers: { get: () => "application/pdf" }, blob: async () => { blobRead = true; return { size: 10 }; } });
  await pending;
  assert.equal(blobRead, false);
  assert.equal(stale.frames.length, 0);
});

test("repeated print and selection changes wait for the in-flight request", async () => {
  const requests = [];
  const fixture = printFixture((url, options) => new Promise(resolve => requests.push({ signal: options.signal, resolve })));
  const first = fixture.handlers.print();
  assert.equal(fixture.elements.print.disabled, true);
  await fixture.handlers.print();
  fixture.handlers.none();
  fixture.handlers.all();
  assert.equal(fixture.elements.print.disabled, true);
  assert.match(fixture.status.textContent, /Waiting for the previous/);
  await fixture.handlers.print();
  assert.equal(requests.length, 1);
  let cancelled = false;
  requests[0].resolve({ body: { cancel: async () => { cancelled = true; } } });
  await first;
  assert.equal(cancelled, true);
  assert.equal(fixture.elements.print.disabled, false);
  assert.match(fixture.status.textContent, /finished/);
});

test("page exit aborts an in-flight body read and cleans up", async () => {
  const requests = [];
  const fixture = printFixture((url, options) => new Promise(resolve => requests.push({ signal: options.signal, resolve })));
  const pending = fixture.handlers.print();
  let finishBlob;
  let blobStarted;
  const started = new Promise(resolve => { blobStarted = resolve; });
  requests[0].resolve({
    ok: true, headers: { get: () => "application/pdf" },
    blob: () => new Promise(resolve => { finishBlob = resolve; blobStarted(); }),
  });
  await started;
  fixture.handlers.pagehide();
  assert.equal(requests[0].signal.aborted, true);
  finishBlob({ size: 10 });
  await pending;
  assert.equal(fixture.frames.length, 0);
});
