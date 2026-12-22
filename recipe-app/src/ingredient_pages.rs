//! Public ingredient overview (grouped by category) and co-occurrence graph.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::{extract::State, response::Response};
use serde_json::json;

use crate::ingredient_categories::{self, CATEGORIES};
use crate::{
    asset_version, escape_html, internal_error, normalize, public_page, seo, ApiError,
    RecipeService,
};

pub(crate) const INGREDIENT_FILTER_JS: &str = include_str!("../assets/ingredient-filter.js");
pub(crate) const INGREDIENT_GRAPH_JS: &str = include_str!("../assets/ingredient-graph.js");

/// How many co-occurring ingredients the detail panel lists.
const OFTEN_WITH: usize = 6;

struct Ingredient {
    id: String,
    name: String,
    categories: Vec<String>,
    aliases: Vec<String>,
    /// (recipe slug or id, recipe title), sorted by title.
    recipes: Vec<(String, String)>,
}

struct Catalogue {
    ingredients: Vec<Ingredient>,
    /// Shared-recipe counts for ingredient index pairs (lower index first).
    pairs: BTreeMap<(usize, usize), usize>,
    recipe_count: usize,
}

impl Catalogue {
    async fn load(state: &RecipeService) -> Result<Self, ApiError> {
        let rows: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT i.id, i.name, COALESCE(p.slug, p.id), r.title
             FROM ingredients i
             LEFT JOIN ingredient_occurrences o ON o.ingredient_id = i.id
             LEFT JOIN recipes p ON p.current_revision_id = o.revision_id AND p.deleted = 0
             LEFT JOIN recipe_revisions r ON r.id = p.current_revision_id
             WHERE i.deleted = 0 AND i.redirect_to IS NULL
             GROUP BY i.id, p.id, r.title",
        )
        .fetch_all(&state.pool)
        .await
        .map_err(internal_error)?;
        let aliases: Vec<(String, String)> =
            sqlx::query_as("SELECT ingredient_id, alias FROM ingredient_aliases ORDER BY alias")
                .fetch_all(&state.pool)
                .await
                .map_err(internal_error)?;
        let categories: Vec<(String, String)> =
            sqlx::query_as("SELECT ingredient_id, category FROM ingredient_categories")
                .fetch_all(&state.pool)
                .await
                .map_err(internal_error)?;
        let mut aliases_by_id: HashMap<String, Vec<String>> = HashMap::new();
        for (id, alias) in aliases {
            aliases_by_id.entry(id).or_default().push(alias);
        }
        let mut categories_by_id: HashMap<String, Vec<String>> = HashMap::new();
        for (id, category) in categories {
            if ingredient_categories::find(&category).is_some() {
                categories_by_id.entry(id).or_default().push(category);
            }
        }
        let mut by_id: BTreeMap<String, Ingredient> = BTreeMap::new();
        for (id, name, recipe, title) in rows {
            let item = by_id.entry(id.clone()).or_insert_with(|| Ingredient {
                aliases: aliases_by_id.remove(&id).unwrap_or_default(),
                categories: {
                    let mut found = categories_by_id.remove(&id).unwrap_or_default();
                    found.sort_by_key(|key| CATEGORIES.iter().position(|c| c.key == key));
                    found
                },
                id,
                name,
                recipes: Vec::new(),
            });
            if let (Some(recipe), Some(title)) = (recipe, title) {
                item.recipes.push((recipe, title));
            }
        }
        let mut ingredients: Vec<Ingredient> = by_id.into_values().collect();
        ingredients.sort_by_key(|a| normalize(&a.name));
        for ingredient in &mut ingredients {
            ingredient.recipes.sort_by_key(|a| normalize(&a.1));
        }
        let mut by_recipe: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (index, ingredient) in ingredients.iter().enumerate() {
            for (recipe, _) in &ingredient.recipes {
                by_recipe.entry(recipe.as_str()).or_default().push(index);
            }
        }
        let mut pairs = BTreeMap::new();
        for members in by_recipe.values() {
            for (position, &a) in members.iter().enumerate() {
                for &b in &members[position + 1..] {
                    *pairs.entry((a.min(b), a.max(b))).or_insert(0) += 1;
                }
            }
        }
        Ok(Catalogue {
            recipe_count: by_recipe.len(),
            ingredients,
            pairs,
        })
    }

    /// Ingredients most often used together with `index`, strongest first.
    fn often_with(&self, index: usize) -> Vec<(usize, usize)> {
        let mut found: Vec<(usize, usize)> = self
            .pairs
            .iter()
            .filter_map(|(&(a, b), &shared)| {
                (a == index)
                    .then_some((b, shared))
                    .or_else(|| (b == index).then_some((a, shared)))
            })
            .collect();
        found.sort_by(|a, b| {
            b.1.cmp(&a.1).then_with(|| {
                normalize(&self.ingredients[a.0].name).cmp(&normalize(&self.ingredients[b.0].name))
            })
        });
        found
    }
}

