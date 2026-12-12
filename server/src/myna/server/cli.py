"""Command-line entry point for the Myna server.

    myna-server --socket /path/to/myna.sock --model tiny
    python -m myna.server --socket ... --model base --preload

Serves transcription sessions over WebSocket on the given Unix socket until
SIGTERM/SIGINT. Model weights load lazily on the first session by default;
``--preload`` loads (and warms) at startup instead, trading idle memory for
first-session latency — the trade-off IE114 leaves to configuration.

Privacy: transcription content is never logged.
"""

from __future__ import annotations

import argparse
import asyncio
import contextlib
import logging
import os
import signal
import sys
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from myna.core.transport_ws import ControlConnection
    from myna.server.pool import ModelPool
    from myna.testbed.adapter import Adapter

log = logging.getLogger("myna.server")

LATE_DEVICE_TIMEOUT_S = 30.0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="myna-server", description=__doc__)
    parser.add_argument("--socket", required=True, type=Path, help="Unix socket path to serve on")
    parser.add_argument(
        "--adapter",
        default="whisper",
        choices=("whisper", "parakeet", "nemotron", "indicconformer", "funasr", "amd-npu", "fake"),
        help="ASR backend ('fake' = scripted, no model — for wire/contract testing)",
    )
    parser.add_argument(
        "--model",
        default=None,
        help="model id/path; default per adapter (whisper: tiny; "
        "funasr: ONNX model dir — default: staged cache snapshot; "
        "nemotron, indicconformer: exported model dir — default: $MODEL_DIR; "
        "amd-npu: required)",
    )
    parser.add_argument(
        "--npu-runtime",
        default=None,
        type=Path,
        help="amd-npu: directory holding lib/libmyna_npu_whisper.so, the AMD libraries "
        "it links and xclbins/",
    )
    parser.add_argument(
        "--device",
        default=None,
        choices=("cpu", "cuda"),
        help="inference device; default per adapter (whisper, parakeet: cpu)",
    )
    parser.add_argument(
        "--compute-type", default="default", help="CTranslate2 compute type (whisper)"
    )
    parser.add_argument(
        "--also-cpu",
        action="store_true",
        help="with --device cuda, also serve a CPU copy as the pair <model>@cpu; "
        "a session names <model>@gpu or <model>@cpu, a bare <model> the --device one",
    )
    parser.add_argument(
        "--cpu-model",
        default=None,
        help="model dir of the CPU copy (default: --model); parakeet runs int8 on the CPU",
    )
    parser.add_argument(
        "--cpu-compute-type",
        default="float32",
        help="CTranslate2 compute type of the CPU copy (whisper)",
    )
    parser.add_argument(
        "--socket-mode",
        default="0666",
        help="octal permission bits for the socket file (default world-connectable; "
        "tighten via dir permissions or dedicated group in production)",
    )
    parser.add_argument(
        "--share-provider",
        action="store_true",
        help="write provider.env (SNAP_NAME, SNAP_INSTANCE_NAME, UNIX_SOCKET) beside the "
        "socket for the inference-provider content interface; needs the snap environment",
    )
    parser.add_argument(
        "--model-manifest",
        type=Path,
        default=None,
        help="enable the model-management RPC from this snap's model manifest "
        "(models/model-components.json); the manifest is the install allowlist",
    )
    parser.add_argument(
        "--model-component-dir",
        type=Path,
        default=None,
        help="where installed model components are mounted (default: $SNAP_COMPONENTS)",
    )
    parser.add_argument(
        "--model-state",
        type=Path,
        default=None,
        help="model state file for restarts (default: $SNAP_COMMON/model-state.json, "
        "else model-state.json beside the socket). Keep it out of the writable "
        "provider share.",
    )
    parser.add_argument("--preload", action="store_true", help="load the model at startup")
    parser.add_argument(
        "--restart-if-late-device",
        type=Path,
        default=None,
        metavar="PATH",
        help="exit 1 if PATH is missing at start and appears within "
        f"{LATE_DEVICE_TIMEOUT_S:.0f} s, so systemd restarts the snap service with the "
        "device allowed (LP: #2178218)",
    )
    parser.add_argument(
        "--streaming",
        action="store_true",
        help="enable streaming mode (progressive committed segments; "
        "whisper/parakeet/nemotron/indicconformer; "
        "fake: one unstable hypothesis ahead of the first segment)",
    )
    parser.add_argument(
        "--transcript",
        default=None,
        help="fake: say this text as one committed segment, whatever the audio",
    )
    parser.add_argument(
        "--stream-cadence-s",
        type=float,
        default=None,
        help="seconds of new audio between re-decode ticks (whisper streaming)",
    )
    parser.add_argument(
        "--stream-window-cap-s",
        type=float,
        default=None,
        help="max uncommitted audio window in seconds before force-commit (whisper streaming)",
    )
    parser.add_argument(
        "--stream-beam-size",
        type=int,
        default=None,
        help="beam size for streaming re-decode ticks (default 1 = greedy; "
        "5 matches batch decode quality at ~5x tick cost)",
    )
    parser.add_argument(
        "--batch-condition-on-previous-text",
        action=argparse.BooleanOptionalAction,
        default=True,
        help="chain each batch window's text into the next window's prompt "
        "(whisper; default on - the small models measured better with it, the "
        "large ones loop on it and their model.yaml turns it off)",
    )
    parser.add_argument(
        "--batch-vad-filter",
        action=argparse.BooleanOptionalAction,
        default=False,
        help="strip silence with the bundled Silero VAD before each batch decode "
        "(whisper; default off - costs accuracy on small models, needed by the "
        "large ones alongside --no-batch-condition-on-previous-text)",
    )
    parser.add_argument(
        "--stream-arm-s",
        type=float,
        default=None,
        help="seconds of uncommitted audio before SilenceCut can commit (parakeet, "
        "indicconformer, funasr) "
        "(default 15; lower for earlier chunks)",
    )
    parser.add_argument(
        "--stream-silence-cut-s",
        type=float,
        default=None,
        help="pause duration in seconds that cuts a streaming chunk (parakeet, "
        "indicconformer, funasr; default 0.5)",
    )
    parser.add_argument(
        "--stream-force-cut-s",
        type=float,
        default=None,
        help="max uncommitted audio window before a forced commit (parakeet, "
        "indicconformer, funasr; default 60)",
    )
    parser.add_argument(
        "--stream-partial-cadence-s",
        type=float,
        default=None,
        help="seconds between unstable-partial ticks between commits (parakeet, "
        "indicconformer, funasr) "
        "(default 2.0, perf T04; 0 shows nothing until the first cut)",
    )
    parser.add_argument(
        "--stream-partial-tail-s",
        type=float,
        default=None,
        help="cap each Parakeet partial tick at the last N seconds of the window "
        "(default 0 = whole window; capping shows only those N seconds)",
    )
    parser.add_argument(
        "--sleep-idle-seconds",
        type=float,
        default=0.0,
        help="release the model after N idle seconds (0 = never)",
    )
    parser.add_argument(
        "--idle-action",
        default="unload",
        choices=("unload", "exit"),
        help="on idle: 'unload' (drop weights, keep serving) or 'exit' (for socket activation)",
    )
    parser.add_argument(
        "--indicconformer-decoder",
        default="ctc",
        choices=("ctc", "rnnt"),
        help="IndicConformer head: ctc (default) or rnnt",
    )
    parser.add_argument(
        "--funasr-language",
        default="auto",
        choices=("auto", "zh", "en", "yue", "ja", "ko"),
        help="language for SenseVoice decoding (default: auto)",
    )
    parser.add_argument(
        "--funasr-textnorm",
        default="withitn",
        choices=("woitn", "withitn"),
        help="SenseVoice decoder prompt: withitn (punctuation, casing and "
        "digits/dates, default), woitn (spoken form, unpunctuated)",
    )
    return parser


