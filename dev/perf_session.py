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
import contextlib
import json
import os
import shutil
import signal
import socket as socketlib
import subprocess
import sys
import tempfile
import threading
import time
import wave
from pathlib import Path

import soak_sample
from perf_gate import Perf, anon_mb, cgroup_dir, cpu_seconds, cpu_split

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
    GLib.timeout_add(700, lambda: open(sys.argv[2], "w").close() or False)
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


def die_with_parent() -> None:
    """For ``preexec_fn``: the kernel kills the child when this process
    dies, so a killed run cannot leave its daemon spinning behind."""
    import ctypes

    ctypes.CDLL(None, use_errno=True).prctl(1, signal.SIGKILL)  # PR_SET_PDEATHSIG


def scoped(argv: list[str], real_runtime: str, out: Path) -> subprocess.Popen:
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
        stdout=out.open("w"),
        stderr=subprocess.STDOUT,
        preexec_fn=die_with_parent,
    )


def field_events(log: Path) -> list[tuple[float, str]]:
    if not log.exists():
        return []
    out = []
    text = log.read_text()
    # The field may be mid-write: only whole lines count.
    for line in text[: text.rfind("\n") + 1].splitlines():
        ts, _, text = line.partition("\t")
        out.append((float(ts), json.loads(text)))
    return out


def settled(
    events: list[tuple[float, str]], stopped: float, now: float, quiet: float = 2.0
) -> bool:
    """Whether a session's field has been still for ``quiet`` seconds since the
    stop: a change that came long before the stop (the text of a long clip stops
    growing while it is still being spoken) says nothing about the final text,
    which lands after the stop. An empty field is no text: the clear that
    precedes a session fires a change of its own, and the final text of a
    session that committed nothing before the stop lands seconds later."""
    texts = [e for e in events if e[1].strip()]
    return bool(texts) and now - max(texts[-1][0], stopped) > quiet


def profile_marks(session: int, stop_mono: int, stopped: float, last: float, first: float) -> None:
    """Under ``make profile``: this session's stop poke and field changes on the
    ``CLOCK_MONOTONIC`` the daemon and the backend stamp their zones with."""
    out = os.environ.get("MYNA_PROFILE_DIR")
    if not out:
        return
    skew = time.monotonic_ns() - int(time.time() * 1e9)
    with (Path(out) / f"harness-{os.getpid()}.jsonl").open("a") as f:
        for name, wall in (
            ("harness.stop_poke", stopped),
            ("harness.field_first", first),
            ("harness.field_final", last),
        ):
            stamp = stop_mono if name == "harness.stop_poke" else int(wall * 1e9) + skew
            row = {
                "p": os.getpid(),
                "t": 0,
                "n": name,
                "s": stamp,
                "d": 0,
                "session": session,
            }
            f.write(json.dumps(row) + "\n")


def machine_row(server_pid: int) -> dict:
    """What the machine was doing, for a soak that sees latency move with no
    process growing: the load average, every thermal zone, and the current
    frequency of the cpus the server's threads last ran on (and the spread
    over all the cpus it may use). MYNA_SOAK_MACHINE=1 turns it on."""
    sys_cpu = Path("/sys/devices/system/cpu")

    def khz(cpu: int) -> int | None:
        with contextlib.suppress(OSError, ValueError):
            return int((sys_cpu / f"cpu{cpu}/cpufreq/scaling_cur_freq").read_text())
        return None

    ran: set[int] = set()
    for stat in Path(f"/proc/{server_pid}/task").glob("*/stat"):
        with contextlib.suppress(OSError, IndexError, ValueError):
            ran.add(int(stat.read_text().rsplit(")", 1)[1].split()[36]))
    try:
        allowed = sorted(os.sched_getaffinity(server_pid))
    except OSError:
        allowed = []
    spread = [f for f in (khz(c) for c in allowed) if f is not None]
    temps: dict[str, int] = {}
    for zone in sorted(Path("/sys/class/thermal").glob("thermal_zone*")):
        with contextlib.suppress(OSError, ValueError):
            kind = (zone / "type").read_text().strip()
            temps[f"{zone.name}:{kind}"] = int((zone / "temp").read_text())
    return {
        "machine": {
            "load": list(os.getloadavg()),
            "ran_on": {str(c): khz(c) for c in sorted(ran)},
            "freq_khz_min_max": [min(spread), max(spread)] if spread else None,
            "temp_mc": temps,
        }
    }


