# Preface

How dictated text goes through a processing chain on its way to the field: the step model, the solver, the daemon's pipeline and what it publishes. Read it before changing `myna_core::text`, `myna_core::text_wire`, `myna_core::chains`, `myna_core::history`, `myna-desktop`'s `process/` and `hold.rs`, or the `myna-text` provider.

Read the top-level `.kb/agents.md` file before continuing below.

# Important

- The client knows no step by name. A step is a task string; what can run it comes only from what providers declare (`capabilities` over `myna-text-v1`). Adding a step or a model is a provider change, never a client one. Only a new `Class` is a client change.
- A model's answer is checked by the step's class, never trusted by model: `edit` (ConservativeEdit: only drops, recases, repunctuates; never a lone negation, never more than half the words), `format` (may write digits, symbols and new lines, never a new word; the injector types new lines into a terminal as spaces), `translate` and `transcode` (a plausible length). A failed, late or unchecked step passes its input on: processing never loses a dictation.
- Never log a word of dictated text or of a model's answer: counts and kinds only. A provider's refusal may quote the text and is not logged.
- `DraftText` and `DraftTail` are the only bus properties that carry dictated text, and only while a chain holds it back.

# Architecture

## Steps and routing

`myna_core::text`: an `Implementation` is a task, a `Class`, the `Tongue` (language and optional script) it takes and makes, whether it is installed, its latency and quality. A chain `Step` is a task and, for translate and transcode, a target (`to`). `solve` routes each step from the type the previous one left: an edit or format runs on an implementation of its task that takes the text, a translate or transcode step reaches its target through its task's implementations, and any transcoder may be inserted to give a model the script it takes. Cost order: downloads, model hops, converter hops, latency, lost quality. Settings and the daemon share this one solver.

`language::dictated` is the type of the dictation: unset reads as English, Chinese is script `mixed` until converted, since speech models write either script.

## Settings

`chains` (`a(ssa(sba{ss}))`: id, name, steps of task, on, params) and `active-chain` (`s`, empty for none) are written together in one apply (`Processing::write`), and the settings watch listens to `change-event`, so a chain edit is one wake. `processing-history` (`b`, off) turns the record on. None of the three has a generic row in Myna Settings (`chains::KEYS`).

## Myna Settings

The Processing tab edits the store directly and follows it (`change-event`) and the daemon's `TextModels` (`text_models.rs`). The UI is about steps, never snaps or providers (the design is against the ideas in the UD142 spec): the tab lists chains only. The record is the last group of General (`past_dictations_ui.rs`), each dictation with a copy button. While an add-on installs, its rows show the percentage of the download snapd is running (`text_install::download_percent`, polled from snapd's changes for both install paths); each download counts from 0, since snapd sizes the next only when it starts.

What can be offered is `addons::merged`: what each provider serves, then, for add-ons none serves, the shipped catalog (`data/addons.json`), which has the same shape and is generated with the translatable strings from each text snap's `models/` and `builtin/` by `dev/sync-components.py --catalog --labels` (checked by `lint-snaps`). It also fills a heading or example an older provider lacks. It is data only and stands in until the store can be searched for add-ons; `text::CURATED` is the list of snaps Settings installs and removes. A task declares a `category` from `chain_view::CATEGORIES` (anything else is "Other") and a before and after example; `myna-text`'s tests check each rule's example against the rule.

The chain editor is split so designs can be tried side by side: `chain_edit.rs` (GTK-free) says what a step shows and applies every change (`Edit`, `Install`); `chain_editor_ui.rs` is the page around it and writes the changes; a view only draws the steps (`chain_list_view.rs`). `MYNA_CONFIG_EDITOR=list|sentences` picks the view, `list` for anything else. It is a developer's switch while the design is open: the losing view and the switch are removed before release.

`chain_view` routes each chain through `text::solve` from `language::dictated` of the `language` key, so a step reads as ready, needing a download, already done, unknown or unreachable. The Add Step page (`add_step_ui.rs`) lists every step, so its explanation can always be read, grouped by heading and searchable. A step can be added where it would change the text now or after a download without stopping or rerouting a step that already does, at the latest such place (`offers`); ready ones come first. One that cannot is greyed last in its heading, saying "Already added" (the chain has it, even switched off) or "No effect here". A target list holds only targets that do something where the step stands (`targets_at`); a new step starts at an installed target, else the desktop's language, else a common one. A step whose add-on is not installed has an Install button naming the add-on; otherwise the row adds it, and a model still to download is installed from the step's row in the editor.

