"""When the server must exit for systemd to restart it with a late device node."""

from __future__ import annotations

from myna.server.late_device import appeared_late


class Clock:
    def __init__(self) -> None:
        self.now = 0.0
        self.sleeps: list[float] = []

    def monotonic(self) -> float:
        return self.now

    def sleep(self, seconds: float) -> None:
        self.sleeps.append(seconds)
        self.now += seconds


def test_a_node_present_at_start_needs_no_restart_and_no_wait(tmp_path):
    node = tmp_path / "nvidia-uvm"
    node.touch()
    clock = Clock()

    assert not appeared_late(node, 30, sleep=clock.sleep, monotonic=clock.monotonic)
    assert clock.sleeps == []


def test_a_node_that_appears_while_waiting_needs_a_restart(tmp_path):
    node = tmp_path / "nvidia-uvm"
    clock = Clock()

    def sleep(seconds: float) -> None:
        clock.sleep(seconds)
        if clock.now >= 1.5:
            node.touch()

    assert appeared_late(node, 30, sleep=sleep, monotonic=clock.monotonic)
    assert clock.sleeps == [0.5, 0.5, 0.5]


def test_a_node_that_never_appears_gives_up_at_the_timeout(tmp_path):
    clock = Clock()

    assert not appeared_late(
        tmp_path / "nvidia-uvm", 30, sleep=clock.sleep, monotonic=clock.monotonic
    )
    assert clock.now == 30
