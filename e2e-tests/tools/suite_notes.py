"""What each screenshot of an e2e suite shows, read from the suite's code.

A suite says it already: its opening comment, its titled steps, the driver
steps before a `shot:` and the descriptions of its assertions. This reads
them back, so the gallery needs no second text that could go stale. It is a
reader of this repository's conventions, not of shell: what it cannot
follow it leaves out, and the suite's opening comment always remains.
"""

import re
from dataclasses import dataclass, field

DIRECTIVE = re.compile(r"# (?:[a-z]+: |shellcheck )")
ITEM = re.compile(r"\s*(\d+\w*)(?:-(\d+))?\. +(.*)")
STEP = re.compile(r'\s*(?:step (\S+) "(.*)"|echo "-- (\d+\w*)\. (.*)")\s*$')
FUNCTION = re.compile(r"(\w+)\(\) *\{")
ASSERT = re.compile(r'\bassert_\w+ "((?:[^"\\]|\\.)+)"')
SHOT = re.compile(
    r"""shot:((?:[^\s"']|"\$\{?\w+\}?")+)\.png      # a driver step
      | (?:PSHOT|portal-shot\.sh)\S*\s+([^\s"']+)\.png
      | \bsession_shot\s+(?:"([^"]+)"|(\S+))
      | \bcheckpoint\s+"?([^\s"';]+)
      | \bout/shots/([^\s"']+)\.png
      | \$S/([^\s"']+)\.png""",
    re.VERBOSE,
)
WORD = re.compile(r'(?:"(?:[^"\\]|\\.)*"|\'[^\']*\'|[^\s"\'])+')
VARIABLE = re.compile(r"\$(?:\{(\w+)[^}]*\}|(\w+))")
SAID = {
    "click": "click “{}”",
    "popclick": "pick “{}”",
    "activate": "activate “{}”",
    "tab": "open the {} tab",
    "type": "type “{}”",
    "key": "press {}",
    "waitfor": "“{}” shows",
    "gone": "“{}” is gone",
    "checked": "“{}” is on",
    "enabled": "“{}” can be used",
    "disabled": "“{}” is greyed out",
}


@dataclass
class Note:
    """One place in a suite that takes a screenshot; `name` matches its file."""

    name: re.Pattern
    line: int
    step: str = ""
    detail: str = ""
    comment: str = ""
    how: list = field(default_factory=list)
    checks: list = field(default_factory=list)


def header(lines):
    """The opening comment: its prose, and its numbered items by number."""
    prose, items, current = [], {}, None
    for line in lines[1:]:
        if not line.startswith("#"):
            break
        if DIRECTIVE.match(line):
            continue
        text = line[1:].rstrip()
        match = ITEM.fullmatch(text)
        if match:
            first, last, rest = match.groups()
            numbers = [first]
            if last and first.isdigit():
                numbers = [str(n) for n in range(int(first), int(last) + 1)]
            current = [rest]
            items.update(dict.fromkeys(numbers, current))
        elif current is not None and text.startswith("   "):
            current.append(text.strip())
        else:
            current = None
            prose.append(text.strip())
    paragraphs = re.split(r"\n\n+", "\n".join(prose).strip())
    return (
        [" ".join(p.split()) for p in paragraphs if p.strip()],
        {number: " ".join(parts) for number, parts in items.items()},
    )


def commands(lines):
    """(first line index, text) of each command, its continuations joined."""
    start, parts = 0, []
    for i, line in enumerate(lines):
        if not parts:
            start = i
        parts.append(line[:-1] if line.endswith("\\") else line)
        if not line.endswith("\\"):
            yield start, " ".join(parts)
            parts = []


def fill(text, values):
    return VARIABLE.sub(lambda m: values.get(m[1] or m[2], m[0]), text)


def actions(words, values):
    """The driver steps in `words` as a person would say them."""
    said = []
    for word in words:
        verb, colon, arg = fill(word.replace('"', "").replace("'", ""), values).partition(":")
        if not colon or verb not in SAID:
            continue
        arg = re.sub(r"[@#].*", "", arg).strip(" ,")
        arg = re.sub(r",? *\$(?:\{[^}]*\}|\w+)", "", arg)
        if arg and "$" not in arg:
            said.append(SAID[verb].format(arg))
    return said


