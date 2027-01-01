#!/usr/bin/python3
"""Dictations through the running Myna daemon across a real suspend to RAM.

Run by suspend.sh as the lab machine's user, inside its lingering user
manager, beside continuity.py (whose IBus field and D-Bus helpers it
reuses). A virtual microphone plays English clips, the IBus field collects
what the daemon commits, and `rtcwake -m mem` puts the machine to sleep for
real:

  1. a control dictation of a clip: its transcript is the reference
  2. the same clip, and mid-speech the machine sleeps for WAKE seconds: on
     resume the dictation must end (state idle) within SETTLE seconds, and
     what it typed must be words of the reference, none twice over
  3. the same clip again on the same daemon: the reference again

The kernel log and /sys/power/suspend_stats say whether the machine went
to sleep, and which kind (deep is S3, s2idle is not).
"""

import json
import re
import subprocess
import sys
import tempfile
import threading
import time
import wave
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import continuity as c  # noqa: E402

WAKE = 20
SETTLE = 90
TOOLS = Path(__file__).resolve().parents[2] / "e2e-tests" / "tools"
READINGS = [f"voice-past-dictations-reading-{n}.wav" for n in range(1, 7)]
SPEAK_BEFORE_SLEEP = 7.0


def log(msg):
    print(f"suspend: {msg}", flush=True)


def sh(*cmd, check=True):
    return subprocess.run(cmd, capture_output=True, text=True, check=check).stdout


