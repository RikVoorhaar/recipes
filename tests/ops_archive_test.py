import importlib.util
import io
import hashlib
import json
from pathlib import Path
import tarfile
import tempfile
import subprocess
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
        self.write(original)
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
            [("parent", b"x"), ("parent/child", b"y")],
        ]:
            with self.subTest(entries=entries):
                archive(self.tar, entries)
                with self.assertRaises(ValueError):
                    module.apply(self.repo, self.tar)
        self.assertFalse((self.root / "escape").exists())

    def test_application_failure_does_not_change_checkout(self):
        self.write([("manifest.json", manifest("one")), ("keep", b"old")])
        current = self.repo / "book/current"
        (current / "unowned").write_bytes(b"untouched")
        before = {p.relative_to(current): p.read_bytes() for p in current.rglob("*") if p.is_file()}
        archive(self.tar, [("manifest.json", manifest("two")), ("unowned", b"overwrite")])
        with self.assertRaises(ValueError):
            module.apply(self.repo, self.tar)
        after = {p.relative_to(current): p.read_bytes() for p in current.rglob("*") if p.is_file()}
        self.assertEqual(before, after)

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

    def test_one_time_migration_checks_hashes_and_preserves_unrelated(self):
        current = self.repo / "book/current"
        current.mkdir(parents=True)
        (current / "old").write_bytes(b"old")
        (current / "unrelated").write_bytes(b"keep")
        legacy = {"format_version": 3, "files": {"old": hashlib.sha256(b"old").hexdigest()}}
        (current / "manifest.json").write_text(json.dumps(legacy))
        command = ["python3", "scripts/migrate_backup_index.py", str(self.repo)]
        subprocess.run(command, check=True, capture_output=True)
        self.assertEqual(json.loads((current / module.INDEX).read_text()), ["manifest.json", "old"])
        self.write([("manifest.json", manifest("next")), ("new", b"new")])
        self.assertFalse((current / "old").exists())
        self.assertEqual((current / "unrelated").read_bytes(), b"keep")
        self.assertNotEqual(subprocess.run(command, capture_output=True).returncode, 0)

    def test_one_time_migration_rejects_bad_hash_without_writing_index(self):
        current = self.repo / "book/current"
        current.mkdir(parents=True)
        (current / "old").write_bytes(b"old")
        (current / "manifest.json").write_text(json.dumps({"files": {"old": "0" * 64}}))
        result = subprocess.run(["python3", "scripts/migrate_backup_index.py", str(self.repo)], capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((current / module.INDEX).exists())
        self.assertEqual((current / "old").read_bytes(), b"old")


if __name__ == "__main__":
    unittest.main()
