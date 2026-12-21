# translation-snap - Myna's translation models

`myna-translation` serves Mozilla's Firefox Translations models, one snap
component per directed language pair, run by bergamot-translator. Its daemon
is the text snap's, `client/myna-text`, speaking `myna-text-v1` through the
`inference-provider` share with `MYNA_ROLE=text`; see `text-snap/README.md`
for the wire, the model layout and how components are generated.

## Build

```bash
make snap-translation
```

That fetches every pair's files from Mozilla's CDN (checked against the
sha256 the model registry pins), builds `myna-bergamot` from a pinned
bergamot-translator commit with `USE_MKL=OFF` (the PyPI `bergamot` wheel
embeds Intel MKL, which is proprietary), and packs. The snap carries no ONNX
Runtime.

## Models

`client/myna-text/data/translation/pairs.tsv` is the single source of the 114 components' labels: one row per directed
pair. Its sha256 pins and CDN files are the model registry's
(`server/src/myna/models/data/translation.json`). `dev/gen-translation-models.py` writes each
`models/model-translate-<pair>/` (manifest, `config.yml`, NOTICE) from it;
those directories are untracked. `dev/prepare.sh`, `dev/download-models.sh`
and `make lint-snaps` run it first, so edit the table, never the output.

## Install

```bash
sudo snap install --dangerous ./myna-translation_*.snap \
    ./myna-translation+model-translate-en-fr_*.comp
sudo snap connect myna:backend myna-translation:provider
```

## Translation runtime

`myna-bergamot` (`bergamot/myna-bergamot.cpp`) is bergamot-translator behind
a line protocol: it prints `ready` once the model is built, then answers each
input line with one output line, flushed. The stock `bergamot` CLI reads all
of stdin first, so it cannot serve a dictation one sentence at a time. The
daemon keeps one child per model and restarts it after a timeout or a crash.
