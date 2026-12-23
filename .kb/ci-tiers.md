# Preface

Read this before changing when a GitHub workflow runs, or before bringing a change to main.

Read the top-level `.kb/agents.md` file before continuing below.

# Overview

Nothing reaches main without the full matrix green on the exact commits, and the matrix runs once per merge candidate, not once per push.

| Event | What runs |
|---|---|
| Push to a branch | nothing |
| Draft pull request | CI |
| Pull request update | CI, E2E on GNOME resolute, amd64 builds of the snaps that differ from main's |
| `ready` label on a pull request | the full E2E matrix, the snapless native lane, Spread, the deb on every series and architecture |
| Push to `auto/land-*` | all of that, CI, and every snap on both architectures |
| Push to main | CI unless it passed on the commit, the snaps and the edge deb, published |
| Dispatch of `ready-targeted.yml` with suites | the shards holding those suites, on the desktop:release pairs named, with the same builds and late inputs; judges the landing rule below |
| Nightly on main (UTC) | 01:17 E2E images, 02:23 Testflinger, 02:41 native lane, 03:17 E2E, 04:41 Spread, 05:47 the deb matrix (no upload) |

# Important

- `ready-result` (`ready.yml`) is the check that says a commit passed the matrix. `e2e-fast-result` and `not a candidate` say nothing of the sort.
- GitHub counts a skipped check as passed. A job whose name is, or may become, a required check always runs, and takes that name only when it has something to say.
- The `ready` label asks for the commit the pull request has at that moment. After another push, take it off and put it on again.
- Commits on main are signed, so a pull request lands through a branch: cherry-pick with `-S` onto `origin/main`, push as `auto/land-<name>`, and fast-forward main to it once CI, snaps and `ready-result` are green.
- A push made with `GITHUB_TOKEN` starts no workflow; only `workflow_dispatch` and `repository_dispatch` do. `bump-core-desktop.yml` (weekly) therefore commits the Core Desktop pin to `auto/land-bump-core-desktop`, dispatches CI, snaps and Ready on it, and fast-forwards main only when all three passed. Its main move starts no run either.
- E2E takes a branch's own backends from the snaps run of its commit. To run E2E by hand on any other branch, dispatch `snaps.yml` on it first.
- A called workflow sees its caller's `github.workflow`: its concurrency group starts with its own name, or the workflows of one run cancel each other. They also share one set of artifact names.
- A fix to a few suites is not a new matrix. If a full Ready run on A is green except the shards of suites S, and B on top of A changes only files under `e2e-tests/` other than `e2e-tests/vm/` (which changes the image), then a targeted run of S on B plus A's run counts as Ready for B. Dispatch `ready-targeted.yml` on B with `suites`, and with `base_run` set to A's Ready run id: its `targeted-result` job fails unless the rule holds (A's other jobs green, the red e2e jobs all inside the shards re-run, no file of B outside e2e-tests/ or inside e2e-tests/vm/), and with `post_status` it sets the `ready-result` status on B. Targeted runs rerun whole shards, so a red suite in a shard that was not named is answered too. Anything else B changes needs the full matrix.
- A pass on chug (`e2e-tests/tools/chug-gate.sh`, `GATE GREEN`) stands in for GitHub only for a red that was the platform's (502, 504, artifact or mirror failure, a job that never ran a suite), on the same SHA, with `--art` holding that SHA's own builds (myna snap, config binary, deb, fake and text snaps from its Ready run): a rerun of exactly the shards that were red. A red suite, a different SHA or last night's art never counts, and chug never replaces the store publish or the arm64 builds.
