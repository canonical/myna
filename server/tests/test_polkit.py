"""polkit authorization for the model RPC, without a system bus.

The real ``CheckAuthorization`` is an integration edge; these tests cover the
subject it builds, the async per-request connection lifecycle, cancellation on
timeout/task cancellation, and every verdict-to-error mapping.
"""

from __future__ import annotations

import asyncio
import time
from types import SimpleNamespace

import pytest
from jeepney import HeaderFields, MessageType

from myna.core import transport_ws
from myna.core.transport_ws import PeerCredentials
from myna.server import polkit

PEER = PeerCredentials(pid=123, uid=1000, gid=1000, start_time=456)


class RecordingConnection:
    def __init__(
        self,
        result: tuple[bool, bool, bool] = (True, False, False),
        *,
        error: Exception | None = None,
    ) -> None:
        self.result = result
        self.error = error
        self.checks: list[dict[str, object]] = []
        self.cancelled: list[str] = []
        self.events: list[str] = []
        self.closed = False

    async def check(self, **kwargs: object) -> tuple[bool, bool, bool]:
        self.events.append("check")
        self.checks.append(kwargs)
        if self.error is not None:
            raise self.error
        return self.result

    async def cancel(self, cancellation_id: str) -> None:
        self.events.append("cancel")
        self.cancelled.append(cancellation_id)


class ConnectionContext:
    def __init__(self, connection: RecordingConnection) -> None:
        self.connection = connection

    async def __aenter__(self) -> RecordingConnection:
        self.connection.events.append("open")
        return self.connection

    async def __aexit__(self, *exc: object) -> bool:
        self.connection.events.append("close")
        self.connection.closed = True
        return False


def connect_one(connection: RecordingConnection):
    return lambda: ConnectionContext(connection)


class BlockingConnection(RecordingConnection):
    def __init__(self, result: tuple[bool, bool, bool] = (True, False, False)) -> None:
        super().__init__(result)
        self.started = asyncio.Event()
        self.release = asyncio.Event()

    async def check(self, **kwargs: object) -> tuple[bool, bool, bool]:
        self.events.append("check")
        self.checks.append(kwargs)
        self.started.set()
        await self.release.wait()
        return self.result


class StuckConnection(RecordingConnection):
    """Check and cancel both block until wait_for cancels them."""

    async def check(self, **kwargs: object) -> tuple[bool, bool, bool]:
        self.events.append("check")
        self.checks.append(kwargs)
        await asyncio.Event().wait()
        return self.result

    async def cancel(self, cancellation_id: str) -> None:
        self.events.append("cancel")
        self.cancelled.append(cancellation_id)
        await asyncio.Event().wait()


class FakeRouter:
    def __init__(self, replies: list[SimpleNamespace]) -> None:
        self.replies = replies
        self.messages: list[object] = []

    async def send_and_get_reply(self, message: object) -> SimpleNamespace:
        self.messages.append(message)
        return self.replies.pop(0)


def reply(body: object, message_type: MessageType = MessageType.method_return) -> SimpleNamespace:
    return SimpleNamespace(header=SimpleNamespace(message_type=message_type), body=body)


def test_authorize_allows() -> None:
    connection = RecordingConnection((True, False, False))
    authorizer = polkit.PolkitAuthorizer(connect=connect_one(connection))

    result = asyncio.run(authorizer.authorize(PEER, polkit.INSTALL_ACTION))

    assert result.allowed
    assert result.code is None
    assert connection.events == ["open", "check", "close"]
    call = connection.checks[0]
    assert call["pid"] == PEER.pid
    assert call["uid"] == PEER.uid
    assert call["start_time"] == PEER.start_time
    assert call["action"] == polkit.INSTALL_ACTION
    assert call["details"] == {}
    assert call["allow_interaction"] is True
    assert isinstance(call["cancellation_id"], str)
    assert call["cancellation_id"]


def test_authorize_maps_a_plain_denial() -> None:
    connection = RecordingConnection((False, False, False))
    authorizer = polkit.PolkitAuthorizer(connect=connect_one(connection))

    result = asyncio.run(authorizer.authorize(PEER, polkit.INSTALL_ACTION))

    assert not result.allowed
    assert result.code == "unauthorized"
    assert connection.closed


