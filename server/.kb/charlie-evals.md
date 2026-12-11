# Preface

Read when adding a case to, running, or changing the charlie-evals corpus: Charles' own dictations, each with the text it should have typed.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

When a dictation comes out wrong, its recording becomes a regression case with a golden reference. `dev/charlie_evals.py` adds cases, runs them on the speech backends installed on the machine, and scores text typed elsewhere (the e2e suite). The corpus is a `myna.testbed.corpus` manifest (`category: charlie`, plus `note` and `recorded` on each clip), so `myna-bench` can read it too.


# Important

- **Privacy** - The audio is a person's voice and the repository is public. The corpus lives outside the tree in `$MYNA_CHARLIE_EVALS` (default `~/myna-charlie-evals`, mode 700). Never commit it, attach it to a release, upload it to CI or copy it anywhere but Charles' laptop and chug. Only the golden text of the seed cases is quoted in the tree (tests).
- **Adding** - One line, from a past dictation (history time, with Keep a Record on) or any 16-bit WAV:
  `dev/charlie_evals.py add 1797003850 "Myna is a speech to text application." --language en --note "reads Minya" --expect-fail myna-parakeet="reads Minya"`.
  Defaults: the dictation's language (else `en`), the keyfile's vocabulary (`--vocabulary A,B`, `''` for none), today's or the dictation's date, id `<date>-<stem>`. Pass `--language` when the session's was wrong: the seed's second dictation ran as `hu`.
- **Running** - `make charlie-evals` (`dev/charlie_evals.py run [--backend B] [--case ID]`): every case on every speech provider under `/var/snap/*/common/share/provider/`, batch pace, the vocabulary sent only where the backend's capabilities take keywords (as the daemon does). Exit 1 on any FAIL, ERROR or XPASS. No corpus or no backend prints `charlie-evals: SKIPPED` and exits 0.
- **Judging** - Pass when the words match after `myna.testbed.metrics.normalize` (case and punctuation aside) and every vocabulary word in the golden text is typed as written. A miss prints the word diff (`-Myna +Minya`) and what was heard.
- **Known failures** - `mark ID BACKEND REASON` / `unmark ID BACKEND` (stored in the manifest's `expected_failures`, outside the corpus id). A marked miss is XFAIL and passes the run; a marked case that passes is XPASS and fails it until unmarked. Every mark should point at a task in `~/myna-plan`.
- **E2E** - `e2e-tests/suites/charlie-evals.sh` (`# opt-in`, `# requires: E2E_CHARLIE_DIR`) plays each case through the VM's virtual microphone into the field app on each speech model the VM has, with the case's language and vocabulary in the keyfile, and scores the typed text with `charlie_evals.py score`. `run-suite.sh` sets `E2E_CHARLIE_DIR` from the default location when a corpus is there and not on GitHub Actions; without it the run lists the suite as not run. The host needs `python3-websockets` and `python3-numpy` (installed on chug).


# Architecture

## Publishing for CI (not done; Charles' call)

Running the suite in CI would take: Charles' explicit consent to publish his voice; a private store for the corpus (a private repository or an access-controlled bucket, never a public release asset like `fleurs-smoke-v1`); a secret-scoped download step in `e2e.yml` and the Testflinger job that sets `E2E_CHARLIE_DIR`; artifact hygiene, since suite logs and the VM journal carry transcripts and the WAVs would sit in `out/`; and dropping the `GITHUB_ACTIONS` guard in `run-suite.sh`. Fork PRs must never see it.
