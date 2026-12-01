import importlib.machinery
import json
import multiprocessing
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

ops = importlib.machinery.SourceFileLoader("ops_next", "deploy/bin/recipes-ops-next").load_module()
ssh = importlib.machinery.SourceFileLoader("ssh_next", "deploy/bin/recipes-ssh-next").load_module()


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
                with self.assertRaises(subprocess.CalledProcessError):
                    ops.main(["deploy-v2", "sha256:" + "a" * 64])
                with self.assertRaises(ValueError):
                    ops.main(["deploy-v2", "sha256:" + "c" * 64])
            self.assertIn("RECIPES_IMAGE=\n", dotenv.read_text())
            self.assertIn("APP__BACKUP_TOKEN=secret", dotenv.read_text())
            self.assertEqual(json.loads((root / "deploy-pending.json").read_text())["previous"], old)

    def test_only_fixed_deploy_digest_accepted(self):
        for args in (["backup"], ["deploy", "sha256:" + "a" * 64], ["deploy-v2", "sha256:" + "a" * 63],
                     ["deploy-v2", "sha256:" + "a" * 64 + ";id"]):
            with self.subTest(args=args), self.assertRaises(ValueError):
                ops.main(args)

    def test_new_front_door_rejects_legacy_and_accepts_only_check_or_new_digest(self):
        digest = "sha256:" + "a" * 64
        for command, allowed in [("check", True), ("deploy-v2 " + digest, True),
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
            def deployment():
                def hold(_):
                    entered.set()
                    if not release.wait(5):
                        raise RuntimeError("timeout")
                    (root / "deploy-pending.json").write_text("{}")
                with patch.object(ops, "ROOT", root), patch.object(ops, "deploy", side_effect=hold):
                    ops.main(["deploy-v2", "sha256:" + "a" * 64])
            def check():
                with patch.object(ops, "ROOT", root):
                    try:
                        ops.main(["check"])
                    except ValueError:
                        checked.set()
            first = ctx.Process(target=deployment)
            second = ctx.Process(target=check)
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
