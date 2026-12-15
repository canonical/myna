"""polkit authorization for the provider's model-management RPC.

The provider server runs as root, but installing or removing a model is the
requesting user's decision. The server therefore asks polkitd whether the
process on the other end of the provider socket may perform the action; the
subject is that process (a ``unix-process`` built from SO_PEERCRED's pid and
uid plus the process start time captured at connection acceptance), not this
server. The polkit action is defined by the snap's policy file and installed
by snapd's ``polkit`` interface; see ``docs/model-install-rpc.md``.

Each check opens its own async jeepney D-Bus connection on the event loop, so
a slow prompt never occupies the default executor shared with model loading.
On timeout or cancellation the same connection sends
``CancelCheckAuthorization`` with the check's unique cancellation id (polkit
scopes the id by the caller's unique bus name) and then closes. A failed or
unavailable polkit is a denial: the RPC fails closed.
"""

from __future__ import annotations

import asyncio
import contextlib
import logging
import uuid
from collections.abc import AsyncIterator, Callable, Coroutine
from contextlib import AbstractAsyncContextManager
from dataclasses import dataclass
from typing import Any, Protocol

from myna.core.transport_ws import PeerCredentials

log = logging.getLogger(__name__)

INSTALL_ACTION = "com.canonical.myna.install-model"
REMOVE_ACTION = "com.canonical.myna.remove-model"

# polkit's CheckAuthorization flags (polkit/polkitauthority.h).
CHECK_ALLOW_INTERACTION = 0x01

_AUTHORITY = "org.freedesktop.PolicyKit1"
_AUTHORITY_PATH = "/org/freedesktop/PolicyKit1/Authority"
_AUTHORITY_INTERFACE = "org.freedesktop.PolicyKit1.Authority"


@dataclass(frozen=True)
class Authorization:
    """One polkit verdict, in the RPC's error vocabulary."""

    allowed: bool
    code: str | None = None
    message: str | None = None


CheckResult = tuple[bool, bool, bool]


class PolkitConnection(Protocol):
    """One per-request D-Bus connection to the polkit authority."""

    async def check(
        self,
        *,
        pid: int,
        uid: int,
        start_time: int,
        action: str,
        details: dict[str, str],
        allow_interaction: bool,
        cancellation_id: str,
    ) -> CheckResult: ...

    async def cancel(self, cancellation_id: str) -> None: ...


Connect = Callable[[], AbstractAsyncContextManager[PolkitConnection]]


class Authorizer(Protocol):
    """What :class:`myna.server.models.ModelManager` needs to authorize a change."""

    async def authorize(
        self,
        peer: PeerCredentials,
        action: str,
        details: dict[str, str] | None = None,
    ) -> Authorization: ...


def _authority_address() -> Any:
    from jeepney import DBusAddress

    return DBusAddress(
        _AUTHORITY_PATH,
        bus_name=_AUTHORITY,
        interface=_AUTHORITY_INTERFACE,
    )


def _authorization_message(
    *,
    pid: int,
    uid: int,
    start_time: int,
    action: str,
    details: dict[str, str],
    allow_interaction: bool,
    cancellation_id: str,
) -> Any:
    """Build polkitd's CheckAuthorization call with a unix-process subject."""
    from jeepney import new_method_call

    # polkit's unix-process uid is int32 ('i'), pid is uint32 ('u') and
    # start-time is uint64 ('t'); the variant signature must match the
    # authority's introspection or polkitd rejects the call.
    subject = (
        "unix-process",
        {
            "pid": ("u", pid),
            "start-time": ("t", start_time),
            "uid": ("i", uid),
        },
    )
    flags = CHECK_ALLOW_INTERACTION if allow_interaction else 0
    return new_method_call(
        _authority_address(),
        "CheckAuthorization",
        "(sa{sv})sa{ss}us",
        (subject, action, details, flags, cancellation_id),
    )


def _cancel_message(cancellation_id: str) -> Any:
    from jeepney import new_method_call

    return new_method_call(
        _authority_address(),
        "CancelCheckAuthorization",
        "s",
        (cancellation_id,),
    )


def _reply_body(reply: Any) -> Any:
    from jeepney import MessageType

    if reply.header.message_type == MessageType.error:
        raise RuntimeError("polkitd returned a D-Bus error")
    return reply.body


