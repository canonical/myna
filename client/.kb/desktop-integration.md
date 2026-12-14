# Preface

Read when changing desktop activation, focus handling, IBus injection, preedit, notifications, session sounds, live captions, or the HUD.

Read the top-level `.kb/agents.md` file before continuing below.


# Architecture

`myna-desktop` composes three replaceable boundaries around the orchestrator:

- **Trigger** - Every poke toggles. Desktop custom shortcuts (GNOME media-keys, Xfce xfconf, Plasma kglobalaccel) call `com.canonical.Myna.Dictation.Toggle`; `myna.toggle` uses the control socket for older shortcuts, sharing one channel/parity. Stdin is debug-only. GlobalShortcuts portal was removed (consent/retry races, app-id drift, missing on Noble); `Activation` stays published as `control` for older Settings.
- **Injector** - Hands out one `Target` per utterance via `myna_platform::text_input` (`.kb/platform-layer.md`). Production backend is IBus; tests use a field-modeling mock.
- **Indicator** - Publishes D-Bus dictation state. Notifications are the fallback only when no client is registered (`RegisterClient`, pruned on bus exit). Because the HUD takes seconds to start, the host (GNOME extension or `myna-hud-host`) registers as soon as the daemon appears and unregisters if it gives up; the HUD also registers itself. Notifications replace one id in place; unchanged non-error states are suppressed (Plasma rejects rapid duplicate `Notify` with `ExcessNotificationGeneration`), and a refused `Notify` preserves the existing id so `Hidden` still closes it.

## Focus, leases, and X11/repeat quirks

The controller acquires a target before capture, refuses known secure fields, starts capture on activation, and finalizes on release or focus loss (discarding buffered text on loss). One select loop drains all events including post-session ones so focus loss always precedes queued writes; a refused write ends the utterance and reports loss rather than clean insertion.

