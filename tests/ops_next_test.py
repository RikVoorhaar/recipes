import importlib.machinery
import contextlib
import io
import json
import multiprocessing
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

ops = importlib.machinery.SourceFileLoader("ops_next", "deploy/bin/recipes-ops-next").load_module()
ssh = importlib.machinery.SourceFileLoader("ssh_next", "deploy/bin/recipes-ssh-next").load_module()


def check():
    output = io.StringIO()
    with contextlib.redirect_stdout(output):
        ops.main(["check"])
    return output.getvalue().strip()


class NextHelperTest(unittest.TestCase):
    def test_deploy_and_failed_health_remain_fail_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dotenv = root / ".env"
            old = ops.IMAGE + "@sha256:" + "b" * 64
            dotenv.write_text("RECIPES_IMAGE=" + old + "\nAPP__BACKUP_TOKEN=secret\n")
            with patch.object(ops, "ROOT", root), patch.object(ops, "DOTENV", dotenv), patch.object(
                ops, "run", side_effect=[None, subprocess.CalledProcessError(1, "compose")]
             ):
                generation = check()
                with self.assertRaises(subprocess.CalledProcessError):
                    ops.main(["deploy-v3", "sha256:" + "a" * 64, generation])
                with self.assertRaises(ValueError):
                    check()
            self.assertIn("RECIPES_IMAGE=\n", dotenv.read_text())
            self.assertIn("APP__BACKUP_TOKEN=secret", dotenv.read_text())
            self.assertEqual(json.loads((root / "deploy-pending.json").read_text())["previous"], old)

    def test_only_fixed_deploy_digest_accepted(self):
        for args in (["backup"], ["deploy", "sha256:" + "a" * 64],
                     ["deploy-v2", "sha256:" + "a" * 64, "b" * 64],
                     ["deploy-v3", "sha256:" + "a" * 63],
                     ["deploy-v3", "sha256:" + "a" * 64 + ";id"]):
            with self.subTest(args=args), self.assertRaises(ValueError):
                ops.main(args)

    def test_new_front_door_rejects_legacy_and_accepts_only_check_or_new_digest(self):
        digest = "sha256:" + "a" * 64
        for command, allowed in [("check", True), ("deploy-v3 " + digest + " " + "b" * 64, True),
                                 ("deploy-v3 " + digest, False),
                                 ("deploy-v2 " + digest + " " + "b" * 64, False),
                                 ("deploy " + digest, False), ("check; id", False)]:
            with self.subTest(command=command), patch.object(ssh.sys, "argv", ["ssh", "deploy"]), \
                 patch.dict(ssh.os.environ, {"SSH_ORIGINAL_COMMAND": command}), \
                 patch.object(ssh.subprocess, "call", return_value=0) as call:
                self.assertEqual(ssh.main(), 0 if allowed else 1)
                self.assertEqual(call.called, allowed)

    def test_fence_waits_for_host_lock_and_refuses_pending_marker(self):
        ctx = multiprocessing.get_context("fork")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            entered, release, checked = ctx.Event(), ctx.Event(), ctx.Event()
            with patch.object(ops, "ROOT", root):
                generation = check()
            def deployment():
                def hold(_):
                    entered.set()
                    if not release.wait(5):
                        raise RuntimeError("timeout")
                    (root / "deploy-pending.json").write_text("{}")
                with patch.object(ops, "ROOT", root), patch.object(ops, "deploy", side_effect=hold):
                    ops.main(["deploy-v3", "sha256:" + "a" * 64, generation])
            def check_pending():
                with patch.object(ops, "ROOT", root):
                    try:
                        ops.main(["check"])
                    except ValueError:
                        checked.set()
            first = ctx.Process(target=deployment)
            second = ctx.Process(target=check_pending)
            first.start()
            try:
                self.assertTrue(entered.wait(5))
                second.start()
                self.assertFalse(checked.wait(0.3))
                release.set()
                self.assertTrue(checked.wait(5))
                second.join(5)
                self.assertEqual(second.exitcode, 0)
            finally:
                release.set()
                first.join(5)
                if second.is_alive():
                    second.terminate()
                    second.join()

    def test_new_check_invalidates_delayed_deploy_and_token_is_single_use(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(ops, "ROOT", Path(tmp)), \
             patch.object(ops, "deploy") as deploy:
            stale = check()
            current = check()
            digest = "sha256:" + "a" * 64
            with self.assertRaises(ValueError):
                ops.main(["deploy-v3", digest, stale])
            deploy.assert_not_called()
            ops.main(["deploy-v3", digest, current])
            deploy.assert_called_once_with(digest)
            with self.assertRaises(ValueError):
                ops.main(["deploy-v3", digest, current])

    def test_deploy_delayed_before_lock_cannot_cross_new_check(self):
        ctx = multiprocessing.get_context("fork")
        with tempfile.TemporaryDirectory() as tmp, patch.object(ops, "ROOT", Path(tmp)):
            stale = check()
            accepted, resume, rejected, deployed = (ctx.Event() for _ in range(4))

            def delayed_deploy():
                accepted.set()
                if not resume.wait(5):
                    return
                with patch.object(ops, "deploy", side_effect=lambda _: deployed.set()):
                    try:
                        ops.main(["deploy-v3", "sha256:" + "a" * 64, stale])
                    except ValueError:
                        rejected.set()

            process = ctx.Process(target=delayed_deploy)
            process.start()
            try:
                self.assertTrue(accepted.wait(5))
                check()
                resume.set()
                self.assertTrue(rejected.wait(5))
                process.join(5)
                self.assertEqual(process.exitcode, 0)
                self.assertFalse(deployed.is_set())
            finally:
                resume.set()
                process.join(5)
                if process.is_alive():
                    process.terminate()
                    process.join()
