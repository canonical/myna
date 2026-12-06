# Preface

How to cut a release: the version number, the notes, the tag and what gets published from it. Read before tagging or publishing a release.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

A release is a signed annotated `vX.Y.Z` tag whose message is the release notes. Everything else follows from the tag: `dev/version.sh` versions every artifact from it (`.kb/versioning.md`), CI turns its message into a draft GitHub Release, the snaps and the PPA are uploaded by hand from the tagged checkout, and CI publishes the draft once they carry the version. The GitHub Release is the one place a release is described; posts, store text and tickets link to it.


# Important

- Pre-1.0, bump the minor for any release with features and the patch only for a fixes-only release.
- `debian/changelog` must release `X.Y.Z` at the tagged commit, or `build-source.sh` refuses the tag. Its entry carries the same highlights.
- Tag with `--cleanup=verbatim`. The default cleanup strips lines starting with `#`, which takes the Markdown headings with it.
- Tag a commit on `origin/main`; the PPA refuses anything else.
- Try the commit as a store refresh before tagging it: `gh workflow run snaps.yml --ref main -f publish=true -f channel=edge/rc1` releases it to a branch that edge users never see and that expires after 30 days. A sideloaded snap does not exercise the refresh: it keeps no store components and gets no store-granted connections. A tag is refused without it: `snaps.yml`'s `candidate` job (`dev/release-candidate.sh`) fails the run before anything builds unless a manual run released the tagged commit, or its parent when the tag adds only the `debian/changelog` commit, to a branch. So the order is candidate, then the changelog commit, then the tag; anything else landing in between needs a new candidate.
- After replacing the `store-edge` credential, run `gh workflow run store-credential.yml`: it logs in with the secret and fails on one the store cannot parse or one within 30 days of expiry. A secret pasted wrong otherwise shows only at the publish step, after every snap has built (0.3.3 lost an evening to that).
- Releases link the PPA and the store, never attach a `.snap` or `.deb`: a sideloaded snap is unasserted and never refreshes, a loose deb never updates. The install text is `.github/release-footer.md`, appended to every release's notes.


# Architecture

The steps, in order:

1. `make release-notes > notes.md` drafts the features and fixes since the last tag, internal scopes left out, each followed by the GitHub issues its commit body names (`#79`): a fix commit names its issue in the body, never with a `Fixes` trailer, which would close the issue on the push to `main` rather than on release. Drop a reference that is only a related mention. Cut it down to the highlights a user cares about; keep the full lists only where they help.
2. `dch -v X.Y.Z-0ubuntu1 -D <devel series>` in `myna-config-deb/`, with the highlights as its bullets. Commit it and push it to main.
3. `git tag -s --cleanup=verbatim -F notes.md vX.Y.Z`, then `git push origin vX.Y.Z`. `.github/workflows/release.yml` drafts the GitHub Release from the tag message and the footer.
4. The tag also runs `.github/workflows/snaps.yml`, which builds, smoke-tests and releases the eight snaps (myna-text and myna-translation among them) to edge on amd64 and arm64 runners. The `store-edge` environment has no required reviewer since 2026-12-06: only its branch policy (`**`, `main`, `v*`) gates the credential. `make publish-<snap> CHANNEL=latest/edge` from the tagged checkout is the fallback for amd64.
   The store credential must cover every snap (the current one names none, so it covers all of the account's). myna-text and myna-translation carry every component in each revision (114 for translation, 3.3 GB), so a branch push whose inputs (`dev/snap-inputs.py`) match a revision the workflow already published releases that revision instead of building; tags and manual runs always build.
5. From the tagged checkout, the PPA uploads per series (`myna-config-deb/AGENTS.md`). The PPA builds arm64 from the same uploads.
6. Nothing to do: `.github/workflows/release-publish.yml` polls twice an hour and publishes the draft once `dev/release-ready.sh X.Y.Z` passes, that is, the store's edge serves every snap at `X.Y.Z` on amd64 and arm64 and the PPA publishes no `myna-config` binary of another version. Run the script to see what a release is still waiting for. A draft is public the moment those match, so finish its notes in the tag, not in the draft.
7. Close each issue the notes say this release fixes, with a comment linking the release.

## The edge PPA

`ppa:canonical-desktop-team/myna-edge` follows main, as `edge` does for the snaps. `deb.yml`'s `edge` job runs on every main push, so the deb carries the same `dev/version.sh` as the edge snaps (Settings' version-skew banner compares them). It runs `myna-config-deb/upload-edge.sh`, which stages, signs and dputs the source package for noble, resolute, stonking and tenacious, and Launchpad builds amd64, amd64v3 and arm64. When the push changed what the deb packs the sbuild matrix (all four series) gates the upload; otherwise the source build in the job is the gate. It is skipped with a notice while the `EDGE_PPA_GPG_KEY` secret is unset. When the changelog's devel series changes, edit the series lists in the matrix and in the job together.

