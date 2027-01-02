# Preface

Read this before changing the Myna Settings and dictation end-to-end tests.

Read the top-level `.kb/agents.md` file before continuing below.

# Overview

A suite runs on the host: `run-suite.sh` restores the LXD snapshot it
declares, pushes the binaries and `tools/` into the VM, and the suite calls
`shot` (the app driven by `shot-driver.py` steps) and asserts with `assert_on`
inside the VM. CI runs the same `make e2e` per series, desktop and shard
(`.github/workflows/e2e.yml`; which of them when: `.kb/ci-tiers.md`); the suites are desktop-aware, and the places
the desktops legitimately differ (`assert_shortcut_bound`,
`assert_input_method_up`, the `shot` display) are helpers in `suites/lib.sh`.

The desktop is an axis, `E2E_DESKTOP=gnome|xubuntu|kde` (`--desktop` on
the scripts). Its cloud-init is `vm/user-data.common` merged with
`vm/user-data.<desktop>` by `lib.sh`; session readiness (`session_up`) and
the display environment `on_vm` hands out are per desktop. Xubuntu is Xfce on
X11 (lightdm autologin). KDE is Kubuntu's Plasma 6 on Wayland (sddm autologin
into the `plasma` session, `kubuntu-desktop` without its application
Recommends); `on_vm` gives it `WAYLAND_DISPLAY=wayland-0`. Its `installed`
stage also makes IBus KWin's input method, as onboarding does (a bare Plasma
has none). `spectacle -b -n -f -o FILE` through `on_vm` photographs the real
session (KWin's ScreenShot2 is restricted to Spectacle's desktop entry).
Wayland gives no client a view of other windows, so the dictation helpers
ask KWin: a KWin script (`org.kde.kwin.Scripting.loadScript`) prints the
window list into the user journal (`kwin_windows`). KWin activates a window
launched through `on_vm` on map, and the Qt field app's own `activateWindow()`
moves between its windows, so `field_focus` only waits for the app to say so.
The Qt app reports `active` on each window's `ActivationChange`: its
`applicationStateChanged` can precede `activeWindow()`, which right after
login left the report stale with KWin's window active. Kate
needs a document named on its command line: session restore reopens it on
its Welcome page, which has no text field.

## A suite that did not run

It never reads as a pass. A suite whose `# requires:` variable is unset is
SKIPPED and fails the run; a run in which no suite ran fails too. The two
declared exceptions are listed in the job summary as not run: `# opt-in`
(`a11y-audit`, `charlie-evals`, `first-run-journey`, `soak`, `upgrade`,
`upgrade-state`, `upgrade-from-release`; run when named, or when their
`# requires:` variable is set: `e2e.yml` sets some for the nightly) and `# desktops: D...` (a
desktop outside the list; `gnome` for the suites that log GNOME in again for
its shell extension; a suite that only needs it for a
step guards `gnome_relogin` with `[ "$DESKTOP" = gnome ]` and runs everywhere,
as `file-output` does). Name every input a suite cannot run without in its
`# requires:` header, and never skip a case inside a suite because an input
is missing (`server/tests/test_e2e_runner.py` holds both).

CI supplies every `# requires:` input (`e2e.yml`): the tree's myna-config deb
per series (`myna-deb`, built with sbuild), the tree's myna-diarization snap
(the store publishes none), and from the backends' channel `myna-funasr`,
`myna-nemotron` and `myna-translation` with `zh.wav`
(`e2e-tests/ci-inputs.sh`, which a local run can use too). The `store-inputs` job
uploads one artifact a group (`store-funasr`, `store-nemotron`, `store-zh`,
`store-blobs`) and a shard downloads the groups its suites `# requires:`
(`tools/shard_inputs.py`) plus the blobs: nemotron alone is 767 MB for one
suite. The `backends` job
fails, so no suite runs, rather than test older backends where the commit's
should have published (`e2e-tests/ci-backends.sh`).

Settings is built the way the edge PPA's is: flavour `edge`
(`E2E_SNAP_FLAVOUR`, `client/myna-control/data/snap-channels`), so onboarding
and every Install a suite makes through Settings take `latest/edge/main`,
where main publishes the commit's snaps (on a pull request main's, with the
branch's builds sideloaded as above). A release tag's run builds flavour
`ppa`: the tag publishes to `latest/edge`, the release PPA's channel, and the
commit it tags already passed this CI as main. Every build here carries
`dev/version.sh`'s real version (`MYNA_VERSION_STRICT=1` fails a shallow
clone), since Settings compares its own with the myna snap's.

The `charlie-evals` suite (`# opt-in`, `# requires: E2E_CHARLIE_DIR`) plays
Charles' own recordings through the virtual microphone and judges the typed
text against their golden text (`server/.kb/charlie-evals.md`). The corpus is
private: `run-suite.sh` finds it at `$MYNA_CHARLIE_EVALS` or
`~/myna-charlie-evals` off GitHub Actions, and a run without it lists the
suite as not run.

## Shards

