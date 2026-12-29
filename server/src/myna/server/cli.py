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
import json
import logging
import os
import signal
import socket
import sys
from collections.abc import Mapping
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from myna.server.pool import ModelPool
    from myna.testbed.adapter import Adapter

log = logging.getLogger("myna.server")

LATE_DEVICE_TIMEOUT_S = 30.0

# EX_CONFIG: the units' RestartPreventExitStatus, so a server that cannot start
# until the user fixes something (a missing model) is not restarted in a loop.
EXIT_CONFIG = 78


REFUSED_FILE = "refused.txt"


def note_refusal(socket: Path | None, why: str | None) -> None:
    """Leave ``why`` beside the socket for the client whose connection is
    turned away, or remove the note when ``why`` is None (the server is up).
    Best effort: a share that cannot be written changes nothing else."""
    if socket is None:
        return
    note = socket.parent / REFUSED_FILE
    with contextlib.suppress(OSError):
        if why is None:
            note.unlink(missing_ok=True)
        else:
            note.parent.mkdir(parents=True, exist_ok=True)
            note.write_text(why + "\n")


class ConfigExit(SystemExit):
    """Exit EX_CONFIG after logging ``message``; the message stays readable."""

    def __init__(self, message: str) -> None:
        super().__init__(EXIT_CONFIG)
        self.message = message

    def __str__(self) -> str:
        return self.message


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="myna-server", description=__doc__)
    parser.add_argument(
        "--socket", type=Path, default=None, help="Unix socket path to serve on (required to serve)"
    )
    parser.add_argument(
        "--print-config",
        action="store_true",
        help="print, as JSON, every setting a settings page lists with the value this "
        "provider would run with (file, else the family's profile), and exit",
    )
    parser.add_argument(
        "--version",
        default=None,
        help="the build to report in capabilities; default $MYNA_VERSION, then the packaging's own",
    )
    parser.add_argument(
        "--adapter",
        default="whisper",
        choices=(
            "whisper",
            "parakeet",
            "nemotron",
            "indicconformer",
            "funasr",
            "amd-npu",
            "qualcomm-npu",
            "fake",
        ),
        help="ASR backend ('fake' = scripted, no model — for wire/contract testing)",
    )
    parser.add_argument(
        "--config",
        type=Path,
        default=None,
        help="TOML file of persistent settings (default: "
        "$XDG_CONFIG_HOME/myna/backends/<provider id or adapter>.toml when it exists); "
        "a flag overrides it, it overrides the family's profile",
    )
    parser.add_argument(
        "--model",
        default=None,
        help="model id/path; default per adapter, from the installed models "
        "(whisper: model-tiny-ct2; "
        "funasr: ONNX model dir — default: staged cache snapshot; "
        "nemotron, indicconformer: exported model dir — default: $MODEL_DIR; "
        "amd-npu, qualcomm-npu: required)",
    )
    parser.add_argument(
        "--npu-runtime",
        default=None,
        type=Path,
        help="amd-npu: directory holding lib/libmyna_npu_whisper.so, the AMD libraries "
        "it links and xclbins/; qualcomm-npu: directory holding lib/libcdsprpc.so (lib/ also "
        "on LD_LIBRARY_PATH) and dsp/, the DSP files of the firmware the NPU runs",
    )
    parser.add_argument(
        "--npu-model",
        default=None,
        help="whisper (AMD) and parakeet (Qualcomm) with --device auto: the NPU model "
        "directory; the NPU is tried first when this and --npu-runtime are given",
    )
    parser.add_argument(
        "--device",
        default=None,
        choices=("cpu", "cuda", "auto"),
        help="inference device; 'auto' takes the first the machine can run of "
        "NPU, CUDA, CPU; default per adapter (whisper, parakeet: cpu)",
    )
    parser.add_argument(
        "--compute-type",
        default=None,
        help="CTranslate2 compute type (whisper); default and 'auto': the model's "
        "measured choice (profiles.py)",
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
        help="write provider.env (PROVIDER_ID, ROLE, UNIX_SOCKET) beside the socket so "
        "the daemon finds this server; needs --provider-id outside a snap",
    )
    parser.add_argument(
        "--provider-id",
        default=None,
        help="the id --share-provider publishes (default: the snap's name)",
    )
    parser.add_argument(
        "--preload",
        action="store_true",
        default=os.environ.get("MYNA_PRELOAD") == "1",
        help="load the model at startup (MYNA_PRELOAD=1 sets it: a daemon names the "
        "engines its setups use)",
    )
    parser.add_argument(
        "--memory-floor-mb",
        type=int,
        default=1024,
        help="with no idle timer, unload idle models once less than this much RAM is free",
    )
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
        action=argparse.BooleanOptionalAction,
        default=None,
        help="enable streaming mode (default per family, profiles.py; "
        "progressive committed segments; "
        "whisper/parakeet/nemotron/indicconformer; "
        "fake: one unstable hypothesis ahead of the first segment)",
    )
    parser.add_argument(
        "--transcript",
        default=None,
        help="fake: say this text as one committed segment, whatever the audio",
    )
    parser.add_argument(
        "--error",
        default=None,
        help="fake: end every session with this transcription error",
    )
    parser.add_argument(
        "--hold-final",
        type=float,
        default=0.0,
        help="fake: wait this many seconds after the audio ends before the final, "
        "so a test can take the backend from a dictation that is finalizing",
    )
    parser.add_argument(
        "--record-pcm",
        default=None,
        help="fake: write each session's audio to DIR/N.pcm, raw 16-bit mono at the "
        "session's rate, for a test that asks what a backend was sent",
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
        default=None,
        help="chain each batch window's text into the next window's prompt "
        "(whisper; default per model: on for the small ones, which measured "
        "better with it, off for the large ones, which loop on it)",
    )
    parser.add_argument(
        "--batch-vad-filter",
        action=argparse.BooleanOptionalAction,
        default=None,
        help="strip silence with the bundled Silero VAD before each batch decode "
        "(whisper; default per model: off for the small ones, where it costs "
        "accuracy, on for the large ones alongside "
        "--no-batch-condition-on-previous-text)",
    )
    parser.add_argument(
        "--language-guard-model",
        default=None,
        help="faster-whisper model directory for the language guard (parakeet): a session "
        "whose first speech is twice in the same language Parakeet cannot follow says "
        "'[Korean speech]' instead of writing invented words. Off without it",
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
        default=None,
        help="release the model after N idle seconds (0 = never; default per family)",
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
        default=None,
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
            streaming=bool(args.streaming),
            keywords=True,
            transcript=getattr(args, "transcript", None),
            error=getattr(args, "error", None),
            record_pcm=getattr(args, "record_pcm", None),
            hold_final=getattr(args, "hold_final", 0.0),
        )

    if args.adapter == "whisper":
        from myna.testbed.whisper import (
            STREAM_BEAM_SIZE,
            STREAM_CADENCE_S,
            STREAM_WINDOW_CAP_S,
            FasterWhisperAdapter,
        )

        if args.model is None:
            raise ValueError(
                "no model installed: run `myna-models install model-tiny-ct2`, "
                "or name one with --model"
            )
        return FasterWhisperAdapter(
            args.model,
            device=args.device or "cpu",
            compute_type=args.compute_type or "default",
            streaming=bool(args.streaming),
            # getattr: programmatic callers (tests, embedding) may build the
            # namespace without the streaming flags.
            stream_cadence_s=getattr(args, "stream_cadence_s", None) or STREAM_CADENCE_S,
            stream_window_cap_s=getattr(args, "stream_window_cap_s", None) or STREAM_WINDOW_CAP_S,
            stream_beam_size=getattr(args, "stream_beam_size", None) or STREAM_BEAM_SIZE,
            batch_condition_on_previous_text=getattr(args, "batch_condition_on_previous_text", None)
            is not False,
            batch_vad_filter=bool(getattr(args, "batch_vad_filter", False)),
        )

    if args.adapter == "parakeet":
        from myna.testbed.parakeet import PARTIAL_CADENCE_S, PARTIAL_TAIL_S, ParakeetAdapter

        return ParakeetAdapter(
            args.model,
            device=args.device or "cpu",
            streaming=bool(args.streaming),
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
            language_guard_model=getattr(args, "language_guard_model", None),
        )

    if args.adapter == "nemotron":
        from myna.testbed.nemotron import NemotronAdapter

        return NemotronAdapter(args.model, streaming=args.streaming)

    if args.adapter == "indicconformer":
        from myna.testbed.indicconformer import PARTIAL_CADENCE_S, IndicConformerAdapter

        return IndicConformerAdapter(
            args.model,
            streaming=bool(args.streaming),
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
            textnorm=args.funasr_textnorm or "withitn",
            streaming=bool(args.streaming),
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

    if args.adapter == "qualcomm-npu":
        from myna.testbed.parakeet import PARTIAL_CADENCE_S, PARTIAL_TAIL_S
        from myna.testbed.qualcomm_npu import ARM_S, FORCE_CUT_S, QualcommNpuParakeetAdapter

        if args.model is None:
            raise ValueError("--model names the NPU model directory")
        if getattr(args, "npu_runtime", None) is None:
            raise ValueError("--npu-runtime names the Qualcomm NPU runtime directory")
        if getattr(args, "language_guard_model", None):
            raise ValueError("the NPU engine has no language guard: it would run on the CPU")
        return QualcommNpuParakeetAdapter(
            args.model,
            args.npu_runtime,
            verified=getattr(args, "npu_verified", False),
            streaming=bool(args.streaming),
            stream_arm_s=getattr(args, "stream_arm_s", None) or ARM_S,
            stream_silence_cut_s=getattr(args, "stream_silence_cut_s", None) or 0.5,
            stream_force_cut_s=getattr(args, "stream_force_cut_s", None) or FORCE_CUT_S,
            stream_partial_cadence_s=_default_if_none(
                getattr(args, "stream_partial_cadence_s", None), PARTIAL_CADENCE_S
            ),
            stream_partial_tail_s=_default_if_none(
                getattr(args, "stream_partial_tail_s", None), PARTIAL_TAIL_S
            ),
        )

    raise ValueError(f"unknown adapter: {args.adapter!r}")


def resolve_args(
    args: argparse.Namespace,
    environ: Mapping[str, str] | None = None,
    *,
    serving: bool = True,
) -> None:
    """Fill every setting a flag left open: the config file, then the family's
    profile, then ``--device auto``'s probes. Idempotent. A process that will
    not serve only glances at the NPU, which a server may be using."""
    from myna.server import config, hardware, installed_models, profiles, snap_adapter

    environ = os.environ if environ is None else environ
    path = args.config
    if (
        path is None
        and snap_adapter.reads_user_config(environ)
        and (found := config.default_path(environ, args.provider_id or args.adapter))
    ):
        path = found if found.is_file() else None
    if path is not None:
        try:
            settings = config.load(path)
        except (OSError, config.ConfigError) as exc:
            raise SystemExit(f"invalid config: {exc}") from exc
        for attr, value in settings.items():
            if getattr(args, attr, None) is None:
                setattr(args, attr, value)
    args.model = installed_models.resolve(args.adapter, args.model, environ)

    profile = profiles.profile(args.adapter)
    if args.device == "auto":
        npu = None
        npu_adapter = hardware.NPU_ADAPTERS.get(args.adapter)
        if npu_adapter and args.npu_model and args.npu_runtime:
            npu = (Path(args.npu_model), Path(args.npu_runtime))
        check = hardware.npu_check if serving else hardware.npu_glance
        chosen = hardware.select(
            profile,
            npu=npu,
            npu_check=check(npu_adapter) if npu_adapter else None,
            on_npu_refused=lambda reason: setattr(args, "npu_refused", reason),
        )
        log.info("--device auto: %s", chosen)
        if chosen == hardware.NPU:
            args.adapter, args.model, args.device = npu_adapter, args.npu_model, "cpu"
            args.npu_verified = serving
            if args.language_guard_model:
                log.info("no language guard: it would run on the CPU beside the NPU")
                args.language_guard_model = None
            profile = profiles.profile(args.adapter)
        else:
            args.device = chosen
            args.also_cpu = args.also_cpu or (chosen == profiles.CUDA and profile.also_cpu_on_cuda)
    args.device = args.device or "cpu"

    if args.streaming is None:
        args.streaming = profile.streaming
    if args.sleep_idle_seconds is None:
        args.sleep_idle_seconds = profile.idle_for(args.device)
    for attr in (
        "stream_arm_s",
        "stream_silence_cut_s",
        "stream_force_cut_s",
        "stream_partial_cadence_s",
        "stream_partial_tail_s",
    ):
        if getattr(args, attr) is None:
            setattr(args, attr, getattr(profile, attr))
    if args.adapter == "funasr" and args.funasr_textnorm is None:
        args.funasr_textnorm = profile.textnorm
    if args.adapter == "whisper":
        policy = profiles.whisper_policy(args.model)
        if args.compute_type in (None, "auto"):
            args.compute_type = (
                profiles.WHISPER_CUDA_COMPUTE_TYPE
                if args.device == profiles.CUDA
                else policy.cpu_compute_type
            )
        if args.batch_condition_on_previous_text is None:
            args.batch_condition_on_previous_text = policy.batch_condition_on_previous_text
        if args.batch_vad_filter is None:
            args.batch_vad_filter = policy.batch_vad_filter


def effective_settings(
    args: argparse.Namespace, environ: Mapping[str, str] | None = None
) -> dict[str, object]:
    """What ``--print-config`` prints: each key of ``config.SHOWN`` the provider
    would run with, as the config file spells it."""
    from myna.server import config

    resolve_args(args, environ, serving=False)
    if args.adapter == "whisper":
        from myna.testbed import whisper

        for attr, fallback in (
            ("stream_cadence_s", whisper.STREAM_CADENCE_S),
            ("stream_window_cap_s", whisper.STREAM_WINDOW_CAP_S),
            ("stream_beam_size", whisper.STREAM_BEAM_SIZE),
        ):
            if getattr(args, attr) is None:
                setattr(args, attr, fallback)
    shown = {}
    for key in config.SHOWN:
        value = getattr(args, config.KEYS[key][0], None)
        if value is not None:
            shown[key] = value
    return shown


def resolve_version(args: argparse.Namespace) -> str | None:
    """The build that serves: ``--version``, ``$MYNA_VERSION``, then the
    packaging's. The pyproject version is a placeholder, so there is no
    metadata fallback."""
    from myna.server import snap_adapter

    return (
        getattr(args, "version", None)
        or os.environ.get("MYNA_VERSION")
        or snap_adapter.version(os.environ)
    )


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
    return ModelPool(
        entries,
        default=engine,
        log=log,
        version=resolve_version(args),
        npu_refused=getattr(args, "npu_refused", None),
    )


def turn_away_pending(listener: socket.socket | None) -> None:
    """Close the connections waiting on a socket systemd handed over. A server
    that exits without accepting leaves them queued, and systemd starts it
    again for each until its start limit takes the socket down."""
    if listener is None:
        return
    listener.setblocking(False)
    with contextlib.suppress(BlockingIOError):
        while True:
            listener.accept()[0].close()


async def serve(args: argparse.Namespace) -> None:
    # Before anything slow, so a snap missing its identity fails at once.
    # Written from --socket under socket activation too: the path is the share.
    if args.share_provider:
        from myna.server import provider_env

        provider_env.share(args.socket, os.environ, args.provider_id)

    # Imported here so --help works without the adapter's extra installed.
    try:
        pool = build_pool(args)
        note_refusal(args.socket, None)
    except ModuleNotFoundError as exc:
        raise SystemExit(
            f"missing dependency ({exc.name}) — install myna with the '{args.adapter}' extra"
        ) from exc
    except ValueError as exc:
        message = f"invalid --adapter {args.adapter} configuration: {exc}"
        log.error("%s", message)
        note_refusal(args.socket, str(exc))
        from myna.core import systemd_socket

        turn_away_pending(systemd_socket())
        raise ConfigExit(message) from exc

    from myna.core import serve_unix, systemd_socket

    stop = asyncio.Event()
    loop = asyncio.get_running_loop()
    for sig in (signal.SIGTERM, signal.SIGINT):
        loop.add_signal_handler(sig, stop.set)

    # An adapter that checks its device (the NPU engine) does so at start, in
    # the background: a session meanwhile waits on the verdict, not on the bind.
    verify = getattr(pool.default.adapter, "verify", None)
    verifying = asyncio.ensure_future(verify()) if verify is not None else None
    preloading: asyncio.Future[None] | None = None
    try:
        monitors: list[asyncio.Future[None]] = []
        if (args.sleep_idle_seconds or 0) > 0:
            monitors = pool.watch_idle(args.sleep_idle_seconds, args.idle_action, stop, log=log)
        elif args.idle_action == "unload":
            monitors = pool.watch_pressure(args.memory_floor_mb * 2**20, stop)

        # Under socket activation systemd owns the socket and hands it to us; we
        # don't bind/chmod/unlink the path (it manages those).
        inherited = systemd_socket()
        if inherited is None:
            args.socket.parent.mkdir(parents=True, exist_ok=True)
            with contextlib.suppress(FileNotFoundError):  # stale socket → bind() fails
                args.socket.unlink()

        async with serve_unix(pool, args.socket, sock=inherited):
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
            # Serving first: a scan or a session arriving during the load is
            # answered (a session waits on the model lock), not left to time out.
            if args.preload:
                preloading = asyncio.ensure_future(_preload(pool, args, log))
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
        if preloading is not None:
            preloading.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await preloading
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


async def _preload(pool: ModelPool, args: argparse.Namespace, log: logging.Logger) -> None:
    load = getattr(pool.default.adapter, "_load_model", None)
    if load is None:
        log.info("adapter=%s has nothing to preload", args.adapter)
        return
    log.info("preloading adapter=%s model=%s", args.adapter, args.model or "(default)")
    try:
        await load()
    except Exception:
        log.exception("preload failed; the first session will report it")
        return
    pool.default.life.mark_loaded()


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
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.print_config:
        sys.stdout.write(json.dumps(effective_settings(args)) + "\n")
        return 0
    if args.socket is None:
        parser.error("--socket is required")
    resolve_args(args)
    _validate_streaming_args(args)
    if args.restart_if_late_device is not None:
        from myna.server.late_device import appeared_late

        if appeared_late(args.restart_if_late_device, LATE_DEVICE_TIMEOUT_S):
            log.warning(
                "%s appeared after start; exiting to be restarted with it",
                args.restart_if_late_device,
            )
            return 1
    with contextlib.suppress(KeyboardInterrupt):
        asyncio.run(serve(args))
    return 0


if __name__ == "__main__":
    sys.exit(main())
