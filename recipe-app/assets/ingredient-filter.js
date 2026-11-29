const ingredientFilter = document.querySelector("#ingredient-filter");
const ingredientCards = [...document.querySelectorAll(".ingredient-card")].map((card) => ({
  card,
  names: [card.querySelector("h2").textContent, ...JSON.parse(card.dataset.aliases)]
    .map((name) => name.toLowerCase()),
}));
const ingredientFilterEmpty = document.querySelector("#ingredient-filter-empty");

ingredientFilter.addEventListener("input", () => {
  const query = ingredientFilter.value.trim().toLowerCase();
  let visible = 0;
  for (const { card, names } of ingredientCards) {
    const matches = names.some((name) => name.includes(query));
    card.hidden = !matches;
    if (matches) visible++;
  }
  ingredientFilterEmpty.hidden = !query || visible > 0;
});
