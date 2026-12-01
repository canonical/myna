"""A device node that appeared after the snap service started.

snap-confine admits ``/dev/nvidia-uvm`` to a service's device cgroup only if
the node exists when the service starts (LP: #2178218), and udev creates it
about a second into boot, often after the service. The process stays denied
however long it waits, so the server waits for the node and exits once it
appears, and systemd restarts the service with the node admitted.
"""

from __future__ import annotations

import time
from collections.abc import Callable
from pathlib import Path


def appeared_late(
    path: Path,
    timeout_s: float,
    *,
    poll_s: float = 0.5,
    sleep: Callable[[float], None] = time.sleep,
    monotonic: Callable[[], float] = time.monotonic,
) -> bool:
    """Whether ``path`` was missing at start and appeared within ``timeout_s``.

    False at once when it is already there, and after ``timeout_s`` when it
    never comes: the GPU is then unusable for another reason, and the server
    serves on the CPU as it would have.
    """
    if path.exists():
        return False
    deadline = monotonic() + timeout_s
    while monotonic() < deadline:
        sleep(poll_s)
        if path.exists():
            return True
    return False
