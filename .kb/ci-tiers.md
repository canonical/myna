# Preface

Read before changing when a GitHub workflow runs, before bringing a change to main, or before watching or rerunning a run.

Read the top-level `.kb/agents.md` file before continuing below.

# Overview

Nothing reaches main without `ready-result` green on the exact commit, and the full matrix runs once per landing batch, never once per fix.

| Event | What runs |
|---|---|
| Push to a branch | nothing |
| Pull request | CI; on update also E2E on GNOME resolute and amd64 builds of snaps that differ from main's |
| `ready` label on a pull request | the full E2E matrix, the native lane, Spread, the deb matrix (relabel after a push) |
| Push to `auto/land-*` | all of that, CI, and every changed snap on both architectures (~25 min) |
| Push to main | CI unless it passed on the commit; snaps and the edge deb, published |
| `ready-targeted.yml` dispatch | the shards holding the named suites, judged against a full run (below) |
| Nightly on main (UTC) | 01:17 images, 02:23 Testflinger, 02:41 native, 03:17 E2E, 04:41 Spread, 05:47 debs |

# Important

## Landing

- Main is signed: cherry-pick with `-S` onto `origin/main`, push `auto/land-<name>`, fast-forward main once CI, snaps and `ready-result` are green. Never push to main while its snaps publish runs: the push cancels it.
- Keep batches small and assemble them on the current `origin/main`. Before the push, run `make check` and `make test-e2e-tools` on the assembled tree: every static red found after the push costs a full matrix.
- Only a regression against main blocks a landing. Read each red as it appears and sort it: product (blocks; drop or fix the commit), test (its fix may ride the next batch), platform (log it, rerun). A red whose cause is unknown counts as a regression until a rerun or the logs say otherwise.
- Rerun only failed jobs (`gh run rerun ID --failed`, once the run has completed). Never restart the matrix for a red that is not in the code; push a new head only when the code itself must change.
- A fix to a few suites is not a new matrix: when a full Ready run on A is green except the shards of suites S, and B on top of A changes only `e2e-tests/` outside `e2e-tests/vm/`, dispatch `ready-targeted.yml` on B with `suites` and `base_run` (A's Ready run id). Its `targeted-result` enforces that rule, and with `post_status` it sets `ready-result` on B. Anything else needs the full matrix.
- A chug pass (`e2e-tests/tools/chug-gate.sh`, `GATE GREEN`) stands in for GitHub only for a platform red (502, 504, artifact or mirror failure, a job that ran no suite), on the same SHA, with that SHA's own builds, rerunning exactly the red shards. It never replaces the store publish or arm64 builds.
- Log every outside failure (GitHub API or artifacts, codeload, Hugging Face, mirrors, the Snap Store) the same hour, with time, URL and run, in the incident logs: they go to the services' owners.

## Watching a run

- A watcher must fail loudly: an empty or error answer from the API is not "still running". Stop after about ten straight failures and say so.
- For a big run, read results from `commits/SHA/check-runs?filter=latest`; `actions/runs/ID/jobs` and `gh run view --json jobs` answer 502 for hours on ~160-job runs.
- `gh` and `lxc` write nothing to a file or pipe from the agent's shell unless piped through `cat` with `</dev/null`.
- Report each red the moment it appears, with its cause, never at the end of the run.

## Workflow mechanics

- `ready-result` (`ready.yml`) is the only check that says a commit passed the matrix.
- GitHub counts a skipped check as passed: a required check's job always runs, and takes that name only when it has something to say.
- A push made with `GITHUB_TOKEN` starts no workflow; only dispatches do. `bump-core-desktop.yml` therefore dispatches CI, snaps and Ready on `auto/land-bump-core-desktop` itself.
- E2E takes a branch's backends from its commit's snaps run. On a branch that is not `auto/land-*`, dispatch `snaps.yml` first; a manual snaps run rebuilds every snap and fetches every model, so it meets every model host's outage.
- A called workflow sees its caller's `github.workflow`: give its concurrency group its own name, and remember artifact names are shared.
- Polling the API from many shards exhausts the installation rate limit and cancels the matrix: pass data between jobs with artifacts and `needs`.
- A job that depends on a skipped job is skipped too. Never mask a red with an ignore list on a job others depend on: it hid 90 skipped shards once.
