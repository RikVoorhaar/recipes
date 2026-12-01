// Run with: node --test recipe-app/tests/recipe_selection.js
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");

test("export posts to a hidden frame without opening a tab or navigating the cookbook", () => {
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
  let frame;
  const timers = new Map();
  let nextTimer = 0;
  const sortForm = { append(element) { assert.equal(element, elements.toggle); } };
  const document = {
    querySelectorAll: () => [card],
    querySelector: selector => selector === ".browse-panel" ? { append() {} } : selector === ".sort-form" ? sortForm : grid,
    body: { append() {} },
    createElement: tag => tag === "section" ? controls : tag === "button" ? elements.toggle : tag === "input" ? {} : tag === "iframe" ? (frame = {
      addEventListener(_, fn) { this.load = fn; },
      contentWindow: { location: { pathname: "blank" } },
      contentDocument: { body: { textContent: "" } },
      remove() { this.removed = true; },
    }) : {
      append(input) { this.input = input; },
      submit() { submitted = this; },
      remove() {},
    },
  };
  const window = { location: { href: "https://example.test/recipes" }, addEventListener() {}, open() { assert.fail("must not open a tab"); } };
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, "../assets/recipe-selection.js"), "utf8"),
    { document, window, URL, setTimeout(fn, delay) {
      const id = ++nextTimer;
      timers.set(id, { fn, delay });
      return id;
    }, clearTimeout(id) { timers.delete(id); } });
  assert.doesNotMatch(controls.innerHTML, /data-print/);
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
  frame.contentDocument.body.textContent = JSON.stringify({
    code: "print_does_not_fit",
    message: "Recipe does not fit on one page",
    details: { recipe_title: "<Soup & bread>" },
  });
  frame.load();
  assert.equal(status.textContent, "Recipe does not fit on one page (<Soup & bread>)");
  assert.equal(frame.removed, true);
  assert.equal(timers.size, 0);
  handlers.export();
  frame.contentWindow.location.pathname = "/recipes.pdf";
  frame.contentDocument.body.textContent = JSON.stringify({ code: "internal", message: "sensitive details" });
  frame.load();
  assert.equal(status.textContent, "Could not prepare the PDF. Please try again.");
  handlers.export();
  frame.contentWindow.location.pathname = "/recipes.pdf";
  frame.contentDocument.body.textContent = "<html>server failure</html>";
  frame.load();
  assert.equal(status.textContent, "Could not prepare the PDF. Please try again.");
  handlers.export();
  const oldFrame = frame;
  handlers.export();
  const currentFrame = frame;
  oldFrame.contentWindow.location.pathname = "/recipes.pdf";
  oldFrame.load();
  assert.match(status.textContent, /Stay on this page/);
  const timer = [...timers.values()][0];
  assert.equal(timer.delay, 30 * 60 * 1000);
  timer.fn();
  assert.equal(currentFrame.removed, true);
  assert.equal(timers.size, 0);
  handlers.none();
  assert.equal(count.textContent, "0 selected");
});