fn uses_label(count: usize) -> String {
    if count == 1 {
        "1 recipe".to_owned()
    } else {
        format!("{count} recipes")
    }
}

pub(crate) async fn public_ingredients(
    State(state): State<RecipeService>,
) -> Result<Response, ApiError> {
    let catalogue = Catalogue::load(&state).await?;
    let items = &catalogue.ingredients;

    // Group ingredient indices by category; uncategorized ones go last.
    let mut groups: Vec<(&str, &str, Vec<usize>)> = CATEGORIES
        .iter()
        .map(|category| (category.key, category.label, Vec::new()))
        .collect();
    let mut uncategorized = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if item.categories.is_empty() {
            uncategorized.push(index);
        }
        for key in &item.categories {
            if let Some(group) = groups.iter_mut().find(|group| group.0 == key) {
                group.2.push(index);
            }
        }
    }
    groups.push(("uncategorized", "Uncategorized", uncategorized));
    groups.retain(|group| !group.2.is_empty());

    let jump = groups
        .iter()
        .map(|(key, label, members)| {
            format!(
                "<a class=\"browse-filter\" href=\"#cat-{key}\">{} <span class=\"chip-count\">{}</span></a>",
                escape_html(label),
                members.len()
            )
        })
        .collect::<String>();
    let cards = groups
        .iter()
        .map(|(key, label, members)| {
            let chips = members
                .iter()
                .map(|&index| {
                    let item = &items[index];
                    let names: Vec<&str> = std::iter::once(item.name.as_str())
                        .chain(item.aliases.iter().map(String::as_str))
                        .collect();
                    format!(
                        "<li><a class=\"ingredient-chip{}\" href=\"#ing-{}\" data-names=\"{}\">{}<span class=\"chip-count\" aria-label=\"{}\">{}</span></a></li>",
                        if item.recipes.is_empty() { " is-unused" } else { "" },
                        escape_html(&item.id),
                        escape_html(&serde_json::to_string(&names).expect("serialize names")),
                        escape_html(&item.name),
                        uses_label(item.recipes.len()),
                        item.recipes.len()
                    )
                })
                .collect::<String>();
            format!(
                "<section class=\"category-card category-{key}\" id=\"cat-{key}\" aria-labelledby=\"cat-{key}-title\"><h2 id=\"cat-{key}-title\">{} <span class=\"chip-count\">{}</span></h2><ul class=\"ingredient-chips\">{chips}</ul></section>",
                escape_html(label),
                members.len()
            )
        })
        .collect::<String>();

    // One detail panel per ingredient, opened by its chip (#ing-…).
    let panels = items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let category_tags = item
                .categories
                .iter()
                .filter_map(|key| ingredient_categories::find(key))
                .map(|category| {
                    format!(
                        "<a class=\"tag\" href=\"#cat-{}\">{}</a>",
                        category.key,
                        escape_html(category.label)
                    )
                })
                .collect::<Vec<_>>()
                .join(" ");
            let aliases = if item.aliases.is_empty() {
                String::new()
            } else {
                format!(
                    "<p class=\"quiet\">Also written as {}</p>",
                    escape_html(&item.aliases.join(", "))
                )
            };
            let recipes = if item.recipes.is_empty() {
                "<p class=\"quiet\">Not yet used in a recipe.</p>".to_owned()
            } else {
                format!(
                    "<h3>{}</h3><ul class=\"ingredient-recipes\">{}</ul>",
                    uses_label(item.recipes.len()),
                    item.recipes
                        .iter()
                        .map(|(id, title)| format!(
                            "<li><a href=\"/recipes/{}\">{}</a></li>",
                            escape_html(id),
                            escape_html(title)
                        ))
                        .collect::<String>()
                )
            };
            let often = catalogue.often_with(index);
            let often = if often.is_empty() {
                String::new()
            } else {
                format!(
                    "<h3>Often used with</h3><p class=\"often-with\">{}</p>",
                    often
                        .iter()
                        .take(OFTEN_WITH)
                        .map(|&(other, shared)| format!(
                            "<a href=\"#ing-{}\">{}</a> <span class=\"quiet\">{shared}</span>",
                            escape_html(&items[other].id),
                            escape_html(&items[other].name)
                        ))
                        .collect::<Vec<_>>()
                        .join(" · ")
                )
            };
            format!(
                "<section class=\"ingredient-panel\" id=\"ing-{}\" aria-labelledby=\"ing-{}-title\"><div class=\"panel-head\"><h2 id=\"ing-{}-title\">{}</h2><a class=\"panel-close\" href=\"#\" aria-label=\"Close\">×</a></div>{aliases}<div class=\"tag-list\">{category_tags}</div>{recipes}{often}</section>",
                escape_html(&item.id),
                escape_html(&item.id),
                escape_html(&item.id),
                escape_html(&item.name)
            )
        })
        .collect::<String>();

    let body = if items.is_empty() {
        "<p class=\"empty-notice\">No ingredients yet.</p>".to_owned()
    } else {
        format!(
            "<div class=\"ingredient-tools\"><label class=\"sr-only\" for=\"ingredient-filter\">Filter ingredients</label><input id=\"ingredient-filter\" type=\"search\" placeholder=\"Filter {} ingredients\" autocomplete=\"off\"><nav class=\"category-jump\" aria-label=\"Categories\">{jump}</nav></div><p id=\"ingredient-filter-empty\" class=\"empty-notice\" hidden>No ingredients match this filter.</p><div class=\"category-grid\">{cards}</div><div class=\"ingredient-panels\">{panels}<a class=\"sheet-backdrop\" href=\"#\" tabindex=\"-1\" aria-hidden=\"true\"></a></div>",
            items.len()
        )
    };
    let content = format!(
        "<div class=\"ingredients-page\"><div class=\"results-head\"><h1 class=\"collection-title\">Ingredients</h1><p class=\"results-count\">{} ingredients in {} recipes</p><a class=\"browse-filter graph-link\" href=\"/ingredients/graph\">Graph view</a></div>{body}</div><script src=\"/assets/ingredient-filter.js?v={}\" defer></script>",
        items.len(),
        catalogue.recipe_count,
        asset_version(INGREDIENT_FILTER_JS)
    );
    let meta = seo::PageMeta::new(
        "Ingredients",
        "Every ingredient used in Rik’s Cookbook, grouped by category, with the recipes that use it.",
        "/ingredients",
    );
    Ok(public_page(&state, meta, &content))
}

