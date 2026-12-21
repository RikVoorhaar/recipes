-- Shopping categories for the ingredient overview and graph. An ingredient can
-- belong to more than one (almond flour: baking and nuts & seeds). Categories
-- are keys from the fixed list in `ingredient_categories.rs`; an ingredient
-- without a row is shown as uncategorized.
CREATE TABLE ingredient_categories (
    ingredient_id TEXT NOT NULL REFERENCES ingredients(id),
    category TEXT NOT NULL,
    PRIMARY KEY (ingredient_id, category)
);
