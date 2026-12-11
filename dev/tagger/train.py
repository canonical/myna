"""Fine-tune MiniLM as the 4-tag word tagger on gen.py's examples.

    python train.py <base_dir> <data_dir> <out_dir> [--epochs N] [--lr X]

Tags a word at its first sub-word. Prints word DELETE precision and recall
on the dev examples after each epoch, at each tau a DELETE may need.
"""

from __future__ import annotations

import argparse
import json
import random
import time

import torch
from transformers import AutoModelForTokenClassification, AutoTokenizer

BATCH = 128
MAXLEN = 256
TAUS = (0.5, 0.7, 0.9, 0.95, 0.98, 0.99)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("base")
    ap.add_argument("data")
    ap.add_argument("out")
    ap.add_argument("--epochs", type=int, default=2)
    ap.add_argument("--lr", type=float, default=1e-4)
    args = ap.parse_args()
    random.seed(0)
    torch.manual_seed(0)
    tok = AutoTokenizer.from_pretrained(args.base)
    model = AutoModelForTokenClassification.from_pretrained(args.base, num_labels=4).cuda()

    def load(name: str) -> list[dict]:
        with open(f"{args.data}/{name}.jsonl") as f:
            return [json.loads(line) for line in f]

    def encode(batch: list[dict]):
        enc = tok(
            [b["t"] for b in batch],
            is_split_into_words=True,
            truncation=True,
            max_length=MAXLEN,
            padding=True,
            return_tensors="pt",
        )
        labels = torch.full(enc["input_ids"].shape, -100)
        for i, b in enumerate(batch):
            prev = None
            for j, w in enumerate(enc.word_ids(i)):
                if w is not None and w != prev:
                    labels[i, j] = b["y"][w]
                prev = w
        return enc, labels

    def evaluate(rows: list[dict]) -> dict:
        model.eval()
        counts = {tau: [0, 0, 0] for tau in TAUS}
        with torch.no_grad():
            for i in range(0, len(rows), 256):
                enc, labels = encode(rows[i : i + 256])
                with torch.autocast("cuda", dtype=torch.float16):
                    logits = model(**{k: v.cuda() for k, v in enc.items()}).logits
                p = logits.float().softmax(-1).cpu()
                m = labels != -100
                gold = (labels == 1) & m
                for tau in TAUS:
                    pred = (p.argmax(-1) == 1) & (p[..., 1] >= tau) & m
                    c = counts[tau]
                    c[0] += (pred & gold).sum().item()
                    c[1] += (pred & ~gold).sum().item()
                    c[2] += (~pred & gold).sum().item()
        model.train()
        return {
            tau: {
                "precision": round(tp / max(1, tp + fp), 4),
                "recall": round(tp / max(1, tp + fn), 4),
            }
            for tau, (tp, fp, fn) in counts.items()
        }

    train, dev = load("train"), load("dev")
    steps = args.epochs * (len(train) // BATCH)
    opt = torch.optim.AdamW(model.parameters(), lr=args.lr, weight_decay=0.01)
    sched = torch.optim.lr_scheduler.OneCycleLR(
        opt, max_lr=args.lr, total_steps=steps, pct_start=0.06, anneal_strategy="linear"
    )
    scaler = torch.amp.GradScaler()
    model.train()
    step, t0 = 0, time.time()
    for epoch in range(args.epochs):
        random.shuffle(train)
        for i in range(0, len(train) - BATCH + 1, BATCH):
            enc, labels = encode(train[i : i + BATCH])
            with torch.autocast("cuda", dtype=torch.float16):
                loss = model(**{k: v.cuda() for k, v in enc.items()}, labels=labels.cuda()).loss
            opt.zero_grad()
            scaler.scale(loss).backward()
            scaler.unscale_(opt)
            torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
            scaler.step(opt)
            scaler.update()
            sched.step()
            step += 1
            if step % 500 == 0:
                print(
                    f"step {step}/{steps} loss {loss.item():.4f} {time.time() - t0:.0f}s",
                    flush=True,
                )
        print("epoch", epoch, "dev DELETE by tau", json.dumps(evaluate(dev)), flush=True)
    model.save_pretrained(args.out)
    tok.save_pretrained(args.out)
    print("done", flush=True)


if __name__ == "__main__":
    main()