def _default_if_none(value: float | None, fallback: float) -> float:
    """`x or fallback` is wrong wherever 0 is a meaningful setting."""
    return fallback if value is None else value


def build_adapter(args: argparse.Namespace) -> Adapter:
    """Construct the chosen adapter, importing its extra lazily so --help and
    the other adapter work without it installed."""
    if args.adapter == "fake":
        # No model, no extra: the permanent regression fixture, served over the
        # wire so transport/contract clients (e.g. the Rust orchestrator) can
        # integration-test without a GPU or model. See myna.testbed.fake. It
        # takes keywords (and ignores them) so those clients cover that too.
        from myna.testbed.fake import FakeAdapter

        return FakeAdapter(
            streaming=args.streaming,
            keywords=True,
            transcript=getattr(args, "transcript", None),
        )

    if args.adapter == "whisper":
        from myna.testbed.whisper import (
            STREAM_BEAM_SIZE,
            STREAM_CADENCE_S,
            STREAM_WINDOW_CAP_S,
            FasterWhisperAdapter,
        )

        return FasterWhisperAdapter(
            args.model or "tiny",
            device=args.device or "cpu",
            compute_type=args.compute_type,
            streaming=args.streaming,
            # getattr: programmatic callers (tests, embedding) may build the
            # namespace without the streaming flags.
            stream_cadence_s=getattr(args, "stream_cadence_s", None) or STREAM_CADENCE_S,
            stream_window_cap_s=getattr(args, "stream_window_cap_s", None) or STREAM_WINDOW_CAP_S,
            stream_beam_size=getattr(args, "stream_beam_size", None) or STREAM_BEAM_SIZE,
            batch_condition_on_previous_text=getattr(
                args, "batch_condition_on_previous_text", True
            ),
            batch_vad_filter=getattr(args, "batch_vad_filter", False),
        )

    if args.adapter == "parakeet":
        from myna.testbed.parakeet import PARTIAL_CADENCE_S, PARTIAL_TAIL_S, ParakeetAdapter

        return ParakeetAdapter(
            args.model,
            device=args.device or "cpu",
            streaming=args.streaming,
            stream_arm_s=getattr(args, "stream_arm_s", None) or 15.0,
            stream_silence_cut_s=getattr(args, "stream_silence_cut_s", None) or 0.5,
            stream_force_cut_s=getattr(args, "stream_force_cut_s", None) or 60.0,
            # `or` would swallow an explicit 0, and 0 is how partials are
            # turned off. Default from the adapter module (perf T04), not a
            # literal here, so the two can't drift apart.
            stream_partial_cadence_s=_default_if_none(
                getattr(args, "stream_partial_cadence_s", None), PARTIAL_CADENCE_S
            ),
            stream_partial_tail_s=_default_if_none(
                getattr(args, "stream_partial_tail_s", None), PARTIAL_TAIL_S
            ),
        )

    if args.adapter == "nemotron":
        from myna.testbed.nemotron import NemotronAdapter

        return NemotronAdapter(args.model, streaming=args.streaming)

    if args.adapter == "indicconformer":
        from myna.testbed.indicconformer import PARTIAL_CADENCE_S, IndicConformerAdapter

        return IndicConformerAdapter(
            args.model,
            streaming=args.streaming,
            decoder=getattr(args, "indicconformer_decoder", "ctc"),
            stream_arm_s=getattr(args, "stream_arm_s", None) or 15.0,
            stream_silence_cut_s=getattr(args, "stream_silence_cut_s", None) or 0.5,
            stream_force_cut_s=getattr(args, "stream_force_cut_s", None) or 60.0,
            stream_partial_cadence_s=_default_if_none(
                getattr(args, "stream_partial_cadence_s", None), PARTIAL_CADENCE_S
            ),
        )

    if args.adapter == "funasr":
        from myna.testbed.funasr import PARTIAL_CADENCE_S, FunasrAdapter

        # --model is the ONNX model dir; absent = the staged
        # ModelScope cache snapshot (dev/fetch_funasr_model.py).
        return FunasrAdapter(
            args.model,
            language=args.funasr_language,
            textnorm=args.funasr_textnorm,
            streaming=args.streaming,
            stream_arm_s=getattr(args, "stream_arm_s", None) or 15.0,
            stream_silence_cut_s=getattr(args, "stream_silence_cut_s", None) or 0.5,
            stream_force_cut_s=getattr(args, "stream_force_cut_s", None) or 60.0,
            stream_partial_cadence_s=_default_if_none(
                getattr(args, "stream_partial_cadence_s", None), PARTIAL_CADENCE_S
            ),
        )

    if args.adapter == "amd-npu":
        from myna.testbed.amd_npu import AmdNpuWhisperAdapter

        if args.model is None:
            raise ValueError("--model names the NPU model directory")
        if getattr(args, "npu_runtime", None) is None:
            raise ValueError("--npu-runtime names the AMD NPU runtime directory")
        if args.streaming:
            raise ValueError("the NPU engine is batch only")
        return AmdNpuWhisperAdapter(args.model, args.npu_runtime)

    raise ValueError(f"unknown adapter: {args.adapter!r}")


