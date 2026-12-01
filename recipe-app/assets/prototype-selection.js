// Prototype for #51: does a temporary selection mode make bulk printing intuitive?
const cards = [...document.querySelectorAll(".recipe-card")];
const panel = document.querySelector(".browse-panel");
const controls = document.createElement("section");
controls.className = "prototype-selection";
controls.innerHTML = `
  <button type="button" class="button button-secondary" data-selection-toggle>Select recipes</button>
  <div class="prototype-selection-menu" hidden>
    <span data-selection-count aria-live="polite">0 selected</span>
    <button type="button" class="browse-filter" data-select-all>Select all</button>
    <button type="button" class="browse-filter" data-select-none>Select none</button>
    <button type="button" class="button" data-export disabled>Export selected to PDF</button>
    <span data-export-status role="status"></span>
  </div>`;
panel.append(controls);

const toggle = controls.querySelector("[data-selection-toggle]");
const menu = controls.querySelector(".prototype-selection-menu");
const count = controls.querySelector("[data-selection-count]");
const exportButton = controls.querySelector("[data-export]");
const exportStatus = controls.querySelector("[data-export-status]");
const selected = new Set();
let active = false;

function update() {
  for (const card of cards) {
    const link = card.querySelector(".card-link");
    const checked = selected.has(link.dataset.recipeId);
    card.classList.toggle("prototype-selected", active && checked);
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
  document.querySelector(".recipe-grid").classList.toggle("prototype-selecting", active);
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
  downloadWindow.document.title = "Preparing recipe PDF";
  downloadWindow.document.body.textContent = "Preparing your PDF. You can close this tab after the download starts.";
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