def functions(lines):
    """{name: (first, last line index)} of the functions the suite defines."""
    found = {}
    for i, line in enumerate(lines):
        match = FUNCTION.match(line)
        if match and not line.rstrip().endswith("}"):
            end = next((j for j in range(i, len(lines)) if lines[j].startswith("}")), i)
            found[match[1]] = (i, end)
    return found


def calls(name, span, lines):
    """(line index, {"1": first argument, ...}) of each call of a function."""
    for i, text in commands(lines):
        if span[0] <= i <= span[1] or text.lstrip().startswith("#"):
            continue
        match = re.search(rf"(?:^|[;&|{{(]|\bthen|\bdo|\belse|!)\s*{name}\b(.*)", text)
        if match:
            words = [w.strip("\"'") for w in WORD.findall(match[1])]
            yield i, {str(n): w for n, w in enumerate(words, 1)}


def notes(source):
    """The suite's prose and a Note for each screenshot its code takes."""
    lines = source.splitlines()
    prose, items = header(lines)
    steps = [
        (i, m[1] or m[3], m[2] or m[4]) for i, line in enumerate(lines) if (m := STEP.match(line))
    ]
    spans = functions(lines)
    constants = dict(re.findall(r"""^([A-Z]\w*)=["']?([^"'$`(\n]*)["']?$""", source, re.MULTILINE))
    found = []

    def checks(first, last):
        said = [a.replace("\\", "") for a in ASSERT.findall("\n".join(lines[first:last]))]
        return [a for a in said if not VARIABLE.fullmatch(a)]

    shots = [(i, text) for i, text in commands(lines) if SHOT.search(text)]
    for i, text in shots:
        if text.lstrip().startswith("#"):
            continue
        inside = next((n for n, (a, b) in spans.items() if a < i <= b), None)
        places = [(i, {})]
        if inside:
            local = dict(
                re.findall(r"(\w+)=\"?\$\{?(\d)\}?", "\n".join(lines[slice(*spans[inside])]))
            )
            places = [
                (at, args | {name: args[n] for name, n in local.items() if n in args})
                for at, args in calls(inside, spans[inside], lines)
            ] or places
        above = i
        while above and lines[above - 1].lstrip().startswith("#"):
            above -= 1
        comment = " ".join(
            line.strip().lstrip("# ") for line in lines[above:i] if "shellcheck" not in line
        )
        if above <= 1:  # the suite's own opening comment
            comment = ""
        for at, args in places:
            values = constants | args
            step = next((s for s in reversed(steps) if s[0] <= at), None)
            if step:
                end = next((s[0] for s in steps if s[0] > step[0]), len(lines))
                proved = checks(step[0], end)
            else:
                end = next((j for j, _ in shots if j > i), len(lines))
                proved = checks(i, end)
            since = 0
            for match in SHOT.finditer(text):
                name = fill(next(filter(None, match.groups())).replace('"', ""), values)
                literal = VARIABLE.sub("\0", name.rsplit("/", 1)[-1])
                pattern = ".+".join(map(re.escape, literal.split("\0")))
                found.append(
                    Note(
                        name=re.compile(pattern),
                        line=i + 1 + lines_before(lines, i, match, text),
                        step=fill(step[2], values) if step else "",
                        detail=items.get(step[1], "") if step else "",
                        comment=comment,
                        how=actions(WORD.findall(text[since : match.start()]), values),
                        checks=[c for c in (fill(c, values) for c in proved) if "$" not in c],
                    )
                )
                since = match.end()
    return prose, found


def lines_before(lines, start, match, text):
    """How many lines into the command at `start` the match is."""
    used = 0
    for n, line in enumerate(lines[start:]):
        used += len(line) + (not line.endswith("\\"))
        if used > match.start() or not line.endswith("\\"):
            return n
    return 0


def explain(found, shot):
    """The Note of the screenshot named `shot`: the most literal match."""
    fits = [n for n in found if n.name.fullmatch(shot)]
    return max(fits, key=lambda n: len(n.name.pattern.replace(".+", "")), default=None)
