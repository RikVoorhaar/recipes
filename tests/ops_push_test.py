import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path("scripts/push_book_backup.sh").resolve()


def git(repo, *args):
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True)


class PushBackupTest(unittest.TestCase):
    def test_change_no_change_and_conflicts_on_test_branch(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            remote = root / "remote.git"
            subprocess.run(["git", "init", "--bare", "--initial-branch=main", str(remote)], check=True, capture_output=True)
            seed = root / "seed"
            subprocess.run(["git", "init", "--initial-branch=main", str(seed)], check=True, capture_output=True)
            (seed / "book/current").mkdir(parents=True)
            (seed / "book/current/data").write_text("one")
            git(seed, "add", ".")
            git(seed, "-c", "user.name=test", "-c", "user.email=test@example.com", "commit", "-m", "seed")
            git(seed, "remote", "add", "origin", str(remote))
            git(seed, "push", "origin", "main")
            git(seed, "checkout", "-b", "development")
            git(seed, "push", "origin", "development")
            work = root / "work"
            subprocess.run(["git", "clone", "--branch", "development", str(remote), str(work)], check=True, capture_output=True)
            env = {**os.environ, "BRANCH": "development"}
            run = lambda: subprocess.run(["bash", str(SCRIPT)], cwd=work, env=env, capture_output=True, text=True)
            self.assertEqual(run().returncode, 0)
            (work / "book/current/data").write_text("two")
            self.assertEqual(run().returncode, 0)
            self.assertEqual(run().returncode, 0)
            git(seed, "fetch", "origin", "development")
            git(seed, "merge", "--ff-only", "origin/development")
            (seed / "unrelated").write_text("keep")
            git(seed, "add", ".")
            git(seed, "-c", "user.name=test", "-c", "user.email=test@example.com", "commit", "-m", "advance")
            git(seed, "push", "origin", "development")
            self.assertNotEqual(run().returncode, 0)  # stale no-change
            (work / "book/current/data").write_text("three")
            self.assertNotEqual(run().returncode, 0)  # non-fast-forward push
            self.assertEqual(git(seed, "show", "origin/development:unrelated").stdout, "keep")
            self.assertEqual(git(seed, "show", "origin/main:book/current/data").stdout, "one")