Versions are `X.Y.Z+git<n>.<sha>-0ubuntu1~[<release>~]edge<attempt>`: above the previous release, below the next one, and `~edge` sorts below the release PPA's `~ppa` for the same tag. `<n>` rises along main; `<attempt>` is the run attempt, so a re-run uploads a higher version of the same commit. An old run re-run after a newer upload publishes a lower version that apt ignores. Moving a machine from edge back to the release PPA needs a downgrade.

One-time setup, by hand (the job cannot run before it):

1. Create the PPA at https://launchpad.net/~canonical-desktop-team/+activate-ppa : name `myna-edge`, display name `Myna edge`, description "Myna Settings built from every main commit; unreviewed. Release builds: ppa:canonical-desktop-team/myna".
2. On https://launchpad.net/~canonical-desktop-team/+archive/ubuntu/myna-edge/+edit enable the processors amd64, arm64 and amd64v3 (the release PPA's three), leave debug symbols off.
3. Create the bot account at https://login.launchpad.net/ (name `myna-ci`, a mailbox that exists), or reuse a bot. Do not add it to canonical-desktop-team: that grants upload to the release PPA and every other team PPA. Grant it upload to this PPA only, as a team admin, with launchpadlib (`~/.lp_creds` works):
   ```python
   from launchpadlib.launchpad import Launchpad
   lp = Launchpad.login_with('myna-edge-setup', 'production', version='devel')
   ppa = lp.people['canonical-desktop-team'].getPPAByName(distribution=lp.distributions['ubuntu'], name='myna-edge')
   bot = lp.people['myna-ci']
   ppa.newPackageUploader(person=bot, source_package_name='myna-config')
   ppa.checkUpload(person=bot, distroseries=lp.distributions['ubuntu'].getSeries(name_or_version='noble'), sourcepackagename='myna-config', component='main', pocket='Release')  # None means allowed
   ```
   If `checkUpload` refuses, use `ppa.newComponentUploader(person=bot, component_name='main')` instead (a PPA has only `main`): still this archive only.
4. Generate the key, without a passphrase, expiring in two years:
   `gpg --batch --pinentry-mode loopback --passphrase '' --quick-generate-key 'Myna CI <bot mailbox>' rsa4096 sign 2y`
5. Publish it: `gpg --keyserver keyserver.ubuntu.com --send-keys <FPR>`.
6. Register it at https://launchpad.net/~myna-ci/+editpgpkeys : paste `<FPR>`, then decrypt the confirmation mail Launchpad sends the bot mailbox.
7. Store the secret: `gpg --armor --export-secret-keys <FPR> | gh secret set EDGE_PPA_GPG_KEY --repo canonical/myna`, then shred the exported key.
8. Run https://github.com/canonical/myna/actions/workflows/deb.yml on main and watch https://launchpad.net/~canonical-desktop-team/+archive/ubuntu/myna-edge/+packages .

Renew the key before it expires; Launchpad rejects uploads from an expired key silently (the notice goes to the bot mailbox).
