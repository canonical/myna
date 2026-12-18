# Provider model-management RPC (rpc_version 1)

Status: implemented by `myna-parakeet`; Myna Settings is the first client.
This is the contract the Settings UI implements against. The server-side
state machine is in `server/src/myna/server/models.py`, the polkit check in
`server/src/myna/server/polkit.py`.

A model is a snap component. An image seeds the snap without the weights, and
the server starts anyway: it serves the existing session contract and this
request/reply protocol on the same `inference-provider` socket. Installing or
removing a model over it is an explicit user request. The server installs
nothing at boot or on the first session; outside seeding, the snap's install
hook fetches the engine's model.

The snap starts the engine script directly rather than through `modelctl run`:
`modelctl run` waits for the active model's components and loads the engine
environment from the model manifest, so it cannot bring up a fresh install.
The server starts with the component path as `MODEL_DIR` even when it is
absent, and a later session loads the weights once the component is installed.

The design's names map to the wire names: `ListModels` is `models.list`,
`InstallModel` is `models.install`, `RemoveModel` is `models.remove`, and
`Status` is `models.status`.

## Transport and framing

- WebSocket over the provider's Unix socket (`provider.env`'s `UNIX_SOCKET` in
  the `inference-provider` share), the same socket and framing as the session
  protocol.
- One JSON object per text frame. Binary frames are not used.
- The server speaks first with the existing `session.created` greeting. It
  carries an additive `rpc_versions: ["1"]` field when the provider serves
  this RPC; clients that do not know it ignore it.
- The client's first frame selects the connection's dialect:
  - `session.start` / `session.update` / `capabilities.query`: the existing
    session or discovery paths, unchanged.
  - `models.list`, `models.status`, `models.install`, `models.remove`: this
    RPC. The connection stays open and serves further requests until the
    client closes it. A model-management connection is not a session; sending
    `session.start` on it is an `unknown_request`.
- The server never sends unsolicited updates. `models.status` is safe to poll
  (it only reads in-memory state and stats the component directory). A client
  that wants progress polls; there is no progress percentage in v1.

## Server state

The model state file is `$SNAP_COMMON/model-state.json`, outside the
client-writable `$SNAP_COMMON/share/provider` share. Both engine scripts pass
it explicitly with `--model-state`; if the option is omitted, the server
defaults to `$SNAP_COMMON/model-state.json` when `SNAP_COMMON` is set, and
only falls back beside the socket outside a snap. The file is written through
an unpredictable `O_EXCL|O_NOFOLLOW` temporary and `os.replace`, so a symlink
placed in the share cannot redirect the root server's write; `provider.env`
uses the same write. The state file is mode 0600.

## Versioning

- `rpc_version` is a string, currently `"1"`. Requests may omit it (treated as
  `"1"` for early clients); replies always carry `"rpc_version": "1"`.
- Within version 1, new optional fields and new message types are additive:
  clients ignore unknown fields and unknown reply types.
- A breaking change (removing or re-meaning a field or message) bumps the
  version. A server that cannot serve the requested version replies
  `provider.error` with code `unsupported_rpc_version` and does not guess.
- The session protocol's `protocol_version` is a separate contract; the two
  version independently.