def build_pool(args: argparse.Namespace) -> ModelPool:
    """The pairs this server offers: the adapter ``--device`` names, and with
    ``--also-cpu`` a CPU copy of the same model beside the GPU one. Nothing
    else changes for a server that does not ask."""
    from myna.server.costs import pair_cost
    from myna.server.pairs import CPU, GPU
    from myna.server.pool import ModelPool

    engine = GPU if args.device == "cuda" else CPU
    adapters = [(build_adapter(args), engine)]
    if getattr(args, "also_cpu", False):
        if args.device != "cuda" or args.adapter not in ("whisper", "parakeet"):
            raise ValueError("--also-cpu needs --device cuda with the whisper or parakeet adapter")
        cpu_args = argparse.Namespace(**vars(args))
        cpu_args.device = "cpu"
        cpu_args.model = getattr(args, "cpu_model", None) or args.model
        cpu_args.compute_type = getattr(args, "cpu_compute_type", "float32")
        adapters.append((build_adapter(cpu_args), CPU))
    entries = []
    for adapter, pair_engine in adapters:
        model = adapter.capabilities().models[0]
        entries.append((adapter, pair_engine, pair_cost(args.adapter, model, pair_engine)))
    # snapd sets SNAP_VERSION for every app it runs: the build that serves.
    return ModelPool(entries, default=engine, log=log, version=os.environ.get("SNAP_VERSION"))


