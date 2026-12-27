# Preface

How to cut a release: version number, notes, tag, and publishing. Read before tagging or publishing.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

A release is a signed annotated `vX.Y.Z` tag whose message is the release notes. `dev/version.sh` versions every artifact from it (`.kb/versioning.md`), CI drafts the GitHub Release and builds/releases the snaps to `latest/edge`, the release PPA is uploaded by hand from the tagged checkout, and CI publishes the draft once store and PPA both serve `X.Y.Z`. The GitHub Release is the canonical changelog; posts, store text, and tickets link to it.


# Important

- Pre-1.0: bump minor for releases with features, patch for fixes-only.
- `myna-config-deb/debian/changelog` must release `X.Y.Z` at the tagged commit (carrying the same highlights), or `build-source.sh` refuses the tag.
- Tag with `--cleanup=verbatim` so git does not strip Markdown `#` headings.
- Tag only a commit on `origin/main`; the PPA rejects anything else.
- Test the commit as a store refresh before tagging: `gh workflow run snaps.yml --ref main -f publish=true -f channel=edge/rc1` (only from `main` or a tag) (expires in 30 days, invisible to edge users; sideloads do not test refresh, components, or store connections). `snaps.yml`'s `candidate` job (`dev/release-candidate.sh`) rejects a tag unless a manual run released the tagged commit (or its parent when the tag adds only the `debian/changelog` commit) to a branch. Order: candidate -> changelog commit -> tag.
- After rotating the `store-edge` credential, run `gh workflow run store-credential.yml` to verify parsing and >30 days remaining validity before a full snap build.
- Releases link the PPA and store, never attach `.snap` or `.deb` files (sideloads never refresh). `.github/release-footer.md` appends the install text automatically.


# Architecture

## Release steps

1. `make release-notes > notes.md` drafts user-facing features and fixes since the last tag with referenced GitHub issues (fix commits cite issues in the body, never `Fixes` trailers, so issues close on release rather than merge). Trim to user highlights and drop incidental issue mentions.
2. `dch -v X.Y.Z-0ubuntu1 -D <devel series>` in `myna-config-deb/` with the highlights, commit, and push to `main`.
3. `git tag -s --cleanup=verbatim -F notes.md vX.Y.Z && git push origin vX.Y.Z`. `.github/workflows/release.yml` creates the draft GitHub Release.
4. `.github/workflows/snaps.yml` builds, smoke-tests, and releases all ten snaps (`myna`, `parakeet`, `whisper`, `funasr`, `nemotron`, `indicconformer`, `text`, `translation`, `diarization`, `piper`) to `latest/edge` on amd64 and arm64 (translation on amd64 only until task translation-snap-arm64). The `store-edge` environment admits only `main` and `v*` tags, and only they publish: a push to main releases to `edge/main`, a push to any other branch builds and smoke-tests without the environment or its credential, and a manual `publish` run from a branch fails at once (a branch upload held for manual review once blocked every `myna` upload, 2026-12-12). `make publish-<snap> CHANNEL=latest/edge` is the amd64 fallback. On pushes (not tags/manual runs), snaps whose `dev/snap-inputs.py` hash matches a revision main published reuse it on main and are skipped elsewhere (avoids rebuilding 114 translation components / 3.3 GB).
5. Run `dev/release-snaps.sh X.Y.Z` first: it exits 1 naming every snap that does not yet serve `X.Y.Z` on `latest/edge` (per architecture), and the release-PPA upload waits for it, since a release deb installs from that channel.
   Then upload the release PPA per series from the tagged checkout (`myna-config-deb/AGENTS.md`); Launchpad builds arm64 from the same uploads.
6. `.github/workflows/release-publish.yml` polls twice hourly and publishes the draft once `dev/release-ready.sh X.Y.Z` passes (all snaps at `X.Y.Z` in edge on each architecture `snaps.yml` builds them for, read by `dev/snap-arches.sh`, and PPA serving only `X.Y.Z`). Finish notes in the tag, not the draft.
7. Close each fixed issue with a comment linking the release.

## Pre-release check: user state survives an upgrade

Before step 3, prove that a person's data survives the upgrade to the commit about to be tagged. It needs no publishing: the store half is what the E2E images already hold (the last release's snaps on edge), the new half is the commit's own myna snap and myna-config deb, put in over it by hand.

1. Take the commit's `myna-snap` and `myna-deb (resolute)` artifacts from its Ready run, or build them (`make snap-myna`, `make build-deb`).
2. Run the `upgrade-state` suite (opt-in, so it is named): `gh workflow run ready-targeted.yml --ref BRANCH -f suites="upgrade-state" -f targets="gnome:resolute xubuntu:noble kde:resolute"`, or locally `E2E_MYNA_SNAP=... E2E_MYNA_DEB=... e2e-tests/run-suite.sh ... upgrade-state` (e2e-tests/AGENTS.md).
3. It writes a user's state with the store's myna (the released settings keys, a vocabulary, a chosen speech model, an active custom setup, one real dictation for the history), sideloads the snap and installs the deb with nothing to answer, then reads every key back from the keyfile and from the new daemon, checks the old history is a prefix of the file, the connections are unchanged, a dictation through the custom setup lands, and Settings opens on its main window with the setup listed, no onboarding and no prompt.
4. A red here blocks the tag. A key the new build renames or retypes needs a reader for the old spelling (`.kb/packaging-agnostic-core.md`, Compat), never a migration step that prompts.

