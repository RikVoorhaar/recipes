// Run with: node --test recipe-app/tests/recipe_selection.js
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");

const source = (name) => fs.readFileSync(path.join(__dirname, "../assets", name), "utf8");
const settle = () => new Promise((resolve) => setImmediate(resolve));

function element(extra = {}) {
  return {
    listeners: {}, dataset: {}, attributes: {}, hidden: false,
    classList: { toggle() {} },
    addEventListener(name, callback) { this.listeners[name] = callback; },
    setAttribute(name, value) { this.attributes[name] = value; },
    removeAttribute(name) { delete this.attributes[name]; },
    after(next) { this.next = next; },
    append() {},
    remove() { this.removed = true; },
    ...extra,
  };
}

// Loads pdf-share.js and recipe-selection.js into a page with two recipe cards
// (or a recipe page with one print link).
function load({ touch = true, canShare = true, link, respond }) {
  const parts = Object.fromEntries(
    ["[data-prepare]", "[data-print-status]", "[data-selection-count]", "[data-select-all]", "[data-select-none]", ".recipe-selection-menu"]
      .map((selector) => [selector, element()]),
  );
  const toggle = element();
  const cards = ["rcp_a", "rcp_b"].map((id) => {
    const cardLink = element({ dataset: { recipeId: id }, href: `https://example.test/recipes/slug-of-${id}` });
    return element({ link: cardLink, querySelector: () => cardLink });
  });
  const requests = [], shared = [], revoked = [];
  const documentListeners = {};
  let shareResult = async () => {};
  const document = {
    querySelector: () => element(),
    querySelectorAll: (selector) => selector === "a[data-print]" ? (link ? [link] : []) : cards,
    addEventListener(name, callback) { documentListeners[name] = callback; },
    createElement: (tag) => ({
      section: element({ querySelector: (selector) => parts[selector] }),
      button: toggle,
      a: element(),
    })[tag],
  };
  const navigator = {
    share(data) { shared.push(data.files[0]); return shareResult(); },
    ...(canShare ? { canShare: () => true } : {}),
  };
  const url = class extends URL {
    static createObjectURL() { return "blob:pdf"; }
    static revokeObjectURL(value) { revoked.push(value); }
  };
  const context = vm.createContext({
    document, navigator, URL: url, File, URLSearchParams, AbortController,
    window: { matchMedia: () => ({ matches: touch }) },
    console: { error() {} },
    fetch(target, options = {}) { requests.push({ target, options }); return respond(options); },
  });
  vm.runInContext(source("pdf-share.js"), context);
  if (!link) vm.runInContext(source("recipe-selection.js"), context);
  return {
    parts, cards, toggle, requests, shared, revoked,
    prepare: parts["[data-prepare]"], status: parts["[data-print-status]"],
    failSharing(error) { shareResult = async () => { throw error; }; },
    select(index) { cards[index].listeners.click({ preventDefault() {} }); },
    // Whether the tap was handled by the share sheet.
    tap(target) {
      let prevented = false;
      documentListeners.click({ target: { closest: () => target }, preventDefault() { prevented = true; } });
      return prevented;
    },
  };
}

const pdf = async () => new Response("%PDF", {
  headers: { "content-disposition": "inline; filename=\"Cr_me.pdf\"; filename*=UTF-8''Cr%C3%A8me.pdf" },
});
const printLink = () => element({ href: "https://example.test/recipes/creme.pdf?servings=2" });

test("a print link shares its prepared PDF under the readable name", async () => {
  const link = printLink();
  const page = load({ link, respond: pdf });
  assert.equal(page.tap(link), false, "the link works while the PDF is being fetched");
  await settle();
  assert.equal(page.requests[0].target, link.href);
  assert.equal(page.tap(link), true);
  assert.equal(page.shared[0].name, "Crème.pdf");
  assert.equal(page.shared[0].type, "application/pdf");
});