Manage Add-ons (`addons_ui.rs`, reached from the Processing tab and from Add Step) removes a whole add-on or one downloaded model over snapd's REST as the user, asking first, by chain name, only when a chain would stop running (`addons::used_by`). Below the installed ones it lists the catalog's other add-ons under Available, each installable there without a model, whatever the open chain can use.

Settings calls `ScanTextModels` when the tab opens and whenever the window regains focus, since the daemon otherwise asks its providers only at a press, and a provider snapd refreshed since would show stale. Installing (`text_install.rs`) costs one prompt: components of a snap that is installed and connected over snapd's REST as the user; anything else one root set-up. Both end in a daemon restart unless it is dictating, because only a daemon started after a connection mounts it, and a component install sets the provider's security profiles up again, which can unmount every share, the speech backend's included, from a running daemon (snapd#2175592). The daemon also replaces itself then (`.kb/desktop-integration.md`), which covers the command line and a provider snapd refreshes, and a dictation Settings would not interrupt; Settings still restarts it, since the daemon's own way takes some 10 s, in which a press is lost. With the snapd bug fixed, only a new connection needs it. A step whose providers have `network` connected says they can reach the internet.

## The daemon

`process::providers` finds the text providers on the speech backend's plug (`MYNA_ROLE=text` in `provider.env`, snap on `CURATED`), asks each for its capabilities and turns every model into one implementation per language it reads and target it writes, one that is not installed too: the solver ranks it last and the pipeline runs only steps whose route is installed. `process::pipeline::Pipeline` rescans at every press in the background, and on `ScanTextModels`, warms the active chain's models, and routes each piece afresh, so an installed model is used from the next dictation without a restart. A step runs all its models within `STEP_BUDGET`, all or nothing.

`hold.rs`: while the processor holds (the chain has a step on), the controller keeps text out of the field until settled, everything but the last finished sentence and the one being said, processes it and types it; the rest at the end, also after a failure, dropped only on a cancel. The draft view shows held text instead of the preedit. Without a chain nothing changes: text streams as heard.

The bus publishes `ActiveChain` (writable: writes the store, which stays the source of truth; an unknown id is `InvalidArgs`), `TextModels` (JSON, one `text_wire::Served` per connected provider: its snap, its models with those not installed, its tasks) and the draft. The record (`history::path`, beside the store, mode 600, entries older than `history::KEEP_DAYS` = 30 dropped on each append) gets one entry per dictation, with or without a chain, however many pieces it was typed in, held text a lost field or a cancel never received kept as heard.

## The provider

`myna-text` is the daemon the text-model snaps run, sharing only `myna_core::text_wire` with the client. It scans each `--models` directory for `myna-text-model.json`: the model's `Capability` as the daemon sees it, plus `kind` and the keys that kind reads. So a model is declared once, and a manifest shipped in the snap base (OpenCC's) is no different from a component's. `--catalog` names the snap's own copy of every component's manifest and its `tasks.json` (each task's English label and description): `capabilities` then also lists the models not installed, each with the component that `install`s it, and the tasks, so the provider is the one source of what it could serve. Kinds: `format` (the English rules of `rule`: numbers as digits, email and web addresses, spoken layout, emoji; each sees one piece, so a phrase split across pieces stays as spoken; they ship in the base), `opencc` (`text.script`, dictionaries built in, target from `to`), `disfluency-tagger` (`text.cleanup`: the English stutter and pause rule, then the MiniLM tagger on ONNX Runtime, loaded from `ORT_DYLIB_PATH`), `bergamot` (`text.translate`, a running `myna-bergamot` child, `MYNA_BERGAMOT` to override it). Models load on the first `warm` or `run` and stay loaded while their manifest is unchanged; a failure is a refusal, never a crash. `MYNA_TAGGER_MODEL` and `MYNA_BERGAMOT_MODEL` run the real models in `tests/real_models.rs` (on chug: the installed snaps' component directories).

Spoken punctuation is only what a speech model cannot guess: new lines, quotes, brackets, semicolons and colons. Commas and sentence ends are the model's: a spoken one fought the marks the model had already written, and every fix was another word list. Commands go first in a chain (Add Step puts the Spoken Commands heading at the top), since a tidy ahead of them takes "new line new line" for a stutter. A command that opens a held piece cannot join text already typed.

