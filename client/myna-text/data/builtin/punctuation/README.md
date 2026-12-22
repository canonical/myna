# Spoken commands

One `commands/<tag>.conf` file per language: what a person says to type a
new line, a quote or a bracket. The engine (`client/myna-text/src/commands/`)
knows no language, so adding one is adding a file.

```
# Left: what you say. Right: what Myna types.
# ~ glues the text to the neighbouring word, with no space on that side.
# ^ makes the next word start with a capital.

[meta]
default = layout quotes brackets marks   # groups on unless a step says otherwise
status  = draft                          # draft, or reviewed once a speaker read it
spaces  = no                             # only for languages written without word spaces

[layout]
new line      = ~\n~^
new paragraph = ~\n\n~^

[brackets]
open bracket  = (~
close bracket = ~)

[literal]
literal                                  # "literal colon" types the word

[examples]
Dear Sam, new line, thanks. = Dear Sam\nThanks.
```

- `#` starts a comment on a line of its own; after a `[section]`, in `[meta]` and in `[literal]` it may also follow a space.
- Right-hand escapes: `\n`, `\t`, `\\`, `\~`, `\^`, `\#`, `\=`, `\uXXXX` (for example ` `, the no-break space French puts before `?`).
- Variants (plurals, synonyms) are separate lines. A phrase may appear once per file.
- Any `[section]` other than `meta`, `literal` and `examples` is a group of commands; a step turns groups on with its `groups` setting, and `default` is the start. Put what the speech model already writes well in a group that is off by default.
- A command works only when it stands alone between the speech model's own marks or the ends of the text ("Hi Sam, new line. How are you?"). Said in the middle of a sentence it is typed as said, except a quote or bracket pair: an opener and its closer at most 12 words apart in one sentence work without pauses ("a quote personalised end quote class").
- `[examples]` are checked by `cargo test -p myna-text`: every file needs some, and each must produce its right side.
- `status` is `draft` until a speaker of the language has read the file, then `reviewed`. Both are offered while Myna is in beta, so users can report mistakes; the manifest's `covers.language` must list every file (a test checks it).
- The step's settings page offers the groups (`groups`, a set; `default` is the start) and a table of every phrase (`table`): what the user changed is stored as a difference from these files (`[group]` sections, `-phrase` for one taken away, `phrase = typed text` for a changed or new one), so an update of a file still reaches rows they never touched. The group names are the choices in `text-snap/models/tasks.json`; a test checks both agree. The difference is kept per language, as `table.<language>` (`table.fr`), and a call reads only the one for the language it is run in.

## Getting a draft read

A speaker of the language gets `commands/<tag>.conf`, this file and `en.conf` to compare with, and, for the same language, `client/myna-core/data/retraction/<tag>.conf` ("scratch that", same format). There, a lead-in written with a comma ("não,") counts only with a mark after it, for a word that also negates. Ask for: the phrases they would really say (variants are cheap), the marks their language types (French spaces its `?`), phrases to remove, and `[examples]` lines that must hold, including plain sentences that use the same words and must stay. It comes back as a pull request: `cargo test -p myna-text -p myna-core` runs the examples, and whoever merges sets `status = reviewed`.

The files do not go through Weblate as they are: it translates fixed keys of a base file, and here the keys are the phrases themselves, with a different number of them in each language. `dev/conf_po.py export|import` converts the tables to one PO per language (a phrase is a unit, every other line a read-only one) and back, byte for byte; `server/tests/test_conf_po.py` holds that for all ten.
