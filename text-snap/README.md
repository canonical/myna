# text-snap - Myna's text models

`myna-text` serves the small text models of Myna's processing chains:
removing spoken disfluencies (English) and converting between Chinese
scripts. Translation is the `myna-translation` snap (`translation-snap/`),
which runs the same daemon. Both speak `myna-text-v1` (JSON lines over a
Unix socket) through the `inference-provider` content share the speech
snaps use, with `ROLE=text` in `provider.env`, so they connect to
`myna:backend` beside a speech snap.

The daemon is `client/myna-text`. A model is a directory with a
`myna-text-model.json`: OpenCC's ships in the snap (`client/myna-text/data/builtin/`), the others
are components (`models/<component>/`), found at run time; one installed
while the daemon runs is offered on the next `capabilities` call.

| model | where | task | licence |
|---|---|---|---|
| `opencc` (Simplified, Traditional, Taiwan, Hong Kong) | built in | `text.script` | Apache-2.0 dictionaries, MIT crate |
| `myna-disfluency-en`, MiniLM-L12 tagger, int8 ONNX, 46 MB | `model-disfluency-en` | `text.cleanup` | Apache-2.0 (CC-BY-4.0 and MIT inputs, see its NOTICE) |

## Build

```bash
MYNA_TAGGER_EN_SRC=<dir> make snap-text
```

The tagger has no public home yet: its files are copied from
`MYNA_TAGGER_EN_SRC` and checked against the sha256 the model registry pins.
ONNX Runtime is the library inside the `onnxruntime` wheel `server/uv.lock`
pins, the same Microsoft build the speech snaps run.

## Install

```bash
sudo snap install --dangerous ./myna-text_*.snap \
    ./myna-text+model-disfluency-en_*.comp
sudo snap connect myna:backend myna-text:provider
sudo snap connect myna-text:hardware-observe
```

`hardware-observe` is what ONNX Runtime's device discovery reads PCI ids
through; unconnected it is a denial in the journal, not a failure.

## Models

`client/myna-text/data/tasks.json` labels the snap's tasks for Myna Settings, in English.
Every manifest also ships in the snap base (`$SNAP/catalog/`), so the daemon
lists the models a component would add before it is installed.

`models/<component>/` is the single source of a component: its manifest
(the capability the daemon declares, the kind's keys, licence and summary),
its NOTICE and any config; each file's sha256 and url are in the model
registry (`server/src/myna/models/data/`). `dev/stage-models.py`
stages the files, and `dev/sync-components.py` writes the component stanzas
of `snap/snapcraft.yaml` (`make lint-snaps` fails when they drift).

## Training the tagger

`dev/tagger/` rebuilds `myna-disfluency-en` from nothing, on the test box
(a GPU, tens of GB of memory; never a laptop):

```bash
dev/tagger/run.sh ~/auto/tagger/work <eval dir> <name>
```

It fetches its text and base model at pinned revisions (`sources.py`,
licences recorded in `data/SOURCES.json`), makes synthetic examples
(`gen.py`), fine-tunes (`train.py`) and exports int8 ONNX (`export.py`)
under a memory cap. The eval sets in `<eval dir>` are kept out of the
examples word for word, then `evaluate.py` scores the model through a
built `myna-text`, against the shipped one and the stutter rule alone.
Nothing is uploaded.

## Shipping a retrain

The tagger has no public home: CI ships the component revision the store
holds, which `dev/fetch-tagger.sh` pins by revision and sha3-384. A new
model reaches the build in three steps:

1. Pin its files' sha256 in the model registry
   (`server/src/myna/models/data/text.json`) and the NOTICE; `dev/download-models.sh` then stages it for a local pack.
2. Pack the component and upload it with a `myna-text` revision:
   `snapcraft upload myna-text_<version>_amd64.snap --component
   model-disfluency-en=myna-text+model-disfluency-en.comp --release=edge`.
   Check it first with `review-tools.component-review <comp> <snap>`.
3. Point `dev/fetch-tagger.sh` at the store's new component revision and
   the downloaded file's sha3-384, and the revision in the comment of
   `.github/workflows/e2e.yml`'s `text-snap` job.
