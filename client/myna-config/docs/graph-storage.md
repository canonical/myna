# Custom setup storage

## Decision

Move user-edited graph definitions to a versioned configuration file in a
separate, coordinated storage change. Keep ordinary preferences (including the
active setup, enabled captions and shared speech model) in GSettings. Do not
change persistence as part of the step-option renderer refactor: every existing
edit must retain its current immediate-apply behavior.

UD142's "Why these decisions" says: "A file becomes worth it only when users
can arrange their own steps." Settings now supports that, so its criterion is
met. A file makes custom setups inspectable, independently backed up and
shareable, rather than an opaque JSON string in the desktop settings database.
This is a usability and ownership decision, not a claim that GSettings cannot
store JSON or that the current document lacks a version.

## Current contract

- The single `graphs` key holds a versioned JSON document, currently version 2
  with nodes and links. There is no separate topology key or file backend.
- `myna-settings/src/graphs.rs` reads through `myna-graphs::graph_store`'s pure
  migration chain, including v1 to v2 in memory. Reading never writes. Unset or
  invalid documents fall back to shipped presets; an opaque newer document
  reads as no setups in the daemon and shows a newer-Myna notice in Settings.
- Every edit writes v2 and refuses to replace a newer document. The document
  and active setup are written together using a delayed GSettings batch;
  readers watch `change-event`. Activating an existing v2 setup changes only
  the separate active key; activating a v1 setup persists its migration.
- Step parameters omit defaults; language-table edits are diffs. Secrets stay
  in the desktop keyring. Changing the storage medium must preserve all three.

## Follow-up requirements

1. Agree one user-owned configuration location that both the unconfined Settings
   app and confined daemon can access. Validate snap access and migration before
   choosing a path; do not assume their XDG configuration homes are shared.
2. Reuse the versioned graph codec, not a second graph representation. Read and
   validate before replacing the live graph; retain unknown/newer documents and
   report errors rather than overwriting them with presets.
3. Migrate an existing GSettings document once, retaining a recoverable original.
   Define downgrade behavior explicitly so an older daemon cannot silently run
   stale setups. Keep stable setup IDs and validate preference references.
4. Implement atomic replacement, restrictive permissions, crash recovery,
   change notification and concurrent-writer conflict handling. Reconcile file
   updates with the separate active-setup preference before notifying consumers.
5. Prove immediate edits, restart persistence, import/export, malformed/newer
   versions, interrupted migration and confined-daemon reads. Only then retire
   graph-definition writes to GSettings.

## Renderer boundary

The shared descriptor schema lives in `myna-graphs/src/step_options.rs`
(`Kind` and `OptionSpec`). Standard boolean, choice, bounded number, multiline
text and provider-model choices use the same generic Settings renderer.
`Kind::Custom` with a `widget` identifier is an explicit escape hatch for a
host-registered editor, not a request to load provider code. Unknown kinds and
unregistered widgets are omitted without deleting their stored params.
Custom editors use the same validated immediate-apply callback as standard
controls; they own their keyboard traversal and narrow layout. No existing
step requires a new custom registration.

`step_options_ui/mod.rs` owns page lifetime, storage, search and redraws;
`renderer.rs` dispatches standard bodies, `table.rs` renders descriptor columns,
`command_output.rs` edits readable command cells, and `focus.rs` restores the
caret and viewport. `graphs_ui/mod.rs` owns the setups page, with focused card,
chip, trigger, source, output and model modules. These boundaries preserve the
existing controls rather than introducing per-step pages. The `mod.rs` layout
also follows the workspace's `self_named_module_files` rule.

The setup-editor decision calls for removing the Advanced chain cards in a
separate UX change. This refactor preserves the current editing surfaces and
their public module facade; it does not pre-empt that approved design.
