"""cue-streams.py over pw-mon output."""

import importlib.util
import os

spec = importlib.util.spec_from_file_location(
    "cue_streams", os.path.join(os.path.dirname(os.path.abspath(__file__)), "cue-streams.py")
)
cue_streams = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cue_streams)


def node(kind, ident, name):
    return (
        f"{kind}:\n\tid: {ident}\n\tpermissions: r-xm-\n"
        f"\ttype: PipeWire:Interface:Node/3\n\tproperties:\n"
        f'\t\tmedia.class = "Stream/Output/Audio"\n\t\tnode.name = "{name}"\n'
    )


def test_counts_each_cue_node_added():
    text = node("added", 60, "myna-cue") + node("changed", 60, "myna-cue") + node("added", 61, "myna-cue")
    assert cue_streams.count(text) == 2


def test_other_nodes_and_removals_are_not_cues():
    text = node("added", 70, "myna-speech") + node("removed", 60, "myna-cue") + node("added", 71, "ydotool")
    assert cue_streams.count(text) == 0


def test_a_cue_name_on_a_link_is_not_a_node():
    text = 'added:\n\tid: 80\n\ttype: PipeWire:Interface:Link/3\n\tproperties:\n\t\tnode.name = "myna-cue"\n'
    assert cue_streams.count(text) == 0
