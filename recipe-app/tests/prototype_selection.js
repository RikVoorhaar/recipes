// Run with: node --test recipe-app/tests/prototype_selection.js
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");

test("export waits asynchronously without navigating, and leaves selection usable", async () => {
  const handlers = {};
  const elements = {};
  for (const name of ["toggle", "all", "none", "export"]) {
    elements[name] = { addEventListener: (_, fn) => { handlers[name] = fn; }, setAttribute() {} };
  }
  const count = {}, status = {}, menu = {};
  const controls = {
    querySelector(selector) {
      return {
        "[data-selection-toggle]": elements.toggle, "[data-select-all]": elements.all,
        "[data-select-none]": elements.none, "[data-export]": elements.export,
        "[data-selection-count]": count, "[data-export-status]": status,
        ".prototype-selection-menu": menu,
      }[selector];
    },
  };
  const link = { href: "https://example.test/recipes/a", dataset: {}, setAttribute() {}, removeAttribute() {} };
  const card = { querySelector: () => link, classList: { toggle() {} }, addEventListener() {} };
  link.addEventListener = () => {};
  const grid = { classList: { toggle() {} } };
  let download;
  const document = {
    querySelectorAll: () => [card],
    querySelector: selector => selector === ".browse-panel" ? { append() {} } : grid,
    createElement: tag => tag === "section" ? controls : { click() { download = this; } },
  };
  let finish;
  let requested;
  const fetch = url => { requested = url; return new Promise(resolve => { finish = resolve; }); };
  class MockURL extends URL {}
  MockURL.createObjectURL = () => "blob:pdf";
  MockURL.revokeObjectURL = () => {};
  const window = { location: { href: "https://example.test/recipes" } };
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, "../assets/prototype-selection.js"), "utf8"),
    { document, window, URL: MockURL, URLSearchParams, fetch, setTimeout: () => {} });
  handlers.toggle();
  handlers.all();
  const pending = handlers.export();
  assert.match(requested, /selected=a/);
  assert.equal(window.location.href, "https://example.test/recipes");
  assert.match(status.textContent, /keep using this page/);
  handlers.none();
  assert.equal(count.textContent, "0 selected");
  finish({ ok: true, blob: async () => ({}) });
  await pending;
  assert.equal(download.download, "recipes.pdf");
  assert.equal(download.href, "blob:pdf");
});
