"""On-request model components: catalog, state machine and provider RPC.

A model is a snap component, so a fresh install has no weights and the
provider server must start anyway: it serves the session contract and this
request/reply protocol on the same ``inference-provider`` socket. Installing
or removing a component is an explicit user request (Myna Settings), never a
start-up or first-session action; ``snapctl`` performs it through snapd, which
is also the downloader. The catalog is the snap's own model manifest, so an
id is a component of this snap or it is rejected.

The wire contract is ``docs/model-install-rpc.md``; the state machine and the
concurrency rules here are what that document promises.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import logging
import os
import re
import time
from collections.abc import Callable, Coroutine, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from websockets.asyncio.server import ServerConnection
from websockets.exceptions import ConnectionClosed

from myna.core.transport_ws import PeerCredentials, peer_connected
from myna.server import atomic
from myna.server.polkit import (
    INSTALL_ACTION,
    REMOVE_ACTION,
    Authorization,
    Authorizer,
    PolkitAuthorizer,
)

log = logging.getLogger(__name__)

RPC_VERSION = "1"
SUPPORTED_RPC_VERSIONS: tuple[str, ...] = (RPC_VERSION,)

# States a model can be in. ``downloading`` and ``installing`` are both
# indeterminate to snapctl (it reports no percentage), split so the UI can say
# whether snapd is still fetching or the component is being mounted.
ABSENT = "absent"
DOWNLOADING = "downloading"
INSTALLING = "installing"
REMOVING = "removing"
READY = "ready"
ERROR = "error"
STATES = frozenset({ABSENT, DOWNLOADING, INSTALLING, REMOVING, READY, ERROR})

# A snap component name: lowercase letters, digits and hyphens, 1-40 chars,
# starting and ending alphanumeric. The catalog lookup is the real allowlist;
# this only keeps a malformed manifest from ever reaching argv.
_COMPONENT_ID = re.compile(r"^[a-z0-9](?:[a-z0-9-]{0,38}[a-z0-9])?$")

REQUEST_TYPES = frozenset({"models.list", "models.status", "models.install", "models.remove"})

_INSTALL = "install"
_REMOVE = "remove"


def _always_connected() -> bool:
    return True


class ModelError(Exception):
    """A request the RPC must answer with ``provider.error``."""

    def __init__(self, code: str, message: str, *, model_id: str | None = None) -> None:
        super().__init__(message)
        self.code = code
        self.model_id = model_id


@dataclass(frozen=True)
class ModelComponent:
    """One model component the snap ships, as its manifest describes it."""

    id: str
    name: str
    description: str
    model: str | None = None
    size: str | None = None
    download_size: str | None = None


@dataclass(frozen=True)
class ModelStatus:
    """One model's current state, as ``models.list``/``models.status`` report it."""

    component: ModelComponent
    installed: bool
    state: str
    error: str | None
    error_code: str | None
    active: bool

    def to_wire(self, *, full: bool) -> dict[str, Any]:
        wire: dict[str, Any] = {
            "id": self.component.id,
            "installed": self.installed,
            "state": self.state,
            "active": self.active,
            "error": self.error,
            "error_code": self.error_code,
        }
        if full:
            wire.update(
                {
                    "model": self.component.model,
                    "name": self.component.name,
                    "description": self.component.description,
                    "size": self.component.size,
                    "download_size": self.component.download_size,
                }
            )
        return wire


def load_catalog(path: Path) -> tuple[ModelComponent, ...]:
    """Read and validate the snap's model manifest (``models/model-components.json``).

    The manifest is the allowlist: every id it names is a component of this
    snap, and no other id can reach ``snapctl``. A malformed manifest fails
    the server at start rather than at the first install.
    """
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        raise ValueError(f"cannot read model manifest {path}: {exc}") from exc
    if not isinstance(data, dict) or data.get("version") != 1:
        raise ValueError(f"{path}: expected a version 1 model manifest")
    entries = data.get("components")
    if not isinstance(entries, list) or not entries:
        raise ValueError(f"{path}: 'components' must be a non-empty list")
    catalog: list[ModelComponent] = []
    seen: set[str] = set()
    for entry in entries:
        if not isinstance(entry, dict):
            raise ValueError(f"{path}: every component must be an object")
        component = _component(entry, path)
        if component.id in seen:
            raise ValueError(f"{path}: duplicate component {component.id!r}")
        seen.add(component.id)
        catalog.append(component)
    return tuple(catalog)