def soak(args, daemon, *, control_toggle, field, log) -> int:
    """One dictation per period for ``--soak-seconds``, rotating the clips, while a
    thread records every process of the tree (the private services, the field, the
    daemon and the server) each ``--sample-every``. A session that fails is logged
    and the soak goes on: a daemon that stopped answering is itself a finding."""
    out = args.out
    out.mkdir(parents=True, exist_ok=True)
    clips = args.soak_clip or [args.clip]
    roots = [os.getpid(), daemon.pid, args.server_pid]
    top = soak_sample.ancestor_running("gated-tests.sh")
    if top:
        roots.append(top)
    stop = threading.Event()

    def sampler() -> None:
        with (out / "samples.jsonl").open("a", buffering=1) as fp:
            while not stop.is_set():
                now = time.time()
                for row in soak_sample.sample_all(roots, os.environ.get("XDG_RUNTIME_DIR")):
                    fp.write(json.dumps({"t": now, **row}) + "\n")
                if os.environ.get("MYNA_SOAK_MACHINE") == "1":
                    fp.write(json.dumps({"t": now, **machine_row(args.server_pid)}) + "\n")
                journal = run(["journalctl", "--user", "--disk-usage"]).stdout
                fp.write(json.dumps({"t": now, "journal": journal.strip()}) + "\n")
                stop.wait(args.sample_every)

    thread = threading.Thread(target=sampler, daemon=True)
    thread.start()
    begun = time.time()
    failures = 0
    i = 0
    try:
        with (out / "sessions.jsonl").open("a", buffering=1) as fp:
            while time.time() - begun < args.soak_seconds:
                clip = clips[i % len(clips)]
                row: dict = {"t": time.time(), "i": i, "clip": clip.name}
                try:
                    field.send_signal(signal.SIGUSR1)
                    time.sleep(0.5)
                    started = time.time()
                    control_toggle()
                    time.sleep(0.5)
                    run(["pw-play", "--target", "myna-virtual-speaker", str(clip)])
                    time.sleep(0.3)
                    stopped = control_toggle()
                    while True:
                        events = [e for e in field_events(log) if e[0] > started]
                        # Text first (a slow backend answers late), then two quiet seconds
                        # counted from the stop at the earliest.
                        if settled(events, stopped, time.time()):
                            break
                        if time.time() > stopped + 16:
                            break
                        time.sleep(0.2)
                    row["latency"] = max(events[-1][0] - stopped, 0.0) if events else None
                    row["chars"] = len(events[-1][1]) if events else 0
                    failures = 0 if events and events[-1][1].strip() else failures + 1
                except Exception as e:  # a failed session is data: logged, and the soak goes on
                    row["error"] = str(e)
                    failures += 1
                fp.write(json.dumps(row) + "\n")
                if daemon.poll() is not None:
                    fp.write(json.dumps({"t": time.time(), "error": "the daemon exited"}) + "\n")
                    return 1
                if failures >= 30:
                    fp.write(json.dumps({"t": time.time(), "error": "30 failures in a row"}) + "\n")
                    return 1
                i += 1
                # An overrunning session skips to the next tick rather than bunching.
                while begun + i * args.period <= time.time():
                    i += 1
                time.sleep(max(begun + i * args.period - time.time(), 0.0))
        return 0
    finally:
        stop.set()
        thread.join(5)


