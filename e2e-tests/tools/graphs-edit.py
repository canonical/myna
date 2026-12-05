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


def main(argv):
    path, args = argv[1], argv[2:]
    keys = read(path)
    stored = unquote(keys["graphs"]) if "graphs" in keys else '{"version":1,"graphs":[]}'
    document = json.loads(stored)
    while args:
        command = args.pop(0)
        if command == "add":
            graph = json.loads(args.pop(0))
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