CI splits each desktop's suites over `E2E_SHARDS` (32) jobs, each importing the
provisioned image by itself, so a run takes about the longest shard (modelled
13.1 min; measured 14.9 to 16.6 min over the six sets of run 51499471847,
2026-12-24) rather than the sum; GNOME's suites alone are 213 min (`shard-times.tsv`). A suite names
its shard in a `# shard: N` header (1 to `E2E_SHARDS` in `run-suite.sh`) and
`run-suite.sh --shard N` runs those; a suite without one fails every shard, so
none falls between jobs. `tools/balance-shards.py --write` assigns the headers
from `shard-times.tsv` (seconds per suite and desktop, the `[timing] e2e suite
X` lines of a green Ready run); run it when suites are added or their times
move, and update the table from a fresh run. A shard job costs 283 s beyond its
suites (image pull 145 s, provision, lxd setup 35 s; the model's `SETUP_S` is 270).
`tools/test_shards.py` fails a shard modelled over 15 min. The myna-config binary is built once by the
`config-binary` job and handed to the shards, which launch no workshop.
Artifacts, inconclusive records and screenshots carry the shard in their
names (`e2e-<set>-<shard>`, with `-rN` on a repeated round).
A suite still running after `E2E_SUITE_TIMEOUT` (40 minutes) is stopped
and fails, so one hung step cannot run a shard into the job's timeout and
cancel the suites after it.
A branch that changes `vm/` has no published image for its hash: the `images`
job of `e2e.yml` (the `e2e-images.yml` workflow, `missing_only`) builds each
one once, beside the snap builds, and the shards import it. The shards start with
the images, pull their VM meanwhile, and wait for the `late` job's marker
(`ci-wait.sh`: one conditional request every 20 s, free while unchanged,
because polling the jobs list hits the rate limit), then
download the builds' artifacts (each download is bounded at 7 minutes and asked for once more: a stalled artifact-store read does not come back):
`ci-backends.sh` is run twice (`MODE=plan` for the channel, `MODE=build` in the
`backends-build` job), and `run-suite.sh` takes the builds through
`E2E_LATE_INPUTS` (`ci-late.sh`, which reads the disk) only before the first
suite that installs backends, running the `bare` and `# myna: store` suites
first.

## Screenshots

`shot` runs the app on the real display of an X11 desktop (Xubuntu: `shot.sh
--display real`, so a screenshot shows the panel, theme, pill and
notifications) and under its own Xvfb on GNOME and Plasma, whose Wayland
sessions xdotool cannot drive. There only the windows go to Xvfb: the app
keeps the session's `WAYLAND_DISPLAY`, which picks Plasma's profile and which
`ibus start --type kde-wayland` requires. A checkpoint is a fixed name,
`shot:shots/<suite>/<NN>-<checkpoint>.png`; the dictation suite takes its
pill checkpoints (listening, finishing, notice, error, with the backend held
still by SIGSTOP so `finalizing` lasts) with `checkpoint NAME` on Xubuntu
and Plasma. `run-suite.sh` moves them to `.run/artifacts/screenshots/<suite>/`; the
workflow uploads them as `screenshots-<desktop>-<release>-<shard>` (30 days), beside
the whole `.run/artifacts/` upload.

The `gallery` job (`e2e-report.yml`) of every E2E run puts all of them on one page and links it
from the run's summary: `screenshots.html` is uploaded unzipped, so GitHub
opens it in the browser. `tools/gallery.py` builds it on the viewer
`tools/gallery.html`: arrow keys flick through the screenshots and the
releases, space puts them side by side, d shows the difference. Beside each
it says what the test does, read from the suite by `tools/suite_notes.py`:
the opening comment and its numbered items, the `step` titles, the driver
steps before the shot and the assertions' descriptions. So write those for a
person who sees only the picture.

Ctrl+C there copies a reference to paste to an agent, such as
`screenshots-xubuntu-noble-3/setups/04-not-connected.png (run ID,
e2e-tests/suites/setups.sh:192)`: the first folder is the artifact, so
`gh run download ID -n screenshots-xubuntu-noble-3 -D DIR` leaves the file at
`DIR/setups/04-not-connected.png`. A step that fails leaves `00-failed`
among its suite's checkpoints. Look there before downloading an artifact.

The nightly `contact-sheet` job runs `tools/contact-sheet.py` on the Xubuntu
noble and the Kubuntu resolute sets, each against the last approved one: one self-contained HTML page, each
checkpoint current beside baseline, with NEW, MISSING, changed and same
badges (same = identical bytes; the panel clock makes most differ, so it is a
page to look at). "Approved" is the newest green scheduled or dispatched E2E
run on `main` that kept `screenshots-xubuntu-noble-*`. To re-baseline after an
intended UI change, merge it and dispatch E2E on `main` (`make ci-e2e` from
main, or the Actions tab); once that run is green it is the baseline. Tests
never assert pixels.

The `dictation` suite does not use `shot`. It runs `tools/field-app.py` (plain
and password entries that report themselves as JSON; GTK4, or Qt6 on Plasma,
whose apps reach KWin through text-input-v2 rather than v3) in the real
session, a speech clip looped on a virtual PipeWire speaker whose
loopback is the default microphone (`dictation` provisioning stage), and the
fake backend snap, so the transcript is scripted. Lost audio is not
asserted here: PipeWire hands a capture client each graph cycle (21 ms) once,
and a virtual runner's host stops the vCPUs for longer now and then, so the
loss is real but says nothing about the code; capture continuity belongs to
lab hardware (Testflinger). The daemon still ends a dictation that lost audio,
so a failed suite whose daemon logged `ctrl: capture lost` runs once more,
keeping the first attempt as `<suite>-lost-audio`.
A press on a model that loads cold is the likeliest to lose audio: the load
takes 15 to 20 s on a CI guest, the daemon sits in `loading` meanwhile, and
capture misses graph cycles beside it. The daemon notes a gap under 500 ms
(1 s in all) and goes on (`client/.kb/audio-capture.md`); it was a fault, and
the dictation ended before the state read `recording`. The suites that press a
real model still wait with `dictation_await_recording` as a stopgap, which
presses once more when the daemon ended the dictation anyway and logs it to
`out/press-retries.log`; `run-suite.sh` prints each as a `note:` line. Every suite's artifacts
carry `out/cpu-guest.log` and `cpu-host.log` (`tools/cpu-sample.sh`): busy,
steal, CPU pressure, unwritten memory, I/O pressure and disk KB read and
written a second, in the VM and on the host, `out/stall-guest.log`
(`tools/stall-probe.py`, a SCHED_FIFO 10 ms timer in the guest that logs every
wakeup 40 ms late: the host stopped the vCPUs; it logs nothing across a freeze that stops the
guest's clocks, which `suspend-resume` records in `out/clocks.log` instead) and `suite.log` (the suite's output
with UTC times). A suite that still fails after the retry is classified by
`tools/inconclusive.py` (`classified.txt`): when every FAIL line follows a daemon
"ms of audio was lost" line, nothing else failed, and each such loss has a probe
stall, a kernel `hrtimer: interrupt took` line or 5 % guest steal within 3 s, the
suite is INCONCLUSIVE - neither passed nor failed. Its job passes with a
`::warning::` and a summary line, the `inconclusive-<set>` artifact keeps the record,
and the `inconclusive` job of `e2e-report.yml` lists it and fails a nightly on main when one suite was
inconclusive three nights running, so a code regression that loses audio cannot
hide behind the host. A dictation FAIL that follows a starved guest (10 % steal for
2 s, or kswapd busy, in the minute before) stays a FAIL, and `classified.txt` gets a
`note: ` line with the numbers: CI guests are that starved on green runs too, so
24 of 40 injected genuine failures would have read as starved. Any other FAIL fails. CPU pressure alone is no evidence: our
own load causes it. PipeWire still
runs realtime to make such losses rarer: linger starts PipeWire before the login session, when RTKit grants nothing,
so the same stage puts `ubuntu` in the `pipewire` group, whose rlimits
PipeWire ships. The daemon is the store's
edge myna snap unless `E2E_MYNA_SNAP=PATH` names one built from the tree
(`make snap-myna`), which `run-suite.sh` installs over it in each run. It drives the daemon through
its D-Bus `Toggle` and reads `State`/`AudioPeak` from it; one case presses a
bound key through `tools/uinput-keys.py`, a virtual keyboard on the real seat
(the same on both desktops). `keys_start` and `field_focus` leave GNOME's initial
Overview, where a new window is not focused, by clearing the shell's `OverviewActive`
(`overview_leave`); a suite does not press Escape for it. Helpers are in
`tools/dictation-lib.sh`. On Xubuntu and Plasma it also runs the
`myna-hud-host` supervisor from the build (what the deb's autostart entry
runs) so the HUD pill exists; the VM has no deb. CI builds the tree's myna snap and passes it
as `E2E_MYNA_SNAP`, so the daemon and HUD under test are the tree's, not
edge's. Inference snaps are the commit's. CI's `backends` job
(`e2e-tests/ci-backends.sh`) waits for the `snaps.yml` run of the commit.
Main and tags publish (main to `latest/edge/main`), and it passes that
channel as `E2E_BACKEND_CHANNEL`. Nothing else publishes: on a pull request
from this repository it downloads each backend snap that run built (its
inputs, `dev/snap-inputs.py`, differ from main's; snaps.yml skips the others
and uploads every build as `snap-<name>-amd64`), keeps the snap and the
components the images or suites install (its `components` list), and hands
them to the e2e jobs as the `branch-backends` artifact, which set
`E2E_<NAME>_SNAP/COMP` (translation into `E2E_ZH_DIR`, piper as
`E2E_PIPER_DIR`); the rest come from `latest/edge/main`. A suite that sideloads a backend the branch did not build (`# requires: E2E_<NAME>_SNAP`) takes main's build from that channel itself (`store-input.sh`), so a branch that changes no backend still runs it. The job summary
names each backend "branch build <version>" or "main's rev N". A landing branch (`auto/land-*`) is
treated the same. A fork's pull request has no snaps run here and gets main's
with a notice. A snaps run that
failed fails the job, so no suite tests older backends in its place.
`run-suite.sh` then runs `snap refresh --channel=` on each backend the VM
has before the suites, so they test that channel's backends, not the daily
image's. No channel (no snaps run where nothing publishes, an upgrade run)
leaves the image's edge snaps, and a suite headed `# myna: store` never gets
the refresh. Locally, `E2E_BACKEND_CHANNEL=latest/edge/main make e2e` does
the same. `E2E_PARAKEET_SNAP` with `E2E_PARAKEET_COMP` (several `.comp`
files, space-separated) installs a build over the VM's Parakeet, likewise
Whisper, FunASR, Nemotron and IndicConformer when the VM has them. A
sideload keeps none of the store's components and snapd refuses a store
component on a sideloaded revision ("cannot install components for a snap
that is unknown to the store", snapd 2.78), so every component the VM had
must be among the `.comp` files, matched by the name each declares, or the
run fails. Connections survive the sideload; a plug the build adds gets the
store's grants (`STORE_GRANTS`: hardware-observe, system-observe), the only
difference between a store and a `--dangerous` install. A suite that
installs a backend fresh with `--dangerous` connects those itself.
`E2E_RUN_SUFFIX=-x` names the VM copy `<vm>-run-x` (default `-PID`), so concurrent runs on one host never delete each other's copy.

That setup (the tree's myna, the channel refresh, the backend sideloads)
is done once per snapshot, not per suite: when two or more suites of the
run start from one snapshot, the first boots a copy of it, sets it up and
stops it as `<vm>-prep<suffix>-<snapshot>/prepared`, and every suite from
that snapshot boots a copy-on-write copy of that (`[timing] e2e prepare
<snapshot>` in the log; its boot's journal is checked for AppArmor
denials like a suite's, in `artifacts/<tag>-prepare-<snapshot>/`). A lone
suite from a snapshot, `bare`, a `# myna: store` and a `# backends: store` suite set up in their
own copy as before. What stays in the suites: the deb (`apt-get install`
of the tree's deb with its dependencies is an assertion of each suite that
needs it, and on GNOME the login after it is the premise of `choices`,
`captions-overlay` and `backends`), the diarization sideload (one suite),
and everything `bare` and `upgrade` start from. Each suite's copy still
boots afresh, so a suite never sees another's state; it sees the builds
installed one boot earlier than before, as after a person's install and
next login.

The pill case (Xubuntu, Plasma) waits for the HUD to register with the daemon
(`hud_registered`) before dictating, since until then the daemon toasts
instead; it then asserts the host kind (`--host x11` or `layer-shell`), that
the pill is mapped, takes no input focus (an X11 notification-type window, a
layer surface on KWin's overlay layer) and sits bottom centre in the work
area, that the field app stays active, that no Myna toast was sent (a
`dbus-monitor` watch, with a positive control) and that the HUD's log has no
GTK critical. The suite ends by logging out: the host and HUD must go.

The `packaging-identity` suite (`# requires: E2E_MYNA_DEB`, all desktops) reads
the confined daemon's `Packaging` property, runs `myna.toggle` against it,
and has the desktop start the HUD (the deb's shell extension after a login
on GNOME, `myna-hud-host` on Xubuntu and Plasma): the HUD must be the snap's
own confined app (`/proc/PID/attr/current` says `snap.myna.hud`), exit when
the daemon stops and return with it. `E2E_PACKAGING=released` with
`E2E_MYNA_SNAP` naming the last tag's snap expects no property and the old
`myna.toggle`: the compatibility check for the released daemon.

The `hud-host-display-loss` suite (KDE only) kills KWin under a running HUD
host: the host must outlive it, wait for the display, and have a new HUD
registered with the daemon.

The `a11y-audit` suite (opt-in, `E2E_A11Y=1`, which `e2e.yml` sets for the
nightly and a dispatch naming it) walks every Settings page by keyboard and
lists each widget without a name, a focus stop or a focus indicator; the
driver's `a11y:<page>` step fails the run after the last page. The
`first-run-journey` suite (opt-in, `E2E_JOURNEY`, snapshot `bare`) times a
person's first run, from the Welcome page to a typed dictation, and prints
`JOURNEY` lines against the budgets named in its header.

The `hud-draft` suite (`# requires: E2E_TEXT_SNAP`, Xubuntu and Plasma only,
since on GNOME the extension draws the draft) sideloads the
tree's myna-text and makes a Numbers as digits setup active (no model
component), so the daemon holds a dictation back and publishes it as
`DraftText`/`DraftTail`. With the HUD host up as above, it asserts the field
stays empty while recording, the HUD's window grows past any pill's height
(`draft_bubble_shows`: the bubble is drawn in the pill's window) while still
bottom centre and unfocused, then that the whole transcript lands and the HUD
goes. Its checkpoints are `shots/hud-draft/` (`CHECKPOINT_SUITE`).

The `hud-refresh` suite (`# requires: E2E_MYNA_SNAP`, Xubuntu and Plasma) proves
#38: snapd will not refresh a snap with an app running, so while snapd holds a
refresh back (`refresh-inhibit` on `GET /v2/snaps/myna`, read from its socket by
`myna-hud-host` and by the Shell extension, `snapdWatch.js`) the HUD and the
captions window quit at their next hidden moment and come back for the next
dictation; with nothing held they stay resident and the pill costs nothing. A
sideloaded snap has no store refresh to wait for, so `tools/fake-snapd.py`
answers for snapd (`MYNA_SNAPD_SOCKET`, polled every `MYNA_SNAPD_POLL_S`;
`SOCKET.held` holds the refresh). Both hosts also wait on snapd's
`refresh-inhibit` notices, so a real inhibition is seen at once and the poll
is only the fallback; the stand-in has no notices, so it is read by the poll. The suite prints the press-to-pill times with
nothing held and with a refresh held. With the HUD and the captions window
parked the host also stops the daemon's unit (`hud_host/daemon_yield.rs`, and
`daemonYield.js` in the Shell), because snapd retries a held refresh only when
every cgroup of the snap has ended, services included; snapd starts the daemon
on the new revision, and the host starts it when the hold is let go without a
refresh (after 20 s) or the refresh does not come (2 minutes).

On Plasma the Qt field app keeps `other` in a window of its own, so the
focus-loss cases move focus between windows. Inside one window, Qt's
text-input-v2 tells KWin a new field was entered, KWin passes on only a
state update (and a `reset`, which IBus's Wayland panel drops), so IBus never
sees a focus change and the rest of an utterance lands in the new field. A
KWin bug; move `other` back once it is fixed.

The `upgrade` suite is the one that keeps the store's myna (`# myna: store`:
`run-suite.sh` installs no `E2E_MYNA_SNAP` for it) and runs only with
`E2E_UPGRADE_CHANNEL` set (`# requires:`). From the `dictation` snapshot it
refreshes every store snap to that channel in one change with the HUD up,
then checks revisions, components, connections and services, and dictates.
CI runs it alone in a dispatched E2E run that `snaps.yml` starts after
releasing a candidate to a branch. A sideloaded snap cannot test this: it
keeps no store components and skips the old revision's refresh-mode.

The `upgrade-state` suite (opt-in, `# myna: store`, `# requires: E2E_MYNA_SNAP
E2E_MYNA_DEB`) proves the data half of an upgrade with sideloads only: a
user's settings, vocabulary, chosen model, active custom setup and a real
history line written by the store's daemon, then the tree's snap and deb put
in with no one to answer, and every key, the history prefix, the connections,
a dictation and Settings' main window checked afterwards. It is the
pre-release check of `.kb/releasing.md`; `upgrade` above stays the proof of
the store's own refresh.

The `upgrade-from-release` suite (opt-in: `E2E_UPGRADE_FROM_RELEASE`, set for a
dispatch that names it and the nightly; same inputs, plus `E2E_PARAKEET_SNAP` and
`E2E_PARAKEET_COMP`) is `upgrade-state` for a
stable user: the image's myna and its connected backend are put back to the
store revisions v0.3.3 published (the `RELEASED` table in the suite, read
from the tag's `snaps.yml` run) and held, the keys that release knew
(`sounds`, `language`, `silence-timeout`, `vocabulary`) are written and one
dictation is typed by that daemon, then the tree's snap and deb go over it
and the keys, connections, a dictation and Settings' main window are
checked. It also swaps the fake backend for the released Parakeet with its
`model-parakeet-int8` component from the store, dictates real words with it,
then sideloads the tree's Parakeet and component over it (the backends
artifact, as `sideload_backend` does) and dictates again, so the component
and the model mount are upgraded too. Move the table to the next release's
revisions when it is cut.

The `onboarding-cancel` suite (snapshot `bare`) proves Cancel in onboarding's
model install against a real snapd, read with `tools/cancel-state.sh` from
snapd's socket and the disk and never from Settings. The model's blob is
withheld from the seeded snapd cache so the download is real, and once Myna
itself is installed LXD limits the VM's ingress to 8 Mbit (`E2E_CANCEL_LIMIT`):
Cancel always meets a download under way, with no retries and no race with the
link. Cases: between two changes (`tools/snap-gap.sh` stands in for `snap` and
holds the model's install for 20 s), before the model's first byte,
mid-download. Each asserts the helper and its change are gone, the model is
not installed, every change of it ended Undone or Error, nothing of it is in
`/var/lib/snapd/snaps` but snapd's resumable `.partial` (named in the
log, and frozen), and no new change or byte lands for 45 s. Closing the wizard
and killing Settings are observed with `E2E_CANCEL_OBSERVE=1`, not asserted: the
change carries on under the root helper (`OBSERVED` lines, `out/cancel-*.txt`).
It runs on KDE only, whose shard 2 has the time: snapd is the same everywhere. It ends by letting the network go
and installing again to Done. `E2E_CANCEL_CASES=early,middle` runs
only those cases, to prove one red. Its shot runs take no `--monitor`: shot.sh
would wait for the root helper to exit, which in a red run is the point.

The `onboarding-faults` suite and its second half `onboarding-faults-never` (one case each, in two shards; snapshot `bare`, KDE only, like `onboarding-cancel`,
from which it takes its withheld blob and 8 Mbit limit) proves what onboarding
says while the network under the model install misbehaves. The VM is shaped
from the host, on its tap device: LXD's limit for a slow link, an nftables
`netdev` ingress drop for a cut, never anything inside the guest. Cases:
`slow-cut` (a moving slow link reads "Downloading ..." and never "Waiting for the
store"; the cut reads "Waiting for the store", then, after the tracker's stall
time, "Still waiting for the store" with Cancel and no Install and no failure;
the link returns and the install finishes by itself) and `never` (the cut
stays for minutes and the page stays as true; Cancel puts Install back, the
change ends Undone, and with the link restored Install runs to Done).
`E2E_FAULT_CASES=slow-cut` runs one case.

The `dictation-language-guard` suite (`# requires: E2E_PARAKEET_SNAP
E2E_PARAKEET_COMP E2E_MYNA_SNAP E2E_MYNA_DEB`, snapshot `rig`) sideloads the
tree's Parakeet and daemon and dictates an English sentence and then a Korean one (`tools/ko-sentence.wav`,
FLEURS, CC-BY-4.0) through the virtual microphone into the field app. English
goes first because the first dictation after a start loses its opening seconds
to the model load. The English field holds the sentence. For Korean the pill's
`StatusMessage` must say "Parakeet cannot follow Korean" (instead of "No speech
detected") and the field must stay empty. The daemon's
`BackendWarning` property must carry the same sentence. Each state is photographed
(`screenshots/dictation-language-guard`). The guard's verdict is in the server
log (`language guard heard ...`).

The `setups` suite is the one that runs the new features together on the
real models: from `rig` (no fake backend) with the tree's snap and, through
`E2E_MYNA_DEB=PATH` (`# requires:`), the tree's myna-config deb installed
with its dependencies, so a missing package shows as the failure a person
would see. Dictation on Parakeet, a file setup picked onto Whisper, and a
captions setup on an app source are all on at once. Transcribe goes in
through `myna-config FILE`, the way the file manager's Open With does
(GTK's native file picker is a portal dialog on the real session, which
AT-SPI under Xvfb cannot see), so the picker button itself is not driven. The
app source is `tools/cork-player.py`, a libpulse client named Firefox that
SIGUSR1/SIGUSR2 cork and uncork as a browser does; stopping a player process
only starves its stream and is not a pause. The clip is read aloud text, so
assertions match some of its words, not a sentence. File outputs are picked in the desktop's own file chooser (a portal dialog on
the real session, driven by the virtual keyboard through `tools/dictation-lib.sh`, which a suite sources in the VM as `$INLIB`: `chooser_save DIR NAME` to save, `chooser_open_type FILE` then `chooser_open_confirm` to open; Xfce's GTK 3 chooser takes the whole path where GNOME's wants the location bar, and its open needs one Enter where the others need two) and granted
to the daemon through the document portal, so no plug is connected for them. Settings pages are driven by the
names the page gives its widgets; `shot-driver.py`'s `order:a|b|c` asserts
the setup page's parts lie top to bottom (1. Input, 2. Speech model,
3. Steps (optional), 4. Outputs). `tools/captions-vs-file.py` compares a captions File output with
the committed text (`text` up to `stable`) of the daemon's `Captions`
property, line breaks apart.
The suite also reads Diagnostics' report text
(`waittext:Diagnostic report@text=...`) for both models connected and, as the
control, a disconnected one, and opens a file setup's Model Settings to see
the setup's own model (Whisper), not Myna's.

The `screens-dictation`, `screens-plugins` and `screens-captions` suites
(snapshot `dictation`: the fake backend, Parakeet and Whisper installed, no
add-on) drive the Settings screens no other suite owns. Dictation tab: the
Sounds switch (Preview greys with it), Sound style and its Preview (the
daemon's `PreviewSounds`, refused with a toast while dictating or with no
daemon), Indicator style, When to transcribe and Stop after silence, each
checked in the keyfile and in the daemon's "settings" log line that says it
took it live; the shortcut row records keys and the desktop binds them; About
names the snap's version; Report an Issue is intercepted by a stand-in
`x-scheme-handler/https` desktop entry that appends the URI to
`out/uris.txt`, so the prefilled diagnostics are read, never a browser
opened. Plugins page: every speech family with its state and languages, an
add-on install refused (`--polkit deny`), allowed and removed. Add Setup
menus on all three pages. Captions tab: the opacity slider by keyboard, the
fade switch, the font and tint dialogs, Reset Appearance, and the Caption
Window button (absent on GNOME, which draws the overlay). Diagnostics names
the installed versions. Every suite ends by asserting `out/app.log` holds no
GTK critical or warning, and each page runs the driver's `unnamed` step (no
interactive control without an accessible name; `disabled:` waits for a
greyed control). Two things are driven by keyboard because the tree cannot be
clicked: the Stop after silence spin row is absent from the AT-SPI tree
(reached by Tab from Preview), and popover menu items (the main menu's) have
no accessible name (Down, Return).

The `engine-recover` suite reaches what a person reaches by choosing the
GPU engine on a machine without one: `use-engine nvidia-gpu` on the store's
Parakeet exits 0 with no model fitting and the server down (the gpu-nvidia
download makes it about 9 minutes, so it has a shard to itself). It then
clicks "Switch back to the automatic engine" on Model Settings' notice and
expects the notice gone, a model and a runnable engine, and the server
active. It clicks the moment the notice shows, inside
systemd's start limit window, which the apply must wait out. Its
`# backends: store` header keeps the VM's store backends: snapd cannot fetch
gpu-nvidia for a sideloaded build ("snap not known to the store", in a
second), so this suite never exercises a branch's own Parakeet build.

A sideload over an installed backend is a refresh: it runs post-refresh and
never the install hook. A suite headed `# fresh-install: myna-NAME` has that
backend removed with its configuration and installed afresh from the build under
test (`sideload_backend ... fresh` in `run-suite.sh`), then connected again, so
the hook a person's first install runs is the one tested. `model-settings`
carries it for Parakeet: its idle-unload row exists only for a key the install
hook sets (batch 85 dropped the key and passed Ready). A run that built no such
backend (the change did not touch it) keeps the channel's install and says so.

The `backend-switch-connected` suite (`# requires: E2E_FUNASR_SNAP`, with
`E2E_FUNASR_COMP` for its model-sensevoice component) drives what a person
does on a machine with several models connected side by side: it stores
Parakeet as Myna's model as Settings does, sideloads myna-funasr, connects
Whisper, FunASR and myna-text beside Parakeet, then Dictation > As spoken
setup editor > Model > Change the Shared Model > FunASR, a model already
connected. No prompt or failure toast may appear, the editor reads FunASR and a dictation
runs; then a disconnected Whisper is chosen the same way and connects. The
popover takes the keyboard (`popclick` for its buttons, one `key:Down` to
reach the checked radio, then `popclick` on the radio, which presses Down
once): a `click:` on a popover button does nothing, and a Down from "Same as
everyone" in the setup's own list names a model on that setup, which then
reads "Modified". The daemon must be the tree's (`E2E_MYNA_SNAP`): the store's
edge one refuses several connected models.

The `transcribe` suite (`# requires: E2E_MYNA_DEB`, Parakeet) is what a person
does on the Transcribe tab: a file given through `myna-config FILE` (Open With)
or the tab's Choose File row and the desktop's chooser (GNOME) shows progress,
says where the text went, and saves `<recording>.txt` in Documents/Myna with
its words, numbered when taken and never over the first; a non-media file, an
unreadable one and a setup whose model is not connected fail at once with no
text left; text that cannot be saved (the document portal's file system
unmounted while the portal answers, the portal masked, a file output the
daemon was never given) is told within the 30 s a `waitfor` allows, on a
recording of 19 minutes whose transcription would take longer, each with a
working control after it; Stop keeps only what was heard. The
`transcribe-speakers` suite (`# diarization: sideload`, so `run-suite.sh`
installs `E2E_DIARIZATION_SNAP` with `E2E_DIARIZATION_COMP` for its
model-nemotron-3-diarization-int8 component, and the suite connects it) makes
a two-voice clip with two espeak-ng voices and proves Label speakers: the
setup editor's Name keeps focus and caret while typed in (`focused:` and
`caretend:` steps of `shot-driver.py`), the saved text has `Speaker 1:` and
`Speaker 2:` paragraphs, renaming a speaker in the result dialog rewrites the
file and keeps the caret, and live captions carry two speakers in the
daemon's `Captions` property. With `E2E_DIARIZATION_CHANNEL=latest/edge/main`
and no `E2E_DIARIZATION_SNAP` it installs the snap and its component from the
store instead (a `# requires:` word `A|B` is met by either), which proves what
a person gets from the store.

The `choices-steps-text` and `choices-steps-outputs` suites
(`# requires: E2E_MYNA_DEB E2E_TEXT_SNAP E2E_TEXT_COMP`, snapshot `rig`, each
setting itself up from `suites/lib/choices-steps.sh`; one suite took 9 min) picks what no other suite does, on the real models and
the tree's myna-text, with recorded clips (Charles' voice) played into the virtual microphone:
no steps (the control), then Tidy up speech, Numbers as digits, Email and web
addresses, Emoji and Spoken punctuation in one setup, Translate to Spanish
and German, three outputs at once (type, clipboard, a granted file), and a file
setup on Whisper with steps (to a text file, then to the clipboard). The speech
model writes some numbers and addresses itself, so what Numbers and Addresses did is a `note:`
line, the record of past dictations being the proof that each step ran. A
`note:` is something the speech model may have done itself; a chunk the daemon
committed and the field lacks, or a missing line break, fails the suite. Add a
step to Settings' menus here.