def track_anon(cg: Path, proc: subprocess.Popen) -> list[float]:
    """The peak of ``cg``'s anonymous memory until ``proc`` exits, in a
    one-item list a thread keeps raising (memory.peak counts page cache)."""
    peak = [anon_mb(cg)]

    def sample() -> None:
        while proc.poll() is None:
            with contextlib.suppress(OSError):
                peak[0] = max(peak[0], anon_mb(cg))
            time.sleep(0.1)

    threading.Thread(target=sample, daemon=True).start()
    return peak


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--daemon", type=Path, required=True)
    ap.add_argument("--provider-dir", type=Path, required=True)
    ap.add_argument("--server-pid", type=int, required=True)
    ap.add_argument("--clip", type=Path, required=True)
    ap.add_argument("--repeats", type=int, default=4)
    ap.add_argument("--real-runtime", required=True)
    ap.add_argument(
        "--soak-seconds",
        type=float,
        default=0.0,
        help="instead of --repeats: one dictation per --period for this long, sampling every"
        " process in the tree each --sample-every (dev/soak.py)",
    )
    ap.add_argument("--period", type=float, default=20.0)
    ap.add_argument("--sample-every", type=float, default=60.0)
    ap.add_argument("--soak-clip", type=Path, action="append", default=[])
    ap.add_argument("--out", type=Path, help="soak: where samples.jsonl and sessions.jsonl go")
    ap.add_argument("--server-log", type=Path, help="server log: sessions that ran the detector")
    ap.add_argument("--keep", help="a directory for the daemon log and each session's timeline")
    args = ap.parse_args(argv)

    scratch = Path(tempfile.mkdtemp(prefix="perf-session-", dir=os.environ.get("TMPDIR")))
    procs: list[subprocess.Popen] = []
    perfs: list[Perf] = []
    daemon_log = scratch / "daemon.log"
    try:
        with wave.open(str(args.clip)) as w:
            audio_s = w.getnframes() / w.getframerate()
        read_fd, write_fd = os.pipe()
        xvfb = subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            ["Xvfb", "-displayfd", str(write_fd), "-screen", "0", "800x300x24"],  # noqa: S607 - PATH tool of the measured machine; approval in lint-suppressions.toml
            pass_fds=[write_fd],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        procs.append(xvfb)
        os.close(write_fd)
        with os.fdopen(read_fd) as fd:
            number = fd.readline().strip()
        if not number or xvfb.poll() is not None:
            raise RuntimeError("Xvfb did not start")
        os.environ["DISPLAY"] = f":{number}"
        (scratch / "field.py").write_text(FIELD)
        log = scratch / "field.log"
        procs.append(
            subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
                # The system interpreter: the gate's virtual environment has no PyGObject.
                [
                    "/usr/bin/python3",
                    str(scratch / "field.py"),
                    str(log),
                    str(scratch / "field.ready"),
                ],
                env={**os.environ, "GDK_BACKEND": "x11", "GTK_IM_MODULE": "ibus"},
            )
        )
        field = procs[-1]
        wait_for(
            "the field's window (it exited)" if field.poll() is not None else "the field's window",
            lambda: (scratch / "field.ready").exists() or field.poll() is not None,
            30,
        )
        if field.poll() is not None:
            raise RuntimeError(f"the field exited with {field.returncode} before its window")

        def focused() -> bool:
            run(["xdotool", "search", "--name", "perf-field", "windowfocus"])
            return "perf-field" in run(["xdotool", "getwindowfocus", "getwindowname"]).stdout

        wait_for("the field to hold the focus", focused, 20)

        cfg = scratch / "cfg"
        cfg.mkdir()
        os.environ["MYNA_CONFIG_DIR"] = str(cfg)
        os.environ["MYNA_DEBUG"] = "1"
        daemon_log = scratch / "daemon.log"
        daemon = scoped(
            [str(args.daemon), "--provider-dir", str(args.provider_dir), "--control"],
            args.real_runtime,
            daemon_log,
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

        daemon_anon = track_anon(dcg, daemon)

        control = Path(os.environ["XDG_RUNTIME_DIR"]) / "myna-desktop.sock"

        def toggle() -> float:
            """What ``myna-desktop --toggle`` sends, without its process start:
            the time returned is the moment before the daemon is poked."""
            with socketlib.socket(socketlib.AF_UNIX) as sock:
                at = time.time()
                sock.connect(str(control))
                sock.sendall(b"toggle")
            return at

        def detector_runs() -> int:
            if args.server_log is None or not args.server_log.exists():
                return 0
            return int(args.server_log.read_text(errors="replace").count("language guard heard"))

        def session(i: int) -> dict:
            runs0 = detector_runs()
            field.send_signal(signal.SIGUSR1)
            time.sleep(0.5)
            dperf, sperf = Perf(daemon.pid), Perf(args.server_pid)
            perfs.extend([dperf, sperf])
            d0, s0 = cpu_seconds(dcg), cpu_seconds(scg)
            du0, dsys0 = cpu_split(dcg)
            started = time.time()
            toggle()
            time.sleep(1.0)
            run(["pw-play", "--target", "myna-virtual-speaker", str(args.clip)])
            time.sleep(0.3)
            stopped = toggle()
            stopped_mono = time.monotonic_ns()
            while True:
                events = [e for e in field_events(log) if e[0] > started]
                quiet = time.time() - (events[-1][0] if events else stopped)
                if time.time() > stopped + 3 and quiet > 3:
                    break
                if time.time() > stopped + 60:
                    raise RuntimeError("the field kept changing for 60 s after stop")
            if not events or not events[-1][1].strip():
                raise RuntimeError(
                    f"session {i}: nothing was typed into the field; the daemon said:\n"
                    + daemon_log.read_text()[-2500:]
                )
            profile_marks(i, stopped_mono, stopped, events[-1][0], events[0][0] if events else 0.0)
            keep = args.keep
            if keep:
                Path(keep).mkdir(parents=True, exist_ok=True)
                (Path(keep) / f"session-{i}.json").write_text(
                    json.dumps(
                        {
                            "started": started,
                            "stopped": stopped,
                            "events": [(t - stopped, len(x)) for t, x in events],
                        }
                    )
                )
            wall = time.time() - started
            d_cpu, s_cpu = cpu_seconds(dcg) - d0, cpu_seconds(scg) - s0
            du1, dsys1 = cpu_split(dcg)
            dc, sc = dperf.stop(), sperf.stop()
            return {
                "latencies": [max(events[-1][0] - stopped, 0.0)],
                "audio_s": audio_s,
                "cpu_s": s_cpu,
                "instructions": sc["instructions"],
                "context_switches": sc.get("context-switches", 0.0),
                "voluntary_switches": sc["voluntary_switches"],
                "wall_s": wall,
                "client_cpu_s": d_cpu,
                "client_instructions": dc["instructions"],
                "client_user_s": du1 - du0,
                "client_system_s": dsys1 - dsys0,
                "client_voluntary_switches": dc["voluntary_switches"],
                "client_involuntary_switches": dc["involuntary_switches"],
                "client_context_switches": dc.get("context-switches", 0.0),
                "client_memory_mb": max(daemon_anon[0], anon_mb(dcg)),
                "listened": float(detector_runs() > runs0),
                "wer": 0.0,
                "text": events[-1][1],
            }

        if args.soak_seconds:
            return soak(args, daemon, control_toggle=toggle, field=field, log=log)
        session(-1)
        reps = [session(i) for i in range(args.repeats)]
        print(json.dumps({"reps": reps}))
        return 0
    finally:
        keep = args.keep
        if keep and daemon_log.exists():
            Path(keep).mkdir(parents=True, exist_ok=True)
            shutil.copyfile(daemon_log, Path(keep) / "daemon.log")
        for perf in perfs:
            perf.proc.kill()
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
