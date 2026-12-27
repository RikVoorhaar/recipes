// Run with: node --test recipe-app/tests/recipe_sort.js
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");

test("sorts in place, updates filter links and restores history", () => {
  const listeners = {};
  const makeButton = (value) => ({
    value, attrs: {}, active: value === "title",
    setAttribute(name, value) { this.attrs[name] = value; },
    classList: { toggle(name, active) { this.active = active; } },
  });
  const buttons = [makeButton("title"), makeButton("added")];
  const cards = [
    { dataset: { sortTitle: "0", sortAdded: "1" } },
    { dataset: { sortTitle: "1", sortAdded: "0" } },
  ];
  const initial = [...cards];
  const grid = {
    children: [...cards],
    querySelectorAll: () => cards,
    append(card) { this.children = this.children.filter((c) => c !== card); this.children.push(card); },
  };
  const form = {
    querySelectorAll: () => buttons,
    matches: (selector) => selector === ".sort-form",
  };
  const input = { value: "title" };
  const links = [{ href: "https://example.test/recipes?tag=soup&q=pie" }, { href: "https://example.test/recipes" }];
  const location = { href: "https://example.test/tags/soup?q=pie&quick=true" };
  const document = {
    querySelector: (selector) => selector === ".sort-form" ? form : selector === ".recipe-grid" ? grid : input,
    querySelectorAll: () => links,
    addEventListener: (name, callback) => { listeners[name] = callback; },
  };
  const window = { location, addEventListener: (name, callback) => { listeners[name] = callback; } };
  const history = { pushState: (_, __, url) => { location.href = url.href; } };
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, "../assets/recipe-sort.js"), "utf8"), { document, window, history, URL });
  let prevented = false;
  listeners.submit({ target: form, submitter: buttons[1], preventDefault() { prevented = true; } });
  assert.ok(prevented);
  assert.deepEqual(grid.children, [initial[1], initial[0]]);
  assert.equal(buttons[1].attrs["aria-pressed"], "true");
  assert.equal(buttons[0].attrs["aria-pressed"], "false");
  assert.equal(input.value, "added");
  assert.equal(location.href, "https://example.test/tags/soup?q=pie&quick=true&sort=added");
  assert.match(links[0].href, /tag=soup&q=pie&sort=added/);
  assert.equal(links[1].href, "/recipes?sort=added");
  location.href = "https://example.test/tags/soup?q=pie&quick=true";
  // Browsers resolve relative link.href values before returning them.
  links.forEach((link) => { link.href = new URL(link.href, location.href).href; });
  listeners.popstate();
  assert.deepEqual(grid.children, initial);
  assert.equal(buttons[0].attrs["aria-pressed"], "true");
  assert.equal(input.value, "title");
  assert.equal(links[1].href, "/recipes");
  location.href = "https://example.test/tags/soup?q=pie&quick=true&sort=added";
  links.forEach((link) => { link.href = new URL(link.href, location.href).href; });
  listeners.popstate();
  assert.deepEqual(grid.children, [initial[1], initial[0]]);
  assert.equal(buttons[1].attrs["aria-pressed"], "true");
  assert.equal(input.value, "added");
  assert.match(links[0].href, /tag=soup&q=pie&sort=added/);
});