class _JeepneyConnection:
    def __init__(self, router: Any) -> None:
        self._router = router

    async def check(
        self,
        *,
        pid: int,
        uid: int,
        start_time: int,
        action: str,
        details: dict[str, str],
        allow_interaction: bool,
        cancellation_id: str,
    ) -> CheckResult:
        message = _authorization_message(
            pid=pid,
            uid=uid,
            start_time=start_time,
            action=action,
            details=details,
            allow_interaction=allow_interaction,
            cancellation_id=cancellation_id,
        )
        reply = await self._router.send_and_get_reply(message)
        # jeepney parses the reply's `(bba{ss})` body as a one-tuple wrapping
        # the struct: ((is_authorized, is_challenge, details),).
        ((is_authorized, is_challenge, reply_details),) = _reply_body(reply)
        dismissed = bool(reply_details.get("polkit.dismissed"))
        return bool(is_authorized), bool(is_challenge), dismissed

    async def cancel(self, cancellation_id: str) -> None:
        message = _cancel_message(cancellation_id)
        reply = await self._router.send_and_get_reply(message)
        _reply_body(reply)


@contextlib.asynccontextmanager
async def _open_authority() -> AsyncIterator[PolkitConnection]:
    from jeepney.io.asyncio import open_dbus_router

    router_cm = open_dbus_router(bus="SYSTEM")
    router: Any = None
    try:
        router = await router_cm.__aenter__()
        yield _JeepneyConnection(router)
    finally:
        try:
            if router is not None:
                await router.__aexit__(None, None, None)
        except Exception as exc:
            # jeepney's DBusRouter.__aexit__ re-raises a receiver-task failure
            # before open_dbus_router.__aexit__ can close the connection.
            log.warning("closing the polkit D-Bus router failed: %s", exc)
        finally:
            conn = getattr(router_cm, "conn", None)
            if conn is not None:
                try:
                    await conn.close()
                except Exception as exc:
                    log.warning("closing the polkit D-Bus connection failed: %s", exc)


def _consume_task(task: asyncio.Future[Any]) -> None:
    """Retrieve a finished task's result so asyncio does not warn on leaks."""
    if not task.done():
        task.add_done_callback(_consume_done)
        return
    _consume_done(task)


def _consume_done(task: asyncio.Future[Any]) -> None:
    if task.cancelled():
        return
    with contextlib.suppress(Exception):
        task.exception()


def _connect_task_succeeded(task: asyncio.Future[Any]) -> bool:
    """Whether entering the connection manager completed and returned one."""
    if not task.done() or task.cancelled():
        return False
    with contextlib.suppress(Exception):
        return task.exception() is None
    return False


async def _wait_until(task: asyncio.Future[Any], deadline: float) -> bool:
    """Wait for ``task`` until ``deadline`` without cancelling it on timeout.

    Unlike ``asyncio.wait_for``, a timeout leaves the task running for the
    caller's bounded cancellation cleanup; cancellation of this waiter also
    leaves the task running.
    """
    remaining = deadline - asyncio.get_running_loop().time()
    if remaining <= 0:
        return task.done()
    done, _ = await asyncio.wait({task}, timeout=remaining)
    return task in done


