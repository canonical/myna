#!/usr/bin/python3 -I
"""Tests for gallery.py: python3 -I e2e-tests/tools/test_gallery.py"""

import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location("gallery", Path(__file__).with_name("gallery.py"))
gallery = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gallery)


class Gallery(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def put(self, name):
        path = self.root / f"{name}.png"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"png")

    def data(self, encode=lambda path: f"data:{path.parent.parent.name}"):
        page, _, bad = gallery.render(gallery.collect(self.root), "</script>", encode, run="7")
        text = page.split('id="data">')[1].split("</script>")[0]
        return json.loads(text), bad

    def test_one_checkpoint_holds_every_desktop_across_shards_in_order(self):
        self.put("screenshots-xubuntu-noble-3/setups/01-a")
        self.put("screenshots-resolute-1/setups/01-a")
        self.put("screenshots-kde-resolute-2/setups/01-a")
        data, _ = self.data()
        self.assertEqual(data["sets"], ["GNOME resolute", "Plasma resolute", "Xfce noble"])
        images = {
            "0": ["data:screenshots-resolute-1", "screenshots-resolute-1"],
            "1": ["data:screenshots-kde-resolute-2", "screenshots-kde-resolute-2"],
            "2": ["data:screenshots-xubuntu-noble-3", "screenshots-xubuntu-noble-3"],
        }
        self.assertEqual(data["shots"], [["setups", "01-a", images, {}]])

    def test_other_artifacts_are_left_out(self):
        self.put("screenshots-noble-1/setups/01-a")
        self.put("e2e-noble-1/setups/02-b")
        self.assertEqual([shot[1] for shot in self.data()[0]["shots"]], ["01-a"])

    def test_a_run_that_kept_no_screenshots_has_nothing_to_collect(self):
        self.assertEqual(gallery.collect(self.root / "never-downloaded"), {})

    def test_an_unreadable_screenshot_is_reported_and_the_rest_still_show(self):
        self.put("screenshots-noble-1/setups/01-a")
        self.put("screenshots-noble-1/setups/02-b")
        data, bad = self.data(lambda path: None if path.stem == "01-a" else "data:ok")
        self.assertEqual([path.stem for path in bad], ["01-a"])
        self.assertEqual([shot[1] for shot in data["shots"]], ["02-b"])


if __name__ == "__main__":
    unittest.main()
