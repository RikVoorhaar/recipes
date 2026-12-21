// Filter the ingredient overview by name or alias; hide emptied categories.
const ingredientFilter = document.querySelector("#ingredient-filter");
const ingredientFilterEmpty = document.querySelector("#ingredient-filter-empty");
const categoryCards = [...document.querySelectorAll(".category-card")].map((card) => ({
  card,
  jump: document.querySelector(`.category-jump a[href="#${card.id}"]`),
  chips: [...card.querySelectorAll(".ingredient-chip")].map((chip) => ({
    item: chip.closest("li"),
    names: JSON.parse(chip.dataset.names).map((name) => name.toLowerCase()),
  })),
}));

ingredientFilter?.addEventListener("input", () => {
  const query = ingredientFilter.value.trim().toLowerCase();
  let visible = 0;
  for (const { card, jump, chips } of categoryCards) {
    let shown = 0;
    for (const { item, names } of chips) {
      const matches = names.some((name) => name.includes(query));
      item.hidden = !matches;
      if (matches) shown++;
    }
    card.hidden = shown === 0;
    if (jump) jump.hidden = shown === 0;
    visible += shown;
  }
  ingredientFilterEmpty.hidden = !query || visible > 0;
});
