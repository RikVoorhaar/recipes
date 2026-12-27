// Run with: node --test tests/ingredient_filter.js
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");

test("filters canonical names and aliases as the input changes", () => {
  let onInput;
  const input = { value: "", addEventListener: (_, callback) => { onInput = callback; } };
  const empty = { hidden: true };
  const item = (...names) => ({ hidden: false, names });
  const cards = [item("Tomato", "Love Apple", "Pomodoro"), item("Onion")];
  const chips = cards.map((entry) => ({
    dataset: { names: JSON.stringify(entry.names) },
    closest: () => entry,
  }));
  const category = { id: "cat-vegetables", hidden: false, querySelectorAll: () => chips };
  const jump = { hidden: false };
  const document = {
    querySelector: (selector) => ({ "#ingredient-filter": input, "#ingredient-filter-empty": empty }[selector] ?? jump),
    querySelectorAll: () => [category],
  };
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, "../assets/ingredient-filter.js"), "utf8"), { document });

  const type = (value) => { input.value = value; onInput(); };
  type("OMAT");
  assert.deepEqual(cards.map((item) => item.hidden), [false, true]);
  type("Ve ApP");
  assert.deepEqual(cards.map((item) => item.hidden), [false, true]);
  type("missing");
  assert.deepEqual(cards.map((item) => item.hidden), [true, true]);
  assert.equal(empty.hidden, false);
  assert.ok(category.hidden && jump.hidden);
  type("");
  assert.deepEqual(cards.map((item) => item.hidden), [false, false]);
  assert.equal(empty.hidden, true);
});