class PolkitAuthorizer:
    """Ask polkitd about a peer process over a per-request async D-Bus connection.

    ``connect`` is injectable for tests; by default each check opens a fresh
    asyncio jeepney router to the system bus. One overall ``timeout_s`` deadline
    covers both connecting and CheckAuthorization. ``cancel_grace_s`` bounds
    each cancellation/close cleanup step; cleanup runs shielded from repeated
    task cancellation so it still completes before cancellation is re-raised.
    """

    def __init__(
        self,
        *,
        timeout_s: float = 120.0,
        cancel_grace_s: float = 1.0,
        connect: Connect | None = None,
    ) -> None:
        self._timeout_s = timeout_s
        self._cancel_grace_s = cancel_grace_s
        self._connect: Connect = connect or _open_authority
        # Connections whose connect task finished after cleanup's bounded
        # grace; their late close is scheduled and kept referenced here.
        self._late_closures: set[asyncio.Task[None]] = set()

    @staticmethod
    def _unavailable(action: str, exc: object | None = None) -> Authorization:
        if exc is not None:
            log.warning("polkit check for %s failed: %s", action, exc)
        return Authorization(
            False,
            "authorization_unavailable",
            "polkit is not available",
        )

    async def authorize(
        self,
        peer: PeerCredentials,
        action: str,
        details: dict[str, str] | None = None,
    ) -> Authorization:
        if peer.start_time is None:
            return Authorization(
                False,
                "authorization_unavailable",
                "the requesting process start time is unavailable",
            )
        loop = asyncio.get_running_loop()
        deadline = loop.time() + self._timeout_s
        cancellation_id = uuid.uuid4().hex
        connection_manager: AbstractAsyncContextManager[PolkitConnection] | None = None
        connection: PolkitConnection | None = None
        check_task: asyncio.Future[Any] | None = None
        # _connect() itself can fail synchronously (e.g. bad config or a
        # missing D-Bus module); that is still an unavailable polkit, not
        # an internal RPC failure.
        try:
            connection_manager = self._connect()
        except Exception as exc:
            return self._unavailable(action, exc)
        try:
            connect_task = asyncio.ensure_future(connection_manager.__aenter__())
        except Exception as exc:
            return self._unavailable(action, exc)
        try:
            connected_in_time = await _wait_until(connect_task, deadline)
        except asyncio.CancelledError as exc:
            await self._run_cleanup(
                self._cleanup(
                    connect_task=connect_task,
                    connection_manager=connection_manager,
                ),
                "connect cancellation",
            )
            raise exc
        if not connected_in_time:
            await self._run_cleanup(
                self._cleanup(
                    connect_task=connect_task,
                    connection_manager=connection_manager,
                ),
                "connect timeout",
            )
            log.warning("polkit connection for %s timed out", action)
            return self._unavailable(action)
        if connect_task.cancelled():
            return self._unavailable(action)
        connect_error = connect_task.exception()
        if connect_error is not None:
            # No polkit, no system bus, no jeepney: deny rather than guess.
            return self._unavailable(action, connect_error)
        connection = connect_task.result()

        try:
            check_task = asyncio.ensure_future(
                connection.check(
                    pid=peer.pid,
                    uid=peer.uid,
                    start_time=peer.start_time,
                    action=action,
                    details=details or {},
                    allow_interaction=True,
                    cancellation_id=cancellation_id,
                )
            )
        except Exception as exc:
            await self._run_cleanup(
                self._cleanup(connection_manager=connection_manager),
                "check start failure",
            )
            return self._unavailable(action, exc)

        try:
            checked_in_time = await _wait_until(check_task, deadline)
        except asyncio.CancelledError as exc:
            await self._run_cleanup(
                self._cleanup(
                    check_task=check_task,
                    connection=connection,
                    cancellation_id=cancellation_id,
                    send_cancel=True,
                    connection_manager=connection_manager,
                ),
                "cancelled authorization",
            )
            raise exc
        if not checked_in_time:
            await self._run_cleanup(
                self._cleanup(
                    check_task=check_task,
                    connection=connection,
                    cancellation_id=cancellation_id,
                    send_cancel=True,
                    connection_manager=connection_manager,
                ),
                "authorization timeout",
            )
            return Authorization(
                False,
                "cancelled",
                "the authorization prompt timed out",
            )

        if check_task.cancelled():
            await self._run_cleanup(
                self._cleanup(connection_manager=connection_manager),
                "cancelled check",
            )
            return self._unavailable(action)
        check_error = check_task.exception()
        if check_error is not None:
            await self._run_cleanup(
                self._cleanup(connection_manager=connection_manager),
                "failed authorization",
            )
            return self._unavailable(action, check_error)
        try:
            authorized, challenge, dismissed = check_task.result()
        except Exception as exc:
            await self._run_cleanup(
                self._cleanup(connection_manager=connection_manager),
                "failed authorization",
            )
            return self._unavailable(action, exc)
        await self._run_cleanup(
            self._cleanup(connection_manager=connection_manager),
            "authorization close",
        )
        return _verdict(authorized, challenge, dismissed)

    async def _run_cleanup(
        self,
        cleanup: Coroutine[Any, Any, None],
        label: str,
    ) -> None:
        """Run cleanup to completion even if the request is cancelled again.

        The cleanup runs in its own task and this waiter keeps waiting through
        repeated CancelledError deliveries. Each cleanup step is separately
        bounded by ``cancel_grace_s``. If a cancellation arrived while waiting,
        it is re-raised only after cleanup finishes.
        """
        task = asyncio.ensure_future(cleanup)
        cancelled: asyncio.CancelledError | None = None
        while not task.done():
            try:
                await asyncio.wait({task})
            except asyncio.CancelledError as exc:
                if cancelled is None:
                    cancelled = exc
        try:
            task.result()
        except asyncio.CancelledError:
            pass
        except Exception as exc:
            log.warning("polkit %s cleanup failed: %s", label, exc)
        if cancelled is not None:
            raise cancelled

    async def _wait_step(self, task: asyncio.Future[Any], label: str) -> bool:
        done, _ = await asyncio.wait({task}, timeout=self._cancel_grace_s)
        if task in done:
            return True
        task.cancel()
        _consume_task(task)
        log.warning(
            "polkit %s did not finish within %.1f s",
            label,
            self._cancel_grace_s,
        )
        return False

    async def _settle_task(self, task: asyncio.Future[Any], label: str) -> bool:
        if not task.done():
            task.cancel()
        if await self._wait_step(task, label):
            _consume_task(task)
            return True
        return False

    async def _cleanup(
        self,
        *,
        check_task: asyncio.Future[Any] | None = None,
        connect_task: asyncio.Future[Any] | None = None,
        connection: PolkitConnection | None = None,
        cancellation_id: str | None = None,
        send_cancel: bool = False,
        connection_manager: AbstractAsyncContextManager[PolkitConnection] | None = None,
    ) -> None:
        if check_task is not None:
            await self._settle_task(check_task, "authorization task")
        if connect_task is not None:
            settled = await self._settle_task(connect_task, "connection task")
            if not settled:
                # The connect task ignored cancellation for longer than the
                # grace. If it later returns a connection, close it then.
                self._close_connection_when_done(connect_task, connection_manager)
                connection_manager = None
            elif not _connect_task_succeeded(connect_task):
                connection_manager = None
        if send_cancel and connection is not None and cancellation_id is not None:
            await self._cancel_prompt(connection, cancellation_id)
        if connection_manager is not None:
            await self._close_connection(connection_manager)

    def _close_connection_when_done(
        self,
        task: asyncio.Future[Any],
        connection_manager: AbstractAsyncContextManager[PolkitConnection] | None,
    ) -> None:
        if connection_manager is None:
            return

        def on_done(done: asyncio.Future[Any]) -> None:
            if not _connect_task_succeeded(done):
                return
            try:
                loop = asyncio.get_running_loop()
            except RuntimeError:
                return

            async def close_late() -> None:
                try:
                    await self._close_connection(connection_manager)
                except Exception:
                    log.exception("closing a late polkit connection failed")

            late = loop.create_task(close_late(), name="polkit-late-connection-close")
            self._late_closures.add(late)
            late.add_done_callback(self._late_closures.discard)

        if task.done():
            on_done(task)
        else:
            task.add_done_callback(on_done)

    async def _cancel_prompt(
        self,
        connection: PolkitConnection,
        cancellation_id: str,
    ) -> None:
        """Best-effort bounded CancelCheckAuthorization on the same connection."""

        async def send_cancel() -> None:
            await connection.cancel(cancellation_id)

        task = asyncio.ensure_future(send_cancel())
        if not await self._wait_step(task, "CancelCheckAuthorization"):
            return
        if task.cancelled():
            log.warning("polkit CancelCheckAuthorization was cancelled")
            return
        exc = task.exception()
        if exc is not None:
            log.warning("could not cancel polkit authorization: %s", exc)

    async def _close_connection(
        self,
        connection_manager: AbstractAsyncContextManager[PolkitConnection],
    ) -> None:
        async def close() -> None:
            await connection_manager.__aexit__(None, None, None)

        task = asyncio.ensure_future(close())
        if not await self._wait_step(task, "connection close"):
            return
        if task.cancelled():
            log.warning("closing the polkit connection was cancelled")
            return
        exc = task.exception()
        if exc is not None:
            log.warning("closing the polkit connection failed: %s", exc)


def _verdict(authorized: bool, challenge: bool, dismissed: bool) -> Authorization:
    if authorized:
        return Authorization(True)
    if dismissed:
        return Authorization(False, "cancelled", "the authorization prompt was dismissed")
    if challenge:
        return Authorization(
            False,
            "authorization_required",
            "authentication is required",
        )
    return Authorization(
        False,
        "unauthorized",
        "the user is not authorized to change models",
    )
