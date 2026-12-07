#!/usr/bin/python3 -I
"""Count how often the daemon's Captions property changes the text of the
first caption box over SECONDS, as the shell extension would redraw it.

Usage: caption-changes.py SECONDS OUT.json
Writes {"seconds", "changes", "per_second", "texts": [[t, text], ...],
"notices": [[t, notice], ...]}.
"""

import json
import subprocess
import sys
import time

MATCH = "type='signal',member='PropertiesChanged',path='/com/canonical/Myna/Dictation'"


def strings(node):
    if isinstance(node, str):
        yield node
    elif isinstance(node, dict):
        for value in node.values():
            yield from strings(value)
    elif isinstance(node, list):
        for value in node:
            yield from strings(value)


def main():
    seconds, out = float(sys.argv[1]), sys.argv[2]
    proc = subprocess.Popen(
        ["busctl", "--user", "monitor", "--json=short", "--match", MATCH],
        stdout=subprocess.PIPE,
        text=True,
    )
    start = time.monotonic()
    texts = []
    notices = []
    import select

    while time.monotonic() - start < seconds:
        ready, _, _ = select.select([proc.stdout], [], [], 0.2)
        if not ready:
            continue
        line = proc.stdout.readline()
        if not line:
            break
        try:
            message = json.loads(line)
        except ValueError:
            continue
        for text in strings(message.get("payload", {})):
            try:
                captions = json.loads(text)["captions"]
            except (ValueError, KeyError, TypeError):
                continue
            shown = captions[0]["text"] if captions else ""
            notice = captions[0].get("notice", "") if captions else ""
            if notice and (not notices or notices[-1][1] != notice):
                notices.append([round(time.monotonic() - start, 2), notice])
            if not texts or texts[-1][1] != shown:
                texts.append([round(time.monotonic() - start, 2), shown])
    proc.terminate()
    changes = max(len(texts) - 1, 0)
    json.dump(
        {
            "seconds": seconds,
            "changes": changes,
            "per_second": round(changes / seconds, 2),
            "texts": texts,
            "notices": notices,
        },
        open(out, "w"),
        ensure_ascii=False,
        indent=1,
    )
    print(f"{changes} changes in {seconds:.0f} s = {changes / seconds:.2f}/s")


main()
