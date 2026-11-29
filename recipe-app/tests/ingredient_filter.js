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
  const card = (name, aliases) => ({
    hidden: false,
    dataset: { aliases: JSON.stringify(aliases) },
    querySelector: () => ({ textContent: name }),
  });
  const cards = [card("Tomato", ["Love Apple", "Pomodoro"]), card("Onion", [])];
  const document = {
    querySelector: (selector) => selector === "#ingredient-filter" ? input : empty,
    querySelectorAll: () => cards,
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
  type("");
  assert.deepEqual(cards.map((item) => item.hidden), [false, false]);
  assert.equal(empty.hidden, true);
});
