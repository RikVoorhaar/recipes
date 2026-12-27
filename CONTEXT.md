# Recipe book

A personal recipe collection organized around deciding what to cook.

## Language

**Dish type**:
A controlled category for what kind of dish a recipe makes, such as Main dish,
Side dish, Dessert, Bread, Drink, or Condiment. Cakes are desserts; Bread is not a catch-all for
baked goods.
Every published recipe has at least one; the first in this order gives its card
its colour.
_Avoid_: Using free-form tags as dish types.

**Cuisine**:
The culinary tradition a recipe clearly belongs to, such as Dutch or South
African, shown with a country's flag. Optional, and at most one per recipe; a
dish with no obvious cuisine has none.
_Avoid_: Cuisine tags; naming the country (Netherlands) instead of the cuisine.

**Main ingredient**:
An ingredient that defines a dish for someone deciding what to cook, such as
chicken or lentils, rather than every ingredient the recipe uses.

**Kitchen guide**:
A printable reference chart, such as doneness temperatures or fridge storage
times. It is part of the app, not a recipe.
_Avoid_: Unsourced values; Fahrenheit.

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

**Defining category**:
A browsing-level grouping of a main dish's defining ingredient variants, such
as Chicken for chicken breast and chicken thigh. Set per recipe in
`defining_ingredients`.
_Avoid_: Ingredient category, which means the pantry grouping below.

**Ingredient category**:
One of a fixed list of pantry groups, such as Vegetables, Dairy & eggs or
Baking, that sorts ingredients on the ingredients page. Set per ingredient; an
ingredient usually has one and may have several.
