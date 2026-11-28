import hashlib
import importlib.machinery
import json
import multiprocessing
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch


BASE = Path(__file__).resolve().parents[1]
ops = importlib.machinery.SourceFileLoader("release_ops", str(BASE / "deploy/bin/recipes-ops")).load_module()
ssh = importlib.machinery.SourceFileLoader("release_ssh", str(BASE / "deploy/bin/recipes-ssh")).load_module()


class ReleaseOperations(unittest.TestCase):
    def test_forced_command_modes_and_injection(self):
        digest = "sha256:" + "a" * 64
        for mode, command, allowed in [
            ("backup", "backup", True),
            ("backup", "deploy " + digest, False),
            ("deploy", "backup", False),
            ("deploy", "deploy " + digest, True),
            ("deploy", "deploy " + digest + "; id", False),
            ("deploy", "deploy sha256:" + "A" * 64, False),
            ("unknown", "backup", False),
        ]:
            with self.subTest(mode=mode, command=command):
                with patch.object(ssh.sys, "argv", ["recipes-ssh", mode]), patch.dict(
                    os.environ, {"SSH_ORIGINAL_COMMAND": command}
                ), patch.object(ssh.subprocess, "call", return_value=0) as call:
                    self.assertEqual(ssh.main(), 0 if allowed else 1)
                    self.assertEqual(call.called, allowed)

    def test_failed_backup_never_replaces_service(self):
        with patch.object(ops, "backup", side_effect=ValueError("offline")), patch.object(ops, "run") as run:
            with self.assertRaises(ValueError):
                ops.deploy("sha256:" + "a" * 64)
            run.assert_not_called()
        with patch.object(ops, "backup") as backup:
            with self.assertRaises(ValueError):
                ops.deploy("sha256:not-a-digest")
            backup.assert_not_called()

    def test_deploy_uses_fixed_image_after_backup_and_records_previous(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            last = root / "last-successful-image"
            last.write_text("old image\n")
            calls = []
            with patch.object(ops, "ROOT", root), patch.object(
                ops, "backup", side_effect=lambda: calls.append("backup")
            ), patch.object(ops, "run", side_effect=lambda *a, **kw: calls.append((a, kw))):
                ops.main(["deploy", "sha256:" + "a" * 64])
            self.assertEqual(calls[0], "backup")
            self.assertEqual(calls[1][0], ("/usr/bin/docker", "pull", ops.IMAGE + "@sha256:" + "a" * 64))
            self.assertEqual(calls[2][0][-1], "recipes")
            self.assertEqual(calls[2][1]["env"]["RECIPES_IMAGE"], ops.IMAGE + "@sha256:" + "a" * 64)
            self.assertEqual((root / "previous-successful-image").read_text(), "old image\n")

    def test_failed_health_does_not_claim_success(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "last-successful-image").write_text("old image\n")
            with patch.object(ops, "ROOT", root), patch.object(ops, "backup"), patch.object(
                ops, "run", side_effect=[None, subprocess.CalledProcessError(1, "compose")]
            ):
                with self.assertRaises(subprocess.CalledProcessError):
                    ops.deploy("sha256:" + "a" * 64)
            self.assertEqual((root / "last-successful-image").read_text(), "old image\n")
            self.assertFalse((root / "previous-successful-image").exists())

    def test_rejects_manifest_traversal_and_bad_checksum(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            data = {"format_version": 1, "app_version": "1", "exported_at": "now", "recipes": 0, "ingredients": 0}
            for name, digest in [("../secret", "0" * 64), ("ingredients.yaml", "0" * 64)]:
                data["files"] = {name: digest}
                (root / "manifest.json").write_text(json.dumps(data))
                (root / "ingredients.yaml").write_text("content")
                with self.assertRaises(ValueError):
                    ops.manifest(root)

    def test_backup_and_deploy_share_host_lock(self):
        ctx = multiprocessing.get_context("fork")
        entered, release, second = ctx.Event(), ctx.Event(), ctx.Event()
        with tempfile.TemporaryDirectory() as tmp:
            def first_operation():
                entered.set()
                if not release.wait(5):
                    raise RuntimeError("test timed out")

            def worker(mode, operation):
                with patch.object(ops, "ROOT", Path(tmp)), patch.object(ops, mode, side_effect=operation):
                    ops.main(["backup"] if mode == "backup" else ["deploy", "sha256:" + "a" * 64])

            first = ctx.Process(target=worker, args=("backup", first_operation))
            other = ctx.Process(target=worker, args=("deploy", lambda digest: second.set()))
            first.start()
            try:
                self.assertTrue(entered.wait(5))
                other.start()
                self.assertFalse(second.wait(0.3))
                release.set()
                self.assertTrue(second.wait(5))
                other.join(5)
                self.assertEqual(other.exitcode, 0)
            finally:
                release.set()
                first.join(5)
            self.assertEqual(first.exitcode, 0)

    def test_local_backup_commits_only_meaningful_changes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bare = root / "remote.git"
            seed = root / "seed"
            subprocess.run(["git", "init", "--bare", "--initial-branch=main", str(bare)], check=True, capture_output=True)
            subprocess.run(["git", "init", "--initial-branch=main", str(seed)], check=True, capture_output=True)
            (seed / "unrelated").write_text("keep")
            for args in (["add", "."], ["-c", "user.name=test", "-c", "user.email=test@localhost", "commit", "-m", "init"], ["remote", "add", "origin", str(bare)], ["push", "origin", "main"]):
                subprocess.run(["git", "-C", str(seed), *args], check=True, capture_output=True)
            state = {"data": b"ingredients: []\n", "timestamp": "one"}
            real_run = ops.run

            def fake_run(*args, **kwargs):
                if args[:2] == ("/usr/bin/docker", "inspect"):
                    return "true\n"
                if args[:2] == ("/usr/bin/docker", "exec"):
                    folder = root / "host/export" / args[-1].split("/")[-2] / "book"
                    folder.mkdir()
                    (folder / "ingredients.yaml").write_bytes(state["data"])
                    (folder / "manifest.json").write_text(json.dumps({
                        "format_version": 1, "app_version": "1", "exported_at": state["timestamp"],
                        "recipes": 0, "ingredients": 0,
                        "files": {"ingredients.yaml": hashlib.sha256(state["data"]).hexdigest()},
                    }))
                    return
                args = tuple(str(bare) if arg == ops.REMOTE else arg for arg in args)
                return real_run(*args, **kwargs)

            def head():
                return subprocess.check_output(["git", "--git-dir", str(bare), "rev-parse", "main"]).strip()

            with patch.object(ops, "ROOT", root / "host"), patch.object(ops, "run", side_effect=fake_run), patch.object(ops.os, "chown"):
                ops.main(["backup"])
                first = head()
                state["timestamp"] = "two"
                ops.main(["backup"])
                self.assertEqual(head(), first)
                state["data"] = b"ingredients: [changed]\n"
                ops.main(["backup"])
                self.assertNotEqual(head(), first)
            self.assertEqual(subprocess.check_output(["git", "--git-dir", str(bare), "show", "main:unrelated"]), b"keep")
            self.assertEqual(subprocess.check_output(["git", "--git-dir", str(bare), "show", "main:book/current/ingredients.yaml"]), state["data"])


if __name__ == "__main__":
    unittest.main()