def _model_control(args: argparse.Namespace) -> ControlConnection | None:
    """The model-management RPC, when this server was given its manifest.

    The manifest is the allowlist of components the RPC may install or
    remove; without it the server only serves sessions, as before.
    """
    if args.model_manifest is None:
        return None
    from myna.server.models import ModelManager, ModelRpc, load_catalog

    component_dir = args.model_component_dir
    if component_dir is None:
        snap_components = os.environ.get("SNAP_COMPONENTS")
        if not snap_components:
            raise SystemExit("--model-manifest needs --model-component-dir or SNAP_COMPONENTS")
        component_dir = Path(snap_components)
    try:
        catalog = load_catalog(args.model_manifest)
    except ValueError as exc:
        raise SystemExit(str(exc)) from exc
    state_path = args.model_state
    if state_path is None:
        # The provider share is exported writable to Myna, so the state file
        # must live outside it. $SNAP_COMMON is root-owned for the daemon.
        snap_common = os.environ.get("SNAP_COMMON")
        state_path = (
            Path(snap_common) / "model-state.json"
            if snap_common
            else args.socket.parent / "model-state.json"
        )
    manager = ModelManager(
        catalog,
        component_dir,
        active=Path(args.model).name if args.model else None,
        state_path=state_path,
    )
    control: ControlConnection = ModelRpc(manager)
    return control