def test_authorize_maps_a_dismissed_prompt() -> None:
    connection = RecordingConnection((False, False, True))
    authorizer = polkit.PolkitAuthorizer(connect=connect_one(connection))

    result = asyncio.run(authorizer.authorize(PEER, polkit.INSTALL_ACTION))

    assert result.code == "cancelled"
    assert connection.closed


def test_authorize_maps_a_challenge() -> None:
    connection = RecordingConnection((False, True, False))
    authorizer = polkit.PolkitAuthorizer(connect=connect_one(connection))

    result = asyncio.run(authorizer.authorize(PEER, polkit.INSTALL_ACTION))

    assert result.code == "authorization_required"
    assert connection.closed


def test_authorize_fails_closed_when_polkit_errors() -> None:
    connection = RecordingConnection(error=RuntimeError("no system bus"))
    authorizer = polkit.PolkitAuthorizer(connect=connect_one(connection))

    result = asyncio.run(authorizer.authorize(PEER, polkit.INSTALL_ACTION))

    assert not result.allowed
    assert result.code == "authorization_unavailable"
    assert connection.closed


def test_authorize_fails_closed_when_opening_the_connection_errors() -> None:
    class BrokenContext:
        async def __aenter__(self) -> RecordingConnection:
            raise OSError("no system bus")

        async def __aexit__(self, *exc: object) -> bool:
            return False

    authorizer = polkit.PolkitAuthorizer(connect=BrokenContext)

    result = asyncio.run(authorizer.authorize(PEER, polkit.INSTALL_ACTION))

    assert not result.allowed
    assert result.code == "authorization_unavailable"


async def test_authorize_times_out_cancels_on_the_same_connection_and_closes() -> None:
    connection = BlockingConnection()
    authorizer = polkit.PolkitAuthorizer(
        timeout_s=0.01,
        cancel_grace_s=0.1,
        connect=connect_one(connection),
    )

    result = await authorizer.authorize(PEER, polkit.INSTALL_ACTION)

    assert not result.allowed
    assert result.code == "cancelled"
    assert len(connection.checks) == 1
    cancellation_id = connection.checks[0]["cancellation_id"]
    assert isinstance(cancellation_id, str) and cancellation_id
    assert connection.cancelled == [cancellation_id]
    assert connection.events == ["open", "check", "cancel", "close"]
    assert connection.closed


async def test_cancel_grace_is_bounded_even_if_cancel_does_not_reply() -> None:
    connection = StuckConnection()
    authorizer = polkit.PolkitAuthorizer(
        timeout_s=0.01,
        cancel_grace_s=0.05,
        connect=connect_one(connection),
    )
    started = time.monotonic()

    result = await authorizer.authorize(PEER, polkit.INSTALL_ACTION)

    assert result.code == "cancelled"
    assert time.monotonic() - started < 0.5
    assert connection.cancelled == [connection.checks[0]["cancellation_id"]]
    assert connection.closed
    assert connection.events[-1] == "close"


async def test_task_cancellation_sends_cancel_closes_and_reraises() -> None:
    connection = BlockingConnection()
    authorizer = polkit.PolkitAuthorizer(
        timeout_s=10.0,
        cancel_grace_s=0.1,
        connect=connect_one(connection),
    )
    task = asyncio.create_task(authorizer.authorize(PEER, polkit.INSTALL_ACTION))
    await connection.started.wait()

    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task

    assert connection.cancelled == [connection.checks[0]["cancellation_id"]]
    assert connection.events == ["open", "check", "cancel", "close"]
    assert connection.closed


def test_each_check_uses_a_unique_cancellation_id() -> None:
    connection = RecordingConnection((True, False, False))
    authorizer = polkit.PolkitAuthorizer(connect=connect_one(connection))

    async def run() -> None:
        await authorizer.authorize(PEER, polkit.INSTALL_ACTION)
        await authorizer.authorize(PEER, polkit.INSTALL_ACTION)

    asyncio.run(run())

    ids = [call["cancellation_id"] for call in connection.checks]
    assert len(ids) == 2
    assert all(isinstance(cid, str) and cid for cid in ids)
    assert ids[0] != ids[1]


def test_authorize_fails_closed_without_a_start_time_snapshot() -> None:
    opened: list[object] = []

    def connect() -> ConnectionContext:
        connection = RecordingConnection()
        opened.append(connection)
        return ConnectionContext(connection)

    authorizer = polkit.PolkitAuthorizer(connect=connect)
    peer = PeerCredentials(pid=123, uid=1000, gid=1000, start_time=None)

    result = asyncio.run(authorizer.authorize(peer, polkit.INSTALL_ACTION))

    assert not result.allowed
    assert result.code == "authorization_unavailable"
    assert opened == []


