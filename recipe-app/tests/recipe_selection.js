// Run with: node --test recipe-app/tests/recipe_selection.js
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");

test("export posts to an independent tab without navigating the cookbook", () => {
  const handlers = {};
  const elements = {};
  for (const name of ["toggle", "all", "none", "export"]) {
    elements[name] = { addEventListener: (_, fn) => { handlers[name] = fn; }, setAttribute() {} };
  }
  const count = {}, status = {}, menu = {};
  const controls = {
    querySelector(selector) {
      return {
        "[data-select-all]": elements.all,
        "[data-select-none]": elements.none, "[data-export]": elements.export,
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
  let target;
  let page;
  const popup = { document: { write(html) { page = html; }, close() {} } };
  const sortForm = { append(element) { assert.equal(element, elements.toggle); } };
  const document = {
    querySelectorAll: () => [card],
    querySelector: selector => selector === ".browse-panel" ? { append() {} } : selector === ".sort-form" ? sortForm : grid,
    body: { append() {} },
    createElement: tag => tag === "section" ? controls : tag === "button" ? elements.toggle : tag === "input" ? {} : {
      append(input) { this.input = input; },
      submit() { submitted = this; },
      remove() {},
    },
  };
  const window = { location: { href: "https://example.test/recipes" }, open: (_, name) => { target = name; return popup; } };
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, "../assets/recipe-selection.js"), "utf8"),
    { document, window, URL, Date });
  handlers.toggle();
  handlers.all();
  handlers.export();
  assert.equal(submitted.method, "post");
  assert.equal(submitted.action, "/recipes.pdf");
  assert.equal(submitted.target, target);
  assert.equal(submitted.input.name, "selected");
  assert.equal(submitted.input.value, "a");
  assert.equal(window.location.href, "https://example.test/recipes");
  assert.match(page, /\/assets\/site\.css/);
  assert.match(page, /Preparing your PDF/);
  assert.match(status.textContent, /separate tab/);
  handlers.none();
  assert.equal(count.textContent, "0 selected");
});