pub(crate) async fn public_ingredient_graph(
    State(state): State<RecipeService>,
) -> Result<Response, ApiError> {
    let catalogue = Catalogue::load(&state).await?;
    // Only ingredients used in at least one recipe take part in the graph.
    let used: BTreeSet<usize> = catalogue
        .ingredients
        .iter()
        .enumerate()
        .filter(|(_, item)| !item.recipes.is_empty())
        .map(|(index, _)| index)
        .collect();
    let position: HashMap<usize, usize> = used
        .iter()
        .enumerate()
        .map(|(node, &index)| (index, node))
        .collect();
    let nodes: Vec<_> = used
        .iter()
        .map(|&index| {
            let item = &catalogue.ingredients[index];
            json!({
                "id": item.id,
                "name": item.name,
                "category": item.categories.first().map(String::as_str).unwrap_or("uncategorized"),
                "recipes": item.recipes.iter().map(|(id, title)| [id, title]).collect::<Vec<_>>(),
            })
        })
        .collect();
    let links: Vec<_> = catalogue
        .pairs
        .iter()
        .filter_map(|(&(a, b), &shared)| Some([*position.get(&a)?, *position.get(&b)?, shared]))
        .collect();
    let categories: Vec<_> = CATEGORIES
        .iter()
        .map(|category| json!({"key": category.key, "label": category.label}))
        .chain(std::iter::once(
            json!({"key": "uncategorized", "label": "Uncategorized"}),
        ))
        .collect();
    let data = json!({
        "nodes": nodes,
        "links": links,
        "categories": categories,
        "recipeCount": catalogue.recipe_count,
    })
    .to_string()
    .replace("</", "<\\/");
    let content = format!(
        "<div class=\"graph-page\"><div class=\"results-head\"><h1 class=\"collection-title\">Ingredient graph</h1><p class=\"results-count\">Linked when used in the same recipe</p><a class=\"browse-filter graph-link\" href=\"/ingredients\">Overview</a></div><div class=\"graph-controls\"><label>At least <input id=\"graph-min-shared\" type=\"range\" min=\"1\" max=\"6\" value=\"2\"> <output for=\"graph-min-shared\">2</output> shared recipes</label><label><input id=\"graph-hide-common\" type=\"checkbox\" checked> Hide everyday staples</label></div><div class=\"graph-layout\"><div class=\"graph-stage\"><svg id=\"ingredient-graph\" role=\"img\" aria-label=\"Graph of ingredients linked by shared recipes\"></svg></div><aside class=\"graph-info\" aria-live=\"polite\"><p class=\"quiet\">Hover or tap an ingredient to see what it is used with. Drag to move, scroll to zoom.</p></aside></div><ul class=\"graph-legend\" aria-label=\"Categories\"></ul></div><script id=\"graph-data\" type=\"application/json\">{data}</script><script src=\"/assets/ingredient-graph.js?v={}\" defer></script>",
        asset_version(INGREDIENT_GRAPH_JS)
    );
    let meta = seo::PageMeta::new(
        "Ingredient graph",
        "How the ingredients in Rik’s Cookbook connect: ingredients are linked when they share a recipe.",
        "/ingredients/graph",
    );
    Ok(public_page(&state, meta, &content))
}
