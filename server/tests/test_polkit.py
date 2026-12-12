"""polkit authorization for the model RPC, without a system bus.

The real ``CheckAuthorization`` is an integration edge; these tests cover the
subject it builds, the start-time pairing and every verdict-to-error mapping.
"""

from __future__ import annotations

import asyncio
import os
import time
from types import SimpleNamespace

import jeepney
import jeepney.io.blocking

from myna.core.transport_ws import PeerCredentials
from myna.server import polkit

PEER = PeerCredentials(pid=os.getpid(), uid=os.getuid(), gid=os.getgid())


def stat_line(start: int) -> str:
    """A /proc/<pid>/stat line whose field 22 is ``start``."""
    # Fields 3..22 after the last ')': state, ppid, ... starttime. The values
    # are otherwise arbitrary; only the 20th after ')' is read.
    fields = ["S", *[str(n) for n in range(4, 22)], str(start)]
    return f"123 (a process) {' '.join(fields)}"


def test_start_time_of_this_process_is_positive() -> None:
    assert polkit.start_time(os.getpid()) is not None


def test_start_time_of_a_missing_process_is_none() -> None:
    assert polkit.start_time(999_999_999) is None


def test_start_time_is_field_22_after_the_last_parenthesis() -> None:
    assert polkit._start_time_from_stat(stat_line(4242)) == 4242


def test_start_time_handles_a_process_name_with_a_parenthesis() -> None:
    line = stat_line(4242).replace("(a process)", "(a ) process)")

    assert polkit._start_time_from_stat(line) == 4242


def test_start_time_rejects_a_malformed_stat_line() -> None:
    assert polkit._start_time_from_stat("no parenthesis") is None
    assert polkit._start_time_from_stat("123 (short) S 1 2") is None
    assert polkit._start_time_from_stat(stat_line(4242).replace("4242", "nope")) is None


def test_authorize_allows() -> None:
    authorizer = polkit.PolkitAuthorizer(check=lambda *args: (True, False, {}))

    result = asyncio.run(authorizer.authorize(PEER, polkit.INSTALL_ACTION))

    assert result.allowed
    assert result.code is None


def test_authorize_maps_a_plain_denial() -> None:
    authorizer = polkit.PolkitAuthorizer(check=lambda *args: (False, False, {}))

    result = asyncio.run(authorizer.authorize(PEER, polkit.INSTALL_ACTION))

    assert not result.allowed
    assert result.code == "unauthorized"


def test_authorize_maps_a_dismissed_prompt() -> None:
    authorizer = polkit.PolkitAuthorizer(
        check=lambda *args: (False, False, {"polkit.dismissed": "true"})
    )

    result = asyncio.run(authorizer.authorize(PEER, polkit.INSTALL_ACTION))

    assert result.code == "cancelled"


def test_authorize_maps_a_challenge() -> None:
    authorizer = polkit.PolkitAuthorizer(check=lambda *args: (False, True, {}))

    result = asyncio.run(authorizer.authorize(PEER, polkit.INSTALL_ACTION))

    assert result.code == "authorization_required"


def test_authorize_fails_closed_when_polkit_errors() -> None:
    def broken(*args: object) -> tuple[bool, bool, dict[str, str]]:
        raise RuntimeError("no system bus")

    authorizer = polkit.PolkitAuthorizer(check=broken)

    result = asyncio.run(authorizer.authorize(PEER, polkit.INSTALL_ACTION))

    assert not result.allowed
    assert result.code == "authorization_unavailable"


def test_authorize_times_out_a_prompt() -> None:
    def slow(*args: object) -> tuple[bool, bool, dict[str, str]]:
        time.sleep(0.05)
        return (True, False, {})

    authorizer = polkit.PolkitAuthorizer(check=slow, timeout_s=0.01)

    result = asyncio.run(authorizer.authorize(PEER, polkit.INSTALL_ACTION))

    assert not result.allowed
    assert result.code == "cancelled"


def test_authorize_fails_closed_for_a_process_that_is_gone() -> None:
    authorizer = polkit.PolkitAuthorizer(check=lambda *args: (True, False, {}))

    result = asyncio.run(
        authorizer.authorize(
            PeerCredentials(pid=999_999_999, uid=1000, gid=1000),
            polkit.INSTALL_ACTION,
        )
    )

    assert not result.allowed
    assert result.code == "authorization_unavailable"


def test_check_authorization_builds_a_unix_process_subject(monkeypatch) -> None:
    calls: dict[str, object] = {}

    class FakeAddress:
        def __init__(self, path: str, bus_name: str, interface: str) -> None:
            calls["address"] = (path, bus_name, interface)

    def fake_method_call(address: object, method: str, signature: str, body: object):
        calls["message"] = (address, method, signature, body)
        return SimpleNamespace()

    class FakeConnection:
        def __enter__(self) -> FakeConnection:
            return self

        def __exit__(self, *exc: object) -> bool:
            return False

        def send_and_get_reply(self, message: object) -> SimpleNamespace:
            # jeepney wraps the reply's `(bba{ss})` body in a one-tuple.
            return SimpleNamespace(body=((True, False, {}),))

    def fake_open(bus: str) -> FakeConnection:
        calls["bus"] = bus
        return FakeConnection()

    monkeypatch.setattr(jeepney, "DBusAddress", FakeAddress)
    monkeypatch.setattr(jeepney, "new_method_call", fake_method_call)
    monkeypatch.setattr(jeepney.io.blocking, "open_dbus_connection", fake_open)

    result = polkit._check_authorization(
        123,
        1000,
        456,
        polkit.INSTALL_ACTION,
        {"model": "model-base"},
        True,
    )

    assert result == (True, False, False)
    assert calls["bus"] == "SYSTEM"
    assert calls["address"] == (
        "/org/freedesktop/PolicyKit1/Authority",
        "org.freedesktop.PolicyKit1",
        "org.freedesktop.PolicyKit1.Authority",
    )
    _, method, signature, body = calls["message"]
    assert method == "CheckAuthorization"
    assert signature == "(sa{sv})sa{ss}us"
    subject, action, details, flags, cancellation = body
    assert subject[0] == "unix-process"
    assert subject[1]["pid"] == ("u", 123)
    assert subject[1]["start-time"] == ("t", 456)
    assert subject[1]["uid"] == ("u", 1000)
    assert action == polkit.INSTALL_ACTION
    assert details == {"model": "model-base"}
    assert flags == polkit.CHECK_ALLOW_INTERACTION
    assert cancellation == ""


def test_check_authorization_unpacks_jeepneys_one_tuple_reply(monkeypatch) -> None:
    """The real reply shape is ((is_authorized, is_challenge, details),).

    A three-tuple fake passed while every real CheckAuthorization failed; this
    pins the wrapper jeepney actually returns.
    """

    class FakeConnection:
        def __enter__(self) -> FakeConnection:
            return self

        def __exit__(self, *exc: object) -> bool:
            return False

        def send_and_get_reply(self, message: object) -> SimpleNamespace:
            return SimpleNamespace(body=((False, True, {"polkit.dismissed": "true"}),))

    monkeypatch.setattr(jeepney, "DBusAddress", lambda *args, **kwargs: SimpleNamespace())
    monkeypatch.setattr(jeepney, "new_method_call", lambda *args, **kwargs: SimpleNamespace())
    monkeypatch.setattr(
        jeepney.io.blocking,
        "open_dbus_connection",
        lambda bus: FakeConnection(),
    )

    result = polkit._check_authorization(
        123,
        1000,
        456,
        polkit.INSTALL_ACTION,
        {},
        True,
    )

    assert result == (False, True, True)
