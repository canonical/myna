"""Export a fine-tuned tagger to ONNX: fp32 -> dynamic int8 MatMuls -> fp16 word embeddings.

python export.py <ckpt_dir> <out_dir>
"""

import hashlib
import os
import shutil
import sys

import numpy as np
import onnx
import torch
from onnx import TensorProto, helper, numpy_helper
from onnxruntime.quantization import QuantType, quantize_dynamic
from transformers import AutoModelForTokenClassification

ckpt, out = sys.argv[1:3]
os.makedirs(out, exist_ok=True)
model = AutoModelForTokenClassification.from_pretrained(ckpt).eval().cpu()


class Wrap(torch.nn.Module):
    def __init__(self, m):
        super().__init__()
        self.m = m

    def forward(self, input_ids, attention_mask):
        return self.m(input_ids=input_ids, attention_mask=attention_mask).logits


fp32 = os.path.join(out, "tagger.fp32.onnx")
ids = torch.randint(5, 1000, (2, 17))
mask = torch.ones_like(ids)
torch.onnx.export(
    Wrap(model),
    (ids, mask),
    fp32,
    input_names=["input_ids", "attention_mask"],
    output_names=["logits"],
    opset_version=17,
    dynamo=False,
    dynamic_axes={
        "input_ids": {0: "b", 1: "s"},
        "attention_mask": {0: "b", 1: "s"},
        "logits": {0: "b", 1: "s"},
    },
)
int8 = os.path.join(out, "tagger.int8.onnx")
quantize_dynamic(
    fp32, int8, weight_type=QuantType.QInt8, op_types_to_quantize=["MatMul"], per_channel=False
)

m = onnx.load(int8)
vocab = model.config.vocab_size
done = False
for init in list(m.graph.initializer):
    if list(init.dims) == [vocab, model.config.hidden_size]:
        arr = numpy_helper.to_array(init).astype(np.float16)
        m.graph.initializer.remove(init)
        m.graph.initializer.append(numpy_helper.from_array(arr, init.name))
        for node in list(m.graph.node):
            if node.op_type == "Gather" and node.input[0] == init.name:
                orig = node.output[0]
                node.output[0] = orig + "_f16"
                idx = list(m.graph.node).index(node)
                m.graph.node.insert(
                    idx + 1,
                    helper.make_node(
                        "Cast", [orig + "_f16"], [orig], to=TensorProto.FLOAT, name=orig + "_cast"
                    ),
                )
                done = True
        break
if not (done):
    raise AssertionError("word embedding not found")
onnx.checker.check_model(m)
final = os.path.join(out, "tagger.onnx")
onnx.save(m, final)
os.remove(fp32)
os.remove(int8)
for f in ("tokenizer.json", "vocab.txt", "tokenizer_config.json", "special_tokens_map.json"):
    if os.path.exists(os.path.join(ckpt, f)):
        shutil.copy(os.path.join(ckpt, f), out)
for f in sorted(os.listdir(out)):
    p = os.path.join(out, f)
    with open(p, "rb") as source:
        print(hashlib.sha256(source.read()).hexdigest(), os.path.getsize(p), f)