The `diagnostics-drift` suite (`# requires: E2E_MYNA_SNAP`, since only the
tree's daemon publishes `Features`) stores a Files setup that labels speakers
on the image's Parakeet and a vocabulary word, then reads the Diagnostics
report (`savetext:` of `shot-driver.py`): myna and Parakeet named with
revision and channel, what Parakeet says it does, the missing speaker
identification as a warning (the images carry none), a timing warning
exactly when Parakeet does not say it times words, and no setup name,
vocabulary word or home path in the text.

The `daemon-interrupted` suite (`# requires: E2E_MYNA_SNAP`, snapshot
`dictation`) takes the daemon from a dictation four times, by `systemctl --user
restart`, by sideloading the tree's snap over the installed one (what a
refresh does to the service), and by SIGKILL mid-dictation and at the
press (a crash or an OOM kill), and checks it returns idle, the person's
IBus engine is global again (a killed daemon leaves `myna-stt` there), the
words typed before are in the field once and the next dictation works.

The `fcitx5` suite (`# requires: E2E_MYNA_SNAP E2E_MYNA_DEB`, snapshot
`dictation`, GNOME and Plasma) has fcitx5 with pinyin running before the
tree's deb is installed over it, as a Chinese user has it, and dictates
through the addon into the field app (helpers in `tools/fcitx5-lib.sh`). Never
call `fcitx5-remote` to see whether fcitx5 is up: while it starts, the call
has the bus start a second one with no display. Run it in a scope, not a
service, which would kill the child fcitx5 restarts into. A desktop that has
just moved to another fcitx5 tells it of the next focus change only, so
`field_fresh` refocuses until fcitx5 sees the field. KWin lets no window take
focus from one that was typed in, so the case that types comes last.

