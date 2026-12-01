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
let downloadNumber = 0;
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
    exportStatus.textContent = "";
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
  exportStatus.textContent = "";
  toggle.textContent = active ? "Done selecting" : "Select recipes";
  toggle.setAttribute("aria-pressed", String(active));
  menu.hidden = !active;
  document.querySelector(".recipe-grid").classList.toggle("recipe-selecting", active);
  update();
});
controls.querySelector("[data-select-all]").addEventListener("click", () => {
  exportStatus.textContent = "";
  for (const card of cards) selected.add(card.querySelector(".card-link").dataset.recipeId);
  update();
});
controls.querySelector("[data-select-none]").addEventListener("click", () => {
  selected.clear();
  exportStatus.textContent = "";
  update();
});
exportButton.addEventListener("click", () => {
  const target = `recipe-pdf-${++downloadNumber}`;
  const frame = document.createElement("iframe");
  frame.name = target;
  frame.hidden = true;
  frame.title = "Recipe PDF download";
  frame.addEventListener("load", () => {
    // Attachments do not navigate the frame; a response page indicates an error.
    if (frame.contentWindow.location.pathname === "/recipes.pdf") {
      exportStatus.textContent = "Could not prepare the PDF. Please try again.";
      frame.remove();
    }
  });
  document.body.append(frame);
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
  exportStatus.textContent = "Preparing PDF. Stay on this page until the download starts.";
});