async def serve(args: argparse.Namespace) -> None:
    # Before anything slow, so a snap missing its identity fails at once.
    # Written from --socket under socket activation too: the path is the share.
    if args.share_provider:
        from myna.server import provider_env

        provider_env.share(args.socket, os.environ)

    # Imported here so --help works without the adapter's extra installed.
    try:
        pool = build_pool(args)
    except ModuleNotFoundError as exc:
        raise SystemExit(
            f"missing dependency ({exc.name}) — install myna with the '{args.adapter}' extra"
        ) from exc
    except ValueError as exc:
        raise SystemExit(f"invalid --adapter {args.adapter} configuration: {exc}") from exc

    control = _model_control(args)

    from myna.core import serve_unix, systemd_socket

    if args.preload:
        load = getattr(pool.default.adapter, "_load_model", None)
        if load is None:
            log.info("adapter=%s has nothing to preload", args.adapter)
        else:
            log.info("preloading adapter=%s model=%s", args.adapter, args.model or "(default)")
            await load()
            pool.default.life.mark_loaded()

    stop = asyncio.Event()
    loop = asyncio.get_running_loop()
    for sig in (signal.SIGTERM, signal.SIGINT):
        loop.add_signal_handler(sig, stop.set)

    # An adapter that checks its device (the NPU engine) does so at start, in
    # the background: a session meanwhile waits on the verdict, not on the bind.
    verify = getattr(pool.default.adapter, "verify", None)
    verifying = asyncio.ensure_future(verify()) if verify is not None else None
    try:
        monitors: list[asyncio.Future[None]] = []
        if args.sleep_idle_seconds > 0:
            monitors = pool.watch_idle(args.sleep_idle_seconds, args.idle_action, stop, log=log)

        # Under socket activation systemd owns the socket and hands it to us; we
        # don't bind/chmod/unlink the path (it manages those).
        inherited = systemd_socket()
        if inherited is None:
            args.socket.parent.mkdir(parents=True, exist_ok=True)
            with contextlib.suppress(FileNotFoundError):  # stale socket → bind() fails
                args.socket.unlink()

        async with serve_unix(pool, args.socket, sock=inherited, control=control):
            if inherited is None:
                os.chmod(args.socket, int(args.socket_mode, 8))
            log.info(
                "serving adapter=%s candidate=%s on %s (pid %d; idle=%s/%s; activation=%s)",
                args.adapter,
                pool.candidate.id,
                "systemd-socket" if inherited is not None else args.socket,
                os.getpid(),
                args.sleep_idle_seconds or "off",
                args.idle_action,
                "yes" if inherited is not None else "no",
            )
            await stop.wait()

        log.info("shutting down")
        for monitor in monitors:
            monitor.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await monitor
        if inherited is None:
            with contextlib.suppress(FileNotFoundError):
                args.socket.unlink()
    finally:
        if verifying is not None:
            verifying.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await verifying
        # The wakeup fd asyncio installs outlives the pipe it writes to:
        # loop.close() closes the self-pipe first and only then restores the
        # handlers, so a second signal in that window writes to a closed fd and
        # CPython prints an ignored EBADF. Hand the signals back here, while the
        # pipe is still open and a late SIGTERM can just end the process.
        for sig in (signal.SIGTERM, signal.SIGINT):
            loop.remove_signal_handler(sig)


def _validate_streaming_args(args: argparse.Namespace) -> None:
    """Streaming tuning flags are whisper-only (contracts/strategy-config.md);
    with --streaming off they are inert (batch degenerate) — warn, don't fail."""
    tuning = [
        f"--{name}"
        for name, value in (
            ("stream-cadence-s", args.stream_cadence_s),
            ("stream-window-cap-s", args.stream_window_cap_s),
            ("stream-beam-size", args.stream_beam_size),
        )
        if value is not None
    ]
    if not args.streaming:
        if tuning:
            log.warning("%s ignored without --streaming (batch mode)", ", ".join(tuning))
    elif tuning and args.adapter != "whisper":
        # Parakeet's chunked commit has its own constants (SilenceCut); the
        # re-decode tuning flags are whisper-only (contracts/strategy-config.md).
        log.warning(
            "%s are whisper-only, ignored for --adapter %s",
            ", ".join(tuning),
            args.adapter,
        )


def main(argv: list[str] | None = None) -> int:
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(name)s %(levelname)s %(message)s")
    args = build_parser().parse_args(argv)
    _validate_streaming_args(args)
    if args.restart_if_late_device is not None:
        from myna.server.late_device import appeared_late

        if appeared_late(args.restart_if_late_device, LATE_DEVICE_TIMEOUT_S):
            log.warning(
                "%s appeared after start; exiting to be restarted with it",
                args.restart_if_late_device,
            )
            return 1
    try:
        asyncio.run(serve(args))
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main())
