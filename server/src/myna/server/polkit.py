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
from collections.abc import AsyncIterator, Callable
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

    async with open_dbus_router(bus="SYSTEM") as router:
        yield _JeepneyConnection(router)


class PolkitAuthorizer:
    """Ask polkitd about a peer process over a per-request async D-Bus connection.

    ``connect`` is injectable for tests; by default each check opens a fresh
    asyncio jeepney router to the system bus.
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
        cancellation_id = uuid.uuid4().hex
        connection_manager = self._connect()
        connection: PolkitConnection | None = None
        try:
            try:
                connection = await asyncio.wait_for(
                    connection_manager.__aenter__(),
                    timeout=self._timeout_s,
                )
            except TimeoutError:
                log.warning("polkit connection for %s timed out", action)
                return Authorization(
                    False,
                    "authorization_unavailable",
                    "polkit is not available",
                )
            except Exception as exc:
                # No polkit, no system bus, no jeepney: deny rather than guess.
                log.warning("polkit check for %s failed: %s", action, exc)
                return Authorization(
                    False,
                    "authorization_unavailable",
                    "polkit is not available",
                )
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
            try:
                authorized, challenge, dismissed = await asyncio.wait_for(
                    check_task,
                    timeout=self._timeout_s,
                )
            except TimeoutError:
                await self._cancel_prompt(connection, cancellation_id)
                return Authorization(
                    False,
                    "cancelled",
                    "the authorization prompt timed out",
                )
            except asyncio.CancelledError:
                check_task.cancel()
                with contextlib.suppress(asyncio.CancelledError, Exception):
                    await check_task
                with contextlib.suppress(asyncio.CancelledError):
                    await self._cancel_prompt(connection, cancellation_id)
                raise
            except Exception as exc:
                log.warning("polkit check for %s failed: %s", action, exc)
                return Authorization(
                    False,
                    "authorization_unavailable",
                    "polkit is not available",
                )
        finally:
            if connection is not None:
                with contextlib.suppress(Exception):
                    await connection_manager.__aexit__(None, None, None)
        return _verdict(authorized, challenge, dismissed)

    async def _cancel_prompt(
        self,
        connection: PolkitConnection,
        cancellation_id: str,
    ) -> None:
        """Best-effort CancelCheckAuthorization on the same connection."""
        try:
            await asyncio.wait_for(
                connection.cancel(cancellation_id),
                timeout=self._cancel_grace_s,
            )
        except TimeoutError:
            log.warning(
                "polkit CancelCheckAuthorization did not finish within %.1f s",
                self._cancel_grace_s,
            )
        except asyncio.CancelledError:
            raise
        except Exception as exc:
            log.warning("could not cancel polkit authorization: %s", exc)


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
