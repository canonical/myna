"""Transcript event vocabulary.

The vocabulary has no ``partial``/``replace``/epochs; retraction semantics are
intentionally absent. The compatibility policy is **additive**:
``event_from_wire`` returns ``None`` for an
unknown event type and clients skip it, so adding an event is not a breaking
change. Bump ``myna.core.protocol.PROTOCOL_VERSION`` only for *semantic*
changes to existing events or config/capabilities shapes.

We keep flat ``transcription.*`` names rather than adopting IE115's five-deep OpenAI
``conversation.item.input_audio_transcription.{delta,completed,failed}`` — there
is no conversation in dictation, only a stream becoming text. Mapping for anyone
porting an IE115/OpenAI client (revised 2026-07-06 for persistent multi-commit
connections, T47): ``…transcription.delta`` → ``transcription.final``
(committed, append-only segment text — the streaming revision contract);
``…transcription.completed`` → ``transcription.done`` (one per commit, full
utterance transcript, the utterance terminal — the connection stays open);
``…transcription.failed`` → ``transcription.error``. Our unstable
``progress.snippet`` has no IE115 event of its own; it rides the additive
``STATUS`` liveness frame, never ``delta``. The single ``error`` channel
replaces IE115's split top-level-``error`` / per-item-``failed``.

Semantics:

- ``transcription.progress`` — "something is happening". May carry a short
  unstable snippet to animate a UI. Never display as committed text. The
  ``phase`` field distinguishes *what* is happening: ``"preparing"`` (the
  model is loading — show "loading model…", expect a wait), ``"ready"`` (the
  model is resident and the service will accept audio, but nothing is decoding
  yet — the gate is open), or ``"transcribing"`` (audio is being processed).
  This is the lifecycle signal from plan T26, deliberately a field on the
  liveness we already emit rather than a new ``session.starting`` event — and
  phase values, not a full state machine (the audio-push model makes
  "listening" the client's own business). The three phases map onto the IE115
  additive ``STATUS`` liveness event (``state: loading|ready|transcribing``);
  ``ready`` was added
  (2026-07-01, plan T42) so the client can gate audio on model residency — the
  accept-gate — over the wire, not just infer it. ``warning`` (plan T10,
  2026-08-29) is an additive, optional, human-readable string for a
  non-terminal condition worth surfacing mid-session: runtime memory pressure
  (``myna.server.lifecycle.MemoryPressureMonitor``), where the machine cannot
  hold the model resident, so decoding is thrashing rather than failing; or a
  GPU engine whose driver could not load, serving on the CPU instead.
  Debounced to once per session by the emitter; absent (``None``) on every
  other progress event. ``warning_code`` (``WARNING_*``) rides beside it, so a
  client can word the condition in the user's language.
- ``transcription.final``    — stable, committed text for one utterance
  segment. Never retracted.
- ``transcription.done``     — end of session; carries the complete transcript.
  ``final`` and ``done`` may carry ``language``, the bare lower-case code of
  the language the speech model heard (``"es"``, ``"yue"``); ``None`` from a
  backend that reports none. Additive and optional, per segment so a client
  can route held text before the utterance ends. See ``myna.core.language``.
- ``transcription.error``    — structured error; terminal for the session.

The wire encoding here is a transport-agnostic JSON object shape
(``{"event": <type>, "data": {...}}``), so a transport only has to frame these
objects, not reinvent them. Over ws+unix these go out as JSON text frames; the
``"event"`` key distinguishes them from control frames (``session.created``),
which carry a ``"type"`` key.
"""

from __future__ import annotations

from dataclasses import asdict, dataclass
from enum import StrEnum
from typing import Any, ClassVar

# progress.phase values
PHASE_PREPARING = "preparing"  # model loading; client should show "loading…"
PHASE_READY = "ready"  # model resident, safe to send audio; nothing decoding yet
PHASE_TRANSCRIBING = "transcribing"  # audio being processed