test("cancelling or tapping twice keeps sharing available, another failure falls back to the link", async () => {
  const link = printLink();
  const page = load({ link, respond: pdf });
  await settle();
  for (const name of ["AbortError", "InvalidStateError"]) {
    page.failSharing(Object.assign(new Error(), { name }));
    assert.equal(page.tap(link), true);
    await settle();
  }
  page.failSharing(Object.assign(new Error(), { name: "NotAllowedError" }));
  assert.equal(page.tap(link), true);
  await settle();
  assert.equal(page.tap(link), false);
});

test("desktops, browsers without file sharing and failed PDFs keep the plain link", async () => {
  for (const options of [{ touch: false }, { canShare: false }]) {
    const link = printLink();
    const page = load({ link, respond: pdf, ...options });
    await settle();
    assert.equal(page.requests.length, 0);
    assert.equal(page.tap(link), false);
  }
  const link = printLink();
  const page = load({ link, respond: async () => new Response("{}", { status: 422 }) });
  await settle();
  assert.equal(page.tap(link), false);
});

test("a selection is prepared by recipe ID, then printed with a second tap", async () => {
  const page = load({ respond: pdf });
  assert.equal(page.prepare.disabled, true);
  page.toggle.listeners.click();
  page.select(0);
  page.select(1);
  assert.equal(page.parts["[data-selection-count]"].textContent, "2 selected");
  page.prepare.listeners.click();
  assert.equal(page.status.textContent, "Preparing PDF…");
  assert.equal(page.prepare.disabled, true);
  await settle();
  const [{ target, options }] = page.requests;
  assert.equal(target, "/recipes.pdf");
  assert.equal(options.method, "POST");
  assert.equal(options.body.get("selected"), "rcp_a,rcp_b");
  const link = page.prepare.next;
  assert.equal(page.status.textContent, "Ready to print.");
  assert.equal(page.prepare.hidden, true);
  assert.equal(link.href, "blob:pdf");
  assert.equal(link.target, "_blank");
  assert.equal(page.tap(link), true);

  // Changing the selection discards the prepared PDF.
  page.select(1);
  assert.equal(link.removed, true);
  assert.deepEqual(page.revoked, ["blob:pdf"]);
  assert.equal(page.prepare.hidden, false);
  assert.equal(page.prepare.disabled, false);
  assert.equal(page.status.textContent, "");
});

test("changing the selection while preparing ignores the outdated PDF", async () => {
  let finish;
  const page = load({ respond: () => new Promise((resolve) => { finish = resolve; }) });
  page.toggle.listeners.click();
  page.select(0);
  page.prepare.listeners.click();
  page.select(1);
  assert.equal(page.requests[0].options.signal.aborted, true);
  assert.equal(page.prepare.disabled, false);
  finish(await pdf());
  await settle();
  assert.equal(page.prepare.next, undefined);
  assert.equal(page.status.textContent, "");
});

test("only known errors are shown", async () => {
  const known = { code: "print_does_not_fit", message: "Recipe does not fit on one page", details: { recipe_title: "<Soup>" } };
  for (const [respond, expected] of [
    [async () => Response.json(known, { status: 422 }), "Recipe does not fit on one page (<Soup>)"],
    [async () => Response.json({ code: "internal", message: "sensitive" }, { status: 500 }), "Could not prepare the PDF. Please try again."],
    [async () => new Response("<html>", { status: 502 }), "Could not prepare the PDF. Please try again."],
    [async () => { throw new TypeError("offline"); }, "Could not prepare the PDF. Please try again."],
  ]) {
    const page = load({ respond });
    page.toggle.listeners.click();
    page.select(0);
    page.prepare.listeners.click();
    await settle();
    await settle();
    assert.equal(page.status.textContent, expected);
    assert.equal(page.prepare.disabled, false);
    assert.equal(page.prepare.hidden, false);
  }
});
