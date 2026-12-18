#!/usr/bin/python3 -I
"""Edit Myna's stored setups the way Settings does, for a suite that
only needs the daemon to see them.

Usage: graphs-edit.py KEYFILE COMMAND...
  add JSON       append the graph JSON (replacing one with the same id)
  remove ID      drop the graph with that id
  set KEY TEXT   store TEXT, GVariant text, under KEY
  unset KEY      forget KEY
  list           print the stored graph ids
The keyfile is replaced whole and atomically, as GLib's backend does.
"""

import json
import os
import sys

GROUP = "[com/canonical/myna/dictation]"


def read(path):
    keys = {}
    if os.path.exists(path):
        for line in open(path, encoding="utf-8").read().splitlines():
            if "=" in line and not line.startswith("["):
                key, _, value = line.partition("=")
                keys[key] = value
    return keys


def write(path, keys):
    tmp = f"{path}.tmp{os.getpid()}"
    with open(tmp, "w", encoding="utf-8") as out:
        out.write(GROUP + "\n")
        for key, value in keys.items():
            out.write(f"{key}={value}\n")
    os.replace(tmp, path)


def quote(text):
    return "'" + text.replace("\\", "\\\\").replace("'", "\\'") + "'"


def unquote(value):
    inner = value[1:-1]
    return inner.replace("\\'", "'").replace("\\\\", "\\")


def given(params):
    """A version 1 null is an option left out; a node's params are strings."""
    return {key: value for key, value in params.items() if value is not None}


def migrate_graph(graph):
    """The v1 tree's stable node ids, matching graph_store::from_graph."""
    if "nodes" in graph:
        return graph
    source = graph.get("source", {"kind": "default-mic"})
    nodes = [
        {"id": "source", "spec": "source", "params": source, "on": True},
        {"id": "speech", "spec": "speech", "on": True},
    ]
    model = given(graph.get("model", {}))
    if graph.get("language"):
        model["language"] = graph["language"]
    if model:
        nodes[1]["params"] = model
    links = [{"from": "source", "to": "speech"}]

    def append(node, after):
        node.setdefault("on", True)
        nodes.append(node)
        links.append({"from": after, "to": node["id"]})
        return node["id"]

    def step_node(step, name):
        node = {"id": name, "spec": step["task"], "on": step.get("on", True)}
        if step.get("params"):
            node["params"] = step["params"]
        return node

    last = "speech"
    for index, step in enumerate(graph.get("steps", [])):
        last = append(step_node(step, f"step-{index}"), last)
    for index, output in enumerate(graph.get("outputs", [{"sink": {"kind": "type"}}])):
        after = last
        for number, step in enumerate(output.get("steps", [])):
            after = append(step_node(step, f"out-{index}-step-{number}"), after)
        sink = given(output["sink"])
        node = {"id": f"out-{index}", "spec": "sink." + sink.pop("kind")}
        if sink:
            node["params"] = sink
        append(node, after)
    metadata = {
        key: value
        for key, value in graph.items()
        if key in {"id", "name", "kind", "preset", "trigger", "speaker_labels", "voice"}
    }
    # In the order Settings writes them, which the suites' patterns rely on.
    nodes = [{k: node[k] for k in ("id", "spec", "params", "on") if k in node} for node in nodes]
    return {**metadata, "nodes": nodes, "links": links}


def main(argv):
    path, args = argv[1], argv[2:]
    keys = read(path)
    stored = unquote(keys["graphs"]) if "graphs" in keys else '{"version":2,"graphs":[]}'
    document = json.loads(stored)
    if document["version"] > 2:
        sys.exit("graphs-edit.py: setups come from a newer Myna")
    if document["version"] not in (1, 2):
        sys.exit("graphs-edit.py: unsupported setups version")
    if document["version"] == 1:
        document["graphs"] = [migrate_graph(graph) for graph in document["graphs"]]
    document["version"] = 2
    while args:
        command = args.pop(0)
        if command == "add":
            graph = migrate_graph(json.loads(args.pop(0)))
            document["graphs"] = [g for g in document["graphs"] if g["id"] != graph["id"]]
            document["graphs"].append(graph)
        elif command == "remove":
            gone = args.pop(0)
            document["graphs"] = [g for g in document["graphs"] if g["id"] != gone]
        elif command == "set":
            key = args.pop(0)
            keys[key] = args.pop(0)
        elif command == "unset":
            keys.pop(args.pop(0), None)
        elif command == "list":
            print(" ".join(g["id"] for g in document["graphs"]))
            return 0
        else:
            sys.exit(f"graphs-edit.py: unknown command {command}")
    keys["graphs"] = quote(json.dumps(document, separators=(",", ":"), ensure_ascii=False))
    write(path, keys)
    return 0


sys.exit(main(sys.argv))
