# Preface

Read before changing which model family Myna recommends, the language table behind it, family language coverage, or user language detection.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

Everything the client knows of a speech model comes from one catalog. Each speech snap declares its name, description, languages, published error rates and their source, and whether it takes the spoken language in `<name>-snap/speech.json`. `dev/speech-models.py` adds what the snap's own files already say (the components and hardware of each engine from the modelctl manifests, `streaming` from the install hook) and writes `client/myna-core/data/speech-models.json`, which `myna_core::speech_models` reads. `make lint-snaps` fails when it is stale. A new speech snap is a directory with a `speech.json`: no client code names a model.

`myna_core::language` recommends the model with the lowest error rate for the language; the one marked `fallback` (Whisper) covers every unmeasured language. `myna_core::locale` resolves session languages into an ordered `ll`/`ll_CC` list behind `LocaleSource`. `endonym` names each language in itself. Settings shows languages by endonym only, never flags.

Download sizes are in no file: `myna-control`'s `adapters/snap/store.rs` asks the store for the channel Settings installs from, and `downloads.rs` adds up the components of the engines this machine can get. While the store does not answer, the size's line says so: it is never left out, since a page that moves when the answer comes moves what is being clicked.

Caveats:

- `myna-funasr` ships SenseVoice-Small (4 languages: English is not offered, it garbles it; Chinese speech with English words stays Chinese), not the unreleased Large ("50+ languages").
- `zh_TW` routes to FunASR even though SenseVoice writes Simplified script (Whisper with a language hint is untested).
- Whisper's error rates use `small` (GPU default) or `large-v3-turbo` (`hi`), flattering Whisper for CPU users who get `base`.
- `myna-indicconformer` covers a language only when its component ships (`server/tests/test_speech_catalog.py`, which also holds the declared languages to what each server answers).


# Important

- Never write a fact about a model into client code, a size or a snap's name included: declare it in the snap's `speech.json` or derive it in `dev/speech-models.py`.
- Only the most preferred language decides: later `LANGUAGE` entries are fallbacks (`cy:en` is Welsh, not Parakeet).
- Rates are ordinal and cross-dataset; use them only to rank families for one language, never to compare margins or across languages.
- Read language from `g_get_language_names()` (not `LC_*` format categories), falling back to AccountsService `User.Language` only on `LANG=C`, then English.
- Parakeet, FunASR, and IndicConformer coverage must equal their measured table languages (test-enforced), most widely spoken first, with capitalized endonyms. `user_language` maps glibc/legacy codes (`nb`, `fil`, `iw`, `in`, `ji`) to card codes.
- Recommend strictly on transcription quality across all known families, never gated on store availability. Settings queries in three places: `recommend_among` over installed families (General list pill), `recommend` over all families (Install dialog pill + "A better model for ... is available" hint - both pills may show simultaneously as best installed vs best overall), and the setup wizard (`onboarding::model_offer`, which waits for language detection and sets spoken language when installing Whisper or FunASR unless already chosen).

A family is named by a packaging-neutral id (`ModelFamily::id`: `whisper`, `parakeet`, ...), and `ModelFamily::from_id` also reads a provider id carrying the snap's `myna-` prefix. The snap name of a family exists only in Settings' snap code (`myna-config`'s `model_family::FamilySnap`).
