# Preface

Read before changing which model family Myna recommends, the language table behind it, family language coverage, or user language detection.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

`myna_core::language` holds an error-rate table per `(language, family)`: Parakeet v3 FLEURS WER (25 languages, model card), SenseVoice-Small vs Whisper-small Common Voice CER/WER (`zh`, `yue`, `ja`, `ko`, arXiv 2407.04051 Table 6), and Myna's full FLEURS `hi_in` run of IndicConformer CPU (12.02%) vs Whisper large-v3-turbo GPU (31.47%; `server/.kb/model-evaluation.md`). Lowest rate wins; Whisper covers all unmeasured languages. `myna_core::locale` resolves session languages into an ordered `ll`/`ll_CC` list behind `LocaleSource`.

`ModelFamily::languages` lists each family's coverage (Parakeet 25, SenseVoice-Small 4, IndicConformer shipped components, Whisper 99 in tokenizer order), and `endonym` names each language in itself. Settings shows languages by endonym only, never flags.

Caveats:

- `myna-funasr` ships SenseVoice-Small (4 languages: English is not offered, it garbles it; Chinese speech with English words stays Chinese), not the unreleased Large ("50+ languages").
- `zh_TW` routes to FunASR even though SenseVoice writes Simplified script (Whisper with a language hint is untested).
- Whisper table entries use `small` (GPU default) or `large-v3-turbo` (`hi`), flattering Whisper for CPU users who get `base`.
- `myna-indicconformer` covers a language only when its component ships (`INDICCONFORMER_LANGUAGES`; a test keeps coverage and table in sync).


# Important

- Only the most preferred language decides: later `LANGUAGE` entries are fallbacks (`cy:en` is Welsh, not Parakeet).
- Rates are ordinal and cross-dataset; use them only to rank families for one language, never to compare margins or across languages.
- Read language from `g_get_language_names()` (not `LC_*` format categories), falling back to AccountsService `User.Language` only on `LANG=C`, then English.
- Parakeet, FunASR, and IndicConformer coverage must equal their measured table languages (test-enforced), most widely spoken first, with capitalized endonyms. `user_language` maps glibc/legacy codes (`nb`, `fil`, `iw`, `in`, `ji`) to card codes.
- Recommend strictly on transcription quality across all known families, never gated on store availability. Settings queries in three places: `recommend_among` over installed families (General list pill), `recommend` over all families (Install dialog pill + "A better model for ... is available" hint - both pills may show simultaneously as best installed vs best overall), and the setup wizard (`onboarding::model_offer`, which waits for language detection and sets spoken language when installing Whisper or FunASR unless already chosen).
