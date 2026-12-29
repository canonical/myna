#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.12,<3.13"
# dependencies = [
#     "onnx==1.22.0",
# ]
# ///
"""Move the int8 encoder's weights out of its protobuf into a file beside it.

    dev/parakeet/externalize_encoder.py MODEL_DIR

Reads ``encoder-model.int8.onnx`` in MODEL_DIR and rewrites it, in place, as a
small graph file plus ``encoder-model.int8.onnx.data`` holding the same
tensors. ONNX Runtime maps the data file instead of parsing the weights into
a second private copy: the server's anonymous memory falls by about 380 MB
(1329 to 951 MB over 20 sessions on chug) with byte-identical transcripts
(20 of 20 FLEURS clips). The graph is unchanged, so prepacking stays on; turning
it off puts the weights in page cache but changes the output.

The output is a pure function of the input and the pinned onnx: tensors keep
their order, the data file is one concatenation, and the file is not
written when it already is the converted layout. A hard link into the model
cache is replaced, never written through.
"""

from __future__ import annotations

import sys
from pathlib import Path

import onnx
from onnx.external_data_helper import convert_model_to_external_data

ENCODER = "encoder-model.int8.onnx"
THRESHOLD = 1024


def externalize(model_dir: Path) -> bool:
    """Convert ``model_dir``'s encoder, False when it already is converted."""
    graph = model_dir / ENCODER
    data = model_dir / f"{ENCODER}.data"
    if data.exists():
        return False
    model = onnx.load(str(graph))
    convert_model_to_external_data(
        model, all_tensors_to_one_file=True, location=data.name, size_threshold=THRESHOLD
    )
    staging = model_dir / f"{ENCODER}.new"
    onnx.save_model(model, str(staging))
    data.chmod(0o644)
    graph.unlink()
    staging.rename(graph)
    return True


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    changed = externalize(Path(argv[1]))
    print("externalized" if changed else "already externalized")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
