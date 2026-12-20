"""The E2E setup editor writes the same versioned key as Settings."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

EDITOR = Path(__file__).with_name("graphs-edit.py")


class GraphsEditTests(unittest.TestCase):
    def test_add_migrates_and_keeps_v2_nodes(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "settings"
            graph = {
                "id": "mine",
                "name": "Mine",
                "steps": [{"task": "text.cleanup"}],
                "outputs": [{"sink": {"kind": "clipboard"}}],
            }
            subprocess.run(
                [sys.executable, str(EDITOR), str(path), "add", json.dumps(graph)],
                check=True,
            )
            text = path.read_text().split("graphs=", 1)[1].strip()[1:-1]
            document = json.loads(text)
            self.assertEqual(document["version"], 2)
            self.assertEqual(
                [n["spec"] for n in document["graphs"][0]["nodes"]],
                ["source", "speech", "text.cleanup", "sink.clipboard"],
            )
            stored = document["graphs"][0]
            subprocess.run(
                [sys.executable, str(EDITOR), str(path), "add", json.dumps(stored)],
                check=True,
            )
            self.assertEqual(path.read_text().split("graphs=", 1)[1].strip()[1:-1], text)

    def test_existing_v1_tree_is_migrated_before_an_edit(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "settings"
            graph = {
                "id": "old",
                "name": "Old",
                "kind": "file",
                "language": "de",
                "model": {"provider": "myna-whisper", "engine": "gpu"},
                "source": {"kind": "file"},
                "speaker_labels": True,
                "steps": [{"task": "text.cleanup", "params": {"knob": "1"}, "on": False}],
                "outputs": [
                    {
                        "sink": {"kind": "file", "path": "/a", "grant": "/b"},
                        "steps": [{"task": "text.translate", "params": {"to": "en"}}],
                    }
                ],
            }
            document = {"version": 1, "graphs": [graph]}
            path.write_text(
                "[com/canonical/myna/dictation]\ngraphs='" + json.dumps(document) + "'\n"
            )
            subprocess.run([sys.executable, str(EDITOR), str(path), "remove", "absent"], check=True)
            migrated = json.loads(path.read_text().split("graphs=", 1)[1].strip()[1:-1])
            self.assertEqual(migrated["version"], 2)
            stored = migrated["graphs"][0]
            self.assertTrue(stored["speaker_labels"])
            self.assertEqual(
                stored["nodes"][1]["params"],
                {"provider": "myna-whisper", "engine": "gpu", "language": "de"},
            )
            self.assertFalse(stored["nodes"][2]["on"])
            self.assertEqual(list(stored["nodes"][2]), ["id", "spec", "params", "on"])
            self.assertEqual(stored["nodes"][-1]["params"], {"path": "/a", "grant": "/b"})
            self.assertEqual(stored["links"][-1], {"from": "out-0-step-0", "to": "out-0"})

    def test_a_v1_null_is_left_out(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "settings"
            graph = {
                "id": "nulls",
                "name": "Nulls",
                "model": {"provider": None, "engine": None},
                "outputs": [{"sink": {"kind": "file", "path": "/a", "grant": None}}],
            }
            subprocess.run(
                [sys.executable, str(EDITOR), str(path), "add", json.dumps(graph)],
                check=True,
            )
            document = json.loads(path.read_text().split("graphs=", 1)[1].strip()[1:-1])
            _, speech, sink = document["graphs"][0]["nodes"]
            self.assertNotIn("params", speech)
            self.assertEqual(sink["params"], {"path": "/a"})

    def test_newer_document_is_never_replaced(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "settings"
            original = '[com/canonical/myna/dictation]\ngraphs=\'{"version":99,"future":true}\'\n'
            path.write_text(original)
            result = subprocess.run(
                [sys.executable, str(EDITOR), str(path), "remove", "mine"],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("newer", result.stderr)
            self.assertEqual(path.read_text(), original)


if __name__ == "__main__":
    unittest.main()
