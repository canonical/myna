#!/usr/bin/env python3
"""Spoken-command tables as gettext PO, and back, byte for byte.

    conf_po.py export COMMANDS_DIR PO_DIR     # <tag>.conf -> <tag>.po
    conf_po.py import PO_DIR COMMANDS_DIR     # <tag>.po -> <tag>.conf

A translation platform (Weblate) takes keyed units, and the tables' keys
are the spoken phrases. So every phrase line is a unit whose msgstr is the
phrase and whose context is the line with the phrase cut out, and every
other line (comments, headers, blank lines, [meta]) is a read-only unit
that is written back as it is. For a language other than English the
msgid is the English phrase of the row typing the same text, when there
is one, else the phrase itself, so a translator sees what to say.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

HOLE = "<<phrase>>"
ROW = re.compile(r"^(\s*)(.*?)(\s*=.*|\s*)$")
SECTION = re.compile(r"^\s*\[([^\]]*)\]")


def quote(text: str) -> str:
    out = text.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n")
    return f'"{out}"'


def unquote(token: str) -> str:
    body = token[1:-1]
    return re.sub(r"\\(.)", lambda m: "\n" if m.group(1) == "n" else m.group(1), body)


def rows(text: str):
    """Each line as (kind, section, line, phrase, template): kind is 'raw'
    or 'row'."""
    section = ""
    for line in text.split("\n")[: -1 if text.endswith("\n") else None]:
        found = SECTION.match(line)
        stripped = line.strip()
        if found:
            section = found.group(1)
            yield "raw", section, line, "", ""
        elif not stripped or stripped.startswith("#") or section in {"", "meta"}:
            yield "raw", section, line, "", ""
        else:
            lead, phrase, rest = ROW.match(line).groups()
            yield "row", section, line, phrase, lead + HOLE + rest


def english_for(en_text: str | None) -> dict[tuple[str, str], list[str]]:
    table: dict[tuple[str, str], list[str]] = {}
    for kind, section, line, phrase, _ in rows(en_text or ""):
        if kind == "row" and "=" in line:
            table.setdefault((section, line.split("=", 1)[1].strip()), []).append(phrase)
    return table


def to_po(text: str, tag: str, en_text: str | None = None) -> str:
    english = english_for(en_text) if tag != "en" else {}
    seen: dict[tuple[str, str], int] = {}
    out = [
        'msgid ""',
        'msgstr ""',
        quote(f"Language: {tag}\n"),
        quote("Content-Type: text/plain; charset=UTF-8\n"),
        quote(f"X-Final-Newline: {'yes' if text.endswith(chr(10)) else 'no'}\n"),
        "",
    ]
    for number, (kind, section, line, phrase, template) in enumerate(rows(text), 1):
        if kind == "raw":
            out += ["#, read-only", f"msgctxt {quote(f'raw {number}')}"]
            out += [f"msgid {quote(line)}", f"msgstr {quote(line)}", ""]
            continue
        value = line.split("=", 1)[1].strip() if "=" in line else ""
        count = seen[(section, value)] = seen.get((section, value), 0) + 1
        mine = english.get((section, value), [])
        msgid = mine[count - 1] if count <= len(mine) else phrase
        out += [f"msgctxt {quote(f'{section}: {template}')}"]
        out += [f"msgid {quote(msgid)}", f"msgstr {quote(phrase)}", ""]
    return "\n".join(out)


def from_po(po: str) -> str:
    units: list[dict[str, str]] = []
    unit: dict[str, str] = {}
    field = ""
    for line in po.split("\n"):
        if not line:
            if unit:
                units.append(unit)
            unit, field = {}, ""
        elif line.startswith("#"):
            continue
        else:
            word, _, token = line.partition(" ")
            if word in {"msgctxt", "msgid", "msgstr"}:
                field = word
                unit[field] = unquote(token)
            else:
                unit[field] += unquote(line)
    if unit:
        units.append(unit)
    header, *body = units
    lines = []
    for unit in body:
        ctx = unit["msgctxt"]
        if ctx.startswith("raw "):
            lines.append(unit["msgid"])
        else:
            lines.append(ctx.split(": ", 1)[1].replace(HOLE, unit["msgstr"]))
    final = "\n" if "X-Final-Newline: yes" in header["msgstr"] else ""
    return "\n".join(lines) + final


def main(argv: list[str]) -> int:
    if len(argv) != 4 or argv[1] not in {"export", "import"}:
        sys.stderr.write(__doc__ or "")
        return 2
    source, target = Path(argv[2]), Path(argv[3])
    target.mkdir(parents=True, exist_ok=True)
    if argv[1] == "export":
        en = (source / "en.conf").read_text(encoding="utf-8")
        for path in sorted(source.glob("*.conf")):
            po = to_po(path.read_text(encoding="utf-8"), path.stem, en)
            (target / f"{path.stem}.po").write_text(po, encoding="utf-8")
    else:
        for path in sorted(source.glob("*.po")):
            conf = from_po(path.read_text(encoding="utf-8"))
            (target / f"{path.stem}.conf").write_text(conf, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
