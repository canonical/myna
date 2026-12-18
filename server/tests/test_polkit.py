"""polkit authorization for the model RPC, without a system bus.

The real ``CheckAuthorization`` is an integration edge; these tests cover the
subject it builds, the async per-request connection lifecycle, cancellation on
timeout/task cancellation, and every verdict-to-error mapping.
"""

from __future__ import annotations

import asyncio
import time
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
from jeepney import HeaderFields, MessageType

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
    assert isinstance(cancellation_id, str)
    assert cancellation_id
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


async def test_connect_completing_at_timeout_still_closes_the_connection() -> None:
    """The timeout wins the race after __aenter__ already returned a live one."""
    connection = RecordingConnection()
    authorizer = polkit.PolkitAuthorizer(
        timeout_s=0.0,
        cancel_grace_s=0.1,
        connect=connect_one(connection),
    )

    result = await authorizer.authorize(PEER, polkit.INSTALL_ACTION)

    assert not result.allowed
    assert result.code == "authorization_unavailable"
    assert connection.checks == []
    assert connection.events == ["open", "close"]
    assert connection.closed


async def test_connect_completing_as_cancellation_arrives_still_closes_the_connection() -> None:
    """Cancellation wins after connect_task completed with a live connection."""
    connection = RecordingConnection()
    task: asyncio.Task[polkit.Authorization] | None = None

    class CancellingContext(ConnectionContext):
        async def __aenter__(self) -> RecordingConnection:
            self.connection.events.append("open")
            assert task is not None
            task.cancel()
            return self.connection

    authorizer = polkit.PolkitAuthorizer(
        timeout_s=10.0,
        cancel_grace_s=0.1,
        connect=lambda: CancellingContext(connection),
    )
    task = asyncio.create_task(authorizer.authorize(PEER, polkit.INSTALL_ACTION))

    with pytest.raises(asyncio.CancelledError):
        await task

    assert connection.checks == []
    assert connection.events == ["open", "close"]
    assert connection.closed


class CancellationResistantConnectContext:
    def __init__(self, connection: RecordingConnection) -> None:
        self.connection = connection
        self.release = asyncio.Event()

    async def __aenter__(self) -> RecordingConnection:
        self.connection.events.append("open")
        while not self.release.is_set():
            try:
                await self.release.wait()
            except asyncio.CancelledError:
                continue
        return self.connection

    async def __aexit__(self, *exc: object) -> bool:
        self.connection.events.append("close")
        self.connection.closed = True
        return False


async def test_connect_completing_after_cleanup_grace_is_still_closed() -> None:
    connection = RecordingConnection()
    context = CancellationResistantConnectContext(connection)
    authorizer = polkit.PolkitAuthorizer(
        timeout_s=0.0,
        cancel_grace_s=0.02,
        connect=lambda: context,
    )

    result = await authorizer.authorize(PEER, polkit.INSTALL_ACTION)
    assert result.code == "authorization_unavailable"
    assert not connection.closed

    context.release.set()
    for _ in range(100):
        if connection.closed:
            break
        await asyncio.sleep(0.01)

    assert connection.events == ["open", "close"]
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
    original_read_text = Path.read_text

    def fail_proc_read(self: Path, *args: Any, **kwargs: Any) -> str:
        if str(self).startswith("/proc/"):
            raise AssertionError("authorization must not re-read /proc")
        return original_read_text(self, *args, **kwargs)

    monkeypatch.setattr(Path, "read_text", fail_proc_read)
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


class CancelRaisingConnection(BlockingConnection):
    async def cancel(self, cancellation_id: str) -> None:
        self.events.append("cancel")
        self.cancelled.append(cancellation_id)
        raise RuntimeError("cancel failed")


async def test_cancel_raising_still_closes_and_returns_cancelled() -> None:
    connection = CancelRaisingConnection()
    authorizer = polkit.PolkitAuthorizer(
        timeout_s=0.01,
        cancel_grace_s=0.1,
        connect=connect_one(connection),
    )

    result = await authorizer.authorize(PEER, polkit.INSTALL_ACTION)

    assert result.code == "cancelled"
    assert connection.cancelled == [connection.checks[0]["cancellation_id"]]
    assert connection.events == ["open", "check", "cancel", "close"]
    assert connection.closed


class CancellationResistantConnection(RecordingConnection):
    def __init__(self) -> None:
        super().__init__((True, False, False))
        self.started = asyncio.Event()
        self.release = asyncio.Event()

    async def check(self, **kwargs: object) -> tuple[bool, bool, bool]:
        self.events.append("check")
        self.checks.append(kwargs)
        self.started.set()
        try:
            await self.release.wait()
        except asyncio.CancelledError:
            await self.release.wait()
        return self.result


async def test_cancellation_resistant_check_is_bounded_and_still_cancelled() -> None:
    connection = CancellationResistantConnection()
    authorizer = polkit.PolkitAuthorizer(
        timeout_s=0.01,
        cancel_grace_s=0.05,
        connect=connect_one(connection),
    )
    started = time.monotonic()

    result = await authorizer.authorize(PEER, polkit.INSTALL_ACTION)
    elapsed = time.monotonic() - started
    connection.release.set()
    await asyncio.sleep(0)

    assert result.code == "cancelled"
    assert elapsed < 0.5, "a cancellation-resistant check must not hang cleanup"
    assert connection.cancelled == [connection.checks[0]["cancellation_id"]]
    assert connection.events == ["open", "check", "cancel", "close"]
    assert connection.closed


