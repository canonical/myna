#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.12,<3.13"
# dependencies = [
#     "torch==2.15.0",
#     "transformers==4.57.6",
#     "onnx==1.23.2",
#     "onnxruntime==1.27.0",
#     "huggingface_hub",
#     "numpy",
#     "safetensors",
# ]
#
# [tool.uv.sources]
# torch = { index = "pytorch-cpu" }
#
# [[tool.uv.index]]
# name = "pytorch-cpu"
# url = "https://download.pytorch.org/whl/cpu"
# explicit = true
# ///
"""Export OpenAI's Whisper base as a language detector, in int8 ONNX.

    dev/language-detector/export_whisper_lid_onnx.py OUTDIR
    dev/language-detector/export_whisper_lid_onnx.py --stamp

Detecting the language is the encoder and one decoder step from the start
token, read at the language tokens only. So the decoder here has a one-row
embedding (the start token) and an output projection cut to the language
rows, which leaves the 52k-row vocabulary out: about 45 MB as int8 against
145 MB for the whole model. Writes encoder.int8.onnx, decoder.int8.onnx,
languages.json (the language codes, in the decoder's output order) and
mel-filters.npy (the 80 x 201 filterbank the feature extractor uses).

The encoder takes 7 s of mel frames, not the 30 s Whisper was trained on:
the window the guard listens to is 3 s, and the padding was most of the
detector's time (142 ms a window at 10 s, 95 ms at 7 s, one thread). On FLEURS,
first windows and the rule as in ``language_guard.verdict`` (25 supported
languages and 11 others, 15 clips each, clean and in 5 dB babble) 7 s keeps
every catch within one session per language and flags the same clean clips;
one Maltese clip in babble reads as Arabic at 7 s and not at 10 s, and does not
recur on 1053 other babble sessions. See ``.kb/language-guard.md``.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

import numpy as np
import onnx
import torch
from huggingface_hub import snapshot_download
from onnxruntime.quantization import QuantType, quantize_dynamic
from transformers import WhisperFeatureExtractor, WhisperForConditionalGeneration
from transformers.models.whisper import modeling_whisper

REPO = "openai/whisper-base"
REVISION = "e37978b90ca9030d5170a5c07aadb050351a65bb"
# What a staged directory says it was made from: the checkpoint, and this
# script's output format (bump it when the files change shape).
STAMP = f"{REPO}@{REVISION}+onnx3"
FRAMES = 700  # mel frames of 10 ms the encoder takes (7 s)


class Encoder(torch.nn.Module):
    def __init__(self, model: WhisperForConditionalGeneration) -> None:
        super().__init__()
        self.encoder = model.model.encoder

    def forward(self, mel: torch.Tensor) -> torch.Tensor:
        # The stock forward insists on 3000 frames; this is its body on fewer.
        enc = self.encoder
        x = torch.nn.functional.gelu(enc.conv1(mel))
        x = torch.nn.functional.gelu(enc.conv2(x)).permute(0, 2, 1)
        x = x + enc.embed_positions.weight[: x.shape[1]]
        for layer in enc.layers:
            x = layer(x, attention_mask=None, layer_head_mask=None)[0]
        return enc.layer_norm(x)


class Step(torch.nn.Module):
    """The decoder's first step, logits at the language tokens only."""

    def __init__(
        self, model: WhisperForConditionalGeneration, start: int, langs: list[int]
    ) -> None:
        super().__init__()
        decoder = model.model.decoder
        row = decoder.embed_tokens.weight[start].detach().clone()[None]
        decoder.embed_tokens = torch.nn.Embedding.from_pretrained(row)
        self.decoder = decoder
        self.register_buffer("projection", model.proj_out.weight[langs].detach().clone())

    def forward(self, encoded: torch.Tensor) -> torch.Tensor:
        ids = torch.zeros((1, 1), dtype=torch.long)
        hidden = self.decoder(input_ids=ids, encoder_hidden_states=encoded, use_cache=False)
        return hidden.last_hidden_state[:, -1] @ self.projection.T


def main(out: Path) -> None:
    # One token attends to itself: no mask to build, and the builder's vmap
    # does not trace.
    modeling_whisper.create_causal_mask = lambda *args, **kwargs: None
    out.mkdir(parents=True, exist_ok=True)
    src = snapshot_download(
        REPO,
        revision=REVISION,
        allow_patterns=["*.json", "*.txt", "model.safetensors"],
    )
    model = WhisperForConditionalGeneration.from_pretrained(src).eval()
    lang_to_id: dict[str, int] = model.generation_config.lang_to_id
    codes = [token.strip("<|>") for token in lang_to_id]
    ids = list(lang_to_id.values())
    start = model.generation_config.decoder_start_token_id
    if start != 50258:
        raise SystemExit(f"unexpected start token {start}")

    mel = torch.zeros((1, 80, FRAMES))
    encoded = torch.zeros((1, FRAMES // 2, model.config.d_model))
    with torch.no_grad():
        for name, module, example, inp in (
            ("encoder", Encoder(model), mel, "mel"),
            ("decoder", Step(model, start, ids), encoded, "encoded"),
        ):
            fp32 = out / f"{name}.fp32.onnx"
            torch.onnx.export(
                module,
                (example,),
                str(fp32),
                input_names=[inp],
                output_names=["encoded" if name == "encoder" else "logits"],
                opset_version=17,
                dynamo=False,
            )
            onnx.checker.check_model(str(fp32))
            quantize_dynamic(fp32, out / f"{name}.int8.onnx", weight_type=QuantType.QInt8)
            fp32.unlink()
            (out / f"{name}.fp32.onnx.data").unlink(missing_ok=True)
    (out / "languages.json").write_text(json.dumps(codes) + "\n", encoding="utf-8")
    filters = WhisperFeatureExtractor.from_pretrained(src).mel_filters
    np.save(out / "mel-filters.npy", np.asarray(filters, dtype=np.float32).T)
    (out / "UPSTREAM_REVISION").write_text(f"{STAMP}\n", encoding="utf-8")
    for f in sorted(out.iterdir()):
        print(f"{f.stat().st_size / 1e6:8.1f} MB  {f.name}")


if __name__ == "__main__":
    if sys.argv[1:] == ["--stamp"]:
        print(STAMP)
    else:
        main(Path(sys.argv[1]))