- **Global engine lease** - `SetGlobalEngine` is not durable (GNOME Shell re-applies its input source on IBus restart; users may switch mid-dictation, which sends only `FocusOut`). `IbusTarget` checks `GetGlobalEngine` after acquire settle, before every `commit`, and at `release`: another engine mid-dictation/release ends the lease as `FocusLost` without restoring; at acquire only, it reclaims once (recording the displaced engine to restore). It polls `GetGlobalEngine` rather than subscribing to `GlobalEngineChanged` because ibus-daemon <1.5.31 (Noble ships 1.5.29) broadcasts from well-known name `org.freedesktop.IBus`, which panics `zbus` 5.18's connection task if any match rule is registered (`the_injector_outlives_the_daemons_broadcasts` pins this; never add a signal stream or property-caching proxy on the injector connection).
- **X11 key-grab focus blips** - Global grabs send `FocusOutId(field) -> FocusInId(fake) -> FocusOutId(fake) -> FocusInId(field)`. If an activation arrives within `ACTIVATION_WINDOW` (500 ms) of `FocusOut`, returning to the same context within `FOCUS_BLIP_GRACE` (1 s from `FocusOut` or last activation) restores the lease; focusing another context loses it immediately. Pre-activation writes buffer while the loop reads `Toggle`; post-activation writes wait for focus. Held-key repeats extend the grace via `Injector::activation` directly from the D-Bus/socket thread (bypassing a potentially blocked controller).
- **Held-shortcut repeat filter** - GNOME and Xfce re-run custom shortcut commands on key repeat (Plasma does not). `ControlTrigger` drops repeats by rhythm: a poke within `REPEAT_QUIET` (800 ms) followed by another within `REPEAT_FOLLOW` (200 ms) starts a repeat stream, dropping subsequent pokes within `REPEAT_FOLLOW`; a lone poke delivers 200 ms late.
- **First-login unnamed focus (ibus 1.5.29)** - `ibus-daemon` caches `FocusId`/`ActiveSurroundingText` asynchronously on first engine creation, so the first press starts with plain `FocusIn` (1.5.34 re-sends `FocusInId`; 1.5.29 does not). Before any write, an unnamed focus that leaves or becomes fake transitions to `Left` and binds the next field within `FOCUS_BLIP_GRACE`. The engine interface disables per-call zbus task spawning to preserve focus ordering, and registers factory/engine on the connection builder so early `CreateEngine` calls are never dropped.
- **Surrounding text & secure fields** - `ActiveSurroundingText` keeps only the char before cursor/selection (never logged) to prepend a space on first commit when needed (not at line start, after opener, before closing punctuation, or next to CJK/Thai). Secure fields (purpose `PASSWORD`/`PIN` or hint `HIDDEN_TEXT`; `PRIVATE` alone is allowed for private browser windows) are refused at acquire, commit, and preedit. Backends reporting `secure_field_detection: Unknown` are dictated into (`dictates_into`, decision D4).
- **Preedit & coalescing** - Adjacent commits may coalesce (preserving backend whitespace). On commit, `IbusTarget::write` emits `CommitText` *before* `HidePreeditText` so wlroots `input-method-v2` does not drop the commit on a serial advance (GTK/Qt/XIM still need the trailing hide). The `WHOLE` preedit attribute is omitted for unnamed contexts and `gnome-shell` to avoid a libibus 1.5.33/1.5.34 floating-list heap corruption crash in GJS (#18, fixed in 1.5.35).
- **Plasma Wayland upstream gaps** - KWin bridges Qt text-input-v2 / GTK4 text-input-v3 to `ibus-ui-gtk3 --enable-wayland-im`. `myna-stt` sets layout `default` so the user's keyboard layout stays active. Unworkaroundable upstream gaps: Konsole sends no surrounding text; KTextEditor reports its own preedit as surrounding text; exiting a registered IBus component unsets the global engine in `ibus-daemon` (can crash the panel mid-`GlobalEngineChanged`, KWin restarts it - another reason `the_ibus_backend_conforms` uses a private daemon).

## Daemon self-restart, faults, quality, warnings, sounds, and captions

- **Share-loss restart (snapd#2175592)** - Component installs/removals or disconnects can renumber `backend` plug mounts and detach shares from a running daemon. `backend::lost` polls every 2 s; if a previously populated share disappears or becomes empty for 5 s, the controller exits `RunEnd::Retired` (non-zero for `Restart=on-failure`) from Idle 3 s after the last dictation (keeping under systemd's 5-in-10s start limit). `/proc/self/mountinfo` is silently denied by snapd's profile.
- **Mid-utterance capture fault** - On `CaptureLost`, the controller moves the indicator to finishing, inserts salvaged `Done` text silently, and lets the terminal `Error` show the failure.
- **Auto-stop & input quality** - Toggle mode ends after `silence-timeout` of no sustained voice (`AutoStop`, plus trigger-parity resync). Speech-band SNR <10 dB raises a recoverable "Background noise is high" notice (published as `InputSnr`).
- **Backend warnings** - First `Warning` per utterance surfaces as a completion notice (after focus-lost/no-speech, before noise) once per `warning_code` per daemon lifetime, and updates `BackendWarning` for Diagnostics.
- **Component features** - The 15 s `engines::scan` also publishes `Features` (`myna_core::features`): what every connected speech model says it does (`timestamps`, `keywords`, the serving `version`; `answered: false` when it did not answer) and whether a speaker identification provider is connected. Diagnostics judges drift on these, never on version strings.
- **Session sounds** - `sound::Chiming` wraps the indicator so cues match HUD state (Start on press, Stop once at `Finalizing`/end, Error on critical errors). Seven K-weighted loudness-matched sets (`myna`, `tine` default, `hum`, `marimba`, `drop`, `radio`, `koto`; synthesized by `dev/synth_cues.py`) play Ogg Vorbis over native PipeWire (`pipewire` plug suffices; no `audio-playback` needed). `PreviewSounds` plays a set 500 ms apart and refuses while dictating or already previewing. The microphone hears the start cue, so `sound::quiet::Quiet` replaces the capture chunks from the press until the player's output returns plus 200 ms with silence of the same length (the timeline is unchanged, the models see no chime; SenseVoice tagged whole spans BGM). A first word begun inside that window loses up to its first 200 ms past the cue's end.
- **Live captions** - `captions::serve` runs outside the controller (one task per enabled captions graph, `CaptionSessions`, retrying on failure/source loss) and publishes `Captions` JSON for `myna-captions` (`myna.captions`).

## Why an input method, not emulated input

Synthetic keycode injection (libei/`RemoteDesktop`, `wtype`, `ydotool`) fails dictation structurally: keycodes depend on receiver XKB layouts and race layout switches; synthetic modifiers race physical modifiers (turning text into shortcuts); every keystroke traverses app key-handling/autocomplete/IME composition; keycodes lack provisional preedit (forcing lossy backspaces); and delivery is unscoped if focus moves. IBus (`input-method-v2` on wlroots) delivers atomic, layout-independent UTF-8 commits with preedit and scoped routing. Until a cross-desktop text-commit portal exists, `Injector` is the portability boundary and IBus is the shipping backend.


# Important

- Never inject unstable hypotheses with `CommitText`.
- Never inject into a known secure field or after focus has moved.
- Implement `ibus-daemon` engine properties as D-Bus properties and verify against real introspection (`gdbus introspect --address "$(ibus address)"` on `ibus-engine-simple`): the daemon discards error replies silently.
- Never let the indicator or HUD take keyboard focus.
- Keep activation, injection, and indication behind mockable traits.
- Treat source and tests in `myna-desktop` as authoritative for IBus serialization details.