The `soak` suite (`# requires: E2E_SOAK`, so no CI shard runs it) dictates
for `E2E_SOAK_MINUTES` (default 20) through the real daemon on the tree's
Parakeet with the shipped Clean and tidy setup (the tree's myna-text,
`E2E_TEXT_SNAP`, connected beside it), typed into the field app. The
microphone loops the public-domain clip with pauses of 2.5 to 5.5 s and
room noise between its copies. From `tools/soak-sample.py` (root in the VM) it
writes, every 10 s, `out/soak.csv` (RSS, PSS, CPU seconds, open fds, threads
and pid of the daemon, HUD and its host, the Parakeet server, myna-text,
PipeWire, WirePlumber, IBus, GNOME Shell) and `out/soak-state.csv` (the
daemon's `State`, `AudioPeak`, the field's length and the clip words typed).
`tools/soak-report.py` (tests: `test_soak_report.py`; limits and their reasons
are in its docstring) draws `out/soak.svg` and fails on a pid change, steady
RSS, fd or thread growth over the last 15 minutes after a quarter-run
warm-up, a persistent step up to a new level, a daemon that left `recording`,
or a last minute of audio that typed no clip words. A growth that slows in the window's second half (an allocator settling) is reported, not failed. The record is switched off for the soak, as shipped (`E2E_SOAK_HISTORY=1` keeps it, and the daemon then holds the press's audio, 1.8 MiB a minute, by design), after a 15 s proving dictation whose history shows Clean and tidy ran on Parakeet. GNOME in the VM has no HUD (the shell extension is in the deb), so it is not watched there. A run under 10 minutes
(`E2E_SOAK_MINUTES=2`, the smoke variant) checks the suite's machinery and
gates no slope. `run-e2e.sh` of the night rig does not pass the variables:
`ssh chug 'E2E_SOAK=1 ~/nightrig/run-e2e.sh NAME gnome resolute soak'`.

