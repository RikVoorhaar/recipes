import importlib.util
import sqlite3
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("check_diesel_schema", ROOT / "scripts/check_diesel_schema.py")
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)


class SchemaCheckTest(unittest.TestCase):
    def test_detects_column_drift(self):
        schema = "diesel::table! { example (id) { id -> Text, value -> Text, } }"
        with sqlite3.connect(":memory:") as db:
            db.execute("CREATE TABLE example(id TEXT NOT NULL PRIMARY KEY, value TEXT NOT NULL)")
            self.assertEqual(checker.check(schema, db), [])
            db.execute("ALTER TABLE example ADD COLUMN extra TEXT")
            self.assertTrue(checker.check(schema, db))

    def test_detects_type_and_nullability_drift(self):
        schema = "diesel::table! { example (id) { id -> Text, value -> Text, } }"
        with sqlite3.connect(":memory:") as db:
            db.execute("CREATE TABLE example(id TEXT NOT NULL PRIMARY KEY, value INTEGER)")
            self.assertTrue(checker.check(schema, db))


if __name__ == "__main__":
    unittest.main()