- `progress` is reserved for a future additive field (see
  [Progress](#progress)).

## Messages

### `models.list`

The catalog: every model component of this snap, its static metadata and its
current state. Unprivileged.

```json
{"type": "models.list", "rpc_version": "1"}
```

Reply:

```json
{
  "type": "models",
  "rpc_version": "1",
  "data": {
    "models": [
      {
        "id": "model-parakeet-int8",
        "model": "parakeet-tdt-0.6b-v3",
        "name": "Parakeet TDT 0.6B v3 (int8)",
        "description": "NVIDIA Parakeet TDT 0.6B v3 (multilingual, 25 languages, punctuation), int8 ONNX for CPUs.",
        "installed": false,
        "state": "absent",
        "size": "812 MB",
        "download_size": "~700 MB",
        "active": true,
        "error": null,
        "error_code": null
      }
    ]
  }
}
```

Fields:

| field | type | meaning |
| --- | --- | --- |
| `id` | string | The snap component name. This is the only value accepted by install/remove; it is never a snap name or a path. |
| `model` | string or null | The model identifier (for display and compatibility). |
| `name` | string | Short human name. |
| `description` | string | One-line human description. |
| `installed` | boolean | Whether the component directory exists right now. |
| `state` | string | See [States](#states). |
| `size` | string or null | Installed size, human-formatted (`812 MB`). |
| `download_size` | string or null | Approximate download size for the notice (`~700 MB`); not a counter. |
| `active` | boolean | The component this server was started to serve. Other installed models can also be listed. |
| `error` | string or null | The last failure's message; non-null only with `state: "error"`. |
| `error_code` | string or null | The typed failure; see [Async error codes](#async-error-codes). |

### `models.status`

The live state, without the static metadata. This is the polling call.
Unprivileged.

```json
{"type": "models.status", "rpc_version": "1", "id": "model-parakeet-int8"}
```

`id` is optional; without it the reply lists every model. Reply:

```json
{
  "type": "models.status",
  "rpc_version": "1",
  "data": {
    "models": [
      {
        "id": "model-parakeet-int8",
        "installed": false,
        "state": "downloading",
        "active": true,
        "error": null,
        "error_code": null
      }
    ]
  }
}
```

An unknown `id` is a `provider.error` with `unknown_model`. Every call
re-checks the component directory, so a component installed out of band (for
example `snap install --dangerous <snap>+<component>.comp` while the server is
running) flips to `ready` on the next poll, with no restart.

### `models.install`

Ask to install one model component.

```json
{"type": "models.install", "rpc_version": "1", "id": "model-parakeet-int8"}
```

The server validates the id against the snap's own model manifest, checks
polkit for the connecting process, and only then starts the install and
records state. The reply is sent after authorization, before the download
completes:

```json
{
  "type": "model.accepted",
  "rpc_version": "1",
  "data": {"id": "model-parakeet-int8", "state": "downloading", "installed": false}
}
```

Then poll `models.status`. The state becomes `downloading`, then `installing`
while the freshly installed component becomes visible, then `ready`; a failure
becomes `error` with `error`/`error_code`. The install itself runs in the
background; `snapctl install +<component>` blocks on snapd's change and its
output is not a progress meter.

Idempotency:

These replies are evaluated in flow order: the running-operation and
reservation checks come before the unprivileged no-op cases, so while another
operation or authorization is in flight a request can get `busy` even when
the model is already `ready` or `absent`.

- The model is already `ready`: `model.accepted` with `state: "ready"` and no
  new snapd change, no polkit prompt and no state-file write (this also covers
  a component installed out of band).
- The same model is already `downloading`/`installing`: `model.accepted` with
  the current state; no second change and no new prompt.
- A different model is downloading/installing/removing, this model is being
  removed, another authorization/operation is already in flight globally, or
  another request from the same peer process is in flight: `provider.error`
  with `busy`. There is no queue. At most one authorization prompt/operation
  runs at a time across all peers and connections, and the same peer
  (captured pid/uid/start-time snapshot, even on another connection) also has
  its own reservation; a concurrent request is rejected before prompting so
  polkit admin prompts never stack.

### `models.remove`

Ask to remove one installed model component.

```json
{"type": "models.remove", "rpc_version": "1", "id": "model-parakeet-int8"}
```

Same authorization and reply shape as `models.install`:

```json
{
  "type": "model.accepted",
  "rpc_version": "1",
  "data": {"id": "model-parakeet-int8", "state": "removing", "installed": true}
}
```

The state becomes `removing`, then `absent`; a failure becomes `error`. A
failed removal leaves the component installed and the state stays `error` with
`error_code: "remove_failed"` until the user retries (the model is still
there, but the operation did fail; this is the one case where an installed
component does not report `ready`). The model is already `absent`:
`model.accepted` with `state: "absent"`, no polkit prompt, no snapd change and
no state-file write. A removal while an install (of any model) is running, any
other authorization/operation is in flight globally or from the same peer, or
a repeat removal of a model already being removed, is `busy` or the accepted
repeat respectively, exactly as for install. Removing the model the server
has loaded does not unload the
in-memory copy; the next load after an unload or restart reports
`model_not_installed` until it is reinstalled. The Settings UI should not
offer removal during dictation.

## States

| state | `installed` | meaning | next |
| --- | --- | --- | --- |
| `absent` | false | The component is not installed. | `downloading` on install. |
| `downloading` | false | snapd is fetching/installing the component; indeterminate. | `installing`, or `error`. |
| `installing` | false | `snapctl` returned; waiting for the component to become visible. | `ready`, or `error` (`not_visible`). |
| `removing` | true | snapd is removing the component. | `absent`, or `error`. |
| `ready` | true | The component is installed and visible. | `removing` on remove. |
| `error` | depends | The last operation failed; `error` and `error_code` say why. | `downloading` on retry, `ready` if the component is now present, `absent` on a successful remove. |

The server re-checks `installed` on every `models.list`/`models.status`. If
the component is present, the state reports `ready` even if the remembered
state was `absent` or a failed install; this is how an out-of-band `.comp`
install is noticed. A component that disappears out of band reports `absent`.

## Immediate error codes (`provider.error`)

These are replies to a request that could not be accepted. The `message` is
human-readable and may change; `code` is the stable contract. `id` is included
when it names the request's model.

| code | meaning |
| --- | --- |
| `invalid_request` | Malformed frame or field (missing/non-string `id`, bad `rpc_version`). |
| `unsupported_rpc_version` | The requested `rpc_version` is not served. |
| `unknown_request` | The `type` is not a model-management request. |
| `unknown_model` | The id is not a model component of this snap (includes snap names, paths and other components). |
| `busy` | Another model operation is in progress, or another authorization/request is in flight globally or from this peer. |
| `unauthorized` | polkit denied the user. |
| `cancelled` | The user dismissed the polkit prompt, it timed out, the client disconnected/cancelled during authorization, or the server is shutting down. |
| `authorization_required` | Interaction is needed but was not allowed (reserved; v1 asks with interaction). |
| `authorization_unavailable` | The peer credentials or process start time could not be captured, or polkit/the system bus is unavailable; the server fails closed. |
| `internal` | An unexpected server failure; the connection stays usable. |

## Async error codes (`error_code` in the model state)

These accompany `state: "error"` in `models.list`/`models.status`.

| `error_code` | meaning |
| --- | --- |
| `unasserted_snap` | The snap is not from the store (a `--dangerous` sideload), so snapd refuses to fetch its components: `snapctl: internal error: cannot install components for a snap that is unknown to the store`. The user must install the component file directly or use a store build. |
| `install_failed` | snapctl/snapd failed to install; `error` is snapd's message. |
| `remove_failed` | snapctl/snapd failed to remove; `error` is snapd's message. |
| `not_visible` | snapctl succeeded but the component did not appear (or did not disappear) within the server's visibility window. |
| `interrupted` | The server restarted while an operation was running; the snapd change may have completed, so retry or poll. |
| `internal` | An unexpected failure while running the operation. |

A sideloaded snap cannot fetch store components. That is an expected case, not
a crash: the install returns `model.accepted`, the background operation sets
`state: "error"` with `error_code: "unasserted_snap"`, and `models.status`
keeps answering. The demo therefore simulates the store by installing a local
component file (see [Sideloading and the demo](#sideloading-and-the-demo)).

## Authorization

Installing and removing are privileged; listing and status are not.

Actions (defined in `parakeet-snap/polkit/polkit.myna.policy`, installed
by snapd's `polkit` interface from the snap's `meta/polkit/`):

- `com.canonical.myna.install-model`
- `com.canonical.myna.remove-model`

The snap declares the plug with `action-prefix: com.canonical.myna`; snapd
validates every action id in the policy file against that prefix. The policy's
defaults are `allow_any=no`, `allow_inactive=no`, `allow_active=auth_admin`, so
an active-session user gets the normal polkit admin prompt. The `polkit` plug
is deny-auto-connection: a sideload needs `snap connect
myna-parakeet:polkit`, and the image gadget (or a store declaration) must
connect it.

Flow for `models.install`/`models.remove`:

1. At connection acceptance (the start of the server's WebSocket handler,
   before the `session.created` greeting or any client frame) the server reads
   the peer's `SO_PEERCRED` from the accepted Unix socket: pid, uid, gid. It
   immediately snapshots the process start time from `/proc/<pid>/stat` field
   22, the same pairing polkit uses to keep a reused pid from inheriting an
   authorization. The credentials and start time are frozen in an immutable
   peer snapshot passed through to authorization; a later `/proc` change
   cannot alter the subject. The request cannot name a pid or uid; any such
   field is ignored. For privileged requests, missing credentials or a missing
   start time fail closed with `authorization_unavailable`; the unprivileged
   install-when-ready/remove-when-absent no-ops return `model.accepted` before
   authorization and do not need credentials.
2. It validates the model id. If a model operation is already running, a
   repeat of the same operation on the same model returns `model.accepted`
   with the current state and no new prompt or snapd change; any other
   operation while one is running gets `provider.error` `busy` immediately.
3. It then checks the global single authorization/operation reservation and
   the per-peer reservation keyed by the captured `(pid, uid, start_time)`
   snapshot. A concurrent request from any peer (including another model or
   another connection) gets `provider.error` `busy` immediately; there is no
   queue and no stacked auth prompt. Only when no running operation or
   reservation blocks it does it check the unprivileged idempotent/no-op
   cases: install when already `ready` and remove when already `absent` return
   `model.accepted` without prompting, without writing the state file, and
   with `models.status` unchanged. Before prompting for a request that still
   needs authorization, it reserves both the global and per-peer slots. Both
   reservations are cleared on every result, error, timeout, cancellation and
   disconnect path.
4. It calls `org.freedesktop.PolicyKit1.Authority.CheckAuthorization` on a
   dedicated per-request async D-Bus connection to the system bus, on the
   server's event loop (never the default executor shared with model loading).
   The call carries a `unix-process` subject (`pid` uint32, `start-time`
   uint64, `uid` int32), the action id, details `{"model": "<id>"}`, the
   `AllowUserInteraction` flag, and a unique per-call `cancellation_id`. The
   subject is the *peer*, not the root server; polkitd's authentication agent
   in the peer's session shows the prompt.
5. `is_authorized=true` accepts the request. `false` with
   `polkit.dismissed` is `cancelled`; `false` with `is_challenge` is
   `authorization_required`; any other `false` is `unauthorized`; a D-Bus,
   connection or peer-credential failure is `authorization_unavailable`. All
   denials fail closed and start nothing. State is written only after
   successful authorization, so while a prompt is pending `models.status`
   still reports `absent` or `ready` and the state file is untouched.
6. One overall `PolkitAuthorizer.timeout_s` deadline (default 120 s) covers
   both connecting and `CheckAuthorization`. If it expires while connecting,
   the server cancels the connect task with a bounded wait, closes the
   connection if the connect task completed with one despite the timeout, and
   returns `authorization_unavailable`. If it expires after connecting, the
   server cancels the pending check with a bounded wait, sends
   `CancelCheckAuthorization(cancellation_id)` on the same D-Bus connection
   (polkit scopes the cancellation id by the caller's unique bus name), waits
   for its reply for a short bounded grace (default 1 s), closes the
   connection with the same bounded grace, and returns `cancelled`. If the
   request task is cancelled or the server shuts down, it cancels the pending
   connect or check task, closes any connection the connect task produced or
   that was opened, shielded from repeated cancellation, and re-raises the
   cancellation. Server shutdown marks the control RPC closing so new control
   requests are rejected, cancels in-flight model request/authorization tasks
   and background operations and waits for them to finish, then closes the
   WebSocket server and waits for connection handlers to exit; it does not
   cancel the connection handler tasks directly.

The server runs as root and performs `snapctl install|remove +<component>`
after the check. That is the delegation: snapd sees a root caller, so the
server is the trusted delegate and must do the polkit check itself. It can
only act on the ids in its own shipped manifest, and only with the `+`
component syntax.

After authorization returns, the server re-checks that no other operation
started (busy) and that the peer is still connected before it starts anything:
the WebSocket must still be `OPEN`, its asyncio transport must not be closing,
and a duplicated descriptor (`TransportSocket` has no `recv`) gets a
non-blocking `MSG_PEEK`. EOF or an `OSError` is disconnected (`cancelled`,
with no state change); `EAGAIN` or pending data counts as connected. A
WebSocket close frame that is already buffered but not read yet looks like
pending data, so an authorization completing in that exact window can still
start the work; the next reply write then fails, and the client-side work in
#125 covers the UX for that case.

### Why a confined process cannot bypass it

- A confined app in another snap cannot run `snapctl install` for
  `myna-parakeet`'s components: snapd's `snapctl install` validates that the
  caller snap is the target snap (`overlord/hookstate/ctlcmd/helpers.go`,
  `validateSnapAndCompsNames`). The provider RPC plus polkit is that app's only
  path, and the server checks the kernel's peer credentials, which cannot be
  forged through the socket.
- The request cannot choose a different subject: pid, uid and start time are
  snapshotted from `SO_PEERCRED` and `/proc` at connection acceptance, not
  read from JSON or re-read at authorization time. The id cannot be a snap
  name or a path: it must be one of the manifest's component ids (lowercase
  component-name syntax, `+`-prefixed on argv, never a shell).
- The polkit action is installed by snapd from the snap's policy file and its
  id is validated against the plug's `action-prefix`; another snap cannot
  silently define `com.canonical.myna.*` without an admin installing it and
  the store reviewing the prefix (see residual risks).

Residual risks, stated rather than hidden:

- Any process in an active session that can connect to the provider socket can
  send `models.install`/`models.remove` and raise the polkit admin prompt;
  authorization still requires admin authentication. A global single
  authorization/operation reservation plus the per-peer reservation ensure
  prompts cannot stack across processes or connections. The prompt identifies
  the action and model detail but does not name the requesting application or
  process, so a user cannot tell which app asked.
- A process running inside the `myna-parakeet` snap (the server itself, or a
  user's `snap run --shell myna-parakeet.parakeet`) shares the snap's identity
  and can run `snapctl install` directly. That is the trusted installer's own
  identity, and it can only install the snap's own signed components; the
  polkit check is a consent gate for *other* apps and users, not a sandbox
  boundary against the machine's owner.
- A local admin can install a snap that declares the same `action-prefix` and
  shadows the action policy. Store review and the admin install are the
  mitigation; a snap's action prefix is trust-on-install.
- snapd's `polkit` interface installs policy files into
  `/usr/share/polkit-1/actions`. A stock Ubuntu Core base has that read-only;
  the Ubuntu Core Desktop image exposes it through the factory-writable
  overlay (`/usr/share/factory/writable/system-data/usr/share/polkit-1/actions`,
  per that project's provider-snap notes). Without that overlay the plug
  cannot connect and the RPC fails closed with `authorization_unavailable`.
- The `snapctl` ephemeral snap context waits up to 10 minutes for snapd's
  change (`overlord/hookstate/ctlcmd/helpers.go`). A slower download makes
  snapctl return an error while the snapd change may continue; the state
  reports `install_failed`, and a retry or a status poll after the change
  finishes shows `ready` once the component is visible.
- The pid/start-time read is racy, as snapd documents; the snapshot is taken
  at accept, and the race only affects expiring a permission after a process
  exits or its pid is reused between `SO_PEERCRED` and the `/proc` read, not
  which user is authorized. Cancelling on timeout is best-effort: if polkitd
  does not answer `CancelCheckAuthorization` within the bounded grace, the
  connection is closed anyway and the server returns `cancelled`.

## Progress

`snapctl` exposes no download percentage, and snapd's change progress is not
readable through it. v1 therefore has an indeterminate `downloading` state and
no `progress` field; the Settings UI shows an indeterminate progress indicator
and the `download_size` estimate from `models.list`.

Upstream request: `snapctl` should expose change progress (for example
`snapctl install --no-wait` returning a change id plus a progress query, or a
`progress` field on `is-ready`). snapd 2.78 has `--no-wait`; 2.76 does not, and
the ephemeral-context call blocks. The contract reserves `progress` for that
future additive field. Until then, do not derive a percentage from the
component's on-disk size: the mount appears whole, not as bytes arrive.

## Sideloading and the demo

A `snap install --dangerous` build is unasserted. snapd cannot fetch its
components from the store, so `snapctl install +<component>` fails with
`snapctl: internal error: cannot install components for a snap that is unknown
to the store`. The RPC reports that as `state: "error"`,
`error_code: "unasserted_snap"` and a message telling the user to install the
component file directly; it does not crash or hang, and `models.status` keeps
answering.

Sideloading a snap revision drops its components: all components return to
available. The demo therefore:

1. installs the snap (`snap install --dangerous myna-parakeet_*.snap`),
2. connects the plugs (`hardware-observe`, `polkit`, ...),
3. installs the component file *after* the snap
   (`snap install --dangerous myna-parakeet+model-parakeet-int8.comp`), and
4. does not re-sideload the snap afterwards.

The running server notices step 3 on the next `models.status` poll and reports
`ready`, without a restart. `models.install` on the now-installed component is
also idempotent: it returns `model.accepted` with `state: "ready"`, runs no
snapctl, asks no polkit prompt and writes no state. `snapctl install` on an already-installed component is a success
(`already installed` on stderr, exit 0) for the store case, so the same
ready path is exercised either way.

## `snapctl` outside hooks on snapd 2.76

It works, through the ephemeral snap context. `snap-confine` reads the snap's
cookie from snapd and sets `SNAP_COOKIE` for non-hook apps
(`cmd/snap-confine/snap-confine.c`); `snapctl` sends it as the context id
(`cmd/snapctl/main.go`); the daemon resolves it to an ephemeral context
(`overlord/hookstate/hookmgr.go`, `ephemeralContext`); and `snapctl install`
creates and waits on a `snapctl-install` change for an ephemeral context
(`overlord/hookstate/ctlcmd/helpers.go`, `runSnapManagementCommand`). The
caller snap is still restricted to its own components. Verified on a store
build of `myna-parakeet` (rev 30) on snapd 2.76.3: the call downloads the
729 MB int8 component in about 15 seconds. The only blocker for local builds
is the unasserted provenance above.