The `step-settings` suite (`# requires: E2E_TEXT_SNAP`) proves a step's
settings reach the confined `myna-text` provider through the daemon. It
sideloads the tree's myna-text (`E2E_TEXT_SNAP`, with its tagger in the
optional `E2E_TEXT_COMP`) and fake backend (`E2E_FAKE_SNAP`), whose `transcript`
option (`snap set myna-fake-backend transcript=TEXT`) pins what the steps
hear. One setup of Spoken punctuation and Tidy up speech gets `groups`, a
`table` row and a `remove` row written to the keyfile, one dictation each,
and then the groups switch and the Add Phrase row are used in Settings
itself; the history's `steps` show what each step received and returned.
CI runs it on every desktop job: the `text-snap` job packs the tree's snap
(with an empty component, which snapcraft needs) and fetches the tagger the
store publishes (`model-disfluency-en` revision 86, pinned by hash); the e2e
job passes both with the fake-backend artifact.

The `past-dictations` suite (`# requires: E2E_TEXT_SNAP`, snapshot `rig`,
so Parakeet is the connected model) is the one that dictates real speech:
`tools/join-clips.py` joins Charles' recordings (`tools/voice-*.wav`, 16 kHz
mono S16LE, silence between sentences so Parakeet cuts at the pauses) and
`pw-cat` plays each clip once into the virtual microphone
after the press. The setup is Clean and tidy on the tree's myna-text. It
covers Keep a Record off and on, the entry (`model`, the mode 600 recording
in the mode 700 `history-audio/`), the Past Dictations page through
`shot ... dump` (subtitle, Copy Text, Play Recording, "No changes" counts
against the steps that changed nothing), Clear, switching the record off,
and the text typed: a spoken quote pair, and a long reading whose seams are
checked by `tools/typed-check.py` against the pieces the daemon logged as
committed (its debug tier).

