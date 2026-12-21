#!/usr/bin/env python3
"""fetch keeps what is pinned, downloads what is missing, and stops on a
moved upstream asset instead of booting something unpinned."""

import contextlib
import hashlib
import importlib.util
import io
import json
import shutil
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("components", HERE / "core-desktop-components.py")
components = importlib.util.module_from_spec(spec)
spec.loader.exec_module(components)

BODY = b"a snap\n"
DIGEST = hashlib.sha256(BODY).hexdigest()
PINNED = {"snaps": [{"repo": "o/r", "asset": "x.snap", "as": "x-build.snap", "sha256": DIGEST}]}


class Fetch(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        self.downloads = []

    def download(self, url, out):
        self.downloads.append(url)
        out.write(self.body)

    def run_fetch(self, published, body=BODY):
        self.body = body
        return components.fetch(
            PINNED, self.dir, assets_of=lambda repo: published, download=self.download
        )

    def test_downloads_the_pinned_asset_under_its_build_name(self):
        got = self.run_fetch({"x.snap": (DIGEST, "u")})
        self.assertEqual(got, ["x-build.snap"])
        self.assertEqual((self.dir / "x-build.snap").read_bytes(), BODY)

    def test_keeps_a_file_that_already_matches_without_asking_upstream(self):
        (self.dir / "x-build.snap").write_bytes(BODY)
        got = components.fetch(PINNED, self.dir, assets_of=None, download=None)
        self.assertEqual(got, [])

    def test_replaces_a_stale_file(self):
        (self.dir / "x-build.snap").write_bytes(b"old\n")
        self.run_fetch({"x.snap": (DIGEST, "u")})
        self.assertEqual((self.dir / "x-build.snap").read_bytes(), BODY)

    def test_moved_upstream_asset_is_an_expired_pin(self):
        with self.assertRaises(components.Expired):
            self.run_fetch({"x.snap": ("f" * 64, "u")})
        self.assertEqual(self.downloads, [])

    def test_vanished_upstream_asset_is_an_expired_pin(self):
        with self.assertRaises(components.Expired):
            self.run_fetch({})

    def test_corrupt_download_leaves_nothing_behind(self):
        with self.assertRaises(SystemExit):
            self.run_fetch({"x.snap": (DIGEST, "u")}, body=b"truncated")
        self.assertEqual(list(self.dir.iterdir()), [])

    def test_fetch_exit_code_3_on_expired_pin(self):
        lock = self.dir / "lock.json"
        lock.write_text(
            '{"snaps": [{"repo": "o/r", "asset": "x.snap", '
            '"as": "x-build.snap", "sha256": "' + DIGEST + '"}]}'
        )
        real = components.release_assets
        components.release_assets = lambda repo: {}
        try:
            code = components.main(["fetch", str(self.dir / "out"), "--lock", str(lock)])
        finally:
            components.release_assets = real
        self.assertEqual(code, 3)


class Lock(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        self.lock = self.dir / "lock.json"
        self.lock.write_text(json.dumps({components.UCD: "old-recipe", "snaps": []}))
        for name, value in (
            (
                "release_assets",
                lambda repo: {a: ("d" * 64, "u") for _, a, _ in components.COMPONENTS},
            ),
            ("api", lambda path: {"sha": "head-recipe"}),
        ):
            real = getattr(components, name)
            setattr(components, name, value)
            self.addCleanup(setattr, components, name, real)

    def test_moves_the_recipe_to_upstreams_head(self):
        pinned = components.lock(self.lock)
        self.assertEqual(pinned[components.UCD], "head-recipe")

    def test_keeping_the_recipe_moves_only_the_snaps(self):
        pinned = components.lock(self.lock, keep_recipe=True)
        self.assertEqual(pinned[components.UCD], "old-recipe")
        self.assertEqual(len(pinned["snaps"]), len(components.COMPONENTS))
        self.assertEqual({s["sha256"] for s in pinned["snaps"]}, {"d" * 64})


class StoreRevisions(unittest.TestCase):
    def test_keeps_asserted_revisions_and_drops_local_snaps(self):
        manifest = "pc-kernel 3935\nmesa-2404 1839\npipewire x1\nsnapd x1\nfprintd 1\n"
        self.assertEqual(
            components.store_revisions(manifest), {"pc-kernel": 3935, "mesa-2404": 1839}
        )

    def test_revisions_prints_build_sh_arguments(self):
        d = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, d)
        lock = d / "lock.json"
        lock.write_text('{"snaps": [], "store": {"pc-kernel": 3935, "bare": 5}}')
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(components.main(["revisions", "--lock", str(lock)]), 0)
        self.assertEqual(out.getvalue().split("\n")[:2], ["bare:5", "pc-kernel:3935"])


if __name__ == "__main__":
    unittest.main()
