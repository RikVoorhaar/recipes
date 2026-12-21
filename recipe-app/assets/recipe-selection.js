// Select recipes for a combined PDF export.
let cards = [];
const head = document.querySelector(".results-head");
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
head.after(controls);

const toggle = document.createElement("button");
toggle.type = "button";
toggle.className = "browse-filter selection-toggle";
toggle.textContent = "Select to print";
toggle.setAttribute("aria-pressed", "false");
head.append(toggle);
const menu = controls.querySelector(".recipe-selection-menu");
const count = controls.querySelector("[data-selection-count]");
const exportButton = controls.querySelector("[data-export]");
const exportStatus = controls.querySelector("[data-export-status]");
const selected = new Set();
let active = false;
let downloadNumber = 0;
// Attachment downloads have no reliable completion event. Keep the browsing
// context alive for slow exports, but don't accumulate frames indefinitely.
const downloadFrameLifetime = 30 * 60 * 1000;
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

// Live search replaces the cards; bind each new set. The selection is kept,
// including recipes that are currently filtered out.
function bindCards() {
  cards = [...document.querySelectorAll(".recipe-card")];
  for (const card of cards) bindCard(card);
  document.querySelector(".recipe-grid").classList.toggle("recipe-selecting", active);
  update();
}

function bindCard(card) {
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
bindCards();
document.addEventListener("recipes:updated", bindCards);
toggle.addEventListener("click", () => {
  active = !active;
  selected.clear();
  exportStatus.textContent = "";
  toggle.textContent = active ? "Done selecting" : "Select to print";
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
  const number = ++downloadNumber;
  const target = `recipe-pdf-${number}`;
  const frame = document.createElement("iframe");
  frame.name = target;
  frame.hidden = true;
  frame.title = "Recipe PDF download";
  const cleanup = () => {
    clearTimeout(cleanupTimer);
    frame.remove();
  };
  frame.addEventListener("load", () => {
    // Attachments do not navigate the frame; a response page indicates an error.
    try {
      if (frame.contentWindow.location.pathname !== "/recipes.pdf") return;
      let message = "Could not prepare the PDF. Please try again.";
      try {
        const error = JSON.parse(frame.contentDocument.body.textContent);
        if (["print_does_not_fit", "invalid_request", "not_found"].includes(error.code)
            && typeof error.message === "string" && error.message.trim()) {
          const title = error.details?.recipe_title;
          message = typeof title === "string" && title.trim()
            ? `${error.message} (${title})`
            : error.message;
        }
      } catch {
        // A non-JSON error page should not be displayed verbatim.
      }
      if (number === downloadNumber) exportStatus.textContent = message;
      cleanup();
    } catch {
      // An inaccessible response cannot safely provide error details.
      if (number === downloadNumber) exportStatus.textContent = "Could not prepare the PDF. Please try again.";
      cleanup();
    }
  });
  const cleanupTimer = setTimeout(cleanup, downloadFrameLifetime);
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
