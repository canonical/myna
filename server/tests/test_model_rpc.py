"""The provider's model-management RPC and its component state machine.

No store, no snapd, no polkit: a fake ``snapctl`` stands in for the download,
and a fake authorizer records the peer the real SO_PEERCRED path hands it.
The integration test drives a real WebSocket on a Unix socket, so the
framing, the greeting's ``rpc_versions`` and the peer credentials are the
production code.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import os
import socket as socket_module
import stat
import struct
import time
from dataclasses import dataclass
from pathlib import Path
from types import SimpleNamespace

import pytest
from websockets.asyncio.client import unix_connect
from websockets.asyncio.server import unix_serve
from websockets.exceptions import ConnectionClosed
from websockets.protocol import State

from myna.core import serve_unix, transport_ws
from myna.core.transport_ws import (
    PeerCredentials,
    _start_time_from_stat,
    peer_connected,
    peer_credentials,
    start_time,
)
from myna.server.models import (
    ABSENT,
    DOWNLOADING,
    ERROR,
    READY,
    REMOVING,
    ModelComponent,
    ModelError,
    ModelManager,
    ModelRpc,
    load_catalog,
)
from myna.server.polkit import (
    INSTALL_ACTION,
    REMOVE_ACTION,
    Authorization,
    Authorizer,
    PolkitAuthorizer,
)
from myna.testbed.fake import FakeAdapter

PEER = PeerCredentials(
    pid=os.getpid(),
    uid=os.getuid(),
    gid=os.getgid(),
    start_time=start_time(os.getpid()),
)

CATALOG = (
    ModelComponent(
        id="model-base",
        name="Base model",
        description="The base model.",
        model="base",
        size="1 MB",
        download_size="~1 MB",
    ),
    ModelComponent(
        id="model-other",
        name="Other model",
        description="Another model.",
        model="other",
        size="2 MB",
        download_size="~2 MB",
    ),
)

# A fake snapctl: logs the call, optionally sleeps or fails, and creates or
# removes the component directory the server checks. The error text is the
# one snapd gives a sideloaded snap.
SNAPCTL = """#!/bin/bash
set -u
printf '%s\\n' "$*" >>"$TEST_SNAPCTL_LOG"
verb="$1"
component="${2#+}"
case "$verb" in
  install)
    if [ -n "${TEST_SNAPCTL_DELAY:-}" ]; then sleep "$TEST_SNAPCTL_DELAY"; fi
    if [ -n "${TEST_SNAPCTL_ERROR:-}" ]; then
      printf 'error: %s\\n' "$TEST_SNAPCTL_ERROR" >&2
      exit 1
    fi
    if [ "${TEST_SNAPCTL_INVISIBLE:-0}" = "1" ]; then exit 0; fi
    mkdir -p "$TEST_COMPONENTS/$component"
    ;;
  remove)
    if [ -n "${TEST_SNAPCTL_REMOVE_ERROR:-}" ]; then
      printf 'error: %s\\n' "$TEST_SNAPCTL_REMOVE_ERROR" >&2
      exit 1
    fi
    if [ "${TEST_SNAPCTL_REMOVE_INVISIBLE:-0}" = "1" ]; then exit 0; fi
    rm -rf "$TEST_COMPONENTS/$component"
    ;;
  *)
    echo "unexpected snapctl call: $*" >&2
    exit 2
    ;;