class CancelBlockingConnection(RecordingConnection):
    def __init__(self) -> None:
        super().__init__((True, False, False))
        self.started = asyncio.Event()
        self.cancel_started = asyncio.Event()
        self.allow_cancel = asyncio.Event()

    async def check(self, **kwargs: object) -> tuple[bool, bool, bool]:
        self.events.append("check")
        self.checks.append(kwargs)
        self.started.set()
        await asyncio.Event().wait()
        return self.result

    async def cancel(self, cancellation_id: str) -> None:
        self.events.append("cancel")
        self.cancelled.append(cancellation_id)
        self.cancel_started.set()
        await self.allow_cancel.wait()


async def test_repeated_cancellation_still_completes_cancel_and_close() -> None:
    connection = CancelBlockingConnection()
    authorizer = polkit.PolkitAuthorizer(
        timeout_s=10.0,
        cancel_grace_s=0.5,
        connect=connect_one(connection),
    )
    task = asyncio.create_task(authorizer.authorize(PEER, polkit.INSTALL_ACTION))
    await connection.started.wait()
    task.cancel()
    await connection.cancel_started.wait()
    task.cancel()
    await asyncio.sleep(0.01)
    connection.allow_cancel.set()
    with pytest.raises(asyncio.CancelledError):
        await task

    assert connection.cancelled == [connection.checks[0]["cancellation_id"]]
    assert connection.events == ["open", "check", "cancel", "close"]
    assert connection.closed


class HangingCloseConnection(RecordingConnection):
    def __init__(self) -> None:
        super().__init__((True, False, False))
        self.close_started = asyncio.Event()

    async def cancel(self, cancellation_id: str) -> None:
        self.events.append("cancel")
        self.cancelled.append(cancellation_id)


class HangingCloseContext:
    def __init__(self, connection: RecordingConnection) -> None:
        self.connection = connection

    async def __aenter__(self) -> RecordingConnection:
        return self.connection

    async def __aexit__(self, *exc: object) -> bool:
        if isinstance(self.connection, HangingCloseConnection):
            self.connection.close_started.set()
        await asyncio.Event().wait()
        return False


async def test_connection_cleanup_timeout_is_bounded() -> None:
    connection = HangingCloseConnection()
    authorizer = polkit.PolkitAuthorizer(
        timeout_s=1.0,
        cancel_grace_s=0.05,
        connect=lambda: HangingCloseContext(connection),
    )
    started = time.monotonic()

    result = await authorizer.authorize(PEER, polkit.INSTALL_ACTION)
    elapsed = time.monotonic() - started

    assert result.allowed
    assert connection.close_started.is_set()
    assert elapsed < 0.5, "a hanging router close must not hang authorization"


class CloseRaisingContext:
    def __init__(self, connection: RecordingConnection) -> None:
        self.connection = connection

    async def __aenter__(self) -> RecordingConnection:
        self.connection.events.append("open")
        return self.connection

    async def __aexit__(self, *exc: object) -> bool:
        self.connection.events.append("close")
        raise RuntimeError("router cleanup failed")


async def test_connection_close_error_does_not_mask_the_verdict() -> None:
    connection = RecordingConnection((True, False, False))
    authorizer = polkit.PolkitAuthorizer(connect=lambda: CloseRaisingContext(connection))

    result = await authorizer.authorize(PEER, polkit.INSTALL_ACTION)

    assert result.allowed
    assert connection.events == ["open", "check", "close"]


def test_synchronous_connect_exception_fails_closed_as_unavailable() -> None:
    def broken_connect() -> ConnectionContext:
        raise OSError("no system bus")

    authorizer = polkit.PolkitAuthorizer(connect=broken_connect)

    result = asyncio.run(authorizer.authorize(PEER, polkit.INSTALL_ACTION))

    assert not result.allowed
    assert result.code == "authorization_unavailable"


class SlowConnectContext:
    def __init__(self, connection: RecordingConnection, delay: float) -> None:
        self.connection = connection
        self.delay = delay

    async def __aenter__(self) -> RecordingConnection:
        await asyncio.sleep(self.delay)
        return self.connection

    async def __aexit__(self, *exc: object) -> bool:
        self.connection.closed = True
        return False


async def test_connect_and_check_share_one_overall_deadline() -> None:
    connection = BlockingConnection()
    authorizer = polkit.PolkitAuthorizer(
        timeout_s=0.4,
        cancel_grace_s=0.05,
        connect=lambda: SlowConnectContext(connection, 0.35),
    )
    started = time.monotonic()

    result = await authorizer.authorize(PEER, polkit.INSTALL_ACTION)
    elapsed = time.monotonic() - started

    assert result.code == "cancelled"
    assert len(connection.checks) == 1
    assert elapsed < 0.6, "check must not receive a second full timeout"
    assert connection.closed


def test_default_open_authority_closes_connection_when_router_cleanup_raises(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    import jeepney.io.asyncio as jeepney_asyncio

    class FakeConnection:
        def __init__(self) -> None:
            self.closed = False

        async def close(self) -> None:
            self.closed = True

    class FakeRouter:
        def __init__(self) -> None:
            self.exited = False

        async def __aexit__(self, *exc: object) -> bool:
            self.exited = True
            raise RuntimeError("receiver task failed")

    class FakeManager:
        def __init__(self) -> None:
            self.conn = FakeConnection()
            self.router = FakeRouter()

        async def __aenter__(self) -> FakeRouter:
            return self.router

        async def __aexit__(self, *exc: object) -> bool:
            raise AssertionError("authorizer should call the entered router")

    manager = FakeManager()
    monkeypatch.setattr(jeepney_asyncio, "open_dbus_router", lambda **kwargs: manager)

    async def use() -> None:
        async with polkit._open_authority() as connection:
            assert isinstance(connection, polkit._JeepneyConnection)

    asyncio.run(use())

    assert manager.router.exited
    assert manager.conn.closed, "connection must close even if router cleanup raises"
