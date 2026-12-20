-- 1 marks an ingredient that cooks buy and count in pieces (onion, egg, garlic
-- clove), so a weight-only amount should be accompanied by a natural-unit note.
-- Existing ingredients default to 0 (not countable); set the flag with the
-- set_ingredient_countable MCP tool.
ALTER TABLE ingredients ADD COLUMN countable INTEGER NOT NULL DEFAULT 0 CHECK (countable IN (0, 1));
