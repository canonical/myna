#!/usr/bin/python3 -I
"""Tests for cue-streams.py: python3 -I e2e-tests/tools/test_cue_streams.py"""

import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "cue_streams", Path(__file__).with_name("cue-streams.py")
)
cue_streams = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cue_streams)


def node(kind, ident, name):
    return (
        f"{kind}:\n\tid: {ident}\n\tpermissions: r-xm-\n"
        f"\ttype: PipeWire:Interface:Node/3\n\tproperties:\n"
        f'\t\tmedia.class = "Stream/Output/Audio"\n\t\tnode.name = "{name}"\n'
    )


class CueStreams(unittest.TestCase):
    def test_counts_each_cue_node_added(self):
        text = (
            node("added", 60, "myna-cue")
            + node("changed", 60, "myna-cue")
            + node("added", 61, "myna-cue")
        )
        self.assertEqual(cue_streams.count(text), 2)

    def test_other_nodes_and_removals_are_not_cues(self):
        text = (
            node("added", 70, "myna-speech")
            + node("removed", 60, "myna-cue")
            + node("added", 71, "ydotool")
        )
        self.assertEqual(cue_streams.count(text), 0)

    def test_a_cue_name_on_a_link_is_not_a_node(self):
        text = (
            "added:\n\tid: 80\n\ttype: PipeWire:Interface:Link/3\n"
            '\tproperties:\n\t\tnode.name = "myna-cue"\n'
        )
        self.assertEqual(cue_streams.count(text), 0)


if __name__ == "__main__":
    unittest.main()