def clip(path):
    """Six distinct sentences one after another, about 28 s of speech."""
    frames, params = [], None
    for name in READINGS:
        with wave.open(str(TOOLS / name)) as w:
            params = w.getparams()
            frames.append(w.readframes(w.getnframes()))
            frames.append(b"\0" * (w.getframerate() * 2 * 3 // 10))
    with wave.open(str(path), "wb") as out:
        out.setparams(params)
        out.writeframes(b"".join(frames))


def node(name):
    for n in json.loads(sh("pw-dump")):
        if n.get("info", {}).get("props", {}).get("node.name") == name:
            return n["id"]
    return None


def virtual_mic():
    """A pw-loopback sink/source pair, the source as the default microphone."""
    subprocess.run(
        [
            "systemd-run",
            "--user",
            "--quiet",
            "--collect",
            "--unit=labmic",
            "pw-loopback",
            "-m",
            "[ FL ]",
            "--capture-props=media.class=Audio/Sink node.name=lab_mic_in node.description=LabMicIn",
            "--playback-props=media.class=Audio/Source node.name=lab_mic node.description=LabMic",
        ],
        check=True,
    )
    for _ in range(50):
        if node("lab_mic") and node("lab_mic_in"):
            break
        time.sleep(0.2)
    else:
        sys.exit("suspend: no virtual microphone")
    sh("wpctl", "set-default", str(node("lab_mic")))
    sh("wpctl", "set-default", str(node("lab_mic_in")))


def words(text):
    return re.findall(r"[a-z0-9']+", text.lower())


def ngrams(ws, n=3):
    return Counter(tuple(ws[i : i + n]) for i in range(len(ws) - n + 1))


class Field:
    """The commits the IBus field printed, with the time each arrived."""

    def __init__(self, child):
        self.commits = []
        self.lock = threading.Lock()
        threading.Thread(target=self._read, args=(child.stdout,), daemon=True).start()

    def _read(self, out):
        for line in out:
            if line.startswith("commit"):
                with self.lock:
                    self.commits.append((time.monotonic(), line[len("commit") :].strip()))

    def since(self, mark):
        with self.lock:
            return [t for at, t in self.commits if at >= mark]


def power():
    """(selected sleep state, successful suspends so far)."""
    mem = Path("/sys/power/mem_sleep").read_text().strip()
    ok = int(Path("/sys/power/suspend_stats/success").read_text())
    return mem, ok


def kernel_suspends():
    out = subprocess.run(
        ["sudo", "-n", "journalctl", "-k", "-b", "--no-pager", "-o", "cat"],
        capture_output=True,
        text=True,
    ).stdout
    return [
        line
        for line in out.splitlines()
        if "PM: suspend entry" in line or "PM: suspend exit" in line
    ]


def speak(wav):
    return subprocess.Popen(["pw-cat", "--playback", "--target", "lab_mic_in", str(wav)])


def finish(daemon, player, seconds=SETTLE):
    s = daemon.wait(lambda s: s in ("idle", "error"), seconds)
    player.kill()
    return s


def main():
    failures = []
    wav = Path(tempfile.mkdtemp(prefix="suspend-")) / "clip.wav"
    clip(wav)

    mem, ok_before = power()
    log(f"/sys/power/mem_sleep: {mem}")
    log(f"suspend_stats success before: {ok_before}")
    if not Path("/sys/class/rtc/rtc0/wakealarm").exists():
        sys.exit("suspend: FAIL: no rtc0 wakealarm, rtcwake cannot wake this machine")
    sh("sudo", "-n", "true")

    c.start_ibus()
    child = c.hold_field()
    field = Field(child)
    virtual_mic()
    sh("systemctl", "--user", "start", "xdg-desktop-portal.service")
    sh("systemctl", "--user", "restart", c.UNIT)
    daemon = c.Daemon()
    if daemon.wait(lambda s: s == "idle", 60) != "idle":
        sys.exit(f"suspend: FAIL: the daemon did not come up (state {daemon.state()})")
    pid = c.unit_pid(c.UNIT)
    pw_pid = c.unit_pid("pipewire.service")

    def dictate_whole(label):
        mark = time.monotonic()
        daemon.toggle()
        if daemon.wait(lambda s: s == "recording", 15) != "recording":
            return None, f"{label}: did not start recording (state {daemon.state()})"
        player = speak(wav)
        player.wait()
        time.sleep(1)
        daemon.toggle()
        s = daemon.wait(lambda s: s in ("idle", "error"), 120)
        if s != "idle":
            return None, f"{label}: ended {s}"
        time.sleep(1)
        return " ".join(field.since(mark)), None

    # 1. the reference
    ref, f = dictate_whole("control")
    log(f"control transcript: {ref!r}")
    if f or not words(ref or ""):
        sys.exit(f"suspend: FAIL: no reference to compare with ({f or 'nothing typed'})")
    ref_w, ref_3 = words(ref), ngrams(words(ref))

    # 2. the same clip, and the machine sleeps mid-speech
    mark = time.monotonic()
    daemon.toggle()
    if daemon.wait(lambda s: s == "recording", 15) != "recording":
        sys.exit(f"suspend: FAIL: session 2 did not start recording (state {daemon.state()})")
    player = speak(wav)
    time.sleep(SPEAK_BEFORE_SLEEP)
    entries = len(kernel_suspends())
    log(f"rtcwake -m mem -s {WAKE} at state {daemon.state()}")
    t0 = time.time()
    r = subprocess.run(
        ["sudo", "-n", "rtcwake", "-m", "mem", "-s", str(WAKE)], capture_output=True, text=True
    )
    slept = time.time() - t0
    log(f"rtcwake rc {r.returncode} after {slept:.1f} s: {(r.stdout + r.stderr).strip()!r}")
    t_resume = time.monotonic()
    if r.returncode:
        failures.append(f"rtcwake failed ({r.returncode})")
    state = finish(daemon, player)
    ended_in = time.monotonic() - t_resume
    log(f"after resume: state {state} in {ended_in:.1f} s")
    if state != "idle":
        failures.append(f"the dictation did not end after the resume (state {state})")
        if state == "recording":
            daemon.toggle()
            daemon.wait(lambda s: s == "idle", 30)
    time.sleep(2)
    t2 = " ".join(field.since(mark))
    log(f"interrupted transcript: {t2!r}")
    w2 = words(t2)
    if not w2:
        failures.append(
            "the interrupted dictation typed nothing, so the audio before the sleep was lost"
        )
    else:
        unknown = [w for w in w2 if w not in set(ref_w)]
        if len(unknown) > max(2, len(w2) // 5):
            failures.append(f"words the reference lacks: {unknown}")
        twice = {g: n for g, n in ngrams(w2).items() if n > ref_3.get(g, 0)}
        if twice:
            failures.append(f"text typed twice: {twice}")
        if len(w2) > len(ref_w) + 2:
            failures.append(f"more words than the reference: {len(w2)} against {len(ref_w)}")

    # the machine really slept
    mem_after, ok_after = power()
    ker = kernel_suspends()
    log(f"suspend_stats success after: {ok_after}")
    for line in ker:
        log(f"kernel: {line}")
    if ok_after <= ok_before:
        failures.append(
            "/sys/power/suspend_stats/success did not grow: the machine did not suspend"
        )
    if len(ker) <= entries:
        failures.append("no new 'PM: suspend entry' in the kernel log")
    kind = (
        "deep (S3)"
        if any("(deep)" in x for x in ker[entries:])
        else ("s2idle" if any("(s2idle)" in x for x in ker[entries:]) else "unknown")
    )
    log(f"KIND: {kind}; slept about {slept:.0f} s of a requested {WAKE}")
    if slept < WAKE - 5:
        failures.append(f"rtcwake came back after {slept:.0f} s: the machine did not stay asleep")

    # 3. the next dictation, with no restart
    t3, f = dictate_whole("after resume")
    log(f"after-resume transcript: {t3!r}")
    if f:
        failures.append(f)
    else:
        w3 = words(t3)
        miss = [w for w in ref_w if w not in set(w3)]
        if not w3 or len(miss) > len(ref_w) // 5:
            failures.append(f"the dictation after the resume typed {len(w3)} words, missing {miss}")
    if c.unit_pid(c.UNIT) != pid:
        failures.append("the daemon restarted")
    if c.unit_pid("pipewire.service") != pw_pid:
        log("note: PipeWire restarted")
    lost = c.losses("2000-01-01")
    for line in lost:
        log(f"daemon: {line}")

    child.terminate()
    if failures:
        sys.exit("suspend: FAIL\n" + "\n".join(failures))
    log(f"PASS ({kind}): slept mid-speech, clean end in {ended_in:.0f} s, next dictation ok")


if __name__ == "__main__":
    main()
