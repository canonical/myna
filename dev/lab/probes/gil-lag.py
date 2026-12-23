#!/usr/bin/env python3
"""faster-whisper decoding in a thread while the main thread ticks every
10 ms: the longest tick gap says how long the decode held the GIL.
Usage: gil-lag.py MODEL_DIR WAV CPU_THREADS WORD_TIMESTAMPS(0|1)"""

import sys
import threading
import time
import wave

import numpy as np
from faster_whisper import WhisperModel

model_dir, wav, threads, words = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4] == "1"
with wave.open(wav) as src:
    frames = src.readframes(src.getnframes())
samples = np.frombuffer(frames, dtype=np.int16).astype(np.float32) / 32768
model = WhisperModel(model_dir, device="cpu", cpu_threads=threads)
list(model.transcribe(samples[:16000], language="en")[0])
done = threading.Event()
took = []


def decode() -> None:
    start = time.monotonic()
    list(model.transcribe(samples, language="en", word_timestamps=words, beam_size=5)[0])
    took.append(time.monotonic() - start)
    done.set()


threading.Thread(target=decode).start()
last, worst, gaps = time.monotonic(), 0.0, []
while not done.is_set():
    time.sleep(0.01)
    now = time.monotonic()
    if now - last > 0.1:
        gaps.append(round(now - last, 2))
    worst, last = max(worst, now - last), now
sys.stdout.write(
    f"threads={threads} words={words} audio={len(samples) / 16000:.0f}s decode={took[0]:.1f}s "
    f"worst_tick_gap={worst * 1000:.0f}ms gaps>100ms={gaps}\n"
)
