# Onboarding

The settings application ships separately from the `myna` snap, so it can be
opened on a machine where dictation is not installed at all. When that is the
case it opens a three-step wizard instead of the settings window.

Every step leaves through one footer button, Next and on the last step Done:
a stock libadwaita button at its natural size, `suggested-action` while moving
on is the step's main action (`onboarding::forward_leads`) and plain
otherwise. The Figma mock draws Yaru.dart's green and outlined buttons; stock
Adwaita was chosen over them. The window opens at the
design's 800x600, and every step's header is flat and untitled; each step after
the first carries a back arrow to the step before it. On first run Done
opens the settings window and closes the wizard, so finishing leads into the
application (until 2026-12 it closed Myna Settings; the first-run exit was
the design of the wizard's first version, with no recorded reason beyond that).
Closing the wizard any other way is not finishing, and still ends first run.
Opened from the settings window's menu, Done closes only the wizard, and the
settings window stays and rediscovers.
The welcome step loads the application icon straight from the application's
own resources, not by name through the icon theme: a stale icon cache that
still lists a deleted hicolor copy made the theme fail without falling back.

## What opens it

`myna_config::onboarding` assesses four components from the observations the
application already makes at startup (snapd's `/v2/snaps` and
`/v2/connections`), snapd's `/v2/system-info` read as the user, and
gnome-shell's `org.gnome.Shell.Extensions`:

| Component       | Required | Satisfied when                                          |
| --------------- | -------- | ------------------------------------------------------- |
| User daemons    | yes      | snapd's `experimental.user-daemons` is on               |
| Myna            | yes      | the `myna` snap is installed                            |
| Model           | yes      | discovery reports at least one backend                  |
| Shell extension | no       | gnome-shell runs the system copy of `myna-shell@canonical.com` |

The wizard opens when a required component is missing. The flag stays
required once Myna is installed: an installed Myna keeps running with the
flag unset, but snapd refuses its refreshes. "Model" is satisfied by
discovery rather than by a snap name: which snaps are backends is a property
of the socket interface they publish, not of their name. Installing turns
the flag on first, since snapd refuses Myna without it.

The extension is optional because dictation works without it: the daemon
falls back to desktop notifications. The myna-config deb, which this
application ships in, installs it to `/usr/share/gnome/gnome-shell/extensions`,
where it shadows Ubuntu's packaged copy on Stonking, so the wizard never
installs it and unavailable means a copy gnome-shell cannot run, not a
missing one. Only a system copy counts, not a development copy in `~/.local`.
A disabled copy and one installed since login are the wizard's to fix; every
other state below is out of its reach, and the component step skips the
extension silently, since dictation still shows its status in notifications.
Its state is one of:

- enabled: satisfied;
- disabled: gnome-shell lists the system copy but does not run it, and one
  `EnableExtension` call fixes it;
- installed after login: the copy is under a system data directory but
  gnome-shell, which scans them only at login, does not list it, and
  `EnableExtension` refuses a uuid it has not scanned. The user's
  `org.gnome.shell` settings decide instead: not yet in
  `enabled-extensions`, the wizard lists it there (below);
- starts at the next login: such a copy already in `enabled-extensions`
  and not in `disabled-extensions`. Nothing is left to do but log out and
  back in, which the last step says (below). Installing the deb into a
  running session and finishing the wizard there lands here; before
  2026-10 the wizard skipped such a copy, and nothing enabled it after the
  re-login, since the extension never reopens the wizard;
- shadowed: a system copy is on disk and so is a user copy of the same uuid
  under `~/.local/share/gnome-shell/extensions`. gnome-shell loads the user
  directory first and skips a uuid it already has, so the system copy never
  runs and a re-login does not help; removing the user copy does. Checked on
  disk, since gnome-shell keeps listing a user copy deleted after login;
- turned off: the user switched all extensions off in the Extensions app
  (gnome-shell's `UserExtensionsEnabled` false, `disable-user-extensions`
  true), which holds the system copy off and makes its `canChange` false. The
  wizard does not flip that switch, which would turn every
  one of the user's extensions back on. On the Ubuntu session this does not
  arise where the session mode (`/usr/share/gnome-shell/modes/ubuntu.json`)
  lists myna-shell, as Stonking's does: a mode extension runs and stays
  changeable whatever that switch says. It does on a series or session whose
  mode does not list it (measured on Noble's gnome-shell 46 with a system
  copy: `state` 6, `canChange` false, `UserExtensionsEnabled` false);
- failed: gnome-shell ran the system copy and it errored (`state` 3), or
  reports a state this code does not know;
- out of date: its `shell-version` lacks the running gnome-shell (`state` 4).
  It does not work with this version of GNOME;
- locked: the administrator locked it (`canChange` false with extensions on:
  `enabled-extensions` is not writable), also for a copy installed since
  login;
- unavailable: no system copy, or no gnome-shell answering on the session
  bus within 2 s, or, for a copy installed since login, no `org.gnome.shell`
  schema. A shell that does not report `UserExtensionsEnabled` is
  taken as having extensions on.

gnome-shell sends `type` and `state` as doubles; `type` 1 is a system copy,
`state` 1 enabled, 2 and 6 disabled and never enabled. The transient 8
(activating) and 7 (deactivating) read as the state they are heading for, so
a re-read right after `EnableExtension` does not read it as out of reach.
Enabling itself waits past 8 for 1, since an activating extension may still
error.

## Other desktops

The extension row is the desktop's status surface host, and what the wizard
asks of the desktop comes from `Platform::current().components()`
(`platform/mod.rs`), not from GNOME. On Xfce and Plasma that is two optional
components, listed after the model: the input method and the HUD host's
autostart entry.
The step has no row per component: one is named in the line under the button
only when it blocks.
The input method is IBus: installed, set for the session
(`GTK_IM_MODULE=ibus`, `XMODIFIERS=@im=ibus`) and its daemon running is
satisfied; installed but not chosen is the wizard's to fix with `im-config`
for the user, which takes effect at the next login, so the shortcut step
carries the same re-login note; another input method chosen is out of its
reach and Diagnostics says so. IBus not installed (Xubuntu ships without it)
blocks the step, since nothing can be typed: the line under the hidden button
says to install the `ibus` package, the poll finds it, and Diagnostics lists
a problem. Settings never installs packages: a root `apt-get` in the set-up
executor would widen the privilege surface (lock, network, a prompt whose
message speaks of snaps) for a machine state the deb's `Recommends: ibus`
already covers. The autostart entry is shipped by the myna-config deb, which
Settings never installs; one installed since login would start its host only
at the next, so the run starts it at once as a transient user unit
(`systemd-run --user`), in the session's environment as the user manager
holds it (issue #79). On Plasma the input method is IBus as KWin's: kwinrc's
`[Wayland] InputMethod` naming IBus' panel and its daemon running is satisfied; nothing
named is fixed at once with `ibus start --type kde-wayland`, so no re-login;
plasma-keyboard named, or an fcitx5 that does not run, blocks the step with a
line saying to choose IBus or Fcitx 5, and is never switched.
A running fcitx5 is the input method on every desktop, GNOME included, unless
IBus is set up and working. It is satisfied once the fcitx5 process maps Myna's
addon (`/proc/<pid>/maps`), which the myna-config deb installs; one that started
before the install is restarted over its own D-Bus `Restart`, at once. The one
KWin starts ignores that call, so on Plasma it is set for the next login.

The settings window's main menu reopens the wizard (Set Up Dictation), modal
over the window. It refuses while a backend operation is in flight: the wizard
connects a backend and restarts the daemon, and the window's operation gate does
not cover it. The menu entry (`win.setup`, also behind Diagnostics' "Set up")
is insensitive while the wizard is open. Closing the wizard rediscovers, since
it may have changed both.

## Installing

The component step titles itself "Install components" over one paragraph,
the mock's ("Dictation requires some additional components, including the
optimal speech-to-text model for your computer. Installation might take a
few minutes."), and offers one button, "Install all components"; nothing is
left for a terminal. It is the step's suggested action while something
required is missing; with only the extension left it is plain and Next
leads. The components are not
listed one by one. Below the button a dimmed line sizes what installing
downloads (`onboarding::remaining_download`): the snaps still missing, in
whole megabytes from 100 MB to 1 GB, where a decimal is noise. The app's
share is the store's size of the `myna` snap. The model is the family
recommended for the user's first language over every known family
(`onboarding::model_offer`, `client/.kb/model-recommendation.md`): Parakeet
for English, FunASR for Chinese, Cantonese, Japanese and Korean, Whisper
for a language neither covers. The language is read off the main thread,
since under `LANG=C` it asks AccountsService on the system bus, and until it
arrives the button is insensitive and shows no size: nothing installs a
guessed model. The model's share is its snap and the components of its
engine; where this machine could get one of several, the largest, said as
"Up to" because the install hook may pass over an accelerator it cannot use. Once a set-up has installed Whisper or FunASR, the wizard sets
the spoken language to the user's first language when the model covers it and
the user has not chosen one (`onboarding::spoken_language`): they decode
in a set language, and left to detect it, a small model guesses wrong. The flag and the extension download nothing, so
a machine missing only those shows no size. The sizes are the store's, asked for
when the wizard opens (`adapters/store.rs`); until it answers, or when it does
not, the line says the size is not known yet, so the button never moves. The button carries the
same size as its accessible description, so a screen reader speaks it after the
button's name; while a run goes the description is the step instead, and it
clears once there is neither.

The button runs every step the machine still needs, in order
(`onboarding::install_plan`): turning on snapd's flag, which snapd needs
before it installs Myna, then the app, the model and the extension. A step
already done is skipped, so a partly installed machine installs only what
is missing, and a machine with nothing left shows the button insensitive and
labelled "Installed". While the run goes the button is insensitive and reads
"Installing…", and a spinner below it names the step: "Enabling user daemons
support", "Installing Dictation app", "Installing speech-to-text model" or
"Setting up the dictation indicator", with a bar and the download's
percentage once one announces its size. While a run or the set-up after it goes, the install
button stays sensitive but takes no input and is dimmed like an insensitive
one: a button that turned insensitive would drop the window's focus, and a
screen reader says nothing of an application with none until a key is pressed.
It also speaks a change to the focused control but not to the label beside it,
so the step, without its percentage, is the button's accessible description
while it runs. The percentage would be read at every tick. A finished run
turns the button insensitive, which would drop the focus all the same, so it
moves to Next when the button had it. The button keeps one
width through its three labels.
Next is insensitive meanwhile. After each step a fresh read of the machine
picks the next one; a step that succeeded is not retried when that read does
not show it yet (`onboarding::next_install`).

The run costs one polkit prompt. Asked of snapd as the user, the flag
(`PUT /v2/snaps/system/conf`), the installs (`POST /v2/snaps/<name>`) and
the backend connect (`POST /v2/interfaces`) are three polkit actions,
`io.snapcraft.snapd.manage-configuration`, `io.snapcraft.snapd.manage` and
`io.snapcraft.snapd.manage-interfaces`, each `auth_admin_keep` on its own:
a bare machine asked two or three times, the first in snapd's wording
("access or modify snap configuration"), which says nothing of why. So
every step but the extension is one set-up (`onboarding::set_up_steps`,
`onboarding::set_up_plan`): one `pkexec myna-config --set-up <plan>`,
whose prompt shows Myna's action ("Authentication is required to set up
Myna", `data/com.canonical.Myna.Config.policy`). The executor is root, so
snapd asks nothing more. It runs, in order and each waiting for its
change: `snap set system experimental.user-daemons=true` when the flag is
off, `snap install --channel=<the deb's channel>` of each missing snap
(`data/snap-channels`), and, when it installs the
model, `snap connect myna:backend <model>:provider`. It accepts no other
command, snap or slot (`apply_plan.rs`). The connect does not rely on
snapd's auto-connect: on noble (snapd 2.77.1, 2026-10-06) the model's
install change evaluated auto-connect and skipped `myna:backend` once,
for no reason its state recorded, and three cached reruns connected it. A
`snap connect` of a pair already connected is a no-op that exits 0.

Meanwhile the step reads `/v2/changes?select=in-progress` as the user once
a second and names the snap whose install change is running; until one appears it reads "Enabling user daemons
support" (the run's first step, whichever it is). Beside the spinner a bar
shows one position for the whole install, from `install_progress::Tracker`:
the bytes of every download task in the change, a finished one counted in
full, over what they announce or what the step expected to fetch, whichever
is more. It never goes down and never disappears: between the snap's
download and the model component's, and while mounting and hooks run (15 s
or more, which read as stuck at 100%, seen on Noble), it holds its place.
The model's component download runs inside the backend's own install
change, fetched by its install hook's engine choice, and its task shows 1/1
with no label until its first byte, so the position resumes where the snap's
own download left it. The line names the step and, for the model, says
"Downloading speech-to-text model, 740 MB (13%)" while bytes arrive. When a
download is due and no byte has arrived for 10 s (`install_progress::STALL`;
snapd reports bytes every second or so even on a slow link, and the store
has left a component at 0 bytes for 2.5 minutes, 2026-12-12) it reads
"Waiting for the store to send the speech-to-text model", so slow and stuck
look different. A download served from snapd's cache reports no bytes and
adds nothing to the position. A failed
set-up names the failed command: the toast is the app's for its install,
the model's for its install or connect, the flag's otherwise. The root
executor outlives a closed wizard; closing only stops following. The flag
is never turned off, since snapd refuses Myna's refreshes without it.

The extension's step asks the user's own gnome-shell over the session bus
(`org.gnome.Shell.Extensions.EnableExtension`): no polkit, no prompt. The
call only adds the uuid to `enabled-extensions`; gnome-shell starts the
extension once that setting changes, so the step waits until
`GetExtensionInfo` reports it running, for up to 5 s. A system copy
gnome-shell already lists runs at once on X11 and Wayland alike, so no
re-login is asked for. A copy installed since login gets no call, since
gnome-shell refuses it: the step writes what `EnableExtension` would, the
uuid added to `enabled-extensions` and taken out of `disabled-extensions`,
and gnome-shell starts it at the next login. While it waits for that, the
last step shows a dimmed sentence under Set up shortcut naming what stays off
until then, with a Log Out button that asks the desktop's session manager
(`platform/logout.rs`: GNOME's normal mode, Plasma's prompt, Xfce's dialog; each
confirms and none forces). The settings window shows the same sentence in a
banner with Log Out. The same holds when the extension GNOME runs is
not the one the deb installed (Ubuntu 27.04's own package ships an older copy
that reports active): the path and version `GetExtensionInfo` reports are
compared with the copy the next login loads, and Diagnostics says
"replaced at the next login". Diagnostics
reports the extension "installed since login, starts at the next one" rather
than "not installed". A failed write names the setting it wrote in the
report. An extension out of the wizard's reach (above) is not a step and is
never mentioned: it holds neither Next nor the move on.

A component snapd is still installing counts as missing
(`onboarding::while_installing`) whatever a read finds half-way: the
backend's slot is published, and discovery finds it, minutes before its
model has arrived. Next and the automatic move on therefore wait for the
change. Dismissing a prompt stops the run silently, the button offering
again what is still missing. A refusal, a request snapd rejects (Myna
without the flag: "feature flag validation failed"), a change that fails or
gnome-shell refusing the extension stops it with a toast whose Details open
the report, which names the failed step as what it was: the set-up's
failed `snap` command with its exit status and error, snapd's request, its
HTTP status (202 for a change that failed after snapd accepted it) and
snapd's error, or the D-Bus call. The button then offers again, sized for
what is still missing. Closing the wizard stops following; snapd's change
carries on.

A change snapd is already running to install a missing snap, started in a
terminal or by a wizard since closed, is followed the same way instead of
offering the button: it reads "Installing…" over that step. It is found in
`/v2/changes?select=in-progress` as an unfinished `install-snap` change
whose summary names the snap. Such a change failing only puts the button
back, since it was not this window's action.

Installing may still happen elsewhere, so the component step re-assesses the
machine whenever the wizard regains focus, and every 2 s while something
required is missing and no run is going. Next stays insensitive until the
required components are found.

Both installs ask for `edge`, the only channel both snaps are published to,
and wait for the flag: snapd refuses to install a snap declaring a user
daemon unless `experimental.user-daemons` is set or its snap-id is on the
hardcoded allowlist in snapd's `overlord/snapstate/snapstate.go`, so an App
Center install of Myna fails on every stock machine. A plain install of the
model is a working backend: the install hook selects an engine, and selecting
one installs its model component.

The settings window never shows an install command either. When its
Diagnostics page finds Myna or every model missing (removed while the window
was open), it names what is missing over a "Set up Dictation" row whose suggested
"Set up" button opens this wizard (`win.setup`); the button marks the row as
the way on, and the whole row activates it. That group comes first on the page, above the
performance warnings and the report, since it is the only thing there to act
on; the copied report states the missing component without a command.

## Finishing setup

Leaving the component step makes a backend active and restarts the daemon, so
the shortcut step finds dictation running. When the button's run ends with
nothing left to install, or a re-assessment finds the last missing component
while the step shows, the step does this by itself, then the button's
"Installed" shows for a second and the wizard moves on. An extension out of
reach does not hold that move. Only those transitions count: opening the
step with everything already installed waits for Next, so a re-run of the
wizard does not rush past it, and so does a disabled extension found elsewhere
to be the last piece. Next during the pause moves on at once without
setting up again. With no backend connected, the switch prefers the
offered model among those installed. A run that installed the model
connected it, so the step only restarts; otherwise snapd's base
declaration usually auto-connected it (both snaps share a publisher), and
the switch below connects it as the user if not.

Setting up ends once the restarted daemon has claimed
`com.canonical.Myna.Dictation` again, a new owner of the name (0.4 s after
`systemctl --user restart` returns on Noble), watched on the shortcut step's
own proxy. Moving on as soon as the restart returned showed "Myna is not
running yet" on arrival until the daemon was up. A daemon that has not
claimed it after 10 s is left for the shortcut step to report.

Setting up usually takes a fraction of a second (a restart), so for its
first second only Next goes insensitive; a spinner that flashed past read as
a glitch. Past that second a spinner and the stage below show under the
button, and the
header's back arrow goes until setting up ends: leaving then would strand a
connect or a restart in flight. The arrow stays through that first second,
since hiding it flashed it the same way; Back then lets the setup finish
without moving on.

A failed setup leaves the step as it was, Next retrying, and says so in a
toast whose Details open the report, as a failed install does: setting up
may have started by itself, and a dialog to dismiss would hold up a user who
only wants to go back or close. The report names the failed step (the
`systemctl --user` restart, or snapd's connect request and its HTTP status).
Dismissing the connect's polkit prompt is the user's answer, not a
failure: the step stays silently and Next asks again. Either way, until a
setup succeeds, a warning under the button says "Dictation is not set up
yet. Select Next to try again.", since the toast times out and the step
would otherwise read as ready. The wizard's toasts rise above the footer,
never over Next.

snapd shows that connection while the install change is still fetching the
model, and mounts the backend into Myna's namespace only as the change's
last task. A daemon restarted before then never finds the backend, although
it looks for it at every utterance. So setup first waits, spinner spinning,
until snapd's `/v2/changes?select=in-progress`, read as the user, lists no
unfinished change on Myna or a discovered backend, then decides on a fresh discovery. After 15 min it gives up with the
error dialog, naming the change, and Next retries. `snap_changes::parse_changes`
drops every ready change: that listing also returns a held one, `Hold` and
ready with no tasks, such as the auto-refresh of a snap removed while its
refresh was inhibited (stonking, 2026-09-30), and setup sat under it. Otherwise it runs the active-backend switch,
which costs one polkit prompt: snapd's `manage-interfaces` action is
`auth_admin_keep`, and the restart goes through `systemctl --user`, which needs
none.

The store auto-connects the backend's `hardware-observe` and
`system-observe` plugs (granted 2026-09-23), so the wizard connects neither.
With `hardware-observe` connected at install, the install hook's
`use-engine --auto` can pick the GPU engine, and on an NVIDIA machine the
install downloads the GPU components rather than the int8 model.

A spinner alone read as a hang, so beside it a line says what setup is
doing as it starts doing it (`active_backend::SetupStage`): checking, the
download in bytes or "Waiting for other software changes to finish"
(snapd's summary of the change goes to the log only: it is English and
names snapd's internals), "Setting up speech-to-text model" while it
connects the backend, and "Starting dictation". These use the install
steps' words, never the engine's name, which a first-run user has not been
told, and like the install steps they carry no ellipsis; only the button's
"Installing…" has one, as in the mock. Closing the wizard stops a setup
still waiting on snapd, so nothing is connected or restarted behind it.
While the step polls, the same line shows snap's own error when it cannot
read the machine, rather than only reporting a component missing that it
could not check.

The assessment that opens the wizard or the settings window, each later one
that differs from the last, and each setup stage and outcome, is logged once as a GLib message in the `myna-config` domain: to
the journal when launched from the desktop (`journalctl --user -b | grep
myna-config`), and to stderr from a terminal.

## The keyboard shortcut

The key is a desktop custom shortcut that this unconfined application writes
itself: on GNOME, Myna's entry under
`/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/myna/`
(`myna-platform-linux/src/activation/gnome.rs`); on Xfce, an xfconf `/commands/custom` entry
(`myna-platform-linux/src/activation/xfce.rs`); on Plasma, a kglobalaccel command shortcut
(`myna-platform-linux/src/activation/kde/mod.rs`). It runs `gdbus call ... --method com.canonical.Myna.Dictation.Toggle`
(`shortcut::TOGGLE_COMMAND`, so the deb depends on `libglib2.0-bin`), which
reaches the daemon without `snap run`'s 90-130 ms of startup. A daemon that
still publishes `Shortcut` predates a working `Toggle`, so against one the
entry runs `/snap/bin/myna.toggle`, the snap's poke of the control socket and
what `myna.install-shortcut` writes; whenever the entry's command differs from
the one the running daemon wants, it is rewritten, so a key set up against
either kind follows a snap refresh. The GlobalShortcuts portal was the snap's
key until 2026-10 and is gone (`client/.kb/desktop-integration.md`).

The last step and the Myna page follow the entry's GSettings and the daemon's
bus name live, so a rebind in GNOME Settings shows up at once. Not running
disables the button. A bound key reads "You can trigger Dictation anytime by
using the keyboard shortcut:" over its key caps on the last step; the other
states say what is missing instead.

Finishing setup installs Super+J without asking once the restarted daemon is
on the bus, unless Myna's entry already has a key or another shortcut holds
Super+J: a key the user chose is never replaced silently. While no key is
bound, Set up shortcut is the step's suggested action and Done is plain, so
finishing with nothing to trigger dictation is not the obvious path. Until a
key lands the step holds no room for key caps, so the sentence leads straight
to Set up shortcut; the centred column grows by one row of caps when a key
lands.

On the step and in the settings window's row alike, Set up and Change capture
the key in place. On the step the
key caps become a "Press the new shortcut…" box ("Press a shortcut…" when
there is none), the button becomes Cancel, and Done is insensitive until the
capture ends. Escape, Cancel or leaving the step keeps the key there was; a
refused key turns the box's outline red and is explained under it, in room kept for two
lines so the page does not move, and the capture goes on. Declining a swap
clears that explanation and keeps waiting. A key chosen here survives Back then Next:
the setup that runs on moving on installs Super+J only where no key is set. Focus
lands on Cancel, which says nothing about waiting, so starting a capture announces
the box's own words ("Press the new shortcut…"), and a refusal is announced too,
since the red text is not read where focus is. The Change button's accessible
description names the key bound now. In
the row the keys and button become the prompt and Cancel, and a refused key is
the row's subtitle, since a row has no room under the prompt. The capture:

- takes a chord with Ctrl, Alt or Super, or a lone function or media key, so
  typing is never hijacked; media keys are stored as `XF86<Name>`, the only
  spelling the desktop resolves;
- inhibits the desktop's shortcuts while it waits, as GNOME Settings does, so
  keys GNOME uses reach it (GNOME asks once to allow this);
- asks before taking a key from a desktop action or another custom shortcut,
  and removes it there;
- refuses keys gsd-media-keys binds as `-static` (Super+O for rotation lock):
  it grabs those at login and holds them until logout whatever the setting
  says, so a replaced one would never fire.

## Cost

The startup assessment is the same two snapd reads as a startup
refresh, plus one more for the flag and one D-Bus call to gnome-shell,
run before any window exists, and it is handed to the wizard rather than
repeated there. The shortcut proxy spawns nothing: it is one D-Bus match
per surface. Regaining focus on the component step costs a full re-assessment,
and so does each poll while a component is missing: snapd's snaps, its
connections and its flag, read over its socket, one `GetExtensionInfo`
call to gnome-shell (at most 2 s when it does not answer), a stat of each
extension directory and a scan of `/sys/bus/pci/devices` for an NVIDIA GPU.
While a snap is missing and the flag is on, each re-assessment also
reads snapd's in-progress changes once, to follow an install started
elsewhere. An install reads its change once a second until snapd is done.
Setting up reads snapd's changes over its socket once, and again every 2 s
while snapd is still changing Myna or a backend, plus one discovery after
such a wait.
Reopening the wizard from the menu costs one assessment, and closing it one
startup-sized refresh of the settings window.
