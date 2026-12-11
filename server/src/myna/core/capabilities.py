"""Service capabilities — what a backend can do, for client discovery (T24).

A static description the client queries *before* opening a session: which model
and input languages the service serves, what audio format(s) it accepts, and
whether it does native punctuation/capitalisation or translation. This is the
discovery surface IE114 comment [ac] asked for.

``input_formats`` is also the audio-format advertisement: under the audio-push
model the client owns capture and conversion (PipeWire), so the service states
what it accepts and the client delivers exactly that — the adapters never
resample (see ``myna.core.audio``; they reject off-format audio rather than
converting it). The one conversion in the server is the IE115 dialect edge,
where a stock OpenAI client's 24 kHz is brought to the served rate before the
adapter sees it (``myna.core.resample``).

Model *selection* is out of band (the IE108/modelctl CLI per IE114's
Configuration API); a running server serves one model, so ``models`` reports
the active one rather than everything installable.

Transport-agnostic, like ``SessionConfig`` and the event vocabulary: a plain
JSON object served over whatever transport the deployment uses. Over the
WebSocket transport it answers a ``capabilities.query`` message; the loopback
client calls the service method directly.

PROVISIONAL — input to the IE114 capabilities-discovery API (T24).
"""

from __future__ import annotations

from dataclasses import asdict, dataclass, fields
from typing import Any

from myna.core.audio import AudioFormat


@dataclass(frozen=True)
class Capabilities:
    """What a backend can do.

    - ``models``: the active model id(s) the server serves (informational).
    - ``languages``: BCP-47-ish input language tags, or ``("*",)`` for "any
      language the multilingual model handles".
    - ``input_formats``: the PCM formats the service accepts; the client must
      deliver one of them.
    - ``punctuation``: the model emits punctuation/capitalisation natively.
    - ``translation``: the service can output a language different from the
      input (IE114 ``output-language``).
    - ``streaming``: the service commits text while audio is still arriving,
      rather than once the client finishes. ``None`` means unknown: a server
      that predates the field.
    - ``runtime``: the inference stack the adapter runs on, as name -> value:
      library versions and the device or execution provider, for benchmark
      provenance. Informational; ``None`` from a server that predates it.
    - ``keywords``: the backend steers recognition toward
      ``SessionConfig.keywords`` entries (a decode bias or a correction after
      it) rather than merely accepting and ignoring them.
    - ``memory``: what each pair of a server that offers several holds once
      loaded, keyed by the pair's model id: ``ram`` and ``vram`` in bytes and
      whether it is ``loaded`` now. ``memory_free`` is what the machine has
      free, by the same keys. Informational, for Settings to say what a
      choice costs; absent from a server with one pair, and a figure nobody
      measured or the host cannot report is left out.
    - ``timestamps``: the backend sends timed segments when a session asks
      for ``timestamp_granularity``, which speaker labels need. ``None``
      means the server does not say: it predates the field.
    - ``version``: the build of the running server (its snap's version), so
      a bug report names what served rather than only what is installed.
      ``None`` outside a snap, or from a server that predates the field.
    """

    models: tuple[str, ...] = ()
    languages: tuple[str, ...] = ("*",)
    input_formats: tuple[AudioFormat, ...] = (AudioFormat(),)
    punctuation: bool = False
    translation: bool = False
    streaming: bool | None = None
    runtime: dict[str, str] | None = None
    keywords: bool = False
    memory: dict[str, dict[str, Any]] | None = None
    memory_free: dict[str, int] | None = None
    timestamps: bool | None = None
    version: str | None = None


def capabilities_to_wire(caps: Capabilities) -> dict[str, Any]:
    return asdict(caps)


def capabilities_from_wire(wire: dict[str, Any]) -> Capabilities:
    # A key from a newer server is dropped, not fatal: discovery must not break
    # a client for a field it has no use for.
    known = {f.name for f in fields(Capabilities)}
    data = {k: v for k, v in wire.items() if k in known}
    fmts = data.get("input_formats")
    if fmts is not None:
        data["input_formats"] = tuple(AudioFormat(**f) for f in fmts)
    for key in ("models", "languages"):  # JSON arrays -> tuples
        if data.get(key) is not None:
            data[key] = tuple(data[key])
    return Capabilities(**data)
