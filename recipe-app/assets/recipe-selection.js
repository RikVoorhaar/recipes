// Select recipes and print them as one PDF.
let cards = [];
const head = document.querySelector(".results-head");
const controls = document.createElement("section");
controls.className = "recipe-selection";
controls.innerHTML = `
  <div class="recipe-selection-menu" hidden>
    <span data-selection-count aria-live="polite">0 selected</span>
    <button type="button" class="browse-filter" data-select-all>Select all</button>
    <button type="button" class="browse-filter" data-select-none>Select none</button>
    <button type="button" class="browse-filter" data-prepare disabled>Prepare to print</button>
    <span data-print-status role="status"></span>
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
const prepareButton = controls.querySelector("[data-prepare]");
const printStatus = controls.querySelector("[data-print-status]");
const selected = new Set();
let active = false;
// The request for the current selection's PDF, and the link that prints it.
let preparing;
let printLink;

// The prepared PDF no longer matches the selection.
function discardPdf() {
  preparing?.abort();
  preparing = undefined;
  if (printLink) {
    URL.revokeObjectURL(printLink.href);
    printLink.remove();
    printLink = undefined;
  }
  prepareButton.hidden = false;
  printStatus.textContent = "";
}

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
  prepareButton.disabled = selected.size === 0 || Boolean(preparing);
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
  function select(event) {
    if (!active) return;
    event.preventDefault();
    const id = link.dataset.recipeId;
    if (selected.has(id)) selected.delete(id);
    else selected.add(id);
    discardPdf();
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
  discardPdf();
  toggle.textContent = active ? "Done selecting" : "Select to print";
  toggle.setAttribute("aria-pressed", String(active));
  menu.hidden = !active;
  document.querySelector(".recipe-grid").classList.toggle("recipe-selecting", active);
  update();
});
controls.querySelector("[data-select-all]").addEventListener("click", () => {
  discardPdf();
  for (const card of cards) selected.add(card.querySelector(".card-link").dataset.recipeId);
  update();
});
controls.querySelector("[data-select-none]").addEventListener("click", () => {
  selected.clear();
  discardPdf();
  update();
});

const failed = "Could not prepare the PDF. Please try again.";

async function errorMessage(response) {
  try {
    const error = await response.json();
    if (["print_does_not_fit", "invalid_request", "not_found"].includes(error.code)
        && typeof error.message === "string" && error.message.trim()) {
      const title = error.details?.recipe_title;
      return typeof title === "string" && title.trim() ? `${error.message} (${title})` : error.message;
    }
  } catch {
    // A non-JSON error page should not be displayed verbatim.
  }
  return failed;
}

// Building the PDF takes a while, and the share sheet needs a finished file, so
// printing a selection takes two taps: prepare, then print.
prepareButton.addEventListener("click", async () => {
  discardPdf();
  const request = new AbortController();
  preparing = request;
  prepareButton.disabled = true;
  printStatus.textContent = "Preparing PDF…";
  let message;
  try {
    const response = await fetch("/recipes.pdf", {
      method: "POST",
      body: new URLSearchParams({ selected: [...selected].join(",") }),
      signal: request.signal,
    });
    if (response.ok) {
      const file = await pdfShare.toFile(response);
      if (preparing !== request) return;
      printLink = document.createElement("a");
      printLink.className = "browse-filter is-active";
      printLink.textContent = "Print";
      printLink.href = URL.createObjectURL(file);
      printLink.target = "_blank";
      printLink.dataset.print = "";
      pdfShare.offer(printLink, file);
      prepareButton.hidden = true;
      prepareButton.after(printLink);
      message = "Ready to print.";
    } else {
      message = await errorMessage(response);
    }
  } catch {
    message = failed;
  }
  // The selection may have changed in the meantime.
  if (preparing !== request) return;
  preparing = undefined;
  printStatus.textContent = message;
  update();
});