esac
"""


class FakeAuthorizer:
    def __init__(self, result: Authorization | None = None) -> None:
        self.result = result if result is not None else Authorization(True)
        self.calls: list[tuple[PeerCredentials, str, dict[str, str] | None]] = []

    async def authorize(
        self,
        peer: PeerCredentials,
        action: str,
        details: dict[str, str] | None = None,
    ) -> Authorization:
        self.calls.append((peer, action, details))
        return self.result


class BlockingAuthorizer(FakeAuthorizer):
    """Holds authorization open so a test can disconnect the peer meanwhile."""

    def __init__(self, result: Authorization | None = None) -> None:
        super().__init__(result)
        self.started = asyncio.Event()
        self.release = asyncio.Event()

    async def authorize(
        self,
        peer: PeerCredentials,
        action: str,
        details: dict[str, str] | None = None,
    ) -> Authorization:
        self.calls.append((peer, action, details))
        self.started.set()
        await self.release.wait()
        return self.result


class SlowCancelAuthorizer(FakeAuthorizer):
    """Blocks authorization and delays its cancellation cleanup until released."""

    def __init__(self, result: Authorization | None = None) -> None:
        super().__init__(result)
        self.started = asyncio.Event()
        self.cancelled = asyncio.Event()
        self.release = asyncio.Event()

    async def authorize(
        self,
        peer: PeerCredentials,
        action: str,
        details: dict[str, str] | None = None,
    ) -> Authorization:
        self.calls.append((peer, action, details))
        self.started.set()
        try:
            await self.release.wait()
        except asyncio.CancelledError:
            self.cancelled.set()
            await self.release.wait()
            raise
        return self.result


class SequenceAuthorizer(FakeAuthorizer):
    """Returns (or raises) each configured outcome in order."""

    def __init__(self, outcomes: list[Authorization | Exception]) -> None:
        super().__init__()
        self._outcomes = list(outcomes)

    async def authorize(
        self,
        peer: PeerCredentials,
        action: str,
        details: dict[str, str] | None = None,
    ) -> Authorization:
        self.calls.append((peer, action, details))
        outcome = self._outcomes.pop(0)
        if isinstance(outcome, Exception):
            raise outcome
        return outcome


class BlockingFirstAuthorizer(FakeAuthorizer):
    """Blocks only the first authorization; later ones return immediately."""

    def __init__(self) -> None:
        super().__init__()
        self.started = asyncio.Event()
        self.release = asyncio.Event()

    async def authorize(
        self,
        peer: PeerCredentials,
        action: str,
        details: dict[str, str] | None = None,
    ) -> Authorization:
        self.calls.append((peer, action, details))
        if len(self.calls) == 1:
            self.started.set()
            await self.release.wait()
        return Authorization(True)


@dataclass
class Sandbox:
    snapctl: Path
    components: Path
    log: Path
    state: Path

    def calls(self) -> list[str]:
        if not self.log.exists():
            return []
        return self.log.read_text(encoding="utf-8").splitlines()


@pytest.fixture
def sandbox(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Sandbox:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    snapctl = bin_dir / "snapctl"
    snapctl.write_text(SNAPCTL, encoding="utf-8")
    snapctl.chmod(0o755)
    components = tmp_path / "components"
    components.mkdir()
    log = tmp_path / "snapctl.log"
    state = tmp_path / "model-state.json"
    monkeypatch.setenv("TEST_SNAPCTL_LOG", str(log))
    monkeypatch.setenv("TEST_COMPONENTS", str(components))
    return Sandbox(snapctl=snapctl, components=components, log=log, state=state)


def manager(
    sandbox: Sandbox,
    *,
    authorizer: Authorizer | None = None,
    state_path: Path | None = None,
    visible_timeout_s: float = 1.0,
    snapctl_timeout_s: float = 660.0,
    snapctl: str | None = None,
) -> ModelManager:
    return ModelManager(
        CATALOG,
        sandbox.components,
        active="model-base",
        snapctl=snapctl if snapctl is not None else str(sandbox.snapctl),
        authorizer=authorizer or FakeAuthorizer(),
        state_path=state_path or sandbox.state,
        visible_timeout_s=visible_timeout_s,
        poll_interval_s=0.01,
        snapctl_timeout_s=snapctl_timeout_s,
    )


def status_of(manager: ModelManager, model_id: str = "model-base"):
    return next(status for status in manager.status() if status.component.id == model_id)


def stat_line(start: int) -> str:
    """A /proc/<pid>/stat line whose field 22 is ``start``."""
    fields = ["S", *[str(n) for n in range(4, 22)], str(start)]
    return f"123 (a process) {' '.join(fields)}"


def test_start_time_of_this_process_is_positive() -> None:
    assert start_time(os.getpid()) is not None


def test_start_time_of_a_missing_process_is_none() -> None:
    assert start_time(999_999_999) is None


def test_start_time_fails_closed_on_undecodable_proc_stat(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    class UndecodablePath:
        def __init__(self, path: object) -> None:
            self.path = path

        def read_text(self, encoding: str) -> str:
            raise UnicodeDecodeError("utf-8", b"\xff", 0, 1, "invalid")

    monkeypatch.setattr(transport_ws, "Path", UndecodablePath)

    assert start_time(os.getpid()) is None


def test_start_time_is_field_22_after_the_last_parenthesis() -> None:
    assert _start_time_from_stat(stat_line(4242)) == 4242


def test_start_time_handles_a_process_name_with_a_parenthesis() -> None:
    line = stat_line(4242).replace("(a process)", "(a ) process)")

    assert _start_time_from_stat(line) == 4242


def test_start_time_rejects_a_malformed_stat_line() -> None:
    assert _start_time_from_stat("no parenthesis") is None
    assert _start_time_from_stat("123 (short) S 1 2") is None
    assert _start_time_from_stat(stat_line(4242).replace("4242", "nope")) is None


def test_peer_credentials_snapshots_start_time_once(monkeypatch: pytest.MonkeyPatch) -> None:
    raw = struct.pack("3i", 4321, 1000, 1000)

    class CredentialSocket:
        def getsockopt(self, level: int, option: int, length: int) -> bytes:
            assert (level, option, length) == (
                socket_module.SOL_SOCKET,
                socket_module.SO_PEERCRED,
                struct.calcsize("3i"),
            )
            return raw

    sock = CredentialSocket()
    ws = SimpleNamespace(
        state=State.OPEN,
        transport=SimpleNamespace(get_extra_info=lambda name: sock),
    )
    reads: list[int] = []

    def fake_start_time(pid: int) -> int | None:
        reads.append(pid)
        return 4242

    monkeypatch.setattr(transport_ws, "start_time", fake_start_time)

    peer = peer_credentials(ws)

    assert peer == PeerCredentials(pid=4321, uid=1000, gid=1000, start_time=4242)
    assert reads == [4321]
    # The frozen snapshot does not change if /proc would now report another
    # value (pid reuse).
    monkeypatch.setattr(transport_ws, "start_time", lambda pid: 9999)
    assert peer is not None
    assert peer.start_time == 4242


def test_peer_credentials_keeps_a_missing_start_time_fails_closed(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    raw = struct.pack("3i", 4321, 1000, 1000)

    class CredentialSocket:
        def getsockopt(self, *args: object) -> bytes:
            return raw

    sock = CredentialSocket()
    ws = SimpleNamespace(
        state=State.OPEN,
        transport=SimpleNamespace(get_extra_info=lambda name: sock),
    )
    monkeypatch.setattr(transport_ws, "start_time", lambda pid: None)

    peer = peer_credentials(ws)

    assert peer == PeerCredentials(pid=4321, uid=1000, gid=1000, start_time=None)


def test_peer_credentials_fails_closed_on_a_short_credential_reply() -> None:
    class ShortCredentialSocket:
        def getsockopt(self, *args: object) -> bytes:
            return b"\x01\x02"

    sock = ShortCredentialSocket()
    ws = SimpleNamespace(
        state=State.OPEN,
        transport=SimpleNamespace(get_extra_info=lambda name: sock),
    )

    assert peer_credentials(ws) is None


def test_peer_credentials_fails_closed_when_start_time_raises(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    raw = struct.pack("3i", 4321, 1000, 1000)

    class CredentialSocket:
        def getsockopt(self, *args: object) -> bytes:
            return raw

    sock = CredentialSocket()
    ws = SimpleNamespace(
        state=State.OPEN,
        transport=SimpleNamespace(get_extra_info=lambda name: sock),
    )

    def undecodable_start_time(pid: int) -> int | None:
        raise UnicodeDecodeError("utf-8", b"\xff", 0, 1, "invalid")

    monkeypatch.setattr(transport_ws, "start_time", undecodable_start_time)

    peer = peer_credentials(ws)

    assert peer == PeerCredentials(pid=4321, uid=1000, gid=1000, start_time=None)


class TransportSocketLike:
    """Mirrors asyncio's TransportSocket: getsockopt/fileno, no recv."""

    def __init__(self, sock: socket_module.socket) -> None:
        self._sock = sock
        self.family = sock.family
        self.type = sock.type
        self.proto = sock.proto

    def fileno(self) -> int:
        return self._sock.fileno()

    def getsockopt(self, *args: object) -> bytes:
        return self._sock.getsockopt(*args)

    def close(self) -> None:
        raise AssertionError("probing must not close the transport socket")


def test_peer_connected_detects_eof_and_a_closed_websocket() -> None:
    left, right = socket_module.socketpair()
    try:
        transport = SimpleNamespace(get_extra_info=lambda name: left)
        ws = SimpleNamespace(state=State.OPEN, transport=transport)

        assert peer_connected(ws) is True  # nothing waiting
        right.send(b"x")
        assert peer_connected(ws) is True  # pending data is not a disconnect
        assert left.recv(1) == b"x"
        right.close()
        assert peer_connected(ws) is False  # EOF

        ws.state = State.CLOSED
        assert peer_connected(ws) is False  # the websocket state alone
    finally:
        left.close()
        right.close()


def test_peer_connected_probes_a_transport_socket_wrapper_without_recv() -> None:
    left, right = socket_module.socketpair()
    try:
        wrapper = TransportSocketLike(left)
        assert not hasattr(wrapper, "recv")
        transport = SimpleNamespace(get_extra_info=lambda name: wrapper)
        ws = SimpleNamespace(state=State.OPEN, transport=transport)

        assert peer_connected(ws) is True  # nothing waiting (EAGAIN)
        right.send(b"x")
        assert peer_connected(ws) is True  # pending data is not a disconnect
        assert left.recv(1) == b"x"
        assert peer_connected(ws) is True
        right.close()
        assert peer_connected(ws) is False  # EOF through the duplicated fd
    finally:
        left.close()
        right.close()


def test_peer_connected_checks_the_transport_closing_state() -> None:
    sock = socket_module.socket(socket_module.AF_UNIX, socket_module.SOCK_STREAM)
    try:
        transport = SimpleNamespace(
            get_extra_info=lambda name: TransportSocketLike(sock),
            is_closing=lambda: True,
        )
        ws = SimpleNamespace(state=State.OPEN, transport=transport)

        assert peer_connected(ws) is False
    finally:
        sock.close()


