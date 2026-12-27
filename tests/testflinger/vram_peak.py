"""Peak GPU memory of the CUDA engine over a long streamed dictation.

    vram_peak.py MODEL_DIR [SECONDS]

Streams LibriSpeech clips end to end (default 302 s, 8x real time) through the
adapter and reports the highest memory this process held, read from nvidia-smi.
"""

import asyncio
import os
import subprocess
import sys
import threading
import time
from pathlib import Path

import numpy as np
from fp16_gate import ParakeetAdapter, decode, librispeech, pcm_bytes


def used_mib() -> int:
    out = subprocess.run(
        ["nvidia-smi", "--query-compute-apps=pid,used_memory", "--format=csv,noheader,nounits"],  # noqa: S607
        capture_output=True,
        text=True,
        check=False,
    ).stdout
    for line in out.splitlines():
        pid, mib = (f.strip() for f in line.split(","))
        if int(pid) == os.getpid():
            return int(mib)
    return 0


async def main() -> None:
    model, seconds = Path(sys.argv[1]), float(sys.argv[2]) if len(sys.argv) > 2 else 302.0
    clips = [c[2] for c in librispeech()]
    speech = np.concatenate(clips * (1 + int(seconds * 16000 / sum(len(c) for c in clips))))
    speech = speech[: int(seconds * 16000)]
    peak = 0
    stop = threading.Event()

    def sample() -> None:
        nonlocal peak
        while not stop.is_set():
            peak = max(peak, used_mib())
            time.sleep(0.25)

    thread = threading.Thread(target=sample)
    thread.start()
    adapter = ParakeetAdapter(model, device="cuda", streaming=True)
    text = await decode(adapter, pcm_bytes(speech), True, "en")
    stop.set()
    thread.join()
    sys.stdout.write(f"{model.name} {seconds:.0f} s: peak {peak} MiB, {len(text.split())} words\n")


if __name__ == "__main__":
    asyncio.run(main())
