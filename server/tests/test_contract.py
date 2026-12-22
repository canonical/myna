"""Session contract tests: fake adapter driven by the harness.

These pin down the semantics every transport and adapter must honour. Each
test runs against every transport (loopback and WebSocket-over-UDS) with only
the client/service wiring swapped — the loopback run is the reference
semantics, the others prove the wire protocol preserves them.
"""

import asyncio
import contextlib
import logging
import threading
from collections.abc import AsyncIterator

import pytest
from _silence import SilenceSource

from myna.core import (
    EventSink,
    LoopbackClient,
    PcmChunk,
    SessionConfig,
    TranscriptionError,
    TranscriptionFinal,
    WsUnixClient,
    serve_unix,
)
from myna.testbed import FakeAdapter, Harness, ScriptStep

TERMINAL = ("transcription.done", "transcription.error")


@contextlib.asynccontextmanager
async def loopback_transport(service, tmp_path):
    yield LoopbackClient(service)


@contextlib.asynccontextmanager
async def ws_unix_transport(service, tmp_path):
    socket_path = tmp_path / "myna.sock"
    async with serve_unix(service, socket_path):
        yield WsUnixClient(socket_path)


@pytest.fixture(params=[loopback_transport, ws_unix_transport], ids=["loopback", "ws-uds"])
def transport(request):
    return request.param


@pytest.fixture
def run_fake(transport, tmp_path):
    async def run(adapter=None, duration=0.2):
        adapter = adapter or FakeAdapter()
        async with transport(adapter, tmp_path) as client:
            return await Harness().run(
                client=client,
                candidate=adapter.candidate,
                source=SilenceSource(duration_seconds=duration),
            )

    return run


async def test_exactly_one_terminal_event_and_it_is_last(run_fake):
    record = await run_fake()
    kinds = [te.event.type for te in record.events]
    assert sum(k in TERMINAL for k in kinds) == 1
    assert kinds[-1] in TERMINAL


async def test_done_carries_complete_transcript(run_fake):
    record = await run_fake()
    finals = [te.event.text for te in record.events if te.event.type == "transcription.final"]
    assert record.transcript == " ".join(finals)
    assert record.transcript == "The quick brown fox jumps over the lazy dog."


async def test_event_timestamps_are_monotonic(run_fake):
    record = await run_fake()
    times = [te.t for te in record.events]
    assert times == sorted(times)


async def test_metrics_populated(run_fake):
    record = await run_fake()
    m = record.metrics
    assert m.time_to_first_event is not None
    assert m.time_to_first_final is not None
    assert m.time_to_terminal is not None
    assert m.audio_end is not None
    assert m.finalize_latency is not None
    assert m.finalize_latency >= 0
    assert m.time_to_first_event <= m.time_to_first_final <= m.time_to_terminal
    assert m.event_counts["transcription.final"] == 2
    # Residency/streaming liveness extracted from the phase transitions the
    # fake adapter drives (preparing -> ready -> snippet): time_to_ready is the
    # cold-load signal, time_to_first_snippet the streaming-responsiveness one.
    assert m.time_to_ready is not None
    assert m.time_to_first_snippet is not None
    assert m.time_to_first_event <= m.time_to_ready <= m.time_to_first_snippet
    assert m.rtf is not None
    assert m.rtf >= 0


async def test_finals_are_never_retracted(run_fake):
    """The vocabulary has no retraction: every final must survive into done."""
    record = await run_fake()
    for te in record.events:
        if te.event.type == "transcription.final":
            assert te.event.text in record.transcript


class _CrashingAdapter:
    candidate = FakeAdapter().candidate

    def capabilities(self):
        return FakeAdapter().capabilities()

    async def run_session(
        self, config: SessionConfig, audio: AsyncIterator[PcmChunk], emit: EventSink
    ) -> None:
        raise RuntimeError("boom")


async def test_a_fake_told_to_fail_ends_with_that_error(run_fake):
    record = await run_fake(FakeAdapter(error="cannot decode"))
    last = record.events[-1].event
    assert isinstance(last, TranscriptionError)
    assert last.message == "cannot decode"


async def test_adapter_crash_surfaces_as_error_event(run_fake):
    record = await run_fake(adapter=_CrashingAdapter())
    kinds = [te.event.type for te in record.events]
    assert kinds == ["transcription.error"]
    assert record.events[0].event.code == "adapter_crash"
    assert record.events[0].event.message == "RuntimeError: boom"


class _ImmediateErrorAdapter:
    """Emits a terminal error before consuming any audio — like an adapter that
    fails to load its model. Reproduces the mid-stream-close case: the server
    closes the connection while the client feeder is still pushing audio."""

    candidate = FakeAdapter().candidate

    def capabilities(self):
        return FakeAdapter().capabilities()

    async def run_session(
        self, config: SessionConfig, audio: AsyncIterator[PcmChunk], emit: EventSink
    ) -> None:
        await emit(TranscriptionError(code="inference_failed", message="model load failed"))