@pytest.mark.parametrize("mode", ["abort", "close"])
async def test_peer_connected_detects_a_real_closed_websocket(tmp_path: Path, mode: str) -> None:
    socket_path = tmp_path / "ws.sock"
    captured: asyncio.Future[object] = asyncio.get_running_loop().create_future()

    async def handler(ws: object) -> None:
        captured.set_result(ws)
        with contextlib.suppress(ConnectionClosed):
            async for _ in ws:  # type: ignore[attr-defined]
                pass

    async with unix_serve(handler, str(socket_path), ping_interval=None):
        client = await unix_connect(str(socket_path), ping_interval=None)
        ws = await captured
        assert not hasattr(ws.transport.get_extra_info("socket"), "recv")
        assert peer_connected(ws) is True

        if mode == "abort":
            client.transport.abort()
        else:
            await client.close()
        for _ in range(100):
            if not peer_connected(ws):
                break
            await asyncio.sleep(0.01)
        else:
            pytest.fail("peer_connected stayed true after the client closed")
        assert peer_connected(ws) is False
        if mode == "abort":
            await client.wait_closed()


def write_manifest(path: Path, components: list[dict[str, object]]) -> Path:
    path.write_text(
        json.dumps({"version": 1, "components": components}),
        encoding="utf-8",
    )
    return path


def test_load_catalog_reads_the_manifest(tmp_path: Path) -> None:
    path = write_manifest(
        tmp_path / "models.json",
        [{"id": "model-base", "name": "Base", "description": "The base."}],
    )

    catalog = load_catalog(path)

    assert [component.id for component in catalog] == ["model-base"]
    assert catalog[0].name == "Base"


@pytest.mark.parametrize(
    "entry",
    [
        {"id": "model/base", "name": "Base", "description": "D"},
        {"id": "model+base", "name": "Base", "description": "D"},
        {"id": "Model-base", "name": "Base", "description": "D"},
        {"id": "model-base", "name": "", "description": "D"},
        {"id": "model-base", "name": "Base", "description": ""},
        {"id": "model-base", "name": "Base", "description": "D", "size": ""},
    ],
)
def test_load_catalog_rejects_an_invalid_entry(tmp_path: Path, entry: dict) -> None:
    path = write_manifest(tmp_path / "models.json", [entry])

    with pytest.raises(ValueError):
        load_catalog(path)


def test_load_catalog_rejects_duplicates(tmp_path: Path) -> None:
    path = write_manifest(
        tmp_path / "models.json",
        [
            {"id": "model-base", "name": "Base", "description": "D"},
            {"id": "model-base", "name": "Again", "description": "D"},
        ],
    )

    with pytest.raises(ValueError, match="duplicate"):
        load_catalog(path)


@pytest.mark.parametrize(
    "model_id",
    ["myna-parakeet", "model-base/../other", "+model-base", "gpu-nvidia", "model-unknown", ""],
)
async def test_install_rejects_anything_not_in_the_catalog(sandbox: Sandbox, model_id: str) -> None:
    mgr = manager(sandbox)

    with pytest.raises(ModelError) as exc:
        await mgr.install(model_id, PEER)

    assert exc.value.code in {"unknown_model", "invalid_request"}
    assert sandbox.calls() == []


async def test_install_downloads_then_becomes_ready(sandbox: Sandbox) -> None:
    authorizer = FakeAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)

    accepted = await mgr.install("model-base", PEER)

    assert accepted["state"] == DOWNLOADING
    assert status_of(mgr).state == DOWNLOADING
    await mgr.wait_idle()
    status = status_of(mgr)
    assert status.state == READY
    assert status.installed
    assert status.error is None
    assert status.error_code is None
    assert sandbox.calls() == ["install +model-base"]
    assert authorizer.calls[0][1] == INSTALL_ACTION
    assert authorizer.calls[0][2] == {"model": "model-base"}


