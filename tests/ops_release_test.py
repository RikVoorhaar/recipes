import hashlib
import importlib.machinery
import contextlib
import fcntl
import io
import json
import multiprocessing
import os
from pathlib import Path
import re
import shutil
import signal
import select
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


BASE = Path(__file__).resolve().parents[1]
ops = importlib.machinery.SourceFileLoader("release_ops", str(BASE / "deploy/bin/recipes-ops")).load_module()
ssh = importlib.machinery.SourceFileLoader("release_ssh", str(BASE / "deploy/bin/recipes-ssh")).load_module()


class ReleaseOperations(unittest.TestCase):
    def setup_selection(self, root):
        dotenv = root / ".env"
        old = ops.IMAGE + "@sha256:" + "b" * 64
        dotenv.write_text(f"# keep\nRECIPES_IMAGE={old}\nAPP__OPENROUTER_API_KEY=private-secret\n")
        return dotenv, old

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
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dotenv, old = self.setup_selection(root)
            with patch.object(ops, "ROOT", root), patch.object(ops, "DOTENV", dotenv), patch.object(
                ops, "backup", side_effect=ValueError("offline")
            ), patch.object(ops, "run") as run:
                with self.assertRaises(ValueError):
                    ops.deploy("sha256:" + "a" * 64)
                run.assert_not_called()
            self.assertIn(old, dotenv.read_text())
            self.assertFalse((root / "deploy-pending.json").exists())
        with patch.object(ops, "backup") as backup:
            with self.assertRaises(ValueError):
                ops.deploy("sha256:not-a-digest")
            backup.assert_not_called()

    def test_deploy_uses_fixed_image_after_backup_and_records_previous(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dotenv, old = self.setup_selection(root)
            calls = []
            with patch.object(ops, "ROOT", root), patch.object(ops, "DOTENV", dotenv), patch.object(
                ops, "backup", side_effect=lambda: calls.append("backup")
            ), patch.object(ops, "run", side_effect=lambda *a, **kw: calls.append((a, kw))):
                ops.main(["deploy", "sha256:" + "a" * 64])
            self.assertEqual(calls[0], "backup")
            self.assertEqual(calls[1][0], ("/usr/bin/docker", "pull", ops.IMAGE + "@sha256:" + "a" * 64))
            self.assertEqual(calls[2][0][-1], "recipes")
            self.assertEqual(calls[2][1]["env"]["RECIPES_IMAGE"], ops.IMAGE + "@sha256:" + "a" * 64)
            self.assertEqual((root / "previous-successful-image").read_text(), old + "\n")
            self.assertIn("RECIPES_IMAGE=" + ops.IMAGE + "@sha256:" + "a" * 64, dotenv.read_text())
            self.assertIn("APP__OPENROUTER_API_KEY=private-secret", dotenv.read_text())
            self.assertFalse((root / "deploy-pending.json").exists())

    def test_failed_health_does_not_claim_success(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dotenv, old = self.setup_selection(root)
            (root / "last-successful-image").write_text(old + "\n")
            with patch.object(ops, "ROOT", root), patch.object(ops, "DOTENV", dotenv), patch.object(ops, "backup"), patch.object(
                ops, "run", side_effect=[None, subprocess.CalledProcessError(1, "compose")]
            ):
                with self.assertRaises(subprocess.CalledProcessError):
                    ops.deploy("sha256:" + "a" * 64)
                with self.assertRaises(ValueError):
                    ops.deploy("sha256:" + "c" * 64)
            self.assertEqual((root / "last-successful-image").read_text(), old + "\n")
            self.assertFalse((root / "previous-successful-image").exists())
            self.assertIn("RECIPES_IMAGE=\n", dotenv.read_text())
            self.assertEqual(json.loads((root / "deploy-pending.json").read_text())["previous"], old)

    def test_pull_failure_leaves_selection_and_service_untouched(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dotenv, old = self.setup_selection(root)
            with patch.object(ops, "ROOT", root), patch.object(ops, "DOTENV", dotenv), patch.object(ops, "backup"), patch.object(
                ops, "run", side_effect=subprocess.CalledProcessError(1, "pull")
            ) as run:
                with self.assertRaises(subprocess.CalledProcessError):
                    ops.deploy("sha256:" + "a" * 64)
            self.assertEqual(run.call_count, 1)
            self.assertIn(old, dotenv.read_text())
            self.assertFalse((root / "deploy-pending.json").exists())

    def test_compose_selection_after_success_and_failure(self):
        if not shutil.which("docker"):
            self.skipTest("Docker Compose CLI unavailable")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dotenv, old = self.setup_selection(root)
            compose = root / "docker-compose.yml"
            compose.write_text("services:\n  recipes:\n    image: ${RECIPES_IMAGE:?missing image}\n")
            def selected():
                env = {key: value for key, value in os.environ.items() if key not in ("RECIPES_IMAGE", "COMPOSE_FILE", "COMPOSE_ENV_FILES")}
                return subprocess.run(["docker", "compose", "-f", str(compose), "config", "--images"], env=env, text=True, capture_output=True)
            with patch.object(ops, "ROOT", root), patch.object(ops, "DOTENV", dotenv), patch.object(ops, "backup"), patch.object(ops, "run"):
                ops.deploy("sha256:" + "a" * 64)
            self.assertEqual(selected().stdout.strip(), ops.IMAGE + "@sha256:" + "a" * 64)
            with patch.object(ops, "ROOT", root), patch.object(ops, "DOTENV", dotenv), patch.object(ops, "backup"), patch.object(
                ops, "run", side_effect=[None, subprocess.CalledProcessError(1, "compose")]
            ):
                with self.assertRaises(subprocess.CalledProcessError):
                    ops.deploy("sha256:" + "c" * 64)
            self.assertNotEqual(selected().returncode, 0)

    def test_restored_paths_survive_deploy_in_the_actual_compose_config(self):
        if not shutil.which("docker"):
            self.skipTest("Docker Compose CLI unavailable")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dotenv, _ = self.setup_selection(root)
            with dotenv.open("a") as stream:
                stream.write("RECIPES_DATABASE_PATH=/data/restore.sqlite3\nRECIPES_CONTENT_DIR=/data/restore-content\n")
            compose = root / "docker-compose.yml"
            shutil.copyfile(BASE / "deploy/docker-compose.yml", compose)
            with patch.object(ops, "ROOT", root), patch.object(ops, "DOTENV", dotenv), patch.object(ops, "COMPOSE", compose), patch.object(ops, "backup"), patch.object(ops, "run") as run:
                ops.deploy("sha256:" + "a" * 64)
            self.assertIn("--env-file", run.call_args.args)
            env = {key: value for key, value in os.environ.items() if key not in ("RECIPES_IMAGE", "RECIPES_DATABASE_PATH", "RECIPES_CONTENT_DIR", "COMPOSE_FILE", "COMPOSE_ENV_FILES")}
            result = subprocess.run(["docker", "compose", "--env-file", str(dotenv), "-f", str(compose), "config", "--format", "json"], env=env, text=True, capture_output=True, check=True)
            config = json.loads(result.stdout)["services"]["recipes"]
            self.assertEqual(config["environment"]["APP__DATABASE_PATH"], "/data/restore.sqlite3")
            self.assertEqual(config["environment"]["APP__CONTENT_DIR"], "/data/restore-content")
            self.assertEqual(config["image"], ops.IMAGE + "@sha256:" + "a" * 64)

    def test_private_subprocess_diagnostics_do_not_disclose_output(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            secret = "private-secret book-content"
            failure = subprocess.CalledProcessError(128, "git", stderr="Host key verification failed " + secret)
            output = io.StringIO()
            with patch.object(ops, "ROOT", root), patch.object(ops.subprocess, "run", side_effect=failure), contextlib.redirect_stderr(output), contextlib.redirect_stdout(output):
                with self.assertRaises(subprocess.CalledProcessError):
                    ops.run("/usr/bin/git", "clone")
            self.assertNotIn(secret, output.getvalue())
            log = (root / "operations.log").read_text()
            self.assertIn("stage=git-clone category=host-key status=128", log)
            self.assertNotIn(secret, log)
            self.assertEqual((root / "operations.log").stat().st_mode & 0o777, 0o600)

    def test_manifest_diagnostics_identify_source_and_reason_without_data(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            data = {"format_version": 3, "app_version": "private", "exported_at": "now",
                    "recipes": 0, "ingredients": 0, "files": {}}
            with patch.object(ops, "ROOT", root):
                for version, files, reason in [(4, {}, "unsupported-version"), (3, [], "invalid-files-type")]:
                    data.update(format_version=version, files=files)
                    (root / "manifest.json").write_text(json.dumps(data))
                    with self.assertRaisesRegex(ValueError, "unsupported manifest"):
                        ops.backup_manifest(root, "remote")
                    self.assertIn("stage=manifest-remote category=" + reason, (root / "operations.log").read_text())
                self.assertNotIn("private", (root / "operations.log").read_text())

    def test_invalid_backup_branch_fails_before_any_operation(self):
        for branch in ("-bad", "main:other", "x/../main", "x.lock", ""):
            with self.subTest(branch=branch), patch.object(ops, "BACKUP_BRANCH", branch), patch.object(ops, "run") as run:
                with self.assertRaisesRegex(ValueError, "invalid backup branch"):
                    ops.backup()
                run.assert_not_called()

    def test_failed_export_keeps_private_bounded_actionable_detail(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = io.StringIO()
            secret = "rcp_privatecredential"
            def fail_export(*args, **kwargs):
                kwargs["stderr"].write(
                    "unknown image read failure: /data/content/missing.jpg\n"
                    f"Authorization: Bearer {secret}\n" + "x" * 9000
                )
                raise subprocess.CalledProcessError(1, "docker")
            args = ("/usr/bin/docker", "exec", "recipes", "/app/recipe-app", "export", "--dest", "/export/book")
            with patch.object(ops, "ROOT", root), patch.object(ops.subprocess, "run", side_effect=fail_export), contextlib.redirect_stderr(output), contextlib.redirect_stdout(output):
                with self.assertRaises(subprocess.CalledProcessError):
                    ops.run(*args)
            private = root / ops.EXPORT_DIAGNOSTIC
            detail = private.read_text()
            self.assertIn("unknown image read failure: /data/content/missing.jpg", detail)
            self.assertNotIn(secret, detail)
            self.assertNotIn("Authorization", detail)
            self.assertLessEqual(len(detail.encode()), 8193)
            self.assertEqual(private.stat().st_mode & 0o777, 0o600)
            self.assertEqual(output.getvalue(), "")
            with patch.object(ops, "ROOT", root), patch.object(ops.subprocess, "run", return_value=subprocess.CompletedProcess(args, 0)):
                ops.run(*args)
            self.assertFalse(private.exists())

    def test_expired_export_diagnostic_is_removed_on_next_operation(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            private = root / ops.EXPORT_DIAGNOSTIC
            private.write_text("old diagnostic")
            os.utime(private, (1, 1))
            with patch.object(ops, "ROOT", root), patch.object(ops, "backup"):
                ops.main(["backup"])
            self.assertFalse(private.exists())

    def test_pending_deployment_blocks_scheduled_backup(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "deploy-pending.json").write_text("{}")
            with patch.object(ops, "ROOT", root), patch.object(ops, "backup") as backup:
                with self.assertRaises(ValueError):
                    ops.main(["backup"])
                backup.assert_not_called()
                (root / "deploy-pending.json").unlink()
                (root / "deploy-pending.json").symlink_to(root / "missing")
                with self.assertRaises(ValueError):
                    ops.main(["backup"])
                backup.assert_not_called()

    def test_persistence_failure_stays_fail_closed_until_operator_recovery(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dotenv, old = self.setup_selection(root)
            write = ops.atomic_write
            def fail_selection(path, data):
                if path == dotenv and "sha256:" + "a" * 64 in data:
                    raise OSError("simulated disk failure")
                write(path, data)
            with patch.object(ops, "ROOT", root), patch.object(ops, "DOTENV", dotenv), patch.object(ops, "backup"), patch.object(ops, "run"), patch.object(ops, "atomic_write", side_effect=fail_selection):
                with self.assertRaises(OSError):
                    ops.deploy("sha256:" + "a" * 64)
                self.assertIn("RECIPES_IMAGE=\n", dotenv.read_text())
                self.assertTrue((root / "deploy-pending.json").exists())
                with self.assertRaises(ValueError):
                    ops.deploy("sha256:" + "c" * 64)
            # The operator has assessed migration compatibility, selected a digest,
            # checked health, then explicitly cleared the recovery marker.
            dotenv.write_text(dotenv.read_text().replace("RECIPES_IMAGE=\n", f"RECIPES_IMAGE={old}\n"))
            (root / "deploy-pending.json").unlink()
            with patch.object(ops, "ROOT", root), patch.object(ops, "DOTENV", dotenv), patch.object(ops, "backup"), patch.object(ops, "run"):
                ops.deploy("sha256:" + "c" * 64)
            self.assertIn("sha256:" + "c" * 64, dotenv.read_text())

    def test_rejects_manifest_traversal_and_bad_checksum(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            data = {"format_version": 1, "app_version": "1", "exported_at": "now", "recipes": 0, "ingredients": 0}
            (root / "ingredients.yaml").write_text("content")
            for version in (1, 2, 3):
                data["format_version"] = version
                data["files"] = {"ingredients.yaml": hashlib.sha256(b"content").hexdigest()}
                (root / "manifest.json").write_text(json.dumps(data))
                self.assertEqual(ops.manifest(root)["format_version"], version)
                for name, digest in [("../secret", "0" * 64), ("ingredients.yaml", "0" * 64)]:
                    with self.subTest(version=version, name=name):
                        data["files"] = {name: digest}
                        (root / "manifest.json").write_text(json.dumps(data))
                        with self.assertRaises(ValueError):
                            ops.manifest(root)
            for version in (0, 4, True, 2.0, "2"):
                with self.subTest(invalid_version=repr(version)):
                    data.update(format_version=version, files={})
                    (root / "manifest.json").write_text(json.dumps(data))
                    with self.assertRaisesRegex(ValueError, "unsupported manifest"):
                        ops.manifest(root)

    def test_current_export_format_is_accepted_by_host_helper(self):
        source = (BASE / "recipe-app/src/book_archive.rs").read_text()
        versions = re.findall(r"^const CURRENT_FORMAT_VERSION: u32 = (\d+);$", source, re.MULTILINE)
        self.assertEqual(len(versions), 1, "export format constant missing or ambiguous")
        self.assertRegex(source, r"format_version:\s*CURRENT_FORMAT_VERSION\s*,")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            content = b"ingredients: []\n"
            (root / "ingredients.yaml").write_bytes(content)
            data = {"format_version": int(versions[0]), "app_version": "test", "exported_at": "test",
                    "recipes": 0, "ingredients": 0,
                    "files": {"ingredients.yaml": hashlib.sha256(content).hexdigest()}}
            (root / "manifest.json").write_text(json.dumps(data))
            self.assertEqual(ops.manifest(root)["format_version"], int(versions[0]))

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

    def test_killed_deploy_parent_does_not_release_live_compose_lock(self):
        ctx = multiprocessing.get_context("fork")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dotenv, _ = self.setup_selection(root)
            fifo = root / "ready"
            ack = root / "ack"
            os.mkfifo(fifo)
            os.mkfifo(ack)
            child_pid = None
            lock_waiter = None
            def deployment():
                real_run = ops.run
                def fake_run(*args, **kwargs):
                    if args[1:2] == ("pull",):
                        return None
                    if args[1:2] == ("compose",):
                        code = (
                            "import os,signal,sys\n"
                            "def report(*_):\n"
                            " os.write(2,b'private progress\\n')\n"
                            " open(sys.argv[2], 'w').write('ok')\n"
                            "signal.signal(signal.SIGUSR1,report)\n"
                            "open(sys.argv[1], 'w').write(str(os.getpid()))\n"
                            "while True: signal.pause()\n"
                        )
                        return real_run(sys.executable, "-c", code, str(fifo), str(ack))
                    raise AssertionError(args)
                with patch.object(ops, "ROOT", root), patch.object(ops, "DOTENV", dotenv), patch.object(ops, "backup"), patch.object(ops, "run", side_effect=fake_run):
                    ops.main(["deploy", "sha256:" + "a" * 64])
            parent = ctx.Process(target=deployment)
            ready_fd = os.open(fifo, os.O_RDONLY | os.O_NONBLOCK)
            ack_fd = os.open(ack, os.O_RDONLY | os.O_NONBLOCK)
            try:
                parent.start()
                self.assertTrue(select.select([ready_fd], [], [], 5)[0], "replacement did not start")
                child_pid = int(os.read(ready_fd, 128))
                parent.kill()
                parent.join(5)
                self.assertEqual(parent.exitcode, -signal.SIGKILL)
                os.kill(child_pid, signal.SIGUSR1)
                self.assertTrue(select.select([ack_fd], [], [], 5)[0], "replacement lost stderr after interruption")
                self.assertEqual(os.read(ack_fd, 2), b"ok")
                with (root / "operations.lock").open("w") as other:
                    with self.assertRaises(BlockingIOError):
                        fcntl.flock(other, fcntl.LOCK_EX | fcntl.LOCK_NB)
                acquired = ctx.Event()
                def wait_for_lock():
                    with (root / "operations.lock").open("w") as lock:
                        fcntl.flock(lock, fcntl.LOCK_EX)
                        acquired.set()
                lock_waiter = ctx.Process(target=wait_for_lock)
                lock_waiter.start()
                self.assertFalse(acquired.wait(0.2))
                os.kill(child_pid, signal.SIGTERM)
                child_pid = None
                self.assertTrue(acquired.wait(5))
                lock_waiter.join(5)
                self.assertEqual(lock_waiter.exitcode, 0)
                self.assertTrue((root / "deploy-pending.json").exists())
            finally:
                os.close(ready_fd)
                os.close(ack_fd)
                if child_pid:
                    os.kill(child_pid, signal.SIGKILL)
                if parent.is_alive():
                    parent.kill()
                parent.join(5)
                if lock_waiter and lock_waiter.is_alive():
                    lock_waiter.kill()
                    lock_waiter.join(5)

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
            subprocess.run(["git", "-C", str(seed), "push", "origin", "main:refs/heads/dev-test"], check=True, capture_output=True)
            main_head = subprocess.check_output(["git", "--git-dir", str(bare), "rev-parse", "main"])
            state = {"data": b"ingredients: []\n", "timestamp": "one", "format_version": 1}
            real_run = ops.run

            def fake_run(*args, **kwargs):
                if args[:2] == ("/usr/bin/docker", "inspect"):
                    return "true\n"
                if args[:2] == ("/usr/bin/docker", "exec"):
                    folder = root / "host/export" / args[-1].split("/")[-2] / "book"
                    folder.mkdir()
                    (folder / "ingredients.yaml").write_bytes(state["data"])
                    (folder / "manifest.json").write_text(json.dumps({
                        "format_version": state["format_version"], "app_version": "1", "exported_at": state["timestamp"],
                        "recipes": 0, "ingredients": 0,
                        "files": {"ingredients.yaml": hashlib.sha256(state["data"]).hexdigest()},
                    }))
                    return
                args = tuple(str(bare) if arg == ops.REMOTE else arg for arg in args)
                return real_run(*args, **kwargs)

            def head():
                return subprocess.check_output(["git", "--git-dir", str(bare), "rev-parse", "dev-test"]).strip()

            with patch.object(ops, "ROOT", root / "host"), patch.object(ops, "BACKUP_BRANCH", "dev-test"), patch.object(ops, "run", side_effect=fake_run), patch.object(ops.os, "chown"):
                ops.main(["backup"])
                first = head()
                state["timestamp"] = "two"
                ops.main(["backup"])
                self.assertEqual(head(), first)
                state["format_version"] = 3
                ops.main(["backup"])
                upgrade = head()
                self.assertNotEqual(upgrade, first)
                state["timestamp"] = "three"
                ops.main(["backup"])
                self.assertEqual(head(), upgrade)
                state["data"] = b"ingredients: [changed]\n"
                ops.main(["backup"])
                changed = head()
                self.assertNotEqual(changed, upgrade)
                state["format_version"] = 1
                state["data"] = b"ingredients: []\n"
                with self.assertRaisesRegex(ValueError, "backup format downgrade"):
                    ops.main(["backup"])
                self.assertEqual(head(), changed)
            self.assertEqual(subprocess.check_output(["git", "--git-dir", str(bare), "rev-parse", "main"]), main_head)
            self.assertEqual(subprocess.check_output(["git", "--git-dir", str(bare), "show", "dev-test:unrelated"]), b"keep")
            self.assertEqual(subprocess.check_output(["git", "--git-dir", str(bare), "show", "dev-test:book/current/ingredients.yaml"]), b"ingredients: [changed]\n")
            manifest = subprocess.check_output(["git", "--git-dir", str(bare), "show", "dev-test:book/current/manifest.json"])
            self.assertEqual(json.loads(manifest)["format_version"], 3)


if __name__ == "__main__":
    unittest.main()
