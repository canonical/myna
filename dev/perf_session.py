#!/usr/bin/env python3
"""One dictation session per repeat through the built daemon, for the perf gate.

Run by dev/perf_gate.py under dev/gated-tests.sh (a private bus, PipeWire graph
with a virtual microphone and IBus): the tree's ``myna-desktop`` runs in a
systemd scope of its own, finds the tree's backend in its provider directory,
and a GTK entry on a private X server is the focused field. Per session a
clip is played into the virtual microphone in real time between two
``myna-desktop --toggle``; the latency is the stop to the last change of the
field, which is what the user waits for.

Prints one JSON line: ``{"reps": [...], "daemon_memory_mb": x}``, each rep the
shape ``perf_gate.summarise`` reads, with the daemon's numbers as ``client_*``
beside the backend's.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import wave
from pathlib import Path

from perf_gate import Perf, cgroup_dir, cpu_seconds, memory_peak_mb

BUS_NAME = "com.canonical.Myna.Dictation"
FIELD = """\
import json, signal, sys, time
import gi
gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk

log = open(sys.argv[1], "a", buffering=1)
app = Gtk.Application(application_id="org.example.PerfField")


def activate(app):
    window = Gtk.ApplicationWindow(application=app, title="perf-field")
    entry = Gtk.Entry()
    window.set_child(entry)
    window.present()
    entry.grab_focus()
    entry.connect(
        "changed", lambda e: log.write(f"{time.time()}\\t{json.dumps(e.get_text())}\\n")
    )
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, lambda: entry.set_text("") or True)


app.connect("activate", activate)
app.run([])
"""


def run(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, capture_output=True, text=True, **kw)  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml


def wait_for(what: str, test, seconds: float) -> None:
    deadline = time.time() + seconds
    while not test():
        if time.time() > deadline:
            raise RuntimeError(f"timed out waiting for {what}")
        time.sleep(0.1)


def scoped(argv: list[str], real_runtime: str) -> subprocess.Popen:
    """``argv`` in a scope of its own under the real user manager, with this
    (private) environment: the scope's cgroup is then the process's alone."""
    private = [f"{k}={v}" for k, v in os.environ.items()]
    env = {
        **os.environ,
        "XDG_RUNTIME_DIR": real_runtime,
        "DBUS_SESSION_BUS_ADDRESS": f"unix:path={real_runtime}/bus",
    }
    return subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [  # noqa: S607 - PATH tool of the measured machine; approval in lint-suppressions.toml
            "systemd-run",
            "--user",
            "--scope",
            "--collect",
            "-q",
            "-p",
            "MemoryAccounting=yes",
            "env",
            *private,
            *argv,
        ],
        env=env,
    )


def field_events(log: Path) -> list[tuple[float, str]]:
    if not log.exists():
        return []
    out = []
    for line in log.read_text().splitlines():
        ts, _, text = line.partition("\t")
        out.append((float(ts), json.loads(text)))
    return out


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--daemon", type=Path, required=True)
    ap.add_argument("--provider-dir", type=Path, required=True)
    ap.add_argument("--server-pid", type=int, required=True)
    ap.add_argument("--clip", type=Path, required=True)
    ap.add_argument("--repeats", type=int, default=4)
    ap.add_argument("--real-runtime", required=True)
    args = ap.parse_args(argv)

    scratch = Path(tempfile.mkdtemp(prefix="perf-session-", dir=os.environ.get("TMPDIR")))
    procs: list[subprocess.Popen] = []
    try:
        with wave.open(str(args.clip)) as w:
            audio_s = w.getnframes() / w.getframerate()
        os.environ["DISPLAY"] = display = f":{90 + os.getpid() % 100}"
        procs.append(
            subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
                ["Xvfb", display, "-screen", "0", "800x300x24"],  # noqa: S607 - PATH tool of the measured machine; approval in lint-suppressions.toml
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        )
        time.sleep(1)
        (scratch / "field.py").write_text(FIELD)
        log = scratch / "field.log"
        procs.append(
            subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
                ["python3", str(scratch / "field.py"), str(log)],  # noqa: S607 - PATH tool of the measured machine; approval in lint-suppressions.toml
                env={**os.environ, "GDK_BACKEND": "x11", "GTK_IM_MODULE": "ibus"},
            )
        )
        field = procs[-1]
        time.sleep(2)
        run(["xdotool", "search", "--name", "perf-field", "windowfocus"])

        cfg = scratch / "cfg"
        cfg.mkdir()
        os.environ["MYNA_CONFIG_DIR"] = str(cfg)
        daemon = scoped(
            [str(args.daemon), "--provider-dir", str(args.provider_dir), "--control"],
            args.real_runtime,
        )
        procs.append(daemon)
        wait_for(
            "the daemon on the bus",
            lambda: run(["busctl", "--user", "status", BUS_NAME]).returncode == 0,
            60,
        )
        dcg, scg = cgroup_dir(daemon.pid), cgroup_dir(args.server_pid)
        if not dcg.name.startswith("run-"):
            raise RuntimeError(f"the daemon is not in a scope of its own: {dcg}")

        def toggle() -> None:
            r = run([str(args.daemon), "--toggle"])
            if r.returncode != 0:
                raise RuntimeError(f"toggle failed: {r.stdout} {r.stderr}")

        def session(i: int) -> dict:
            field.send_signal(signal.SIGUSR1)
            time.sleep(0.5)
            dperf, sperf = Perf(daemon.pid), Perf(args.server_pid)
            d0, s0 = cpu_seconds(dcg), cpu_seconds(scg)
            started = time.time()
            toggle()
            time.sleep(1.0)
            run(["pw-play", "--target", "myna-virtual-speaker", str(args.clip)])
            time.sleep(0.3)
            stopped = time.time()
            toggle()
            while True:
                events = [e for e in field_events(log) if e[0] > started]
                quiet = time.time() - (events[-1][0] if events else stopped)
                if time.time() > stopped + 3 and quiet > 3:
                    break
                if time.time() > stopped + 60:
                    raise RuntimeError("the field kept changing for 60 s after stop")
            if not events or not events[-1][1].strip():
                raise RuntimeError(f"session {i}: nothing was typed into the field")
            wall = time.time() - started
            d_cpu, s_cpu = cpu_seconds(dcg) - d0, cpu_seconds(scg) - s0
            dc, sc = dperf.stop(), sperf.stop()
            return {
                "latencies": [max(events[-1][0] - stopped, 0.0)],
                "audio_s": audio_s,
                "cpu_s": s_cpu,
                "instructions": sc["instructions"],
                "context_switches": sc.get("context-switches", 0.0),
                "wall_s": wall,
                "client_cpu_s": d_cpu,
                "client_instructions": dc["instructions"],
                "client_context_switches": dc.get("context-switches", 0.0),
                "client_memory_mb": memory_peak_mb(dcg),
                "wer": 0.0,
                "text": events[-1][1],
            }

        session(-1)
        reps = [session(i) for i in range(args.repeats)]
        print(json.dumps({"reps": reps}))
        return 0
    finally:
        for p in reversed(procs):
            p.send_signal(signal.SIGTERM)
        for p in procs:
            try:
                p.wait(10)
            except subprocess.TimeoutExpired:
                p.kill()
        shutil.rmtree(scratch, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
