import importlib.machinery
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

ops = importlib.machinery.SourceFileLoader("ops_next", "deploy/bin/recipes-ops-next").load_module()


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
                    ops.main(["deploy", "sha256:" + "a" * 64])
                with self.assertRaises(ValueError):
                    ops.main(["deploy", "sha256:" + "c" * 64])
            self.assertIn("RECIPES_IMAGE=\n", dotenv.read_text())
            self.assertIn("APP__BACKUP_TOKEN=secret", dotenv.read_text())
            self.assertEqual(json.loads((root / "deploy-pending.json").read_text())["previous"], old)

    def test_only_fixed_deploy_digest_accepted(self):
        for args in (["backup"], ["deploy", "sha256:" + "a" * 63],
                     ["deploy", "sha256:" + "a" * 64 + ";id"]):
            with self.subTest(args=args), self.assertRaises(ValueError):
                ops.main(args)
