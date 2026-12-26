#!/usr/bin/env python3
"""Fail on AppArmor denials of Myna's snaps in a journal.

Reads journal text on stdin (or from the files named) and keeps the
`apparmor="DENIED"` lines whose subject is one of our snaps: kernel audit
(`profile=`) and the D-Bus broker (`label=`). Every such denial must match an
ALLOWED entry, or the run fails and the unexpected ones are printed.

The caller picks the window: a journal cursor, or the boot of a throwaway
machine. Myna's lines from before the test would otherwise count.

Usage: journalctl --cursor-file=F | apparmor_denials.py
       apparmor_denials.py journal.log
"""

from __future__ import annotations

import fileinput
import re
import sys
from collections import Counter
from dataclasses import dataclass

OURS = re.compile(r"snap\.myna(-[a-z0-9]+)?\..+")
FIELD = re.compile(r'(\w+)=("[^"]*"|\S+)')
# What tells two denials apart; pids, timestamps and serials do not.
KEY_FIELDS = (
    "subject",
    "comm",
    "operation",
    "capname",
    "name",
    "path",
    "interface",
    "member",
    "mask",
    "denied_mask",
    "peer_label",
)


@dataclass(frozen=True)
class Allowed:
    """A denial we accept, with why and where it is tracked."""

    match: dict[str, str]  # field -> regex the whole value must match
    reason: str

    def matches(self, denial: dict[str, str]) -> bool:
        return all(
            re.fullmatch(pattern, denial.get(field, "")) for field, pattern in self.match.items()
        )


ALLOWED: tuple[Allowed, ...] = (
    Allowed(
        {
            "subject": r"snap\.myna\.myna",
            "operation": r"dbus_.*",
            "path": r"/com/canonical/Myna/Dictation(/.*)?",
            "peer_label": r"(?!unconfined$|snap\.).+",
        },
        "snapd's dbus slot admits only label=unconfined peers (LP: #2171555, myna#53)",
    ),
    Allowed(
        {"operation": "open", "name": r"/sys/fs/cgroup/(.+/)?cpu\.max"},
        "Rust std's available_parallelism walks every ancestor cgroup's cpu.max"
        " and skips what it cannot read",
    ),
    Allowed(
        {
            "subject": r"snap\.myna-(text|diarization|piper)\.server",
            "operation": "open",
            "name": r"/sys/bus/pci/devices/|/sys/devices/pci[^/]+/(.+/)?vendor",
        },
        "ONNX Runtime lists the PCI devices when it creates its environment, with"
        " no switch to turn that off, and runs on the CPU without them; the"
        " store does not auto-connect hardware-observe for myna-text, myna-diarization"
        " or myna-piper",
    ),
    Allowed(
        {"operation": "open", "name": r"/proc/1/mounts"},
        "modelctl v2.0.0-beta.18's lscompute v1.0.0-beta.4 reads PID 1's mount"
        " table to name the mountpoint behind /var/lib/snapd/snaps"
        " (pkg/machine/host/real.go GetMountPoint) and needs mount-observe."
        " The mountpoint is best-effort (pkg/machine/disk/disk.go leaves it nil"
        " on error); sizes come from statfs, and only `modelctl machine` prints"
        " it, so model selection is unchanged",
    ),
    Allowed(
        {"operation": "open", "name": r"/proc/sys/kernel/arch"},
        "snapd's base template grants osrelease and ostype but not arch;"
        " modelctl's lscompute falls back to uname(2)",
    ),
    Allowed(
        {
            "subject": r"snap\.myna-whisper\.server",
            "operation": "open",
            "name": r"/sys/module/amdxdna/srcversion",
        },
        "the FastFlow SDK under the amd-npu engine reads the amdxdna driver's"
        " srcversion; the NPU opens and transcribes without it",
    ),
    Allowed(
        {
            "subject": r"snap\.myna-[a-z]+\.hook\.(install|post-refresh)",
            "operation": "exec|open",
            "name": "/usr/bin/lscpu",
        },
        "the hooks run `lscpu -V` to tell a dev-mode install, where it works, from a"
        " confined one without hardware-observe; the denial is the answer they want",
    ),
    Allowed(
        {"operation": "open", "name": r"/proc/self/environ"},
        "Intel MKL, linked into CTranslate2, reads INTEL_ISA_DISABLE from its own"
        " environ and takes it as unset; snapd's base template lacks the rule",
    ),
    Allowed(
        {"operation": "mknod", "name": r"/dev/shm/sem\.\w+"},
        "faster-whisper's generate_segments builds a tqdm bar, whose write lock"
        " is a multiprocessing RLock, a POSIX semaphore in /dev/shm/sem.*; snapd's"
        " base template allows only /dev/shm/snap.NAME.*. tqdm catches the OSError"
        " (create_mp_lock) and locks with the thread lock alone; traced to"
        " transcribe.py:1151 with a SemLock hook, and the transcript is unchanged",
    ),
    Allowed(
        {"operation": "unlink|symlink", "name": r"/dev/char/\d+:\d+"},
        "NVIDIA's user-space libraries (CUDA, nvidia-smi) try to replace their"
        " /dev/char/<major>:<minor> symlinks, which the driver package already"
        " installed (the HUD's GL stack among them, when a link is missing it"
        " creates it); snapd's opengl interface grants /dev/nvidia* and nothing"
        " under /dev/char, as it should. The major of nvidia-uvm is assigned at"
        " boot. CUDA runs and transcribes regardless",
    ),
    Allowed(
        {"operation": "open", "name": r"/proc/driver/nvidia/capabilities/mig/config"},
        "nvidia-smi, which modelctl runs for the compute capability, reads the"
        " MIG configuration; the capability is still reported",
    ),
    Allowed(
        {
            "subject": r"snap\.myna\.hud",
            "operation": "dbus_method_call",
            "interface": r"org\.freedesktop\.DBus",
            "member": "RequestName",
            "name": r"org\.freedesktop\.DBus",
        },
        "NVIDIA's NvFBC, loaded with the GL driver, asks the system bus for the"
        " name nvidia.nvfbc.pid_<pid> when the HUD maps its pill; snapd's"
        " opengl interface does not allow it and the HUD renders without it",
    ),
    Allowed(
        {"operation": "mkdir", "name": r"/dev/nvidia-caps/"},
        "CUDA initialisation makes /dev/nvidia-caps, the MIG capability"
        " directory, when it is missing; snapd's opengl interface grants"
        " /dev/nvidia* and not that directory, and the context is created without it",
    ),
    Allowed(
        {"operation": "capable", "capname": "perfmon"},
        "CUDA initialisation checks CAP_PERFMON once (GPU performance counters);"
        " the context is created and serves without it",
    ),
    Allowed(
        {
            "subject": r"snap\.myna\.hud",
            "operation": "open",
            "name": r"/etc/vulkan/(icd|implicit_layer|explicit_layer)\.d/",
        },
        "the Vulkan loader lists the host's /etc/vulkan, which libvulkan1 ships"
        " empty; the HUD's drivers come from gpu-2404",
    ),
    Allowed(
        {
            "subject": r"snap\.myna\.(hud|captions)",
            "operation": "dbus_method_call",
            "interface": r"org\.freedesktop\.host\.portal\.Registry",
            "member": "Register",
        },
        "GTK before f4206d04 takes a snap for unsandboxed and registers it with"
        " the portal, ignoring the error",
    ),
    Allowed(
        {
            "subject": r"snap\.myna\.(captions|hud)",
            "operation": "dbus_signal",
            "interface": r"org\.a11y\.atspi\.Event\.Object",
            "member": "StateChanged",
            "path": r"/com/canonical/Myna/(Captions|Hud)/a11y/[0-9a-f_]+",
        },
        "snapd's desktop-legacy rules admit these signals only from"
        " /org/a11y/atspi/accessible/[0-9]*, the ATK numbering; GTK 4 names its"
        " accessibles under the app path. A screen reader still reads the"
        " window by querying it, only its state events never arrive (the HUD's"
        " too, when something queries it as the pill maps)",
    ),
    Allowed(
        {
            "subject": r"snap\.myna\.captions",
            "operation": "dbus_signal",
            "interface": r"org\.a11y\.atspi\.Event\.Object",
            "member": "ChildrenChanged",
            "path": r"/com/canonical/Myna/Captions/a11y/[0-9a-f_]+",
        },
        "the same snapd rule (LP: #2192713): the captions window reports an"
        " unnamed, empty panel added to its frame as it opens on KWin",
    ),
)


