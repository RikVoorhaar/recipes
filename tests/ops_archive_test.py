import importlib.util
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("apply_book", "scripts/apply_book_archive.py")
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


def archive(path, entries):
    with tarfile.open(path, "w") as out:
        for name, value in entries:
            info = tarfile.TarInfo(name)
            if value is None:
                info.type = tarfile.SYMTYPE
                info.linkname = "../escape"
                out.addfile(info)
            else:
                info.size = len(value)
                out.addfile(info, io.BytesIO(value))


def manifest(timestamp, version=2):
    return json.dumps({"format_version": version, "app_version": timestamp,
                       "exported_at": timestamp, "arbitrary": 1}).encode()


class ArchiveTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.repo = self.root / "repo"
        self.repo.mkdir()
        self.tar = self.root / "book.tar"

    def write(self, entries):
        archive(self.tar, entries)
        module.apply(self.repo, self.tar)

    def test_change_no_change_remove_and_format_upgrade(self):
        original = [("./manifest.json", manifest("one")), ("./recipes/a", b"one")]
        self.write(original)
        current = self.repo / "book/current"
        (current / "unrelated").write_text("keep")
        self.write([("./manifest.json", manifest("two")), ("./recipes/a", b"one")])
        self.assertEqual((current / "manifest.json").read_bytes(), manifest("one"))
        self.write([("./manifest.json", manifest("three", 99)), ("./new-format", b"two")])
        self.assertFalse((current / "recipes/a").exists())
        self.assertEqual((current / "unrelated").read_text(), "keep")
        self.assertEqual((current / "new-format").read_bytes(), b"two")
        self.assertEqual((current / "manifest.json").read_bytes(), manifest("three", 99))

    def test_reject_unsafe_and_duplicate_entries(self):
        for entries in [
            [("../escape", b"x")],
            [("/absolute", b"x")],
            [("./foo", b"x"), ("foo", b"x")],
            [("./link", None)],
            [(".backup-files.json", b"x")],
            [(".git/config", b"x")],
        ]:
            with self.subTest(entries=entries):
                archive(self.tar, entries)
                with self.assertRaises(ValueError):
                    module.apply(self.repo, self.tar)
        self.assertFalse((self.root / "escape").exists())

    def test_reject_unowned_and_symlink(self):
        current = self.repo / "book/current"
        current.mkdir(parents=True)
        (current / "manifest.json").write_text("unowned")
        archive(self.tar, [("manifest.json", manifest("one"))])
        with self.assertRaises(ValueError):
            module.apply(self.repo, self.tar)
        self.assertEqual((current / "manifest.json").read_text(), "unowned")
        (current / "manifest.json").unlink()
        (current / "manifest.json").symlink_to(self.root / "outside")
        with self.assertRaises(ValueError):
            module.apply(self.repo, self.tar)

    def test_archive_limit(self):
        archive(self.tar, [("manifest.json", b"12345")])
        old = module.MAX_BYTES
        module.MAX_BYTES = 4
        try:
            with self.assertRaises(ValueError):
                module.apply(self.repo, self.tar)
        finally:
            module.MAX_BYTES = old


if __name__ == "__main__":
    unittest.main()