async def test_a_slow_download_stays_pollable(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_DELAY", "0.2")
    mgr = manager(sandbox)

    await mgr.install("model-base", PEER)
    assert status_of(mgr).state == DOWNLOADING
    await mgr.wait_idle()
    assert status_of(mgr).state == READY


async def test_a_failed_install_is_an_error_with_a_message(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_ERROR", "network is unreachable")
    mgr = manager(sandbox)

    await mgr.install("model-base", PEER)
    await mgr.wait_idle()

    status = status_of(mgr)
    assert status.state == ERROR
    assert status.error_code == "install_failed"
    assert "network is unreachable" in (status.error or "")
    assert not status.installed
    # Polling again does not lose the error or start anything.
    assert status_of(mgr).state == ERROR
    assert sandbox.calls() == ["install +model-base"]


async def test_a_snapctl_timeout_is_an_install_error(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_DELAY", "1")
    mgr = manager(sandbox, snapctl_timeout_s=0.05)

    await mgr.install("model-base", PEER)
    await mgr.wait_idle()

    status = status_of(mgr)
    assert status.state == ERROR
    assert status.error_code == "install_failed"
    assert "did not finish" in (status.error or "")


async def test_a_component_that_never_appears_is_not_visible(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_INVISIBLE", "1")
    mgr = manager(sandbox, visible_timeout_s=0.05)

    await mgr.install("model-base", PEER)
    await mgr.wait_idle()

    status = status_of(mgr)
    assert status.state == ERROR
    assert status.error_code == "not_visible"
    assert not status.installed


async def test_a_component_that_never_disappears_is_not_visible(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    (sandbox.components / "model-base").mkdir()
    monkeypatch.setenv("TEST_SNAPCTL_REMOVE_INVISIBLE", "1")
    mgr = manager(sandbox, visible_timeout_s=0.05)

    await mgr.remove("model-base", PEER)
    await mgr.wait_idle()

    status = status_of(mgr)
    assert status.state == ERROR
    assert status.error_code == "not_visible"
    assert status.installed


async def test_a_missing_snapctl_is_an_internal_error(sandbox: Sandbox, tmp_path: Path) -> None:
    mgr = manager(sandbox, snapctl=str(tmp_path / "missing-snapctl"))

    await mgr.install("model-base", PEER)
    await mgr.wait_idle()

    status = status_of(mgr)
    assert status.state == ERROR
    assert status.error_code == "internal"


def test_duplicate_catalog_entries_are_rejected(sandbox: Sandbox) -> None:
    with pytest.raises(ValueError, match="duplicate"):
        ModelManager(
            (CATALOG[0], CATALOG[0]),
            sandbox.components,
            authorizer=FakeAuthorizer(),
        )


def test_load_catalog_rejects_a_non_list_and_a_non_object(tmp_path: Path) -> None:
    top = tmp_path / "top.json"
    top.write_text("[]", encoding="utf-8")
    with pytest.raises(ValueError):
        load_catalog(top)

    entry = tmp_path / "entry.json"
    entry.write_text(
        json.dumps({"version": 1, "components": ["model-base"]}),
        encoding="utf-8",
    )
    with pytest.raises(ValueError):
        load_catalog(entry)


def test_snapctl_error_falls_back_to_the_verb() -> None:
    from myna.server.models import _snapctl_error

    assert _snapctl_error("", "install") == "snapctl install failed"


def test_a_removing_state_is_reconciled_after_a_restart(sandbox: Sandbox) -> None:
    (sandbox.components / "model-base").mkdir()
    sandbox.state.write_text(
        json.dumps(
            {
                "version": 1,
                "models": {
                    "model-base": {
                        "state": REMOVING,
                        "error": None,
                        "error_code": None,
                        "op": "remove",
                    }
                },
            }
        ),
        encoding="utf-8",
    )

    restarted = manager(sandbox)

    status = status_of(restarted)
    assert status.state == ERROR
    assert status.error_code == "interrupted"


async def test_an_unasserted_snap_reports_a_typed_error(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A sideloaded snap cannot fetch a store component; that is expected."""
    monkeypatch.setenv(
        "TEST_SNAPCTL_ERROR",
        "snapctl: internal error: cannot install components for a snap that is "
        "unknown to the store",
    )
    mgr = manager(sandbox)

    await mgr.install("model-base", PEER)
    await mgr.wait_idle()

    status = status_of(mgr)
    assert status.state == ERROR
    assert status.error_code == "unasserted_snap"
    assert "not from the store" in (status.error or "")
    assert not status.installed

    reply = await ModelRpc(mgr).handle_message(PEER, {"type": "models.status", "rpc_version": "1"})
    assert reply["data"]["models"][0]["error_code"] == "unasserted_snap"


async def test_an_out_of_band_install_turns_ready_without_a_restart(
    sandbox: Sandbox,
) -> None:
    mgr = manager(sandbox)
    assert status_of(mgr).state == ABSENT

    (sandbox.components / "model-base").mkdir()

    status = status_of(mgr)
    assert status.state == READY
    assert status.installed


async def test_an_out_of_band_install_clears_a_failed_state(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv(
        "TEST_SNAPCTL_ERROR",
        "snapctl: internal error: cannot install components for a snap that is "
        "unknown to the store",
    )
    mgr = manager(sandbox)
    await mgr.install("model-base", PEER)
    await mgr.wait_idle()
    assert status_of(mgr).error_code == "unasserted_snap"

    (sandbox.components / "model-base").mkdir()

    status = status_of(mgr)
    assert status.state == READY
    assert status.error is None
    assert status.error_code is None


async def test_a_component_removed_out_of_band_turns_absent(sandbox: Sandbox) -> None:
    (sandbox.components / "model-base").mkdir()
    mgr = manager(sandbox)
    assert status_of(mgr).state == READY

    (sandbox.components / "model-base").rmdir()

    assert status_of(mgr).state == ABSENT


async def test_a_failed_removal_is_a_typed_error(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    (sandbox.components / "model-base").mkdir()
    monkeypatch.setenv("TEST_SNAPCTL_REMOVE_ERROR", "cannot remove component: snap is busy")
    mgr = manager(sandbox)

    await mgr.remove("model-base", PEER)
    await mgr.wait_idle()

    status = status_of(mgr)
    assert status.state == ERROR
    assert status.error_code == "remove_failed"
    assert "snap is busy" in (status.error or "")
    assert status.installed, "the failed removal leaves the model installed"
    # The failure stays visible: the component is still there, but the
    # operation did fail, so this is not silently rewritten to ready.
    assert status_of(mgr).state == ERROR


async def test_installing_an_already_installed_component_is_ready(
    sandbox: Sandbox,
) -> None:
    (sandbox.components / "model-base").mkdir()
    authorizer = FakeAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)

    accepted = await mgr.install("model-base", PEER)

    assert accepted == {"id": "model-base", "state": READY, "installed": True}
    assert sandbox.calls() == []
    assert authorizer.calls == []
    assert not sandbox.state.exists(), "the no-op path writes no state"


async def test_installing_an_already_installed_component_preserves_existing_state(
    sandbox: Sandbox,
) -> None:
    (sandbox.components / "model-base").mkdir()
    original = b'{"version": 1, "models": {"model-other": {"state": "error"}}}\n'
    sandbox.state.write_bytes(original)
    target = sandbox.state.parent / "target"
    target.write_text("sentinel\n", encoding="utf-8")
    fixed_tmp = sandbox.state.with_name(sandbox.state.name + ".tmp")
    fixed_tmp.symlink_to(target)
    authorizer = FakeAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)

    accepted = await mgr.install("model-base", PEER)

    assert accepted == {"id": "model-base", "state": READY, "installed": True}
    assert sandbox.state.read_bytes() == original, "the no-op path rewrites no state"
    assert target.read_text(encoding="utf-8") == "sentinel\n"
    assert fixed_tmp.is_symlink(), "the old fixed temporary is not used"
    assert sandbox.calls() == []
    assert authorizer.calls == []


async def test_a_second_model_is_busy_while_one_installs(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_DELAY", "0.2")
    mgr = manager(sandbox)

    await mgr.install("model-base", PEER)
    with pytest.raises(ModelError) as exc:
        await mgr.install("model-other", PEER)
    assert exc.value.code == "busy"
    await mgr.wait_idle()
    assert sandbox.calls() == ["install +model-base"]


async def test_repeating_the_same_install_is_idempotent(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_DELAY", "0.2")
    authorizer = FakeAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)

    await mgr.install("model-base", PEER)
    accepted = await mgr.install("model-base", PEER)
    assert accepted["state"] == DOWNLOADING
    await mgr.wait_idle()

    assert sandbox.calls() == ["install +model-base"]
    assert len(authorizer.calls) == 1, "an idempotent repeat prompts no one"


async def test_remove_deletes_an_installed_component(sandbox: Sandbox) -> None:
    (sandbox.components / "model-base").mkdir()
    authorizer = FakeAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)

    accepted = await mgr.remove("model-base", PEER)

    assert accepted["state"] == REMOVING
    await mgr.wait_idle()
    assert status_of(mgr).state == ABSENT
    assert not (sandbox.components / "model-base").exists()
    assert sandbox.calls() == ["remove +model-base"]
    assert authorizer.calls[0][1] == REMOVE_ACTION


async def test_removing_an_absent_component_is_idempotent(sandbox: Sandbox) -> None:
    authorizer = FakeAuthorizer(Authorization(False, "unauthorized", "not allowed"))
    mgr = manager(sandbox, authorizer=authorizer)

    accepted = await mgr.remove("model-base", PEER)

    assert accepted == {"id": "model-base", "state": ABSENT, "installed": False}
    assert sandbox.calls() == []
    assert authorizer.calls == []
    assert not sandbox.state.exists()


async def test_an_absent_remove_writes_no_state_through_a_symlinked_temporary(
    sandbox: Sandbox,
) -> None:
    """The absent no-op is unprivileged: no prompt and no root state write."""
    target = sandbox.state.parent / "target"
    target.write_text("sentinel\n", encoding="utf-8")
    fixed_tmp = sandbox.state.with_name(sandbox.state.name + ".tmp")
    fixed_tmp.symlink_to(target)
    authorizer = FakeAuthorizer(Authorization(False, "unauthorized", "not allowed"))
    mgr = manager(sandbox, authorizer=authorizer)

    accepted = await mgr.remove("model-base", PEER)

    assert accepted["state"] == ABSENT
    assert authorizer.calls == [], "an absent model needs no authorization"
    assert target.read_text(encoding="utf-8") == "sentinel\n"
    assert fixed_tmp.is_symlink(), "the old fixed temporary is not used"
    assert not sandbox.state.exists(), "the no-op path writes no state file"


async def test_an_install_state_write_does_not_follow_a_symlinked_temporary(
    sandbox: Sandbox,
) -> None:
    target = sandbox.state.parent / "target"
    target.write_text("sentinel\n", encoding="utf-8")
    fixed_tmp = sandbox.state.with_name(sandbox.state.name + ".tmp")
    fixed_tmp.symlink_to(target)
    mgr = manager(sandbox)

    accepted = await mgr.install("model-base", PEER)
    await mgr.wait_idle()

    assert accepted["state"] == DOWNLOADING
    assert target.read_text(encoding="utf-8") == "sentinel\n"
    assert fixed_tmp.is_symlink(), "the old fixed temporary is not used"
    state = json.loads(sandbox.state.read_text(encoding="utf-8"))
    assert state["models"]["model-base"]["state"] == READY
    assert stat.S_IMODE(sandbox.state.stat().st_mode) == 0o600


async def test_remove_is_busy_while_an_install_runs(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_DELAY", "0.2")
    mgr = manager(sandbox)

    await mgr.install("model-base", PEER)
    with pytest.raises(ModelError) as exc:
        await mgr.remove("model-base", PEER)
    assert exc.value.code == "busy"
    await mgr.wait_idle()


async def test_a_denied_install_starts_nothing(sandbox: Sandbox) -> None:
    authorizer = FakeAuthorizer(Authorization(False, "unauthorized", "not allowed"))
    mgr = manager(sandbox, authorizer=authorizer)

    with pytest.raises(ModelError) as exc:
        await mgr.install("model-base", PEER)

    assert exc.value.code == "unauthorized"
    assert status_of(mgr).state == ABSENT
    assert sandbox.calls() == []
    assert not sandbox.state.exists(), "a denial writes no state"


async def test_an_install_writes_no_state_while_authorization_is_pending(
    sandbox: Sandbox,
) -> None:
    authorizer = BlockingAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)

    task = asyncio.create_task(mgr.install("model-base", PEER))
    await authorizer.started.wait()

    assert status_of(mgr).state == ABSENT
    assert not sandbox.state.exists()
    assert sandbox.calls() == []
    assert len(authorizer.calls) == 1

    authorizer.release.set()
    accepted = await task
    assert accepted["state"] == DOWNLOADING
    assert sandbox.state.exists(), "state is written after successful auth"
    await mgr.wait_idle()


async def test_a_remove_writes_no_state_while_authorization_is_pending(
    sandbox: Sandbox,
) -> None:
    (sandbox.components / "model-base").mkdir()
    authorizer = BlockingAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)

    task = asyncio.create_task(mgr.remove("model-base", PEER))
    await authorizer.started.wait()

    assert status_of(mgr).state == READY
    assert not sandbox.state.exists()
    assert sandbox.calls() == []
    assert len(authorizer.calls) == 1

    authorizer.release.set()
    accepted = await task
    assert accepted["state"] == REMOVING
    assert sandbox.state.exists(), "state is written after successful auth"
    await mgr.wait_idle()


async def test_install_without_peer_credentials_fails_closed(sandbox: Sandbox) -> None:
    mgr = manager(sandbox)

    with pytest.raises(ModelError) as exc:
        await mgr.install("model-base", None)

    assert exc.value.code == "authorization_unavailable"
    assert sandbox.calls() == []


async def test_install_without_a_start_time_snapshot_fails_closed(sandbox: Sandbox) -> None:
    authorizer = FakeAuthorizer(Authorization(True))
    mgr = manager(sandbox, authorizer=authorizer)
    peer = PeerCredentials(pid=os.getpid(), uid=os.getuid(), gid=os.getgid(), start_time=None)

    with pytest.raises(ModelError) as exc:
        await mgr.install("model-base", peer)

    assert exc.value.code == "authorization_unavailable"
    assert authorizer.calls == []
    assert sandbox.calls() == []
    assert not sandbox.state.exists()


async def test_only_one_authorization_in_flight_per_peer_across_models_and_connections(
    sandbox: Sandbox,
) -> None:
    authorizer = BlockingAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)
    first_rpc = ModelRpc(mgr)
    second_rpc = ModelRpc(mgr)

    first = asyncio.create_task(
        first_rpc.handle_message(
            PEER,
            {"type": "models.install", "rpc_version": "1", "id": "model-base"},
        )
    )
    await authorizer.started.wait()

    reply_other = await second_rpc.handle_message(
        PEER,
        {"type": "models.install", "rpc_version": "1", "id": "model-other"},
    )
    assert reply_other["type"] == "provider.error"
    assert reply_other["code"] == "busy"
    reply_repeat = await second_rpc.handle_message(
        PEER,
        {"type": "models.install", "rpc_version": "1", "id": "model-base"},
    )
    assert reply_repeat["type"] == "provider.error"
    assert reply_repeat["code"] == "busy"
    reply_remove = await second_rpc.handle_message(
        PEER,
        {"type": "models.remove", "rpc_version": "1", "id": "model-other"},
    )
    assert reply_remove["type"] == "provider.error"
    assert reply_remove["code"] == "busy"
    assert len(authorizer.calls) == 1, "only one polkit prompt"
    assert sandbox.calls() == []
    assert not sandbox.state.exists()
    assert status_of(mgr).state == ABSENT

    authorizer.release.set()
    first_reply = await first
    assert first_reply["type"] == "model.accepted"
    assert first_reply["data"]["state"] == DOWNLOADING
    await mgr.wait_idle()
    assert sandbox.calls() == ["install +model-base"]


def test_reservation_key_uses_the_captured_peer_snapshot() -> None:
    key = ModelManager._peer_key(PEER)
    assert key == (PEER.pid, PEER.uid, PEER.start_time)
    assert (
        ModelManager._peer_key(
            PeerCredentials(
                pid=PEER.pid, uid=PEER.uid, gid=PEER.gid, start_time=PEER.start_time + 1
            )
        )
        != key
    )
    assert (
        ModelManager._peer_key(
            PeerCredentials(pid=PEER.pid, uid=PEER.uid, gid=PEER.gid, start_time=None)
        )
        is None
    )
    assert ModelManager._peer_key(None) is None


@pytest.mark.parametrize(
    ("outcome", "expected_code"),
    [
        (Authorization(False, "unauthorized", "not allowed"), "unauthorized"),
        (Authorization(False, "cancelled", "dismissed"), "cancelled"),
        (Authorization(False, "authorization_unavailable", "polkit"), "authorization_unavailable"),
        (RuntimeError("authorizer failed"), "internal"),
    ],
)
async def test_the_peer_reservation_is_cleared_on_every_rejection_or_error(
    sandbox: Sandbox,
    outcome: Authorization | Exception,
    expected_code: str,
) -> None:
    authorizer = SequenceAuthorizer([outcome, Authorization(True)])
    mgr = manager(sandbox, authorizer=authorizer)
    rpc = ModelRpc(mgr)

    first = await rpc.handle_message(
        PEER,
        {"type": "models.install", "rpc_version": "1", "id": "model-base"},
    )
    assert first["type"] == "provider.error"
    assert first["code"] == expected_code

    second = await rpc.handle_message(
        PEER,
        {"type": "models.install", "rpc_version": "1", "id": "model-base"},
    )
    assert second["type"] == "model.accepted", "the reservation was not left busy"
    assert len(authorizer.calls) == 2
    await mgr.wait_idle()


async def test_a_distinct_peer_gets_busy_before_prompting(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_DELAY", "0.3")
    authorizer = BlockingFirstAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)
    rpc = ModelRpc(mgr)
    other_peer = PeerCredentials(
        pid=PEER.pid, uid=PEER.uid, gid=PEER.gid, start_time=PEER.start_time + 1
    )

    first = asyncio.create_task(
        rpc.handle_message(
            PEER,
            {"type": "models.install", "rpc_version": "1", "id": "model-base"},
        )
    )
    await authorizer.started.wait()

    # A distinct peer is blocked globally before prompting: neither the same
    # model nor another model can stack a second authorization.
    same_model = await rpc.handle_message(
        other_peer,
        {"type": "models.install", "rpc_version": "1", "id": "model-base"},
    )
    assert same_model["type"] == "provider.error"
    assert same_model["code"] == "busy"
    other_model = await rpc.handle_message(
        other_peer,
        {"type": "models.install", "rpc_version": "1", "id": "model-other"},
    )
    assert other_model["type"] == "provider.error"
    assert other_model["code"] == "busy"
    assert len(authorizer.calls) == 1, "the distinct peer must not call the authorizer"
    assert sandbox.calls() == []
    assert not sandbox.state.exists()
    assert status_of(mgr).state == ABSENT

    authorizer.release.set()
    first_reply = await first
    assert first_reply["type"] == "model.accepted"
    assert first_reply["data"]["state"] == DOWNLOADING
    # Once the same model/operation is accepted and running, a repeat from
    # another peer is idempotent and prompts no one.
    repeat = await rpc.handle_message(
        other_peer,
        {"type": "models.install", "rpc_version": "1", "id": "model-base"},
    )
    assert repeat["type"] == "model.accepted"
    assert repeat["data"]["state"] == DOWNLOADING
    assert len(authorizer.calls) == 1, "an idempotent repeat prompts no one"
    await mgr.wait_idle()
    assert sandbox.calls() == ["install +model-base"]

    # After the operation, the global reservation is free for another peer.
    retry = await rpc.handle_message(
        other_peer,
        {"type": "models.install", "rpc_version": "1", "id": "model-other"},
    )
    assert retry["type"] == "model.accepted"
    assert len(authorizer.calls) == 2
    await mgr.wait_idle()


@pytest.mark.parametrize(
    ("outcome", "expected_code"),
    [
        (Authorization(False, "unauthorized", "not allowed"), "unauthorized"),
        (Authorization(False, "cancelled", "the authorization prompt timed out"), "cancelled"),
        (Authorization(False, "cancelled", "the authorization prompt was dismissed"), "cancelled"),
        (Authorization(False, "authorization_unavailable", "polkit"), "authorization_unavailable"),
        (RuntimeError("authorizer failed"), "internal"),
    ],
)
async def test_the_global_reservation_clears_for_another_peer_after_rejection(
    sandbox: Sandbox,
    outcome: Authorization | Exception,
    expected_code: str,
) -> None:
    authorizer = SequenceAuthorizer([outcome, Authorization(True)])
    mgr = manager(sandbox, authorizer=authorizer)
    rpc = ModelRpc(mgr)
    other_peer = PeerCredentials(
        pid=PEER.pid, uid=PEER.uid, gid=PEER.gid, start_time=PEER.start_time + 1
    )

    first = await rpc.handle_message(
        PEER,
        {"type": "models.install", "rpc_version": "1", "id": "model-base"},
    )
    assert first["type"] == "provider.error"
    assert first["code"] == expected_code

    second = await rpc.handle_message(
        other_peer,
        {"type": "models.install", "rpc_version": "1", "id": "model-base"},
    )
    assert second["type"] == "model.accepted", "the global reservation was not cleared"
    assert len(authorizer.calls) == 2
    await mgr.wait_idle()


async def test_the_global_reservation_clears_for_another_peer_when_cancelled(
    sandbox: Sandbox,
) -> None:
    authorizer = BlockingAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)
    rpc = ModelRpc(mgr)
    other_peer = PeerCredentials(
        pid=PEER.pid, uid=PEER.uid, gid=PEER.gid, start_time=PEER.start_time + 1
    )

    first = asyncio.create_task(
        rpc.handle_message(
            PEER,
            {"type": "models.install", "rpc_version": "1", "id": "model-base"},
        )
    )
    await authorizer.started.wait()
    first.cancel()
    with pytest.raises(asyncio.CancelledError):
        await first

    authorizer.release.set()
    second = await rpc.handle_message(
        other_peer,
        {"type": "models.install", "rpc_version": "1", "id": "model-base"},
    )
    assert second["type"] == "model.accepted"
    assert len(authorizer.calls) == 2
    await mgr.wait_idle()


async def test_the_peer_reservation_is_cleared_when_the_request_is_cancelled(
    sandbox: Sandbox,
) -> None:
    authorizer = BlockingAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)
    rpc = ModelRpc(mgr)

    first = asyncio.create_task(
        rpc.handle_message(
            PEER,
            {"type": "models.install", "rpc_version": "1", "id": "model-base"},
        )
    )
    await authorizer.started.wait()
    first.cancel()
    with pytest.raises(asyncio.CancelledError):
        await first

    authorizer.release.set()
    second = await rpc.handle_message(
        PEER,
        {"type": "models.install", "rpc_version": "1", "id": "model-base"},
    )
    assert second["type"] == "model.accepted"
    assert len(authorizer.calls) == 2
    await mgr.wait_idle()


async def test_an_install_does_not_start_if_the_peer_disconnects_while_authorizing(
    sandbox: Sandbox,
) -> None:
    authorizer = BlockingAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)
    rpc = ModelRpc(mgr)
    disconnected = False

    def connected() -> bool:
        return not disconnected

    task = asyncio.create_task(
        rpc.handle_message(
            PEER,
            {"type": "models.install", "rpc_version": "1", "id": "model-base"},
            connected=connected,
        )
    )
    await authorizer.started.wait()
    disconnected = True
    authorizer.release.set()
    reply = await task

    assert reply["type"] == "provider.error"
    assert reply["code"] == "cancelled"
    assert sandbox.calls() == []
    assert status_of(mgr).state == ABSENT

    # The reservation cleared on the cancelled path too.
    reply = await rpc.handle_message(
        PEER,
        {"type": "models.install", "rpc_version": "1", "id": "model-base"},
        connected=lambda: True,
    )
    assert reply["type"] == "model.accepted"
    assert len(authorizer.calls) == 2
    await mgr.wait_idle()


async def test_a_remove_does_not_start_if_the_peer_disconnects_while_authorizing(
    sandbox: Sandbox,
) -> None:
    (sandbox.components / "model-base").mkdir()
    authorizer = BlockingAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)
    rpc = ModelRpc(mgr)
    disconnected = False

    def connected() -> bool:
        return not disconnected

    task = asyncio.create_task(
        rpc.handle_message(
            PEER,
            {"type": "models.remove", "rpc_version": "1", "id": "model-base"},
            connected=connected,
        )
    )
    await authorizer.started.wait()
    disconnected = True
    authorizer.release.set()
    reply = await task

    assert reply["type"] == "provider.error"
    assert reply["code"] == "cancelled"
    assert sandbox.calls() == []
    assert status_of(mgr).state == READY


async def test_the_error_survives_a_restart(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_ERROR", "network is unreachable")
    mgr = manager(sandbox)
    await mgr.install("model-base", PEER)
    await mgr.wait_idle()

    restarted = manager(sandbox)

    status = status_of(restarted)
    assert status.state == ERROR
    assert status.error_code == "install_failed"
    assert "network is unreachable" in (status.error or "")


def test_a_transient_state_is_interrupted_after_a_restart(sandbox: Sandbox) -> None:
    sandbox.state.write_text(
        json.dumps(
            {
                "version": 1,
                "models": {
                    "model-base": {
                        "state": DOWNLOADING,
                        "error": None,
                        "error_code": None,
                    }
                },
            }
        ),
        encoding="utf-8",
    )

    restarted = manager(sandbox)

    status = status_of(restarted)
    assert status.state == ERROR
    assert status.error_code == "interrupted"


def test_a_transient_state_with_the_component_present_is_ready(sandbox: Sandbox) -> None:
    (sandbox.components / "model-base").mkdir()
    sandbox.state.write_text(
        json.dumps(
            {
                "version": 1,
                "models": {
                    "model-base": {
                        "state": DOWNLOADING,
                        "error": None,
                        "error_code": None,
                    }
                },
            }
        ),
        encoding="utf-8",
    )

    restarted = manager(sandbox)

    assert status_of(restarted).state == READY


async def test_models_list_reports_the_catalog_and_state(sandbox: Sandbox) -> None:
    rpc = ModelRpc(manager(sandbox))

    reply = await rpc.handle_message(PEER, {"type": "models.list", "rpc_version": "1"})

    assert reply["type"] == "models"
    assert [model["id"] for model in reply["data"]["models"]] == [
        "model-base",
        "model-other",
    ]
    base = reply["data"]["models"][0]
    assert base["name"] == "Base model"
    assert base["active"] is True
    assert base["state"] == ABSENT
    assert base["error_code"] is None


async def test_models_status_reports_one_model(sandbox: Sandbox) -> None:
    rpc = ModelRpc(manager(sandbox))

    reply = await rpc.handle_message(
        PEER, {"type": "models.status", "rpc_version": "1", "id": "model-base"}
    )

    assert [model["id"] for model in reply["data"]["models"]] == ["model-base"]
    assert "description" not in reply["data"]["models"][0]


async def test_models_status_rejects_an_unknown_model(sandbox: Sandbox) -> None:
    rpc = ModelRpc(manager(sandbox))

    reply = await rpc.handle_message(
        PEER, {"type": "models.status", "rpc_version": "1", "id": "nope"}
    )

    assert reply["type"] == "provider.error"
    assert reply["code"] == "unknown_model"


@pytest.mark.parametrize("version", ["2", 1, None])
async def test_models_list_rejects_an_unsupported_version(
    sandbox: Sandbox, version: object
) -> None:
    rpc = ModelRpc(manager(sandbox))

    reply = await rpc.handle_message(PEER, {"type": "models.list", "rpc_version": version})

    assert reply["type"] == "provider.error"
    assert reply["code"] in {"invalid_request", "unsupported_rpc_version"}


async def test_an_unknown_request_is_an_error(sandbox: Sandbox) -> None:
    rpc = ModelRpc(manager(sandbox))

    reply = await rpc.handle_message(PEER, {"type": "models.explode", "rpc_version": "1"})

    assert reply["code"] == "unknown_request"


async def test_a_malformed_install_id_is_invalid(sandbox: Sandbox) -> None:
    rpc = ModelRpc(manager(sandbox))

    reply = await rpc.handle_message(
        PEER, {"type": "models.install", "rpc_version": "1", "id": ["model-base"]}
    )

    assert reply["code"] == "invalid_request"


async def test_models_install_returns_accepted(sandbox: Sandbox) -> None:
    mgr = manager(sandbox)
    rpc = ModelRpc(mgr)

    reply = await rpc.handle_message(
        PEER, {"type": "models.install", "rpc_version": "1", "id": "model-base"}
    )

    assert reply["type"] == "model.accepted"
    assert reply["data"]["state"] == DOWNLOADING
    await mgr.wait_idle()


async def test_models_install_denied_is_unauthorized(sandbox: Sandbox) -> None:
    authorizer = FakeAuthorizer(Authorization(False, "unauthorized", "not allowed"))
    mgr = manager(sandbox, authorizer=authorizer)
    rpc = ModelRpc(mgr)

    reply = await rpc.handle_message(
        PEER, {"type": "models.install", "rpc_version": "1", "id": "model-base"}
    )

    assert reply["type"] == "provider.error"
    assert reply["code"] == "unauthorized"


async def test_the_provider_socket_serves_the_model_rpc(sandbox: Sandbox, tmp_path: Path) -> None:
    authorizer = FakeAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)
    socket_path = tmp_path / "provider.sock"

    async with serve_unix(FakeAdapter(), socket_path, control=ModelRpc(mgr)):
        async with unix_connect(str(socket_path), ping_interval=None) as ws:
            greeting = json.loads(await ws.recv())
            assert greeting["type"] == "session.created"
            assert greeting["rpc_versions"] == ["1"]

            await ws.send(json.dumps({"type": "models.list", "rpc_version": "1"}))
            listing = json.loads(await ws.recv())
            assert listing["type"] == "models"
            assert listing["data"]["models"][0]["state"] == ABSENT

            await ws.send("not json")
            bad = json.loads(await ws.recv())
            assert bad["type"] == "provider.error"
            assert bad["code"] == "invalid_request"

            await ws.send(json.dumps({"type": "models.nope"}))
            unknown = json.loads(await ws.recv())
            assert unknown["type"] == "provider.error"
            assert unknown["code"] == "unknown_request"

            await ws.send(
                json.dumps({"type": "models.install", "rpc_version": "1", "id": "model-base"})
            )
            accepted = json.loads(await ws.recv())
            assert accepted["type"] == "model.accepted"
            assert accepted["data"]["state"] == DOWNLOADING

            for _ in range(200):
                await ws.send(json.dumps({"type": "models.status", "rpc_version": "1"}))
                status = json.loads(await ws.recv())
                if status["data"]["models"][0]["state"] == READY:
                    break
                await asyncio.sleep(0.01)
            else:
                pytest.fail("the model never became ready")

            # The peer credentials are the kernel's, not the request's.
            assert authorizer.calls[0][0].pid == os.getpid()
            assert authorizer.calls[0][0].uid == os.getuid()
            assert authorizer.calls[0][0].gid == os.getgid()
            assert authorizer.calls[0][0].start_time is not None

            # An out-of-band install while the server runs flips to ready.
            other = sandbox.components / "model-other"
            other.mkdir()
            await ws.send(json.dumps({"type": "models.status", "rpc_version": "1"}))
            status = json.loads(await ws.recv())
            by_id = {model["id"]: model for model in status["data"]["models"]}
            assert by_id["model-other"]["state"] == READY

    await mgr.wait_idle()


async def test_the_start_time_snapshot_is_taken_before_the_greeting(
    sandbox: Sandbox, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A later /proc change cannot alter the subject used for authorization."""
    current = {"start_time": 111}
    reads: list[int] = []

    def fake_start_time(pid: int) -> int | None:
        reads.append(pid)
        return current["start_time"]

    monkeypatch.setattr(transport_ws, "start_time", fake_start_time)
    authorizer = FakeAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)
    socket_path = tmp_path / "provider.sock"

    async with serve_unix(FakeAdapter(), socket_path, control=ModelRpc(mgr)):
        async with unix_connect(str(socket_path), ping_interval=None) as ws:
            greeting = json.loads(await ws.recv())
            assert greeting["type"] == "session.created"
            # The snapshot was taken at handler start, before the greeting.
            assert reads == [os.getpid()]

            # Simulate /proc changing between acceptance and authorization.
            current["start_time"] = 999
            await ws.send(
                json.dumps({"type": "models.install", "rpc_version": "1", "id": "model-base"})
            )
            accepted = json.loads(await ws.recv())
            assert accepted["type"] == "model.accepted"
            assert authorizer.calls[0][0].start_time == 111
            assert reads == [os.getpid()]
            await mgr.wait_idle()


class PendingCheckConnection:
    """CheckAuthorization that blocks until cancelled, recording cleanup."""

    def __init__(self) -> None:
        self.started = asyncio.Event()
        self.checks: list[dict[str, object]] = []
        self.cancelled: list[str] = []
        self.events: list[str] = []
        self.closed = False

    async def check(self, **kwargs: object) -> tuple[bool, bool, bool]:
        self.events.append("check")
        self.checks.append(kwargs)
        self.started.set()
        await asyncio.Event().wait()
        return (True, False, False)

    async def cancel(self, cancellation_id: str) -> None:
        self.events.append("cancel")
        self.cancelled.append(cancellation_id)


class PendingCheckContext:
    def __init__(self, connection: PendingCheckConnection) -> None:
        self.connection = connection

    async def __aenter__(self) -> PendingCheckConnection:
        self.connection.events.append("open")
        return self.connection

    async def __aexit__(self, *exc: object) -> bool:
        self.connection.events.append("close")
        self.connection.closed = True
        return False


async def test_requests_during_and_after_shutdown_are_rejected(sandbox: Sandbox) -> None:
    authorizer = SlowCancelAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)
    rpc = ModelRpc(mgr)
    first = asyncio.create_task(
        rpc.handle_message(
            PEER,
            {"type": "models.install", "rpc_version": "1", "id": "model-base"},
        )
    )
    await authorizer.started.wait()
    closing = asyncio.create_task(rpc.aclose())
    await authorizer.cancelled.wait()

    # A request arriving while the first cancellation cleanup is still running
    # is rejected before it can start a new authorization or request task.
    during = await rpc.handle_message(
        PEER,
        {"type": "models.install", "rpc_version": "1", "id": "model-other"},
    )
    assert during["type"] == "provider.error"
    assert during["code"] == "cancelled"
    assert "shutting down" in during["message"]
    assert len(authorizer.calls) == 1
    # The manager gate rejects a direct new change too.
    with pytest.raises(ModelError) as closing_error:
        await mgr.install("model-base", PEER)
    assert closing_error.value.code == "cancelled"
    assert len(authorizer.calls) == 1

    authorizer.release.set()
    first_reply = await first
    assert first_reply["type"] == "provider.error"
    assert first_reply["code"] == "cancelled"
    await closing

    # After shutdown completes, new control requests still get a clean error.
    for request in (
        {"type": "models.list", "rpc_version": "1"},
        {"type": "models.install", "rpc_version": "1", "id": "model-base"},
    ):
        after = await rpc.handle_message(PEER, request)
        assert after["type"] == "provider.error"
        assert after["code"] == "cancelled"
        assert "shutting down" in after["message"]
    assert len(authorizer.calls) == 1
    assert sandbox.calls() == []
    assert not sandbox.state.exists()


async def test_a_request_arriving_during_shutdown_cannot_block_server_close(
    sandbox: Sandbox, tmp_path: Path
) -> None:
    authorizer = SlowCancelAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)
    socket_path = tmp_path / "provider.sock"
    cm = serve_unix(FakeAdapter(), socket_path, control=ModelRpc(mgr))
    await cm.__aenter__()
    first_client = None
    second_client = None
    exited = False
    try:
        first_client = await unix_connect(str(socket_path), ping_interval=None)
        greeting = json.loads(await first_client.recv())
        assert greeting["type"] == "session.created"
        second_client = await unix_connect(str(socket_path), ping_interval=None)
        greeting = json.loads(await second_client.recv())
        assert greeting["type"] == "session.created"

        await first_client.send(
            json.dumps({"type": "models.install", "rpc_version": "1", "id": "model-base"})
        )
        await authorizer.started.wait()
        close_task = asyncio.create_task(cm.__aexit__(None, None, None))
        await authorizer.cancelled.wait()

        with contextlib.suppress(ConnectionClosed):
            await second_client.send(
                json.dumps({"type": "models.install", "rpc_version": "1", "id": "model-other"})
            )
        with pytest.raises(ConnectionClosed):
            await asyncio.wait_for(second_client.recv(), timeout=1.0)
        assert len(authorizer.calls) == 1
        assert not close_task.done()

        released = time.monotonic()
        authorizer.release.set()
        await asyncio.wait_for(close_task, timeout=1.0)
        exited = True
        assert time.monotonic() - released < 1.0
        assert len(authorizer.calls) == 1
        assert status_of(mgr).state == ABSENT
        assert sandbox.calls() == []
        assert not sandbox.state.exists()
    finally:
        for client in (first_client, second_client):
            if client is not None:
                with contextlib.suppress(Exception):
                    await client.close()
        if not exited:
            authorizer.release.set()
            with contextlib.suppress(Exception):
                await asyncio.wait_for(cm.__aexit__(None, None, None), timeout=2.0)


async def test_closing_the_server_with_a_pending_authorization_cancels_it_promptly(
    sandbox: Sandbox, tmp_path: Path
) -> None:
    connection = PendingCheckConnection()
    authorizer = PolkitAuthorizer(
        timeout_s=120.0,
        cancel_grace_s=0.1,
        connect=lambda: PendingCheckContext(connection),
    )
    mgr = manager(sandbox, authorizer=authorizer)
    socket_path = tmp_path / "provider.sock"
    cm = serve_unix(FakeAdapter(), socket_path, control=ModelRpc(mgr))
    await cm.__aenter__()
    client = None
    exited = False
    try:
        client = await unix_connect(str(socket_path), ping_interval=None)
        greeting = json.loads(await client.recv())
        assert greeting["type"] == "session.created"
        await client.send(
            json.dumps({"type": "models.install", "rpc_version": "1", "id": "model-base"})
        )
        await asyncio.wait_for(connection.started.wait(), timeout=2.0)

        started = time.monotonic()
        close_task = asyncio.create_task(cm.__aexit__(None, None, None))
        done, _ = await asyncio.wait({close_task}, timeout=2.0)
        assert close_task in done, "server shutdown waited for the pending authorization"
        close_task.result()
        exited = True
        elapsed = time.monotonic() - started

        assert elapsed < 1.0, "shutdown did not cancel the pending authorization promptly"
        cancellation_id = connection.checks[0]["cancellation_id"]
        assert isinstance(cancellation_id, str) and cancellation_id
        assert connection.cancelled == [cancellation_id]
        assert connection.events == ["open", "check", "cancel", "close"]
        assert connection.closed
        assert status_of(mgr).state == ABSENT
        assert sandbox.calls() == []
        assert not sandbox.state.exists()
    finally:
        if client is not None:
            with contextlib.suppress(Exception):
                await client.close()
        if not exited:
            with contextlib.suppress(Exception):
                await asyncio.wait_for(cm.__aexit__(None, None, None), timeout=2.0)