def parse(line: str) -> dict[str, str] | None:
    """The fields of one of our denials, or None for any other line."""
    if 'apparmor="DENIED"' not in line:
        return None
    fields = {k: v.strip('"') for k, v in FIELD.findall(line.split('apparmor="DENIED"', 1)[1])}
    subject = fields.get("profile") or fields.get("label", "")
    if not OURS.fullmatch(subject):
        return None
    fields["subject"] = subject
    if fields.get("name", "").startswith(":"):
        fields["name"] = ":unique"
    pid = fields.get("pid")
    if pid and fields.get("name", "").startswith(f"/proc/{pid}/"):
        fields["name"] = "/proc/self/" + fields["name"][len(f"/proc/{pid}/") :]
    return fields


def key(denial: dict[str, str]) -> tuple[str, ...]:
    return tuple(f"{f}={denial[f]}" for f in KEY_FIELDS if f in denial)


def check(lines) -> tuple[Counter, Counter]:
    """Unexpected denials by key(), allowed ones by the reason that admits them."""
    unexpected: Counter = Counter()
    allowed: Counter = Counter()
    for line in lines:
        denial = parse(line)
        if denial is None:
            continue
        hit = next((a for a in ALLOWED if a.matches(denial)), None)
        if hit is None:
            unexpected[key(denial)] += 1
        else:
            allowed[hit.reason] += 1
    return unexpected, allowed


def main(argv: list[str]) -> int:
    unexpected, allowed = check(fileinput.input(argv, encoding="utf-8", errors="replace"))
    for reason, n in sorted(allowed.items()):
        print(f"allowed x{n}: {reason}")
    for denial, n in sorted(unexpected.items()):
        print(f"DENIED x{n}: {' '.join(denial)}")
    if unexpected:
        print(f"FAIL: {len(unexpected)} unexpected AppArmor denial(s) of Myna's snaps")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