# progress.warning_code values: what a client translates, where the warning
# text is the server's own English
WARNING_MEMORY_PRESSURE = "memory_pressure"  # decoding is thrashing, not failing
WARNING_GPU_UNAVAILABLE = "gpu_unavailable"  # a GPU engine is serving on the CPU
WARNING_UNSUPPORTED_LANGUAGE = "unsupported_language"  # speech the model cannot follow


# Disposition enum for streaming mode (T04, feature 007-streaming-mode)
class Disposition(StrEnum):
    """Discriminant for committed vs unstable text in streaming transcription.

    - COMMITTED: Text is final, append-only, safe to inject into text field
    - UNSTABLE: Text is provisional, may be revised or superseded
    """

    COMMITTED = "committed"
    UNSTABLE = "unstable"


@dataclass(frozen=True)
class Segment:
    """Timestamped transcript segment, relative to session start (seconds)."""

    start: float
    end: float
    text: str
    score: float | None = None


@dataclass(frozen=True)
class TranscriptionProgress:
    """Lightweight liveness signal. ``snippet`` is unstable text with no
    accuracy guarantee and no retraction semantics — UI animation only.
    ``phase`` is ``"preparing"`` while the model loads, ``"ready"`` once it is
    resident and the service will accept audio (gate open, nothing decoding
    yet), else ``"transcribing"`` (the default), so a cold load reads as
    "loading…" not a hang and the client can gate audio on ``ready``.
    ``warning`` (T10) is an optional, human-readable, non-terminal notice,
    debounced to once per session by the emitter; ``None`` on every other
    progress event. ``warning_code`` names its condition (``WARNING_*``) for a
    client that words it in the user's language, and ``warning_args`` carries
    the values that sentence needs (``language`` for an unsupported one)."""

    type: ClassVar[str] = "transcription.progress"
    snippet: str | None = None
    phase: str = PHASE_TRANSCRIBING
    warning: str | None = None
    warning_code: str | None = None
    warning_args: dict[str, str] | None = None


@dataclass(frozen=True)
class TranscriptionFinal:
    """Stable, committed text for one utterance segment. Never retracted."""

    type: ClassVar[str] = "transcription.final"
    text: str = ""
    segments: tuple[Segment, ...] = ()
    disposition: Disposition = Disposition.COMMITTED  # Default: committed (backward-compat)
    segment_index: int | None = None  # Monotonic index for committed segments
    language: str | None = None  # What the model heard; None when it reports none


@dataclass(frozen=True)
class TranscriptionDone:
    """End of session. ``text`` is the complete transcript."""

    type: ClassVar[str] = "transcription.done"
    text: str = ""
    segments: tuple[Segment, ...] = ()
    language: str | None = None  # What the model heard; None when it reports none


@dataclass(frozen=True)
class TranscriptionError:
    """Structured terminal error. ``code`` is a stable machine-readable
    identifier (e.g. ``language_not_supported``); ``message`` is for humans."""

    type: ClassVar[str] = "transcription.error"
    code: str = "internal"
    message: str = ""


TranscriptionEvent = (
    TranscriptionProgress | TranscriptionFinal | TranscriptionDone | TranscriptionError
)

_EVENT_TYPES: dict[str, type[TranscriptionEvent]] = {
    cls.type: cls
    for cls in (
        TranscriptionProgress,
        TranscriptionFinal,
        TranscriptionDone,
        TranscriptionError,
    )
}


def event_to_wire(event: TranscriptionEvent) -> dict[str, Any]:
    return {"event": event.type, "data": asdict(event)}


def event_from_wire(wire: dict[str, Any]) -> TranscriptionEvent | None:
    """Decode a wire event, or ``None`` for an unknown event type (additive
    compat: a new server-side event must not break deployed clients — skip it)."""
    cls = _EVENT_TYPES.get(wire.get("event", ""))
    if cls is None:
        return None
    data = dict(wire.get("data") or {})
    if "segments" in data:
        data["segments"] = tuple(Segment(**s) for s in data["segments"])
    return cls(**data)