The `backends` suite (`# requires: E2E_FUNASR_SNAP E2E_NEMOTRON_SNAP E2E_MYNA_DEB`, snapshot `rig`) dictates
real speech (`tools/en-sentence.wav`, a person's) on every model a
person can pick: it sideloads the tree's FunASR and Nemotron
(`E2E_FUNASR_SNAP/COMP`, `E2E_NEMOTRON_SNAP/COMP`), connects them beside the
snapshot's Parakeet and Whisper, and for each makes it the shared model
through Settings (Dictation > As spoken setup editor > Model > Change the
Shared Model) before dictating. A case asserts the daemon's State sequence (watched
with `gdbus monitor`, `tools/backends-lib.sh`) recording, finalizing, idle
with no LastError, the field's text scored against the whole sentence by character error rate (`tools/typed-score.py`, a limit per backend: a mangled word passes, nothing, garbage and the wrong language fail), the history entry naming the model,
that model's server journal, no AppArmor denial, and the indicator: the HUD
registered and up on every desktop (GNOME's from the deb's shell extension
after a fresh login), its pill mapped while listening, finalizing (the server
held with SIGSTOP) and in error on Xfce and Plasma. FunASR is dictated only a
synthesized Chinese sentence. When a dictation typed nothing, `backends`
and `past-dictations` print `heard_report` (`tools/dictation-lib.sh`): the
record's entries since the press (what the model heard, what was typed)
and the daemon's `inject: final` lines, so the log tells "heard nothing"
from "typed nothing".

Seeing the shell extension (the captions overlay, the clipboard output) needs
a GNOME that has scanned it, and gnome-shell scans only at start. After the
deb installs, `gnome_relogin` (`suites/lib.sh`) is the log out and in: it
clears `disable-user-extensions` (the VM images set it, no desktop does) and
restarts `gdm3`, whose autologin starts a fresh session in 16 s on chug (resolute). The user manager survives, so PipeWire, the
daemon and the virtual microphone stay; the field app and anything else
started from the old session must be started again. A fresh GNOME session with no window open starts in the Activities
overview (`OverviewActive` true from the first screenshot, no step opened it), where
every key goes to the search entry: a step that sends keys leaves it first with
Escape (`press-by-name.sh` does). `extension_state` reads
`1` once it is active. A logout through the shell does not work: GDM's
autologin fires once per boot. `session_shot NAME` photographs the real
session (shell overlay, panel, dock) through the screenshot portal
(`tools/portal-shot.sh` pre-grants the permission store); `shot` still sees
only its Xvfb, and QEMU's monitor socket is held by LXD.

CI does not provision on every job: `.github/workflows/e2e-images.yml`
provisions each desktop and release daily (the store's edge snaps go in
it, so the nightly run sees them fresh) and `vm/image.sh push`es the VM up
to the `rig` snapshot, with the snapd cache, to
`ghcr.io/canonical/myna-e2e-<desktop>-<release>:<hash>` (an `lxc export
--optimized-storage` of the btrfs `e2e` pool, a quarter of a plain export).
The hash covers `vm/lib.sh`, `provision.sh` and the user-data, so editing
them misses the image and the job provisions as before until the workflow
has run on main. The e2e job `pull`s it while the workshop launches, and
`provision.sh` then runs only the `dictation` stage, the one that needs
the tree's fake backend. Keep tree-dependent work out of the stages up to
`rig`.

`dev/lab/check.sh` copies these VMs' snapshots for the inner loop of a desktop
change (a probe beside the tree's binaries, no snap, deb or suite; see
`.kb/verification.md`), and `dev/lab/setup-host.sh` refreshes them nightly.
Every Myna VM is `myna-<role>-<desktop>-<release>[-<suffix>]` (`vm_name`).

`dev/try-desktop.sh` (`make try-desktop`) reuses the provisioning above for a
manual-test VM; it only ever copies the `installed` snapshot of an e2e VM,
except `onboard`, which copies `bare` (only the myna-config deb, then a
`onboard` snapshot a rerun restores in ~40 s) to walk onboarding by hand.
`onboard` runs on chug through an ssh tunnel to its LXD socket (`LXD_SOCKET`),
and builds the deb there too; see the script's header.

## A Shell crash leaves its core

On GNOME, `run-suite.sh` runs `tools/cores.sh arm` in the suite's VM (systemd-coredump, no core size limit for the Shell, `DEBUGINFOD_URLS` for the dump service) and `harvest` after it. A run with no gnome-shell crash adds nothing. After a crash, `out/cores/` in the suite's artifacts holds `coredumpctl-info.txt` (the backtrace), the list and the zstd core (kept up to 300 MB), so a backtrace can be symbolised later with the matching Ubuntu debug symbols. `dev/lab/probes/gnome-cores.sh` proves it on a SEGV.

## Orca

The `a11y-orca*` suites run the distro's Orca with `--debug-file`
and assert on its `SPEECH OUTPUT` lines while Settings is driven by Tab and
Return. Every `shot` call starts a new Settings, so one call holds the whole
walk. Key echo ("tab") shows in the log; assert on what follows it.

- Settings runs on the session's own display (`SHOT_DISPLAY=real`; on a
  Wayland session that is Xwayland, whose `DISPLAY` and `XAUTHORITY` shot.sh
  takes from the user manager).
- Xfce sends keys with xdotool; GNOME and Plasma send them through the
  virtual keyboard (`keys_start`, `key tab`) so the compositor hands them to
  Orca. Only Xfce can take screenshots.