async def test_terminal_error_mid_stream_does_not_mask_the_error(transport, tmp_path):
    """A terminal error emitted while audio is still streaming must surface as the
    error event, not a ConnectionClosed traceback from the still-running feeder
    (regression: send_audio into a server-closed socket used to raise)."""
    adapter = _ImmediateErrorAdapter()
    async with transport(adapter, tmp_path) as client:
        record = await Harness().run(
            client=client,
            candidate=adapter.candidate,
            source=SilenceSource(duration_seconds=1.0, realtime=True),
        )
    assert [te.event.type for te in record.events] == ["transcription.error"]
    assert record.events[0].event.code == "inference_failed"
    assert record.events[0].event.message == "model load failed"


@pytest.mark.parametrize(
    ("adapter", "line"),
    [
        (_ImmediateErrorAdapter(), "session failed: inference_failed: model load failed"),
        (_CrashingAdapter(), "session failed: adapter_crash: RuntimeError: boom"),
    ],
    ids=["inference_failed", "adapter_crash"],
)
async def test_the_server_logs_why_a_session_failed(adapter, line, tmp_path, caplog):
    """The client shows the error; the server's journal must say it too, or a
    failed dictation leaves nothing on the machine to read."""
    with caplog.at_level(logging.WARNING, logger="myna.core.transport_ws"):
        async with ws_unix_transport(adapter, tmp_path) as client:
            await Harness().run(
                client=client, candidate=adapter.candidate, source=SilenceSource(0.2)
            )
    assert [r.getMessage() for r in caplog.records] == [line]


class _StalledThenErrorAdapter:
    """Stops reading audio and fails later - a decode that dies mid-session
    (the GPU running out of memory, say) while the client is still feeding."""

    candidate = FakeAdapter().candidate

    def capabilities(self):
        return FakeAdapter().capabilities()

    async def run_session(
        self, config: SessionConfig, audio: AsyncIterator[PcmChunk], emit: EventSink
    ) -> None:
        await asyncio.sleep(0.5)  # long enough for a fast feed to fill every buffer
        await emit(TranscriptionError(code="inference_failed", message="out of memory"))


def test_error_while_the_audio_queue_is_full_still_ends_the_session(transport, tmp_path):
    """Regression: the frame reader, cancelled when the adapter returned, parked
    in `finally: put(None)` on the queue the adapter had stopped draining, so the
    connection was never closed and the client waited forever. The bound is well
    under websockets' 10 s close timeout, so an end that only arrives by timing
    out the close handshake fails too.

    Its own loop on a daemon thread: a hung server also hangs `serve_unix`'s
    teardown, which no timeout inside the loop can bound.
    """
    adapter = _StalledThenErrorAdapter()
    result: dict[str, object] = {}

    async def session():
        async with transport(adapter, tmp_path) as client:
            result["record"] = await Harness().run(
                client=client,
                candidate=adapter.candidate,
                source=SilenceSource(duration_seconds=300.0),
            )

    thread = threading.Thread(target=lambda: asyncio.run(session()), daemon=True)
    thread.start()
    thread.join(timeout=5)
    assert not thread.is_alive(), "the session did not end after the adapter failed"
    record = result["record"]
    assert [te.event.type for te in record.events] == ["transcription.error"]
    assert record.events[0].event.code == "inference_failed"


async def test_custom_script_immediate_done(run_fake):
    adapter = FakeAdapter(
        script=(ScriptStep(0.0, TranscriptionFinal(text="hi")),),
        done_after_audio_ends=False,
    )
    record = await run_fake(adapter=adapter)
    assert record.transcript == "hi"


async def test_capabilities_query_round_trips_over_transport(transport, tmp_path):
    """capabilities() must survive the wire identically to the in-process call —
    the same contract guarantee the event stream gets."""
    adapter = FakeAdapter()
    async with transport(adapter, tmp_path) as client:
        caps = await client.capabilities()
    assert caps == adapter.capabilities()
    assert caps.models == ("fake",)
    assert caps.input_formats  # non-empty: clients need a format to deliver


# --- One server, several (model, engine) pairs -------------------------------


def _pool_of_two_engines():
    from myna.server.pool import ModelPool

    def says(text):
        return FakeAdapter(script=[ScriptStep(0.0, TranscriptionFinal(text=text))])

    return ModelPool(
        [(says("on the cpu"), "cpu", None), (says("on the gpu"), "gpu", None)], default="gpu"
    )


async def test_capabilities_list_every_pair_default_first(tmp_path):
    async with ws_unix_transport(_pool_of_two_engines(), tmp_path) as client:
        caps = await client.capabilities()

    assert caps.models == ("fake@gpu", "fake@cpu")


async def test_a_client_that_names_no_model_gets_the_default_pair(transport, tmp_path):
    async with transport(_pool_of_two_engines(), tmp_path) as client:
        record = await Harness().run(
            client=client,
            candidate=FakeAdapter().candidate,
            source=SilenceSource(duration_seconds=0.2),
        )

    assert record.transcript == "on the gpu"
