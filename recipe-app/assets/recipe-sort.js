const sortForm = document.querySelector(".sort-form");
const recipeGrid = document.querySelector(".recipe-grid");
const sortButtons = [...sortForm.querySelectorAll("button[name=sort]")];
const recipeCards = [...recipeGrid.querySelectorAll(".recipe-card")];
const searchSort = document.querySelector(".recipe-search input[name=sort]");

function applySort(sort) {
  const newest = sort === "added";
  const key = newest ? "sortAdded" : "sortTitle";
  recipeCards.sort((a, b) => Number(a.dataset[key]) - Number(b.dataset[key]));
  for (const card of recipeCards) recipeGrid.append(card);
  for (const button of sortButtons) {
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

sortForm.addEventListener("submit", (event) => {
  if (!event.submitter) return;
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
