import hashlib
import io
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest


class IntegrityTest(unittest.TestCase):
    def test_both_monitor_paths_require_2xx(self):
        for path in [".github/actions/book-backup/action.yml", ".github/workflows/backup.yml"]:
            text = Path(path).read_text()
            start = text.index("if ! status=$(printf 'url")
            end = text.index("\n", text.index("fi", text.index("exit 1", start)))
            block = text[start:end]
            with tempfile.TemporaryDirectory() as tmp:
                curl = Path(tmp) / "curl"
                curl.write_text("#!/bin/sh\nprintf '%s' \"$FAKE_STATUS\"\n")
                curl.chmod(0o755)
                for status, success in [("200", True), ("204", True), ("302", False), ("500", False)]:
                    result = subprocess.run(
                        ["bash", "-c", block],
                        env={**os.environ, "PATH": f"{tmp}:{os.environ['PATH']}",
                             "FAKE_STATUS": status, "MONITOR_URL": "https://example.test"},
                        capture_output=True,
                    )
                    self.assertEqual(result.returncode == 0, success, (path, status, result.stderr))

    def test_bad_transport_never_changes_checkout(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / "repo"
            repo.mkdir()
            archive = root / "archive"
            headers = root / "headers"

            def make_archive():
                with tarfile.open(archive, "w") as tar:
                    for name, data in [("manifest.json", b"opaque"), ("owned", b"original")]:
                        info = tarfile.TarInfo(name)
                        info.size = len(data)
                        tar.addfile(info, io.BytesIO(data))

            def set_headers(data, status="200 OK", digest=None, length=None):
                headers.write_text(
                    f"HTTP/1.1 {status}\r\nContent-Length: {len(data) if length is None else length}\r\n"
                    f"X-Backup-Sha256: {digest or hashlib.sha256(data).hexdigest()}\r\n\r\n"
                )

            def run():
                return subprocess.run(
                    ["python3", "scripts/apply_book_archive.py", str(repo), str(archive), str(headers)],
                    capture_output=True,
                )

            make_archive()
            original = archive.read_bytes()
            set_headers(original)
            self.assertEqual(run().returncode, 0)
            current = repo / "book/current"
            before = {p.relative_to(current): p.read_bytes() for p in current.rglob("*") if p.is_file()}
            # The first member is intact and tarfile accepts this at a member boundary.
            archive.write_bytes(original[:1024])
            with tarfile.open(archive) as truncated:
                self.assertTrue(truncated.getmembers())
            self.assertNotEqual(run().returncode, 0)
            set_headers(archive.read_bytes(), digest=hashlib.sha256(original).hexdigest())
            self.assertNotEqual(run().returncode, 0)
            archive.write_bytes(original)
            set_headers(original, status="302 Found")
            self.assertNotEqual(run().returncode, 0)
            self.assertEqual(before, {p.relative_to(current): p.read_bytes() for p in current.rglob("*") if p.is_file()})


if __name__ == "__main__":
    unittest.main()
