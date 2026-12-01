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
    <button type="button" class="browse-filter" data-print disabled>Print selected</button>
    <button type="button" class="browse-filter" data-print-prepared hidden>Print prepared PDF</button>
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
const printButton = controls.querySelector("[data-print]");
const printPrepared = controls.querySelector("[data-print-prepared]");
const exportStatus = controls.querySelector("[data-export-status]");
const selected = new Set();
let active = false;
let downloadNumber = 0;
let printGeneration = 0;
let printFrame;
let printUrl;
let printRequest;

function clearPreparedPrint() {
  printGeneration++;
  if (printFrame) printFrame.remove();
  if (printUrl) URL.revokeObjectURL(printUrl);
  printFrame = undefined;
  printUrl = undefined;
  printPrepared.hidden = true;
  exportStatus.textContent = printRequest ? "Waiting for the previous PDF preparation to finish." : "";
}

function printPreparedPdf() {
  if (!printFrame) return;
  try {
    printFrame.contentWindow.focus();
    printFrame.contentWindow.print();
    exportStatus.textContent = "If the print dialog did not open, try Print prepared PDF or export the PDF instead. Inline PDF printing depends on your browser.";
  } catch {
    exportStatus.textContent = "Could not open the print dialog. Try Print prepared PDF or export the PDF instead; inline PDF printing depends on your browser.";
  }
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
  exportButton.disabled = selected.size === 0;
  printButton.disabled = selected.size === 0 || !!printRequest;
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
    clearPreparedPrint();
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
  clearPreparedPrint();
  toggle.textContent = active ? "Done selecting" : "Select recipes";
  toggle.setAttribute("aria-pressed", String(active));
  menu.hidden = !active;
  document.querySelector(".recipe-grid").classList.toggle("recipe-selecting", active);
  update();
});
controls.querySelector("[data-select-all]").addEventListener("click", () => {
  clearPreparedPrint();
  for (const card of cards) selected.add(card.querySelector(".card-link").dataset.recipeId);
  update();
});
controls.querySelector("[data-select-none]").addEventListener("click", () => {
  selected.clear();
  clearPreparedPrint();
  update();
});
printPrepared.addEventListener("click", printPreparedPdf);
printButton.addEventListener("click", async () => {
  if (printRequest || selected.size === 0) return;
  clearPreparedPrint();
  const generation = printGeneration;
  const controller = new AbortController();
  printRequest = controller;
  update();
  exportStatus.textContent = "Preparing PDF for printing.";
  try {
    const response = await fetch("/recipes.pdf", {
      method: "POST",
      headers: { "Content-Type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({ selected: [...selected].join(",") }),
      signal: controller.signal,
    });
    if (generation !== printGeneration) {
      if (response.body) await response.body.cancel();
      return;
    }
    if (!response.ok || !response.headers.get("content-type")?.toLowerCase().startsWith("application/pdf")) {
      throw new Error("Invalid PDF response");
    }
    const blob = await response.blob();
    if (generation !== printGeneration) return;
    if (!blob.size) throw new Error("Empty PDF");
    printUrl = URL.createObjectURL(blob);
    printFrame = document.createElement("iframe");
    printFrame.title = "Prepared recipe PDF for printing";
    printFrame.style.cssText = "position:fixed;width:1px;height:1px;left:-10000px;top:0;border:0";
    printFrame.addEventListener("load", () => {
      if (generation !== printGeneration) return;
      printPrepared.hidden = false;
      printPreparedPdf();
    }, { once: true });
    printFrame.src = printUrl;
    document.body.append(printFrame);
    exportStatus.textContent = "PDF prepared. Waiting for the browser to load it; if printing is unavailable, export the PDF instead.";
  } catch {
    if (generation === printGeneration) {
      clearPreparedPrint();
      exportStatus.textContent = "Could not prepare the PDF for printing. Please try again or export the PDF instead.";
    }
  } finally {
    printRequest = undefined;
    update();
    if (generation !== printGeneration && exportStatus.textContent === "Waiting for the previous PDF preparation to finish.") {
      exportStatus.textContent = "Previous PDF preparation finished. You can print the current selection.";
    }
  }
});
window.addEventListener("pagehide", () => {
  clearPreparedPrint();
  if (printRequest) printRequest.abort();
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
