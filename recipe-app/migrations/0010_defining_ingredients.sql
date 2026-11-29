-- NULL means not reviewed; an empty array means reviewed with no defining ingredient.
ALTER TABLE recipe_revisions ADD COLUMN defining_ingredients TEXT;