### From the last release

`upgrade-state` starts from the image's current edge revisions. A stable user comes from the last release, which has none of the settings, graph and history formats added since. Before step 3 also run `upgrade-from-release` (opt-in: `E2E_UPGRADE_FROM_RELEASE`, set by a dispatch that names it and by every nightly): `gh workflow run ready-targeted.yml --ref BRANCH -f suites="upgrade-from-release" -f targets="gnome:resolute xubuntu:noble kde:resolute"`. It puts myna back to the revision the last release published (the `RELEASED` table in the suite, read from the tag's `snaps.yml` run), installs that release's Parakeet and its model component from the store as the backend, writes the keys that release knew and dictates real words, then sideloads the tree's myna snap, deb, Parakeet and component over it and dictates again. A red blocks the tag. When a release is cut, move the `RELEASED` table to its revisions (the publish jobs of the tag's run print `Revision N created for 'NAME'`).

Cost, measured on run 52028505001: the suite takes 213 s, of which v0.3.3's Parakeet and its component download from the store in about 40 s; the whole targeted run took 35 minutes, mostly building the tree's snaps and the images, and each desktop's shard 12 to 23 minutes with its other suites.

This does not replace `upgrade.sh`, the store's own refresh of a released candidate (step above, `edge/rc1`): a sideload keeps no store components and gets no store-granted connections.

## The edge PPA

`ppa:charles05/myna-edge` tracks `main` via `deb.yml`'s `edge` job (`myna-config-deb/upload-edge.sh`), publishing the same `dev/version.sh` version as edge snaps across `noble`, `resolute`, `stonking`, and `tenacious` (amd64, amd64v3, arm64). When deb-packed inputs change, the sbuild matrix gates the upload. Skipped with a notice if `EDGE_PPA_GPG_KEY` is unset. Keep the series lists in the build matrix and `edge` job in sync when the devel series changes.

Versions are `X.Y.Z+git<n>.<sha>-0ubuntu1~[<release>~]edge<attempt>`: `~edge` sorts below the release PPA's `~ppa`, and `<attempt>` lets re-runs supersede prior attempts of the same commit (re-running an older commit publishes a lower version apt ignores). Moving back to the release PPA requires a downgrade.

The edge deb installs Myna's snaps from `latest/edge/main`, the channel `snaps.yml` releases main's snaps to, so the edge PPA alone drives a fresh install of one commit; the release PPA's deb and every build that names no flavour (the tree, CI's sbuild matrix) install from `latest/edge`. E2E builds Settings with `edge` too (`ppa` on a release tag's run), so its onboarding installs the commit's snaps (`e2e-tests/AGENTS.md`). `upload-edge.sh` passes `PPA_TAG=edge`, `build-source.sh` writes it into `debian/rules` as `MYNA_SNAP_FLAVOUR`, and `client/myna-control/data/snap-channels` maps the flavour to the channel. Snaps installed before keep their channel; Diagnostics names any that differ. Moving the release PPA to `latest/stable` is one line in that file.

The PPA's quota is 8 GiB and counts every superseded publication until it is deleted: from git1970 on (2026-12-24) Launchpad rejected uploads by mail while `dput` still said "Successfully uploaded". The `edge` job now prunes before it uploads (`myna-config-deb/edge_ppa.py prune --keep 3`, the three newest commits stay; it deletes superseded publications too, which until 2026-12-26 it did not, so the quota filled again) and fails when a series does not publish within 30 minutes (`edge_ppa.py wait`). Pruning needs the owner's token: `EDGE_PPA_LP_CREDS` holds a launchpadlib credentials file of `~charles05` with write access to the PPA; without it the job warns and prunes nothing. Deleted files free their space on Launchpad's schedule, up to a day. Pruning source publications left the superseded *binaries* (myna-config and its dbgsym, 80 MiB per series and architecture, 1720 of them by 2026-12-27, about 53 GiB of files) to Launchpad's own removal, a day on, so a busy day of main commits filled the quota again (git2201 never reached the queue, twice: Launchpad mails a rejection and lists nothing). `prune` now deletes superseded debs too (400 a run; Launchpad refuses to delete a dbgsym itself and clears the ones of a deleted deb on its own schedule, so 2026-12-27's 820 deletions left 860 dbgsym files to wait out) and the edge builds make no dbgsym (`~edge` in `debian/rules` sets `noautodbgsym`).

One-time bootstrap (if setting up or rotating the bot key):

1. Create PPA `myna-edge` under `~charles05` with processors `amd64`, `arm64`, `amd64v3` (debug symbols off).
2. Create/reuse bot `myna-ci` (do NOT add to `canonical-desktop-team`) and grant upload to `myna-edge` only via `launchpadlib` (`ppa.newPackageUploader(person=bot, source_package_name='myna-config')`, or `newComponentUploader(..., 'main')` if `checkUpload` refuses).
3. Generate a passwordless 2-year RSA-4096 signing key, upload to `keyserver.ubuntu.com`, register on `~myna-ci/+editpgpkeys`, and store via `gpg --armor --export-secret-keys <FPR> | gh secret set EDGE_PPA_GPG_KEY --repo canonical/myna` (shred exported key).
4. Trigger `deb.yml` on `main` and verify at https://launchpad.net/~charles05/+archive/ubuntu/myna-edge/+packages . Renew the key before expiry (Launchpad rejects expired keys silently).