- Orca 50 (resolute and later) splits a phrase into utterances ("Next",
  "button.") and says "button" for "push button", so the suites read the
  speech as one line (`orca_said`) and keep the phrases per release.
  Verified: noble on Xfce; resolute on GNOME and Plasma. Xfce on resolute
  and GNOME or Plasma on noble have not been run.

## Recorded and synthesized clips

Charles' voice is the clip wherever a suite dictates English: `tools/en-sentence.wav`
for `backends` and the one-sentence cases, and the 23 `tools/voice-*.wav`
recordings (his session of 2026-12-26, cleared for the public repository;
converted to 16 kHz mono S16LE with leading and trailing silence trimmed)
for the other suites. `tools/join-clips.py OUT GAP TAIL CLIP...` joins them
in the VM like `speech-clip.py` did. The models heard espeak-ng right 6 to 20
times in 20 and his voice 20 of 20.

| Suite | Recordings |
|---|---|
| `past-dictations` | `voice-past-dictations-quote`, `-stutter`, `-reading-1..8` (joined with 0.9 s gaps) |
| `choices-steps-*` | `voice-choices-steps-01..12`, one sentence per step, joined with 1.5 s gaps |
| `choices` | `voice-choices-01` (the clipboard-only file setup) |

Still synthesized with espeak-ng (`tools/speech-clip.py`: `en-us+m3`, 125 wpm,
25 pitch): `transcribe-speakers`, two voices taking turns (the voices are the
test, not replaceable by one), the Spanish clip of `choices-steps-text`
(no recording exists) and the Core Desktop `real-model.sh`. Recording needs
him (`~/myna-e2e-voice/record-session.sh`); ask again before adding more to
the public repository.

## Core Desktop inputs

The Core Desktop lane boots an Ubuntu Core Desktop image built from other
projects' snaps, each published only as an asset of one rolling
`desktop-26-latest` release that is replaced in place. So the lane pins
what it boots: `core-desktop-components.json` holds the
ubuntu-core-desktop commit and every asset's sha256, written by
`tools/core-desktop-components.py lock`. `fetch DIR` verifies a restored
cache and downloads only what is missing; once upstream has replaced a
pinned asset it exits 3 rather than boot something unpinned, and only a
bump moves the pin. A bump that turns the lane red is upstream's
breakage, not Myna's. `fetch` checks the bytes it keeps, which
ubuntu-core-desktop's own `build-snaps.sh sync` did not: on 2026-12-14
it kept a three-week-old pipewire.snap as current, and the resulting
image looked like a PipeWire regression upstream.

## Core Desktop lane

