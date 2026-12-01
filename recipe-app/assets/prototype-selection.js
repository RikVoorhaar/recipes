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
let exporting = false;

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
  exportButton.disabled = selected.size === 0 || exporting;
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
exportButton.addEventListener("click", async () => {
  const query = new URLSearchParams({ selected: [...selected].join(",") });
  exporting = true;
  exportStatus.textContent = "Preparing PDF… You can keep using this page.";
  update();
  try {
    const response = await fetch(`/recipes.pdf?${query}`);
    if (!response.ok) throw new Error("Could not prepare PDF");
    const blob = await response.blob();
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = "recipes.pdf";
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
    exportStatus.textContent = "PDF downloaded.";
  } catch (error) {
    exportStatus.textContent = "Could not prepare PDF. Please try again.";
  } finally {
    exporting = false;
    update();
  }
});
