# Recipe book

A personal recipe collection organized around deciding what to cook.

## Language

**Dish type**:
A controlled category for what kind of dish a recipe makes, such as Main dish,
Side dish, Dessert, Bread, Drink, or Condiment. Cakes are desserts; Bread is not a catch-all for
baked goods.
_Avoid_: Using free-form tags as dish types.

**Main ingredient**:
An ingredient that defines a dish for someone deciding what to cook, such as
chicken or lentils, rather than every ingredient the recipe uses.

**Slug**:
The readable, unique URL name of a recipe, such as `creme-brulee` in
`/recipes/creme-brulee`. It comes from the title when the recipe is first
published and then stays fixed, even if the title changes, unless explicitly
changed. Old `/recipes/rcp_...` URLs redirect to it.
_Avoid_: Suffixes such as `-2` to make titles unique; a conflict is an error.

**Countable ingredient**:
An ingredient bought and counted in pieces, such as onion, egg or garlic clove,
as opposed to sugar or flour. A recipe gives a countable ingredient's piece
count alongside its weight, for example "300 g (about 2 onions)".

**Ingredient category**:
A browsing-level grouping of ingredient variants, such as Chicken for chicken
breast and chicken thigh.
