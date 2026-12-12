"""polkit authorization for the provider's model-management RPC.

The provider server runs as root, but installing or removing a model is the
requesting user's decision. The server therefore asks polkitd whether the
process on the other end of the provider socket may perform the action; the
subject is that process (a ``unix-process`` built from SO_PEERCRED's pid and
uid plus the process start time), not this server. The polkit action is
defined by the snap's policy file and installed by snapd's ``polkit``
interface; see ``docs/model-install-rpc.md``.

``CheckAuthorization`` is a blocking D-Bus call, so it runs in a worker
thread. A failed or unavailable polkit is a denial: the RPC fails closed.
"""

from __future__ import annotations

import asyncio
import logging
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Protocol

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


def start_time(pid: int) -> int | None:
    """Field 22 (starttime) of ``/proc/<pid>/stat``, or None when it is gone.

    Polkit pairs the pid with this value so a reused pid cannot inherit an
    authorization. The comm field is the only one that may contain ``)`` and
    it is first, so the last ``)`` starts the fixed fields; polkit's
    ``polkitunixprocess.c`` parses it the same way. Reading the start time is
    racy (the process may exit or be replaced), but that only affects
    expiring a permission after the process is gone, as snapd notes.
    """
    try:
        stat = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8")
    except OSError:
        return None
    return _start_time_from_stat(stat)


def _start_time_from_stat(stat: str) -> int | None:
    close = stat.rfind(")")
    if close < 0:
        return None
    fields = stat[close + 2 :].split()
    if len(fields) < 20:
        return None
    try:
        return int(fields[19])
    except ValueError:
        return None


CheckAuthorization = Callable[[int, int, int, str, dict[str, str], bool], tuple[bool, bool, bool]]


class Authorizer(Protocol):
    """What :class:`myna.server.models.ModelManager` needs to authorize a change."""

    async def authorize(
        self,
        peer: PeerCredentials,
        action: str,
        details: dict[str, str] | None = None,
    ) -> Authorization: ...


class PolkitAuthorizer:
    """Ask polkitd about a peer process.

    ``check`` is injectable for tests; it has the same arguments and return
    value as :func:`_check_authorization`.
    """

    def __init__(
        self,
        *,
        timeout_s: float = 120.0,
        check: CheckAuthorization | None = None,
    ) -> None:
        self._timeout_s = timeout_s
        self._check = check or _check_authorization

    async def authorize(
        self,
        peer: PeerCredentials,
        action: str,
        details: dict[str, str] | None = None,
    ) -> Authorization:
        started = start_time(peer.pid)
        if started is None:
            return Authorization(
                False,
                "authorization_unavailable",
                "the requesting process has exited",
            )
        try:
            authorized, challenge, dismissed = await asyncio.wait_for(
                asyncio.to_thread(
                    self._check,
                    peer.pid,
                    peer.uid,
                    started,
                    action,
                    details or {},
                    True,
                ),
                timeout=self._timeout_s,
            )
        except TimeoutError:
            return Authorization(
                False,
                "cancelled",
                "the authorization prompt timed out",
            )
        except Exception as exc:
            # No polkit, no system bus, no jeepney: deny rather than guess.
            log.warning("polkit check for %s failed: %s", action, exc)
            return Authorization(
                False,
                "authorization_unavailable",
                "polkit is not available",
            )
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


def _check_authorization(
    pid: int,
    uid: int,
    started: int,
    action: str,
    details: dict[str, str],
    allow_interaction: bool,
) -> tuple[bool, bool, bool]:
    """Call polkitd's CheckAuthorization with a unix-process subject.

    Returns ``(is_authorized, is_challenge, dismissed)``. Imported here so
    the rest of the server works (and its tests run) without jeepney.
    """
    from jeepney import DBusAddress, new_method_call
    from jeepney.io.blocking import open_dbus_connection

    subject = (
        "unix-process",
        {
            "pid": ("u", pid),
            "start-time": ("t", started),
            "uid": ("u", uid),
        },
    )
    flags = CHECK_ALLOW_INTERACTION if allow_interaction else 0
    address = DBusAddress(
        _AUTHORITY_PATH,
        bus_name=_AUTHORITY,
        interface=_AUTHORITY_INTERFACE,
    )
    message = new_method_call(
        address,
        "CheckAuthorization",
        "(sa{sv})sa{ss}us",
        (subject, action, details, flags, ""),
    )
    with open_dbus_connection(bus="SYSTEM") as connection:
        reply = connection.send_and_get_reply(message)
    # jeepney parses the reply's `(bba{ss})` body as a one-tuple wrapping the
    # struct: ((is_authorized, is_challenge, details),).
    ((is_authorized, is_challenge, reply_details),) = reply.body
    dismissed = bool(reply_details.get("polkit.dismissed"))
    return bool(is_authorized), bool(is_challenge), dismissed
