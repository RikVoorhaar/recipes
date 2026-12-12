import importlib.util
import json
import pathlib
import sqlite3
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "scripts" / "worker_import.py"
spec = importlib.util.spec_from_file_location("worker_import", SCRIPT)
worker_import = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker_import)


class WorkerImportTest(unittest.TestCase):
    def test_quote_handles_sql_literals(self):
        self.assertEqual(worker_import.quote(None), "NULL")
        self.assertEqual(worker_import.quote(b"\x00\xff"), "X'00ff'")
        self.assertEqual(worker_import.quote("it's"), "'it''s'")
        self.assertEqual(worker_import.quote(float("nan")), "NULL")
        self.assertEqual(worker_import.quote(True), "1")
        with self.assertRaises(ValueError):
            worker_import.quote("bad\x00text")

    def test_image_discovery_supports_flat_and_nested_layouts(self):
        with tempfile.TemporaryDirectory() as root:
            root = pathlib.Path(root)
            (root / "img_flat").write_bytes(b"a")
            (root / "images").mkdir()
            (root / "images" / "img_nested.jpg").write_bytes(b"b")
            (root / "dimg_draft.jpeg").write_bytes(b"c")
            (root / ".cache").mkdir()
            (root / ".cache" / "img_ignored").write_bytes(b"d")
            (root / "recipes").mkdir()
            (root / "recipes" / "one.cook").write_text("x")
            found = {reference: path for reference, path in worker_import.image_files(root)}
            self.assertEqual(set(found), {"img_flat", "img_nested", "dimg_draft"})
            self.assertEqual(found["img_flat"], root / "img_flat")

    def test_bad_image_filename_is_rejected(self):
        with tempfile.TemporaryDirectory() as root:
            pathlib.Path(root, "img_bad!.jpg").write_bytes(b"x")
            with self.assertRaises(SystemExit):
                list(worker_import.image_files(root))

    def test_export_caps_statements_per_chunk(self):
        with tempfile.TemporaryDirectory() as root:
            root = pathlib.Path(root)
            database = root / "book.sqlite"
            connection = sqlite3.connect(database)
            for table in worker_import.TABLES:
                columns = "key TEXT, value TEXT" if table == "app_metadata" else "id TEXT"
                connection.execute(f'CREATE TABLE "{table}" ({columns})')
            connection.executemany(
                "INSERT INTO app_metadata(key,value) VALUES(?,?)",
                [(f"k{index}", "value") for index in range(5001)],
            )
            connection.commit()
            connection.close()
            output = root / "out"
            worker_import.export(database, output, chunk_bytes=10**9)
            manifest = json.loads((output / "manifest.json").read_text())
            self.assertEqual(manifest["chunks"], 2)
            self.assertNotIn("app_metadata", manifest["tables"])
            self.assertEqual(manifest["tables"]["api_tokens"], 0)
            for chunk in manifest["files"]:
                statements = json.loads((output / chunk["file"]).read_text())
                self.assertLessEqual(len(statements), worker_import.MAX_STATEMENTS)

    def test_oversized_single_statement_is_rejected(self):
        with tempfile.TemporaryDirectory() as root:
            root = pathlib.Path(root)
            database = root / "book.sqlite"
            connection = sqlite3.connect(database)
            for table in worker_import.TABLES:
                columns = "key TEXT, value TEXT" if table == "app_metadata" else "id TEXT"
                connection.execute(f'CREATE TABLE "{table}" ({columns})')
            connection.execute(
                "INSERT INTO app_metadata(key,value) VALUES('huge',?)",
                ("x" * (worker_import.MAX_STATEMENT_BYTES + 1),),
            )
            connection.commit()
            connection.close()
            with self.assertRaises(SystemExit):
                worker_import.export(database, root / "out", chunk_bytes=10**9)


if __name__ == "__main__":
    unittest.main()