def test_authorize_uses_the_captured_start_time_without_reading_proc(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    connection = RecordingConnection((True, False, False))
    authorizer = polkit.PolkitAuthorizer(connect=connect_one(connection))

    def fail_start_time(pid: int) -> int | None:
        raise AssertionError("authorization must not re-read /proc")

    monkeypatch.setattr(transport_ws, "start_time", fail_start_time)
    peer = PeerCredentials(pid=999_999_999, uid=1000, gid=1000, start_time=4242)

    result = asyncio.run(authorizer.authorize(peer, polkit.INSTALL_ACTION))

    assert result.allowed
    assert connection.checks[0]["start_time"] == 4242


def test_check_authorization_builds_a_unix_process_subject() -> None:
    router = FakeRouter([reply(((True, False, {}),))])
    connection = polkit._JeepneyConnection(router)

    result = asyncio.run(
        connection.check(
            pid=123,
            uid=1000,
            start_time=456,
            action=polkit.INSTALL_ACTION,
            details={"model": "model-base"},
            allow_interaction=True,
            cancellation_id="cid-1",
        )
    )

    assert result == (True, False, False)
    assert len(router.messages) == 1
    message = router.messages[0]
    fields = message.header.fields
    assert fields[HeaderFields.path] == "/org/freedesktop/PolicyKit1/Authority"
    assert fields[HeaderFields.destination] == "org.freedesktop.PolicyKit1"
    assert fields[HeaderFields.interface] == "org.freedesktop.PolicyKit1.Authority"
    assert fields[HeaderFields.member] == "CheckAuthorization"
    assert fields[HeaderFields.signature] == "(sa{sv})sa{ss}us"
    subject, action, details, flags, cancellation = message.body
    assert subject[0] == "unix-process"
    assert subject[1]["pid"] == ("u", 123)
    assert subject[1]["start-time"] == ("t", 456)
    assert subject[1]["uid"] == ("i", 1000)
    assert action == polkit.INSTALL_ACTION
    assert details == {"model": "model-base"}
    assert flags == polkit.CHECK_ALLOW_INTERACTION
    assert cancellation == "cid-1"


def test_cancel_authorization_builds_the_cancel_call() -> None:
    router = FakeRouter([reply(())])
    connection = polkit._JeepneyConnection(router)

    asyncio.run(connection.cancel("cid-1"))

    assert len(router.messages) == 1
    message = router.messages[0]
    fields = message.header.fields
    assert fields[HeaderFields.path] == "/org/freedesktop/PolicyKit1/Authority"
    assert fields[HeaderFields.destination] == "org.freedesktop.PolicyKit1"
    assert fields[HeaderFields.interface] == "org.freedesktop.PolicyKit1.Authority"
    assert fields[HeaderFields.member] == "CancelCheckAuthorization"
    assert fields[HeaderFields.signature] == "s"
    assert message.body == ("cid-1",)


def test_check_authorization_unpacks_jeepneys_one_tuple_reply() -> None:
    """The real reply shape is ((is_authorized, is_challenge, details),).

    A three-tuple fake passed while every real CheckAuthorization failed; this
    pins the wrapper jeepney actually returns.
    """
    router = FakeRouter([reply(((False, True, {"polkit.dismissed": "true"}),))])
    connection = polkit._JeepneyConnection(router)

    result = asyncio.run(
        connection.check(
            pid=123,
            uid=1000,
            start_time=456,
            action=polkit.INSTALL_ACTION,
            details={},
            allow_interaction=True,
            cancellation_id="cid-1",
        )
    )

    assert result == (False, True, True)


def test_check_authorization_rejects_a_dbus_error_reply() -> None:
    router = FakeRouter([reply((), MessageType.error)])
    connection = polkit._JeepneyConnection(router)

    with pytest.raises(RuntimeError, match="D-Bus error"):
        asyncio.run(
            connection.check(
                pid=123,
                uid=1000,
                start_time=456,
                action=polkit.INSTALL_ACTION,
                details={},
                allow_interaction=True,
                cancellation_id="cid-1",
            )
        )
