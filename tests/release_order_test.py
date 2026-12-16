import importlib.machinery
import json
from pathlib import Path
import unittest
from unittest.mock import patch


order = importlib.machinery.SourceFileLoader(
    "release_order", str(Path(__file__).resolve().parents[1] / "deploy/bin/check-release-order")
).load_module()


def release(id, tag, **extra):
    return {"id": id, "tag_name": tag, "draft": False, "prerelease": False, **extra}


class ReleaseOrderTest(unittest.TestCase):
    def test_numeric_version_order_across_pages_not_commit_dates(self):
        pages = [[release(1, "v1.9.0", created_at="2026-12-01")],
                 [release(2, "v1.10.0", created_at="2020-01-01")]]
        order.check(pages, 2)
        with self.assertRaises(ValueError):
            order.check(pages, 1)

    def test_two_releases_on_same_commit(self):
        pages = [[release(1, "v1.0.0", target_commitish="same"),
                  release(2, "v1.0.1", target_commitish="same")]]
        order.check(pages, 2)
        with self.assertRaises(ValueError):
            order.check(pages, 1)

    def test_excludes_drafts_prereleases_and_non_version_tags(self):
        pages = [[release(1, "v1.0.0"), release(2, "v9.0.0", draft=True),
                  release(3, "v8.0.0", prerelease=True), release(4, "nightly")]]
        order.check(pages, 1)
        for id in (2, 3, 4, 5):
            with self.assertRaises(ValueError):
                order.check(pages, id)

    def test_invalid_response_fails_closed(self):
        for pages in ([], [{}], [[{}]], [[release(1, "v1.0.0", draft="false")]],
                      [[release(True, "v1.0.0")]], [[release(1, None)]]):
            with self.assertRaises((ValueError, KeyError)):
                order.check(pages, 1)

    def test_ambiguous_highest_fails_closed(self):
        pages = [[release(1, "v1.0.0"), release(2, "v1.0.0")]]
        for id in (1, 2):
            with self.assertRaises(ValueError):
                order.check(pages, id)

    def test_leading_zero_and_overlong_versions_are_not_candidates(self):
        pages = [[release(1, "v1.0.0"), release(2, "v01.0.0"),
                  release(3, "v" + "9" * 128 + ".0.0")]]
        order.check(pages, 1)

    @patch.dict("os.environ", {"GITHUB_REPOSITORY": "owner/repo", "RELEASE_ID": "2"})
    @patch.object(order.subprocess, "check_output")
    def test_main_requests_all_pages_and_checks_triggering_id(self, run):
        run.return_value = json.dumps([[release(1, "v1.0.0")],
                                       [release(2, "v2.0.0")]]).encode()
        self.assertEqual(order.main(), 0)
        run.assert_called_once_with([
            "gh", "api", "--paginate", "--slurp",
            "repos/owner/repo/releases?per_page=100",
        ])


if __name__ == "__main__":
    unittest.main()
