#!/usr/bin/env python3
"""Print the id of the setup named ARGV[1] in the snap's settings keyfile."""

import json
import os
import sys

PATH = os.path.expanduser("~/snap/myna/common/.config/glib-2.0/settings/keyfile")

for line in open(PATH):
    if line.startswith("graphs="):
        text = line.split("=", 1)[1].strip()[1:-1].replace("\\'", "'")
        for graph in json.loads(text)["graphs"]:
            if graph["name"] == sys.argv[1]:
                print(graph["id"])
                sys.exit(0)
sys.exit(1)
