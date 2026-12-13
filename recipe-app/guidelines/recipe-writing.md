# Recipe-writing guidelines

- Use metric quantities and put them only in Cooklang. Prefer weight in grams whenever it is practical, especially for salt, spices, and other dry ingredients. Specify measured salt in grams, never in teaspoons or tablespoons.
- When volume is appropriate, use milliliters (`ml`), not teaspoons or tablespoons. For larger amounts of water, milliliters or liters (`l`) are both fine. Use counts where they are natural, such as two eggs.
- Give the recipe a clear base serving count or yield in structured metadata.
- Treat a user's rejection of an ingredient, equipment, method or other suggestion as an authoring constraint, not recipe content. Omit the rejected item and references to its absence from every reader-facing field, including title, description, ingredients, method, notes and tags. Describe only what the finished recipe uses and does; do not explain the conversation.
- Mark ingredients with Cooklang syntax when they appear in the method so readers can spot them quickly. The ingredient list is derived from the body; do not repeat a quantity just to mark a later mention.
- Give each meaningful step a short action heading with a Cooklang section (`== Toast the crumbs ==`). Keep actions that need to happen together in one step. Identify when work can overlap and name any prepared component you refer back to.
- Put the amount used at each addition: `@butter{20%g}` in the first step and `@&butter{10%g}` in the finishing step gives 30 g to gather. Use `@&butter{}` for a bare reference, not a new portion. Do not guess at missing allocations; keep “to taste,” optional uses, and clearly labeled alternatives explicit.
- Mark optional ingredients with Cooklang's `?`, for example `@?parsley{10%g}`. Structured alternatives are not supported: write substitution advice as plain text next to the tagged primary ingredient, for example `Use @butter{1%tbsp}; oil can be substituted.` Only butter appears in the ingredient list and ingredient search; oil remains method advice, not an indexed choice. Do not tag a compound name such as `@butter or oil{1%tbsp}`: it creates a single misleading registry entry.
- Put prerequisites and irreversible decisions before the action (for example, reserve cooking water before draining). Mention consequential timing or equipment early. Give an observable stopping cue alongside relevant time and heat; don't invent precision or rely on color alone.
- For fermented doughs (including sourdough, pizza and cinnamon buns), give each bulk rise and final proof a short cue alongside the approximate time; allow longer in a cool kitchen and let the cue decide. For bulk fermentation give a suitable volume target (mark the starting level) and poke test; for final proof give the shaped dough's growth and poke test. Press a floured fingertip about 1 cm into the dough: a ready dent fills slowly and only partly; if it springs back immediately, wait longer, and if it stays and the dough sags, bake immediately. Keep each proof instruction to one sentence for print fit.
- Prefer canonical ingredient names. Call `list_ingredients` once without `q` or `queries` to see all names, aliases and merged names, then match them yourself rather than searching per ingredient; use explicit aliases rather than inventing near-duplicates. `validate_recipe` reports `would_create` for unmatched ingredients as a backstop.

- For a main dish, explicitly record its defining ingredients in the draft document as `defining_ingredients`, for example `[{"ingredient":"chicken thigh","category":"Chicken"},{"ingredient":"lentils","category":"Lentils"}]`. Each ingredient must match wording marked in the Cooklang body. Use a shared, consistently spelled category for variants such as chicken breast and thigh; do not infer a category from every ingredient or include incidental garnishes. Multiple choices are allowed. Use `[]` when reviewed but none apply; omitted or `null` means not yet reviewed. Side dishes need no assignment. These assignments affect main-dish browsing only and do not change ingredient search or recipe wording.
- Include temperatures whenever a useful measurement exists: oven temperature and fan/conventional mode; core temperature for meat, fish, baked goods and custards; surface temperature for pans, woks and griddles when it matters; and temperature plus hold time for liquids or starches where relevant. Say what and where to measure (for example, thickest part or pan surface).
- Be concise for an experienced cook. Keep special techniques and surprising steps; omit mundane steps. Everyday dishes may be an ingredient list with one or two key notes.
- Keep the recipe to one printed page. If validation says it does not fit, edit it rather than splitting it.
- Before publishing a long recipe, call the MCP `validate_recipe` tool. Check `print_fit.fits` and `font_size_pt`: the latter is the smaller of the independently fitted ingredient and method panel font sizes, or null if the recipe does not fit. If `status` is `does_not_fit`, edit and validate again. General shortening may help, but a title that is too wide or an unbreakable ingredient word in the method needs targeted editing. The validator is a dry run and does not save the recipe or create ingredients.
- A recipe with no instructions is valid: use a sequence of Cooklang ingredient references as the body, for example `@butter{20%g}\n@flour{100%g}\n@milk{200%ml}`.
- Keep title, description, servings, tags and other metadata in the JSON API fields, not Cooklang metadata. Both YAML front matter and legacy `>> key: value` metadata are rejected.
- Use the tags `Main dish`, `Side dish`, `Dessert`, and `Bread` for applicable dish types. A recipe can have more than one; cakes are Dessert, and Bread means bread rather than baked goods in general.
- `Quick` is a separate qualitative effort tag, not a dish type or cuisine. Apply it when obvious or already implied by the owner; if plausible but uncertain, ask the owner. Do not invent cooking-time estimates or use a numerical threshold.
- Source URL and adaptation notes are optional.
- Never invent times, temperatures, or other precision when importing a recipe. Add only temperatures you are confident are correct; proposed temperatures should be clearly identified as suggestions.

### References

Credit sources using the structured `references` array on the draft document, not
in the Cooklang body. Each item has a required `name` and optionally either an
HTTP(S) `url` or a `recipe_id` for another published recipe. Names can credit
books or people without a link. `source_url` remains supported for existing
recipes; avoid entering the same URL twice. Read the draft back and pass its
references to `validate_recipe` before publishing.