def _component(entry: dict[str, Any], path: Path) -> ModelComponent:
    component_id = entry.get("id")
    if not isinstance(component_id, str) or not _COMPONENT_ID.match(component_id):
        raise ValueError(f"{path}: invalid component id {component_id!r}")
    name = _required_text(entry, "name", path, component_id)
    description = _required_text(entry, "description", path, component_id)
    return ModelComponent(
        id=component_id,
        name=name,
        description=description,
        model=_optional_text(entry, "model", path, component_id),
        size=_optional_text(entry, "size", path, component_id),
        download_size=_optional_text(entry, "download_size", path, component_id),
    )


def _required_text(entry: dict[str, Any], key: str, path: Path, component_id: str) -> str:
    value = entry.get(key)
    if not isinstance(value, str) or not value.strip():
        raise ValueError(f"{path}: {component_id!r} needs a non-empty {key!r}")
    return value


def _optional_text(entry: dict[str, Any], key: str, path: Path, component_id: str) -> str | None:
    value = entry.get(key)
    if value is None:
        return None
    if not isinstance(value, str) or not value.strip():
        raise ValueError(f"{path}: {component_id!r} has an invalid {key!r}")
    return value


class ModelManager:
    """The catalog plus the one operation it allows at a time.

    Installs and removals are serialized: a second request for a different
    model is ``busy``, and a repeat for the same model is idempotent. One
    authorization/operation may be in flight globally across all peers and
    connections, with a per-peer reservation on top of it; both slots are
    reserved before prompting and cleared on every exit path. The component
    directory is the source of truth for ``installed``; the state file only
    remembers an operation's last state and error across restarts.
    """

    def __init__(
        self,
        catalog: Sequence[ModelComponent],
        component_dir: Path,
        *,
        active: str | None = None,
        snapctl: str = "snapctl",
        authorizer: Authorizer | None = None,
        state_path: Path | None = None,
        visible_timeout_s: float = 60.0,
        poll_interval_s: float = 1.0,
        snapctl_timeout_s: float = 660.0,
    ) -> None:
        self._catalog = {component.id: component for component in catalog}
        if len(self._catalog) != len(catalog):
            raise ValueError("duplicate model component id")
        self._component_dir = component_dir
        self._active = active
        self._snapctl = snapctl
        self._authorizer: Authorizer = authorizer if authorizer is not None else PolkitAuthorizer()
        self._state_path = state_path
        self._visible_timeout_s = visible_timeout_s
        self._poll_interval_s = poll_interval_s
        self._snapctl_timeout_s = snapctl_timeout_s
        self._states: dict[str, tuple[str, str | None, str | None, str | None]] = {}
        self._task: asyncio.Task[None] | None = None
        self._op_id: str | None = None
        self._op: str | None = None
        # One in-flight authorization/request per peer process (pid, uid and
        # the start-time snapshot captured at connection acceptance), reserved
        # before prompting and cleared on every exit path.
        self._reservations: dict[tuple[int, int, int], str] = {}
        # One authorization/operation globally: no second peer or connection
        # can prompt while any authorization is pending.
        self._global_reservation: str | None = None
        # In-flight install/remove request tasks (authorization included), so
        # shutdown can cancel them and run their cleanup promptly.
        self._active_changes: set[asyncio.Task[Any]] = set()
        # Once shutdown starts no new request task may be added, so aclose's
        # drain loop reaches empty instead of racing new authorizations.
        self._closing = False
        self._load_state()

    def status(self, model_id: str | None = None) -> list[ModelStatus]:
        """Every model's state, or one model's, without touching snapd."""
        if model_id is not None:
            return [self._status(self._lookup(model_id))]
        return [self._status(model) for model in self._catalog.values()]

    async def install(
        self,
        model_id: str,
        peer: PeerCredentials | None,
        *,
        connected: Callable[[], bool] = _always_connected,
    ) -> dict[str, Any]:
        """Accept an install, authorize it, then run it in the background."""
        return await self._run_change(
            model_id,
            peer,
            op=_INSTALL,
            action=INSTALL_ACTION,
            connected=connected,
        )

    async def remove(
        self,
        model_id: str,
        peer: PeerCredentials | None,
        *,
        connected: Callable[[], bool] = _always_connected,
    ) -> dict[str, Any]:
        """Accept a removal, authorize it, then run it in the background."""
        return await self._run_change(
            model_id,
            peer,
            op=_REMOVE,
            action=REMOVE_ACTION,
            connected=connected,
        )

    async def _run_change(
        self,
        model_id: str,
        peer: PeerCredentials | None,
        *,
        op: str,
        action: str,
        connected: Callable[[], bool],
    ) -> dict[str, Any]:
        if self._closing:
            raise ModelError("cancelled", "the server is shutting down", model_id=model_id)
        change = asyncio.create_task(
            self._change(
                model_id,
                peer,
                op=op,
                action=action,
                connected=connected,
            ),
            name=f"model-request-{op}-{model_id}",
        )
        self._active_changes.add(change)
        try:
            return await change
        finally:
            self._active_changes.discard(change)

    async def _change(
        self,
        model_id: str,
        peer: PeerCredentials | None,
        *,
        op: str,
        action: str,
        connected: Callable[[], bool],
    ) -> dict[str, Any]:
        if not connected():
            raise ModelError("cancelled", "the requesting client disconnected")
        model = self._lookup(model_id)
        running = self._busy_state(model, repeat=op)
        if running is not None:
            # Idempotent repeat of the same running operation: report its
            # current state without prompting again or waking the busy state.
            return self._accepted(model, running)
        peer_key = self._peer_key(peer)
        if peer_key is not None and peer_key in self._reservations:
            raise ModelError(
                "busy",
                f"another request from this client is already in progress "
                f"({self._reservations[peer_key]})",
                model_id=model.id,
            )
        if self._global_reservation is not None:
            raise ModelError(
                "busy",
                f"another authorization or model operation is already in progress "
                f"({self._global_reservation})",
                model_id=model.id,
            )
        # The no-op paths are unprivileged: report the accepted state without
        # prompting and without writing the state file.
        if op == _INSTALL and self._is_installed(model):
            return self._accepted(model, READY)
        if op == _REMOVE and not self._is_installed(model):
            return self._accepted(model, ABSENT)
        if peer is None:
            raise ModelError(
                "authorization_unavailable",
                "the requesting process could not be identified",
                model_id=model.id,
            )
        if peer.start_time is None:
            raise ModelError(
                "authorization_unavailable",
                "the requesting process start time is unavailable",
                model_id=model.id,
            )
        assert peer_key is not None
        reservation = f"{op} {model.id}"
        # Reserve globally and per peer before prompting so no other
        # request (same or distinct peer/model) can stack a polkit prompt.
        self._reservations[peer_key] = reservation
        self._global_reservation = reservation
        try:
            await self._authorize(peer, action, model)
            if not connected():
                raise ModelError("cancelled", "the requesting client disconnected")
            # Re-check after authorization in case state changed meanwhile.
            running = self._busy_state(model, repeat=op)
            if running is not None:
                return self._accepted(model, running)
            if op == _INSTALL and self._is_installed(model):
                return self._accepted(model, READY)
            if op == _REMOVE and not self._is_installed(model):
                return self._accepted(model, ABSENT)
            # State changes happen only after successful authorization.
            if op == _INSTALL:
                self._set_state(model, DOWNLOADING, None, op=_INSTALL)
                self._start(model, self._install, _INSTALL)
                return self._accepted(model, DOWNLOADING)
            self._set_state(model, REMOVING, None, op=_REMOVE)
            self._start(model, self._remove, _REMOVE)
            return self._accepted(model, REMOVING)
        finally:
            self._reservations.pop(peer_key, None)
            if self._global_reservation == reservation:
                self._global_reservation = None

    @staticmethod
    def _peer_key(peer: PeerCredentials | None) -> tuple[int, int, int] | None:
        if peer is None or peer.start_time is None:
            return None
        return (peer.pid, peer.uid, peer.start_time)

    async def wait_idle(self) -> None:
        """Wait for the current operation, if any (tests and shutdown)."""
        task = self._task
        if task is not None:
            await asyncio.shield(task)

    async def aclose(self) -> None:
        """Cancel pending requests (authorization included) and background work.

        Closing rejects new request tasks, and the loop re-cancels and waits
        until no active change or background operation remains.
        """
        self._closing = True
        current = asyncio.current_task()
        while True:
            changes = [
                change
                for change in self._active_changes
                if change is not current and not change.done()
            ]
            task = self._task
            for change in changes:
                change.cancel()
            if task is not None and not task.done():
                task.cancel()
            if not changes and (task is None or task.done()):
                return
            if changes:
                await asyncio.gather(*changes, return_exceptions=True)
            if task is not None and not task.done():
                with contextlib.suppress(asyncio.CancelledError):
                    await task

    def _lookup(self, model_id: str) -> ModelComponent:
        model = self._catalog.get(model_id)
        if model is None:
            raise ModelError(
                "unknown_model",
                f"{model_id!r} is not a model component of this snap",
                model_id=model_id,
            )
        return model

    def _busy_state(self, model: ModelComponent, *, repeat: str) -> str | None:
        """The current state when a repeat of the same operation is running.

        ``None`` when nothing is running. A repeat of the same operation on
        the same model is idempotent and returns its state; every other
        combination (a different model, or the opposite operation on the same
        one) is ``busy``.
        """
        if self._task is None or self._task.done():
            return None
        if self._op_id == model.id and self._op == repeat:
            return self._state_of(model)[0]
        raise ModelError(
            "busy",
            f"another model operation is in progress ({self._op} {self._op_id})",
            model_id=model.id,
        )

    def _start(
        self,
        model: ModelComponent,
        operation: Callable[[ModelComponent], Coroutine[Any, Any, None]],
        name: str,
    ) -> None:
        self._op_id = model.id
        self._op = name
        self._task = asyncio.create_task(
            operation(model),
            name=f"model-{name}-{model.id}",
        )

    def _accepted(self, model: ModelComponent, state: str) -> dict[str, Any]:
        return {"id": model.id, "state": state, "installed": self._is_installed(model)}

    async def _authorize(
        self,
        peer: PeerCredentials | None,
        action: str,
        model: ModelComponent,
    ) -> None:
        if peer is None:
            raise ModelError(
                "authorization_unavailable",
                "the requesting process could not be identified",
                model_id=model.id,
            )
        if peer.start_time is None:
            raise ModelError(
                "authorization_unavailable",
                "the requesting process start time is unavailable",
                model_id=model.id,
            )
        result: Authorization = await self._authorizer.authorize(
            peer,
            action,
            {"model": model.id},
        )
        if not result.allowed:
            raise ModelError(
                result.code or "unauthorized",
                result.message or "the user is not authorized to change models",
                model_id=model.id,
            )

    async def _install(self, model: ModelComponent) -> None:
        try:
            returncode, _stdout, stderr = await self._snapctl_run(_INSTALL, model.id)
            if returncode != 0:
                code, message = _install_failure(stderr)
                self._set_state(model, ERROR, message, error_code=code, op=_INSTALL)
                return
            self._set_state(model, INSTALLING, None, op=_INSTALL)
            if not await self._wait_visible(model, present=True):
                self._set_state(
                    model,
                    ERROR,
                    "the model installed but is not visible yet; try again",
                    error_code="not_visible",
                    op=_INSTALL,
                )
                return
            self._set_state(model, READY, None)
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # never lose the state file's error
            log.exception("installing model %s failed", model.id)
            self._set_state(
                model,
                ERROR,
                f"{type(exc).__name__}: {exc}",
                error_code="internal",
                op=_INSTALL,
            )
        finally:
            self._task = None
            self._op_id = None
            self._op = None

    async def _remove(self, model: ModelComponent) -> None:
        try:
            returncode, _stdout, stderr = await self._snapctl_run(_REMOVE, model.id)
            if returncode != 0:
                self._set_state(
                    model,
                    ERROR,
                    _snapctl_error(stderr, _REMOVE),
                    error_code="remove_failed",
                    op=_REMOVE,
                )
                return
            if not await self._wait_visible(model, present=False):
                self._set_state(
                    model,
                    ERROR,
                    "the model is still visible after removal; try again",
                    error_code="not_visible",
                    op=_REMOVE,
                )
                return
            self._set_state(model, ABSENT, None)
        except asyncio.CancelledError:
            raise
        except Exception as exc:
            log.exception("removing model %s failed", model.id)
            self._set_state(
                model,
                ERROR,
                f"{type(exc).__name__}: {exc}",
                error_code="internal",
                op=_REMOVE,
            )
        finally:
            self._task = None
            self._op_id = None
            self._op = None

    async def _snapctl_run(self, verb: str, model_id: str) -> tuple[int, str, str]:
        """Run ``snapctl install|remove +<component>`` and wait for snapd.

        snapctl's ephemeral snap context (the same one an app gets from
        snap-confine) waits up to snapd's 10-minute limit; the larger timeout
        here only stops a wedged process. snapd's change is independent: a
        killed snapctl does not cancel it.
        """
        process = await asyncio.create_subprocess_exec(
            self._snapctl,
            verb,
            f"+{model_id}",
            stdin=asyncio.subprocess.DEVNULL,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
            env=os.environ.copy(),
        )
        try:
            stdout, stderr = await asyncio.wait_for(
                process.communicate(),
                timeout=self._snapctl_timeout_s,
            )
        except TimeoutError:
            process.kill()
            await process.wait()
            return (
                124,
                "",
                f"snapctl {verb} did not finish within {self._snapctl_timeout_s:.0f} s",
            )
        except asyncio.CancelledError:
            process.kill()
            await process.wait()
            raise
        return (
            process.returncode or 0,
            stdout.decode("utf-8", "replace"),
            stderr.decode("utf-8", "replace"),
        )

    async def _wait_visible(self, model: ModelComponent, *, present: bool) -> bool:
        deadline = time.monotonic() + self._visible_timeout_s
        while self._is_installed(model) != present:
            if time.monotonic() >= deadline:
                return False
            await asyncio.sleep(self._poll_interval_s)
        return True

    def _is_installed(self, model: ModelComponent) -> bool:
        return (self._component_dir / model.id).is_dir()

    def _status(self, model: ModelComponent) -> ModelStatus:
        installed = self._is_installed(model)
        state, error, error_code, operation = self._state_of(model)
        # The filesystem wins over a stale remembered state, except while an
        # operation is running (it will write the final state itself). This is
        # what notices a component installed out-of-band, e.g. with
        # `snap install --dangerous <file>.comp`: the next Status poll flips
        # to ready without a restart. A failed removal is the exception: the
        # component is still installed, but the operation did fail, so its
        # error stays until the user retries.
        if self._op_id != model.id:
            if installed:
                if not (state == ERROR and operation == _REMOVE):
                    state, error, error_code, operation = READY, None, None, None
            elif state == ERROR and operation == _INSTALL:
                pass
            else:
                state, error, error_code, operation = ABSENT, None, None, None
        return ModelStatus(
            component=model,
            installed=installed,
            state=state,
            error=error,
            error_code=error_code,
            active=model.id == self._active,
        )

    def _state_of(self, model: ModelComponent) -> tuple[str, str | None, str | None, str | None]:
        remembered = self._states.get(model.id)
        if remembered is not None:
            return remembered
        if self._is_installed(model):
            return (READY, None, None, None)
        return (ABSENT, None, None, None)

    def _set_state(
        self,
        model: ModelComponent,
        state: str,
        error: str | None,
        *,
        error_code: str | None = None,
        op: str | None = None,
    ) -> None:
        self._states[model.id] = (state, error, error_code, op)
        self._persist()

    def _load_state(self) -> None:
        if self._state_path is None or not self._state_path.is_file():
            return
        try:
            data = json.loads(self._state_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return
        models = data.get("models") if isinstance(data, dict) else None
        if not isinstance(models, dict):
            return
        for model_id, entry in models.items():
            model = self._catalog.get(model_id)
            if model is None or not isinstance(entry, dict):
                continue
            state = entry.get("state")
            error = entry.get("error")
            error_code = entry.get("error_code")
            operation = entry.get("op")
            if state not in STATES:
                continue
            if state in (DOWNLOADING, INSTALLING):
                if self._is_installed(model):
                    state, error, error_code, operation = READY, None, None, None
                else:
                    state = ERROR
                    error = "the last model install was interrupted; try again"
                    error_code = "interrupted"
                    operation = _INSTALL
            elif state == REMOVING:
                if self._is_installed(model):
                    state = ERROR
                    error = "the last model removal was interrupted; try again"
                    error_code = "interrupted"
                    operation = _REMOVE
                else:
                    state, error, error_code, operation = ABSENT, None, None, None
            self._states[model_id] = (
                state,
                error if isinstance(error, str) else None,
                error_code if isinstance(error_code, str) else None,
                operation if operation in (_INSTALL, _REMOVE) else None,
            )

    def _persist(self) -> None:
        if self._state_path is None:
            return
        payload = {
            "version": 1,
            "models": {
                model_id: {
                    "state": state,
                    "error": error,
                    "error_code": error_code,
                    "op": operation,
                }
                for model_id, (state, error, error_code, operation) in self._states.items()
            },
        }
        try:
            atomic.replace(
                self._state_path,
                (json.dumps(payload, sort_keys=True) + "\n").encode("utf-8"),
                mode=0o600,
            )
        except OSError as exc:
            log.warning("cannot persist model state to %s: %s", self._state_path, exc)


class ModelRpc:
    """The ``models.*`` request/reply protocol on the provider socket.

    ``models.list``/``models.status`` are unprivileged; install and remove
    ask polkit about the peer process first. The connection stays open so the
    Settings UI can poll ``models.status`` without reconnecting.
    """

    versions = SUPPORTED_RPC_VERSIONS

    def __init__(self, manager: ModelManager) -> None:
        self._manager = manager
        self._closing = False

    def handles(self, message: dict[str, Any]) -> bool:
        request = message.get("type")
        return isinstance(request, str) and request in REQUEST_TYPES

    async def serve(
        self,
        ws: ServerConnection,
        first: dict[str, Any],
        *,
        peer: PeerCredentials | None,
    ) -> None:
        def connected() -> bool:
            return peer_connected(ws)

        message = first
        while True:
            if self._closing:
                return
            try:
                reply = await self.handle_message(peer, message, connected=connected)
            except asyncio.CancelledError:
                if self._closing:
                    return
                raise
            with contextlib.suppress(ConnectionClosed):
                await ws.send(json.dumps(reply))
            # Read until a request this protocol handles. A malformed or
            # unknown frame is answered on its own, never re-dispatched as the
            # previous request.
            while True:
                if self._closing:
                    return
                try:
                    frame = await ws.recv()
                except ConnectionClosed:
                    return
                if self._closing:
                    return
                parsed = _object(frame)
                if parsed is None:
                    reply = _error(
                        "invalid_request",
                        "expected one JSON object per text frame",
                    )
                elif not self.handles(parsed):
                    reply = _error(
                        "unknown_request",
                        f"unknown request type {parsed.get('type')!r}",
                    )
                else:
                    message = parsed
                    break
                with contextlib.suppress(ConnectionClosed):
                    await ws.send(json.dumps(reply))

    async def handle_message(
        self,
        peer: PeerCredentials | None,
        message: dict[str, Any],
        *,
        connected: Callable[[], bool] = _always_connected,
    ) -> dict[str, Any]:
        request = message.get("type")
        if self._closing:
            model_id = None
            if request in ("models.install", "models.remove"):
                raw_id = message.get("id")
                if isinstance(raw_id, str) and raw_id:
                    model_id = raw_id
            return _error("cancelled", "the server is shutting down", model_id=model_id)
        version = message.get("rpc_version", RPC_VERSION)
        if not isinstance(version, str):
            return _error("invalid_request", "rpc_version must be a string")
        if version not in self.versions:
            return _error(
                "unsupported_rpc_version",
                f"this server speaks {list(self.versions)}",
            )
        try:
            if request == "models.list":
                return {
                    "type": "models",
                    "rpc_version": RPC_VERSION,
                    "data": {
                        "models": [status.to_wire(full=True) for status in self._manager.status()]
                    },
                }
            if request == "models.status":
                model_id = message.get("id")
                if model_id is not None and not isinstance(model_id, str):
                    raise ModelError("invalid_request", "id must be a string")
                return {
                    "type": "models.status",
                    "rpc_version": RPC_VERSION,
                    "data": {
                        "models": [
                            status.to_wire(full=False) for status in self._manager.status(model_id)
                        ]
                    },
                }
            if request in ("models.install", "models.remove"):
                model_id = _request_id(message)
                try:
                    if request == "models.install":
                        data = await self._manager.install(model_id, peer, connected=connected)
                    else:
                        data = await self._manager.remove(model_id, peer, connected=connected)
                except asyncio.CancelledError:
                    if self._closing:
                        return _error(
                            "cancelled",
                            "the server is shutting down",
                            model_id=model_id,
                        )
                    raise
                return {"type": "model.accepted", "rpc_version": RPC_VERSION, "data": data}
            return _error("unknown_request", f"unknown request type {request!r}")
        except ModelError as exc:
            return _error(exc.code, str(exc), model_id=exc.model_id)
        except Exception:
            log.exception("model RPC request failed")
            return _error("internal", "the server failed to handle the request")

    async def aclose(self) -> None:
        """Cancel pending control requests (authorization included) and wait."""
        self._closing = True
        await self._manager.aclose()


def _object(frame: str | bytes) -> dict[str, Any] | None:
    if isinstance(frame, bytes):
        return None
    try:
        message = json.loads(frame)
    except (ValueError, TypeError):
        return None
    return message if isinstance(message, dict) else None


def _request_id(message: dict[str, Any]) -> str:
    model_id = message.get("id")
    if not isinstance(model_id, str) or not model_id:
        raise ModelError("invalid_request", "id is required and must be a string")
    return model_id


def _error(
    code: str,
    message: str,
    *,
    model_id: str | None = None,
) -> dict[str, Any]:
    reply: dict[str, Any] = {
        "type": "provider.error",
        "rpc_version": RPC_VERSION,
        "code": code,
        "message": message,
    }
    if model_id is not None:
        reply["id"] = model_id
    return reply


_UNASSERTED = "cannot install components for a snap that is unknown to the store"


def _install_failure(stderr: str) -> tuple[str, str]:
    """The typed state a failed install reports.

    snapd refuses to fetch components for a snap it does not know from the
    store (a sideloaded ``--dangerous`` build): that is a distinct, expected
    case, not a generic download failure, and the Settings UI can tell the
    user to install the component file directly. Everything else is the last
    line snapctl printed.
    """
    if _UNASSERTED in stderr:
        return (
            "unasserted_snap",
            "this snap is not from the store, so snapd cannot download its "
            "components; install the component file directly or use a store build",
        )
    return ("install_failed", _snapctl_error(stderr, _INSTALL))


def _snapctl_error(stderr: str, verb: str) -> str:
    lines = [line.strip() for line in stderr.splitlines() if line.strip()]
    if not lines:
        return f"snapctl {verb} failed"
    message = lines[-1]
    for prefix in ("error: ", "snapctl: "):
        if message.startswith(prefix):
            message = message[len(prefix) :]
    return message[:300]
