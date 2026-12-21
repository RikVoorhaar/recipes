// Sort the recipe grid in place. Elements are looked up on each use because
// live search swaps the results and filter panel. While searching there is no
// sort form: results are ranked by relevance.
const searchSort = document.querySelector(".recipe-search input[name=sort]");

function applySort(sort) {
  const sortForm = document.querySelector(".sort-form");
  const recipeGrid = document.querySelector(".recipe-grid");
  if (!sortForm || !recipeGrid) return;
  const newest = sort === "added";
  const key = newest ? "sortAdded" : "sortTitle";
  const recipeCards = [...recipeGrid.querySelectorAll(".recipe-card")];
  recipeCards.sort((a, b) => Number(a.dataset[key]) - Number(b.dataset[key]));
  for (const card of recipeCards) recipeGrid.append(card);
  for (const button of sortForm.querySelectorAll("button[name=sort]")) {
    const active = button.value === (newest ? "added" : "title");
    button.setAttribute("aria-pressed", String(active));
    button.classList.toggle("is-active", active);
  }
  searchSort.value = newest ? "added" : "title";
  for (const link of document.querySelectorAll("[data-sort-link]")) {
    const url = new URL(link.href);
    if (newest) url.searchParams.set("sort", "added");
    else url.searchParams.delete("sort");
    link.href = url.pathname + url.search + url.hash;
  }
}

document.addEventListener("submit", (event) => {
  if (!event.target.matches(".sort-form") || !event.submitter) return;
  event.preventDefault();
  const url = new URL(window.location.href);
  const sort = event.submitter.value;
  if (sort === "added") url.searchParams.set("sort", "added");
  else url.searchParams.delete("sort");
  if (url.href !== window.location.href) history.pushState(null, "", url);
  applySort(sort);
});

window.addEventListener("popstate", () => {
  applySort(new URL(window.location.href).searchParams.get("sort"));
});
