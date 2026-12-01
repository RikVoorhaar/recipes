// Select recipes for a combined PDF export.
const cards = [...document.querySelectorAll(".recipe-card")];
const panel = document.querySelector(".browse-panel");
const controls = document.createElement("section");
controls.className = "recipe-selection";
controls.innerHTML = `
  <div class="recipe-selection-menu" hidden>
    <span data-selection-count aria-live="polite">0 selected</span>
    <button type="button" class="browse-filter" data-select-all>Select all</button>
    <button type="button" class="browse-filter" data-select-none>Select none</button>
    <button type="button" class="browse-filter" data-export disabled>Export selected to PDF</button>
    <span data-export-status role="status"></span>
  </div>`;
panel.append(controls);

const toggle = document.createElement("button");
toggle.type = "button";
toggle.className = "browse-filter selection-toggle";
toggle.textContent = "Select recipes";
toggle.setAttribute("aria-pressed", "false");
document.querySelector(".sort-form").append(toggle);
const menu = controls.querySelector(".recipe-selection-menu");
const count = controls.querySelector("[data-selection-count]");
const exportButton = controls.querySelector("[data-export]");
const exportStatus = controls.querySelector("[data-export-status]");
const selected = new Set();
let active = false;

function update() {
  for (const card of cards) {
    const link = card.querySelector(".card-link");
    const checked = selected.has(link.dataset.recipeId);
    card.classList.toggle("recipe-selected", active && checked);
    if (active) {
      link.setAttribute("role", "checkbox");
      link.setAttribute("aria-checked", String(checked));
    } else {
      link.removeAttribute("role");
      link.removeAttribute("aria-checked");
    }
  }
  count.textContent = `${selected.size} selected`;
  exportButton.disabled = selected.size === 0;
}

for (const card of cards) {
  const link = card.querySelector(".card-link");
  link.dataset.recipeId = decodeURIComponent(new URL(link.href).pathname.split("/").pop());
  function select(event) {
    if (!active) return;
    event.preventDefault();
    const id = link.dataset.recipeId;
    if (selected.has(id)) selected.delete(id);
    else selected.add(id);
    update();
  }
  card.addEventListener("click", select);
  link.addEventListener("keydown", (event) => {
    if (active && event.key === " ") select(event);
  });
}
toggle.addEventListener("click", () => {
  active = !active;
  selected.clear();
  toggle.textContent = active ? "Done selecting" : "Select recipes";
  toggle.setAttribute("aria-pressed", String(active));
  menu.hidden = !active;
  document.querySelector(".recipe-grid").classList.toggle("recipe-selecting", active);
  update();
});
controls.querySelector("[data-select-all]").addEventListener("click", () => {
  for (const card of cards) selected.add(card.querySelector(".card-link").dataset.recipeId);
  update();
});
controls.querySelector("[data-select-none]").addEventListener("click", () => {
  selected.clear();
  update();
});
exportButton.addEventListener("click", () => {
  // A separate browsing context survives navigation away from the cookbook.
  const target = `recipe-pdf-${Date.now()}`;
  const downloadWindow = window.open("about:blank", target);
  if (!downloadWindow) {
    exportStatus.textContent = "Please allow pop-ups to export recipes.";
    return;
  }
  downloadWindow.document.write(`<!doctype html>
    <html lang="en"><head><meta charset="utf-8">
    <meta name="viewport" content="width=device-width, initial-scale=1">
    <title>Preparing recipe PDF</title>
    <link rel="stylesheet" href="/assets/site.css"></head>
    <body><header class="site-header"><nav class="site-nav" aria-label="Main navigation">
    <a href="/recipes">Rik’s Cookbook</a></nav></header>
    <main><p class="eyebrow">Rik’s Cookbook</p>
    <h1 class="collection-title">Preparing your PDF</h1>
    <p class="lede" role="status">Your download will start when the PDF is ready. You can keep browsing in the original tab.</p>
    <p>You can close this tab after the download starts.</p></main></body></html>`);
  downloadWindow.document.close();
  const form = document.createElement("form");
  form.method = "post";
  form.action = "/recipes.pdf";
  form.target = target;
  form.hidden = true;
  const input = document.createElement("input");
  input.name = "selected";
  input.value = [...selected].join(",");
  form.append(input);
  document.body.append(form);
  form.submit();
  form.remove();
  exportStatus.textContent = "Preparing PDF in a separate tab.";
});
