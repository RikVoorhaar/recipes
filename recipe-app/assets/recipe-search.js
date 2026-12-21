// Search the recipe index as you type. After a short pause the page fetches
// the same /recipes URL the form would submit and swaps in its results and
// filter panel, so ranking and filter counts stay on the server. Without
// JavaScript the form still submits normally.
const DEBOUNCE_MS = 200;
const form = document.querySelector(".recipe-search");
const input = form.querySelector("input[name=q]");
let timer;
let controller;

function searchUrl() {
  const params = new URLSearchParams();
  for (const [key, value] of new FormData(form)) {
    if (key === "q" && !value.trim()) continue;
    if (key === "sort" && value !== "added") continue;
    params.append(key, key === "q" ? value.trim() : value);
  }
  const query = params.toString();
  return query ? `/recipes?${query}` : "/recipes";
}

function swap(current, next) {
  if (current && next) current.replaceChildren(...next.childNodes);
}

async function search() {
  clearTimeout(timer);
  const url = searchUrl();
  controller?.abort();
  if (url === window.location.pathname + window.location.search) return;
  controller = new AbortController();
  let page;
  try {
    const response = await fetch(url, { signal: controller.signal });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    page = new DOMParser().parseFromString(await response.text(), "text/html");
  } catch (error) {
    if (error.name === "AbortError") return;
    window.location.assign(url);
    return;
  }
  for (const selector of ["#filters", ".quick-filters", ".collection-title", ".results-count", ".recipe-grid"]) {
    swap(document.querySelector(selector), page.querySelector(selector));
  }
  document.querySelector(".empty-notice")?.remove();
  const empty = page.querySelector(".empty-notice");
  if (empty) document.querySelector(".recipe-grid").before(empty);
  history.replaceState(null, "", url);
  document.dispatchEvent(new CustomEvent("recipes:updated"));
}

input.addEventListener("input", () => {
  clearTimeout(timer);
  timer = setTimeout(search, DEBOUNCE_MS);
});

form.addEventListener("submit", (event) => {
  event.preventDefault();
  search();
});