`core-desktop/` runs Myna on Ubuntu Core Desktop: `image.sh` builds the
stock GNOME image from the pinned inputs with a `lab` account (autologin,
SSH key), `vm.sh` boots it under QEMU the way ubuntu-core-desktop's own
boot gate does (virtio-vga without GL, so no render node; an emulated HDA
card, without which Myna finds no microphone) and turns the idle lock off
(a locked session has no focused field), and `smoke.sh` installs the
snaps under test after boot, makes the connections the image will
gadget-connect, and checks one dictation end to end. Myna is not baked
into the image, so one image serves every commit. The fields are
`tools/field-app.py`, packaged by `driver-snap/` (devmode, GTK4 staged,
no gnome extension) because a Core host has no apt and no Python; for
the same reason the in-VM steps (`in-vm.sh`) read its JSON with grep.
The virtual microphone is the classic suites' null sink and loopback,
made at runtime with the pipewire snap's `pw-cli`/`pw-loopback` (the
snapped PipeWire reads no `/etc/pipewire`); the clip goes to `pw-cat` on
stdin because that snap has a private `/tmp`. `hears` reads the daemon's
`AudioPeak` with `busctl`.
`real-model.sh` (nightly) then swaps the fake for myna-parakeet with its
int8 model and checks that a synthesized clip (`tools/speech-clip.py`,
espeak-ng on the host: a Core guest has none) reaches the field. The lane
leaves activation at the portal default, so it exercises the
GlobalShortcuts portal against a real confined session: login is quiet,
and the explicit `RequestShortcut` setup action opens the desktop's "Add
Keyboard Shortcuts" dialog, which the host accepts with its Alt+A Add
mnemonic over QMP (`vm.sh key alt a`; the in-VM side waits for the
shortcuts provider's `BindShortcuts` call) before waiting for the confirmed
marker, `Activation=portal` and `Setup` saying `bound`. The marker then lets the
real-model lane's daemon restart restore the binding quietly without
another dialog.
`real-model.sh` reopens the field after the backend swap, since the
daemon restart can take its focus.
Launch GUI apps there with an absolute `WAYLAND_DISPLAY`: `snap run`
moves `XDG_RUNTIME_DIR`. AT-SPI is no driver here: the a11y registry
refuses tree reads from other snaps. Denials are checked from the
moment the connections exist; `denials.allow` lists the tolerated ones,
each with the task that removes it.

## The native lane

`native/` proves Myna with no snapd: `make install`, `myna-models` and the
`myna` command line, on GNOME, Xubuntu and Kubuntu. `native/run.sh
--release R --desktop D --bin DIR --models CACHE --uv PATH` boots a copy of
the image's `rig` snapshot (the one every other lane starts from, no
provisioning of its own), then `guest-install.sh` purges snapd, installs
what the programs run that no Myna package brings yet (GStreamer's tools,
plugins-base and plugins-good for `myna transcribe`; espeak-ng for
`myna-piper`; gettext and uv for the install itself), runs
`install/install.sh install` from the tree's `git archive` with the built
binaries, and enables the units as a package's postinst would. `myna-models
install` then fetches the models from a blob cache the host filled
(`native/fetch-models.sh`, ids in `native/models`: Whisper tiny and a voice),
so the VM downloads nothing; CI caches that directory by the registry's
content. The stopped copy is snapshotted `prepared`, and each suite boots a
copy-on-write copy of it (`E2E_NATIVE_PREP=NAME` keeps it between runs, for
a suite under development). The binaries are built by `make install-build` in
the `myna` workshop (the snaps' glibc floor), once per run.

The suites are in `native/suites/`, not `suites/`, so `run-suite.sh` never
sees them; they source `suites/lib.sh` and the guest helpers in `tools/`. The
daemon's unit is `myna-desktop.service`: the runner writes it to
`myna-shot/unit`, which `dictation-lib.sh` reads in place of the snap's.
`cli` runs `install/live-check.sh` and every `myna` subcommand but `toggle`
against the real models (speak into a file and transcribe it back, dictate and
caption from the virtual microphone, a setup's Numbers step); `dictation`
drives the installed daemon through IBus into the field app with the scripted
`fake` provider (alone on its socket, as `myna models` would list it), then
`myna toggle`, then on Xubuntu and Plasma the pill drawn by the host the
install autostarts, then Whisper tiny. `settings` pushes the tree's
myna-config (`E2E_NATIVE_CONFIG`, which `native.yml` sets to the built
binary) and checks Settings picks the native runtime from the daemon and
never calls snapd, that a switch in the model menu writes `speech-model` and
the daemon then wakes that provider alone (the driver's `click` presses Space
itself when a click only focused a radio: on X11 a popover's extents sit about
13 px off the drawn widgets), and that
Model Settings lists the
server's defaults for keys the backend file does not hold. Its Settings runs
under gdb with GLib criticals fatal (`MYNA_CATCH_CRITICAL=1`, `tools/shot.sh`): a
critical stops Settings there, `out/critical-backtrace-*.txt` keeps every
thread's backtrace among the artifacts and the suite fails on it (task
settings-startup-gobject-critical-xfce). A prepared machine
(`E2E_NATIVE_PREP`) carries the server it was installed with: delete it after
a change under `server/` or `install/`.
The snap lanes' AppArmor denial gate has nothing to read here; the native
suites assert that nothing runs under snapd and that no unit failed.
CI runs it per merge candidate (`native.yml`, called by `ready.yml`).

## Coverage

`E2E_COVERAGE=1` (CI sets it) builds myna-config and myna-hud-host with
`-C instrument-coverage` and counter relocation, and `on_vm` hands every
process `LLVM_PROFILE_FILE` with `%c`, so profiles are written as the app
runs and a suite that kills Settings still counts. They land in
`out/prof/`; after the run `coverage-export.sh` merges this run's suites in
the myna-noble workshop (llvm-cov needs the build's own objects) into
`client/target/coverage/e2e-<tag>.cobertura.xml`, stamped with the `client/`
tree id, for the
patch gate. The pkexec root executor drops the environment: what it runs is
not counted.

CI keeps the profiles per suite on request: `gh workflow run ready.yml --ref
BRANCH -f coverage=true` (after a snaps run for the SHA; `ready-targeted.yml`
has the same input) builds the config-binary job's binaries instrumented,
including the snap's daemon and CLI (myna-desktop, myna, repacked
into the tree's myna snap by `tools/cov-snap.sh` with `LLVM_PROFILE_FILE` in
`$SNAP_USER_COMMON/prof`, collected into `out/prof` after each suite), and
every `e2e-SET-SHARD` artifact then holds TAG-SUITE/out/prof/suite.profdata
(the shard merges each suite's dumps itself, with the llvm-profdata the
config-binary job ships). Offline:
`gh run download RUN -p 'e2e-*' -p config-binary`, then
`tools/coverage-export-suites.py` (one lcov per suite and set, on a machine
whose `rustc` is the build's) and `tools/coverage-redundancy.py` (lines lost
if a suite goes, greedy cover). Instrumented runs are slower: never a timing
baseline.

# Important

- Every desktop's VM is `myna-e2e-<desktop>-<release>`, so they coexist. A new desktop adds a
  `user-data.<desktop>`, a `session_up` arm and, unless its suites draw on
  their own Xvfb, an `on_vm` arm in `lib.sh`; shared packages go in `user-data.common`.
- The full matrix (GNOME on noble, resolute and stonking, Xubuntu on noble,
  Kubuntu on resolute and stonking) runs nightly, by hand and once per merge
  candidate (`ready.yml`), gathered into `e2e-result` (in `ready.yml` and
  `ready-targeted.yml` the caller's own result is the gate, one fan-in, and the lists
  and pages of `e2e-report.yml` run beside it: `tools/test_gate_path.py`). It passes when they all
  pass, or when the change touches none of the paths the `changes` job lists.
  A pull request's own pushes run GNOME on resolute alone, reported as
  `e2e-fast-result`; a draft's run none. Other Xubuntu releases are not in
  the matrix yet. Keep GNOME's job names stable.
- Pool: VMs belong in a copy-on-write pool, never `dir` (every suite copy and
  snapshot is a full 20 GiB copy there: seven snapshots of three VMs filled
  chug's root disk on 2026-12-03). `E2E_POOL` defaults to `vms`, else `e2e`
  (`vm/lib.sh`); CI sets `e2e` itself. `lxc move VM -s POOL` moves a stopped
  VM and its snapshots (100 s for 84 GB of `dir` snapshots, 20-30 s from zfs).
- Keeping VMs fresh: `vm/refresh.sh` (see README), never `--force`, which
  deletes the VM before its replacement exists. Never edit snapshots in
  place: `lxc copy --refresh` over an instance with snapshots destroys their
  zfs datasets without an error (2026-12-03, lost noble's stages). Snapd's
  download cache keeps five entries, so blobs primed into
  `/var/lib/snapd/cache` vanish; `snapd_cache_seed` relinks them. Without it
  five VMs fetched the 646 MB gnome-46-2404 and 421 MB mesa-2404 snaps at once
  over chug's 1 MB/s link: 50 minutes inside `snap install myna`, not a hang.
  Anything that starts VMs by hand must stop them again: `run-matrix.sh` and
  `refresh.sh` do on every exit path (trap), and `run-suite.sh` deletes its
  `<vm>-run` copy.
- `E2E_VM_MEMORY` (default 6GiB, CI's) sizes every VM copy; a laptop that is
  also somebody's desktop uses `E2E_VM_MEMORY=4GiB`, one running VM at a time.
- `E2E_VM_CPUS` (default 3) gives every VM copy one vCPU fewer than CI's
  4-core runner: with all four, the runner took them from the guest and
  capture lost audio.

- Assert machine state (`assert_on`), never pixels. `waitfor:`/`gone:` gate
  the flow; a suite that needs a long `wait:` is missing a waitable
  condition. Before a `shot:` use `settle:N` (the page stopped changing,
  at most N s), not `wait:N`.
- Polkit outcomes come from `shot --polkit allow|deny|cancel` (a temporary
  rule covering snapd's actions and the apply-plan and set-up pkexec, plus
  `cancel-agent.py` for cancel), never from typing into dialogs. The rule
  file must not survive a run; `shot.sh` removes it on exit.
- Accessible names are translated strings: a copy change breaks a selector
  by design, and the fix is the selector. Plain buttons are `push button` on
  noble's GTK 4.14 and `button` later (`$BTN`).
- Settings has Dictation, Captions, Transcribe and Diagnostics tabs. The
  first three show their setup lists directly. Dictation's group is titled
  `What Myna does to your words`; wait for `Add Setup` there. Captions and
  Transcribe title theirs `Setups`. Open a setup with
  `click:<setup>@list item`, then wait for `Delete Setup`: creation and
  later edits use the same editor. Use its `Add Step`, `Add Output`,
  `Change <output>` and Model controls, never card chips. The step button's
  accessible name is `Add Step`: `name_button` resets AdwButtonContent's
  LABELLED_BY relation, which would otherwise win and read `Add`. Reset
  and Delete Setup belong to the editor, not the list. The Dictation tab's
  `Plugins@list item` opens plugin management directly.
- Model controls are named `<model>, speech model, choose another or open
  its settings`, not `Model`. Their popover items take `popclick:` (their
  window extents miss, so `click:` does nothing there), including Model
  Settings and Change the Shared Model. Keep the shared-model submenu in
  switching suites: choosing in the first menu changes only that setup.
- The binary is built once in `myna-noble` (the GTK 4.14/adw 1.5 floor) and
  runs on every series, so Noble's bugs cannot hide behind a newer build host.
- A dictation case ends when the daemon says so (`State`), never after a
  sleep; the only sleeps are negative checks ("nothing arrived"), which wait
  out the time text would have taken.
- A suite also fails when its VM's journal holds an AppArmor denial of one of
  our snaps (`tests/lib/apparmor_denials.py`, run by `run-suite.sh` on the
  journal it saves). The inference snaps come from edge, so their denials
  count too.
- Snapshots are taken stopped. A suite that needs a new machine state gets a
  new provisioning stage, not setup in the suite.
- Each provisioning stage ends by saving the VM's snapd download cache to
  `.run/snapd-cache/` (blobs named by sha3-384, snapd's key), and every suite
  from `bare` is seeded with it, so onboarding installs from the store
  without fetching what provisioning already fetched. A new edge revision
  misses and downloads as before. onboarding-full keeps each install change's
  tasks in `out/install-tasks.txt`.
- `tools/` descends from the prototypes in `~/myna-onboarding-stable/tools`;
  driver oddities there (`harness.md`) are measured toolkit behaviour.
