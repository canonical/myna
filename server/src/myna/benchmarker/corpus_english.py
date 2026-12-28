"""Build the English recorded-speech corpus tier from LibriSpeech.

    myna-bench download-corpus [--out corpus/english] [-n 12] [--select balanced]

Real English human speech with exact reference transcripts, so WER is
trustworthy - the synthetic espeak tier is out-of-distribution and its WER is
misleading across architectures (streaming transducers can swing from ~0% on
real voice to ~45% on espeak).

Source: LibriSpeech (Panayotov et al., ICASSP 2015), CC-BY-4.0, real read
English at 16 kHz. ``--subset`` picks the split: the ``-clean`` ones are
well-recorded speech, the ``-other`` ones LibriSpeech's deliberately harder half
(accented, noisier, lower-fidelity) - the pair papers quote WER on. One split
per output dir, so an ``-other`` tier needs its own ``--out``. Each ~330 MB
download is cached; corpora are regenerated on demand, not committed.

Two selection strategies (``--select``):

``archive`` (the original, kept so ``manifest.json`` reproduces bit-for-bit)
    the first N utterances in archive order. Cheap, but dev-clean's archive
    order means all N land on *one* speaker - a WER computed over it measures
    one voice, not the language.

``balanced`` (use this for accuracy benchmarks)
    round-robin over every speaker in the split (40 in dev-clean, 33 in
    test-other), taking utterances in sorted order per speaker, so N clips
    spread evenly across speakers and - since LibriSpeech's eval splits are
    sex-balanced - roughly evenly across M/F.

Either way a couple of seeded-noise variants are appended. Speaker id is
recoverable from the clip id (``librispeech-<speaker>-<chapter>-<utt>``), so
per-speaker WER can be broken out without extra manifest fields.

Requires ffmpeg (FLAC decode). Network is needed only for the download.
"""

from __future__ import annotations

import argparse
import contextlib
import gzip
import hashlib
import json
import subprocess
import tarfile
import time
import urllib.error
import urllib.request
import zlib
from array import array
from collections.abc import Iterator
from pathlib import Path
from typing import Any

from myna.benchmarker._audio import NOISE_SEED, NOISE_SNR_DB, mix_noise, write_wav
from myna.testbed.corpus import stamp_corpus

RATE = 16_000
BASE_URL = "https://www.openslr.org/resources/12"
# openslr.org answers 503 for hours at a time. Tarballs we mirror (same bytes,
# CC-BY-4.0) are fetched from the mirror first and checked against the pinned
# sha256, and openslr.org stays the fallback.
MIRROR_URL = "https://github.com/canonical/myna/releases/download/corpus-librispeech-dev-clean"
MIRRORED = {
    f"{BASE_URL}/dev-clean.tar.gz": (
        f"{MIRROR_URL}/dev-clean.tar.gz",
        "76f87d090650617fca0cac8f88b9416e0ebf80350acb97b343a85fa903728ab3",
    ),
}
LICENSE = "CC-BY-4.0"
N_NOISE = 2


def notice_for(subset: str) -> str:
    return f"""\
Real recorded-speech corpus tier (T25)

Derived from the LibriSpeech ASR corpus ({subset}), redistributed under its
original licence. Regenerate with: myna-bench download-corpus

  Source:  {BASE_URL}/{subset}.tar.gz
  Licence: CC-BY-4.0  (https://creativecommons.org/licenses/by/4.0/)
  Cite:    V. Panayotov, G. Chen, D. Povey, S. Khudanpur, "Librispeech: an ASR
           corpus based on public domain audio books", ICASSP 2015.

Each clip's source utterance id and licence are in the manifest. Audio is
decoded to 16 kHz mono S16LE WAV; "noise" clips add seeded Gaussian noise at
{NOISE_SNR_DB:.0f} dB SNR.
"""


def _remote_size(url: str) -> int | None:
    """Content-Length for ``url``, or None when it cannot be asked."""
    request = urllib.request.Request(url, method="HEAD")  # noqa: S310
    try:
        with urllib.request.urlopen(request, timeout=30) as resp:  # noqa: S310
            return int(resp.headers.get("Content-Length") or 0) or None
    except (OSError, ValueError):
        return None


def download(url: str, dest: Path) -> Path:
    """Fetch a split tarball, or reuse a *complete* cached one.

    Two things here are not decoration. The download goes to a ``.part`` file
    and is renamed only once it finishes, so an interrupted one can never be
    mistaken for a cache hit; and a pre-existing cache is checked against the
    server's Content-Length before it is trusted. Without either, a download
    killed at 7% left a 25 MB stub that every later run reported as "using
    cached" and then failed on deep inside tarfile, with a gzip EOFError that
    names neither the file nor the cause.

    The progress line matters more than it looks too: this is a 330 MB download
    in a tool someone runs once, and a silent five-minute pause reads as a hang.
    """
    dest.parent.mkdir(parents=True, exist_ok=True)
    expected = _remote_size(url)
    if dest.exists() and dest.stat().st_size:
        have = dest.stat().st_size
        if expected is None:
            # Offline, or a server that will not answer a HEAD. Use the cache
            # and let the archive reader report it if it is short.
            print(f"using cached {dest} ({have >> 20} MB, unverified - server did not answer)")
            return dest
        if have == expected:
            print(f"using cached {dest} ({have >> 20} MB)")
            return dest
        print(
            f"cached {dest} is {have >> 20} MB, expected {expected >> 20} MB "
            "- refetching (an earlier download did not finish)"
        )

    part = dest.with_suffix(dest.suffix + ".part")
    mirrored = MIRRORED.get(url)
    try:
        fetched = False
        if mirrored:
            mirror, pinned = mirrored
            print(f"downloading {mirror}\n  -> {dest}")
            try:
                _fetch_with_retry(mirror, part)
                _check_sha256(part, pinned)
                fetched = True
            except (OSError, ValueError) as error:
                print(f"\n  mirror failed ({error}); falling back to {url}")
        if not fetched:
            print(f"downloading {url}  ({(expected or 0) >> 20 or '~330'} MB)\n  -> {dest}")
            _fetch_with_retry(url, part)
            if mirrored:
                _check_sha256(part, mirrored[1])
    except BaseException:
        # Includes KeyboardInterrupt: a half-written .part left behind is the
        # whole failure mode this function exists to prevent.
        part.unlink(missing_ok=True)
        raise
    part.replace(dest)
    return dest


def _check_sha256(path: Path, want: str) -> None:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        while block := f.read(1 << 20):
            digest.update(block)
    if digest.hexdigest() != want:
        raise ValueError(f"sha256 {digest.hexdigest()} is not the pinned {want}")


# The host answered 503 to two CI builds within the hour; it comes back.
FETCH_ATTEMPTS = 5
FETCH_BACKOFF_S = 5.0
FETCH_TIMEOUT_S = 60


def _transient(error: BaseException) -> bool:
    """A server error or a timeout: what trying again can cure. A 404, a bad
    certificate or a short body will say the same next time."""
    if isinstance(error, urllib.error.HTTPError):
        return error.code >= 500
    if isinstance(error, urllib.error.URLError):
        return isinstance(error.reason, TimeoutError)
    return isinstance(error, TimeoutError)


def _fetch_with_retry(url: str, part: Path) -> None:
    """``_fetch`` again, with a doubling pause, while the failure is transient."""
    for attempt in range(1, FETCH_ATTEMPTS + 1):
        try:
            _fetch(url, part)
            return
        except (OSError, ValueError) as error:
            if attempt == FETCH_ATTEMPTS or not _transient(error):
                raise
            pause = FETCH_BACKOFF_S * 2 ** (attempt - 1)
            print(f"\n  {error}; try {attempt + 1} of {FETCH_ATTEMPTS} in {pause:.0f} s")
            time.sleep(pause)


def _fetch(url: str, part: Path) -> None:
    with (
        urllib.request.urlopen(url, timeout=FETCH_TIMEOUT_S) as resp,  # noqa: S310
        part.open("wb") as out,
    ):
        total = int(resp.headers.get("Content-Length") or 0)
        received = 0
        while block := resp.read(1 << 20):
            out.write(block)
            received += len(block)
            if total:
                pct = received / total * 100
                print(
                    f"  {pct:5.1f}%  {received >> 20} / {total >> 20} MB\r",
                    end="",
                    flush=True,
                )
    print()
    if total and received != total:
        raise OSError(f"got {received} bytes, expected {total}")


def decode_audio(data: bytes) -> array[int]:
    """Decode any audio ffmpeg reads (FLAC, float WAV) to 16 kHz mono S16LE samples."""
    pcm = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
            "ffmpeg",
            "-loglevel",
            "error",
            "-i",
            "pipe:0",
            "-ar",
            str(RATE),
            "-ac",
            "1",
            "-f",
            "s16le",
            "pipe:1",
        ],
        input=data,
        stdout=subprocess.PIPE,
        check=True,
    ).stdout
    return array("h", pcm)


def open_split(tar_path: Path) -> contextlib.AbstractContextManager[tarfile.TarFile]:
    """Open a split tarball, turning a short or corrupt one into advice.

    A truncated archive fails deep inside tarfile with a gzip EOFError that
    names neither the file nor the cause. This is reachable whenever the cache
    predates the atomic download below, or the disk filled mid-write.
    """

    @contextlib.contextmanager
    def _reader() -> Iterator[tarfile.TarFile]:
        try:
            with tarfile.open(tar_path, "r:gz") as tar:
                yield tar
        except (EOFError, tarfile.ReadError, gzip.BadGzipFile, zlib.error) as exc:
            size = tar_path.stat().st_size if tar_path.exists() else 0
            raise SystemExit(
                f"{tar_path} is not a complete archive ({size >> 20} MB): {exc}. "
                f"Delete it and re-run - the download will restart:\n  rm {tar_path}"
            ) from exc

    return _reader()


def _read_member(tar: tarfile.TarFile, member: tarfile.TarInfo) -> bytes:
    stream = tar.extractfile(member)
    if stream is None:
        raise AssertionError("Invariant failed: stream is not None")
    return stream.read()


def collect(tar_path: Path, n: int, prefix: str) -> list[tuple[str, array[int], str]]:
    """The first ``n`` utterances in archive order, with their transcripts."""
    pcm: dict[str, array[int]] = {}
    text: dict[str, str] = {}
    with open_split(tar_path) as tar:
        for member in tar:
            name = member.name
            if not (member.isfile() and name.startswith(prefix)):
                continue
            if name.endswith(".trans.txt"):
                for line in _read_member(tar, member).decode().splitlines():
                    utt_id, _, transcript = line.partition(" ")
                    text[utt_id] = transcript
            elif name.endswith(".flac") and len(pcm) < n:
                pcm[Path(name).stem] = decode_audio(_read_member(tar, member))
    return [(uid, pcm[uid], text[uid]) for uid in pcm if uid in text]


def _speaker(utt_id: str) -> str:
    """``2277-149896-0026`` -> ``2277``."""
    return utt_id.split("-", 1)[0]


def _chapter(utt_id: str) -> str:
    """``2277-149896-0026`` -> ``2277-149896``."""
    speaker, chapter, _ = utt_id.split("-", 2)
    return f"{speaker}-{chapter}"


def _by_id(item: tuple[str, list[str]]) -> int:
    """Sort speakers numerically, so 84 precedes 174 (str order would not)."""
    return int(item[0])


def _round_robin(by_speaker: dict[str, list[str]], n: int) -> list[str]:
    """Take one utterance per speaker per pass, speakers in sorted id order.

    Deterministic, and it degrades sanely: with fewer speakers than ``n`` it
    wraps for a second (third, ...) utterance each; with more speakers than
    ``n`` it takes one each from the lowest-numbered speakers.
    """
    picked: list[str] = []
    depth = 0
    while len(picked) < n:
        row = [utts[depth] for utts in by_speaker.values() if depth < len(utts)]
        if not row:  # exhausted every speaker
            break
        picked.extend(row[: n - len(picked)])
        depth += 1
    return picked


def _index(tar_path: Path, prefix: str) -> tuple[dict[str, str], dict[str, list[str]]]:
    """Transcripts and per-speaker utterance ids, without decoding any audio."""
    text: dict[str, str] = {}
    by_speaker: dict[str, list[str]] = {}
    with open_split(tar_path) as tar:
        for member in tar:
            name = member.name
            if not (member.isfile() and name.startswith(prefix)):
                continue
            if name.endswith(".trans.txt"):
                for line in _read_member(tar, member).decode().splitlines():
                    utt_id, _, transcript = line.partition(" ")
                    text[utt_id] = transcript
            elif name.endswith(".flac"):
                utt_id = Path(name).stem
                by_speaker.setdefault(_speaker(utt_id), []).append(utt_id)
    return text, by_speaker


def _decode_selected(
    tar_path: Path, wanted: list[str], text: dict[str, str]
) -> list[tuple[str, array[int], str]]:
    """Decode only ``wanted``, in that order. A gzip stream can't be seeked,
    so this is a second pass over the tarball."""
    remaining = set(wanted)
    pcm: dict[str, array[int]] = {}
    with open_split(tar_path) as tar:
        for member in tar:
            if not (member.isfile() and member.name.endswith(".flac")):
                continue
            utt_id = Path(member.name).stem
            if utt_id in remaining:
                pcm[utt_id] = decode_audio(_read_member(tar, member))
                remaining.discard(utt_id)
                if not remaining:
                    break
    return [(uid, pcm[uid], text[uid]) for uid in wanted if uid in pcm]


def collect_balanced(tar_path: Path, n: int, prefix: str) -> list[tuple[str, array[int], str]]:
    """``n`` utterances spread round-robin over every speaker in the split."""
    text, by_speaker = _index(tar_path, prefix)
    by_speaker = {spk: sorted(utts) for spk, utts in sorted(by_speaker.items(), key=_by_id)}
    wanted = [uid for uid in _round_robin(by_speaker, n) if uid in text]
    print(f"selected {len(wanted)} clips across {len({_speaker(u) for u in wanted})} speakers")
    return _decode_selected(tar_path, wanted, text)


KEYWORD_SET = Path(__file__).with_name("keywords-dev-clean.json")


def load_keyword_set(path: Path, field: str, expected: str) -> dict[str, Any]:
    """A frozen keyword set, refused unless its ``field`` names ``expected``
    (the split or locale it was mined from)."""
    frozen: dict[str, Any] = json.loads(path.read_text(encoding="utf-8"))
    if frozen[field] != expected:
        raise SystemExit(f"{path} is a {frozen[field]} keyword set, not {expected}")
    return frozen


def clip_keywords(clip: dict[str, Any]) -> list[str]:
    """The list a keyword clip sends: its keywords, then its distractors."""
    return [*clip["keywords"], *clip["distractors"]]


def collect_keyword_set(
    tar_path: Path, prefix: str, subset: str, keyword_set: Path
) -> tuple[list[tuple[str, array[int], str]], dict[str, list[str]]]:
    """The utterances a frozen keyword set names, and each one's keyword list
    (its keywords, then its distractors).

    The set is checked in rather than re-derived, so every run scores the same
    lists. It was mined once from dev-clean itself, no new data:

    1. Shipped Parakeet v3 int8, batch mode, over all 2703 utterances
       (2.29% WER). Every reference word the aligned hypothesis got wrong was a
       candidate if it had four or more letters and appeared at most 12 times
       across dev-clean and test-other transcripts (at most 3 when it is a
       lowercase /usr/share/dict word): 479 candidates.
    2. Hand-pruned to 196 names and rare words - "Siobhan" and "kernel/kennel"
       cases such as Shimerda, Verloc, mantel, currant, tryst. Dropped:
       British/American and archaic spellings (colour, look'd), compounds the
       model split (bird-like), inflection-only errors (captains), alignment
       artefacts, and common words a user would never list. Names are cased as
       written; the references are upper case, so as-written recall is judged
       on the hypothesis alone.
    3. Per keyword, up to three clips whose reference contains it, baseline
       misses first. A clip's keywords are every vocabulary entry in its
       reference; its distractors are three that are not: the two spelled
       closest to one of its reference words, and one at random (seeded).

    Refuses a set whose split, clips or references do not match the tarball,
    because a keyword scored against the wrong text measures nothing.
    """
    frozen = load_keyword_set(keyword_set, "subset", subset)
    text, _ = _index(tar_path, prefix)
    drifted = [uid for uid, clip in frozen["clips"].items() if text.get(uid) != clip["text"]]
    if drifted:
        raise SystemExit(
            f"{keyword_set}: {len(drifted)} clip(s) missing from {subset} or with a different "
            "reference: " + ", ".join(drifted[:10])
        )
    wanted = sorted(frozen["clips"])
    keywords = {uid: clip_keywords(frozen["clips"][uid]) for uid in wanted}
    print(f"selected {len(wanted)} keyword clips")
    return _decode_selected(tar_path, wanted, text), keywords


# Gap of digital silence spliced between concatenated utterances: long enough
# to read as a natural pause (so a streaming adapter's endpointer sees a real
# boundary, not a click), short enough not to inflate the target duration.
LONG_FORM_GAP_SECONDS = 0.4


def long_form_entry(
    out_dir: Path, tar_path: Path, minutes: float, subset: str
) -> dict[str, object]:
    """One continuous clip: a whole LibriSpeech chapter, read in order.

    Individual LibriSpeech utterances are single sentences (a few seconds
    each) — no clip in the per-utterance tiers exercises a long dictation
    session, and none is long enough to exercise rolling-window / buffer
    invariants a streaming adapter only hits after minutes of audio. A
    chapter is one speaker reading continuously, so concatenating its
    utterances in order (utterance number == reading order) reproduces
    that: real long-form speech with an exact reference transcript, rather
    than one clip repeated or synthetic TTS stretched out.

    Picks the chapter with the most utterances in the split (more headroom
    to reach ``minutes``), decodes it in order, and stops as soon as the
    accumulated audio reaches the target — never mid-utterance, so the
    transcript is never truncated mid-word. A chapter shorter than the
    target is used in full (warns rather than failing). Writes the WAV into
    ``out_dir/audio`` and returns the manifest entry — callers own the
    manifest (and NOTICE) file itself, so this drops into either a
    standalone tier or as one more entry alongside the per-utterance ones.
    """
    prefix = f"LibriSpeech/{subset}/"
    target_seconds = minutes * 60

    text: dict[str, str] = {}
    by_chapter: dict[str, list[str]] = {}
    with open_split(tar_path) as tar:
        for member in tar:
            name = member.name
            if not (member.isfile() and name.startswith(prefix)):
                continue
            if name.endswith(".trans.txt"):
                for line in _read_member(tar, member).decode().splitlines():
                    utt_id, _, transcript = line.partition(" ")
                    text[utt_id] = transcript
            elif name.endswith(".flac"):
                utt_id = Path(name).stem
                by_chapter.setdefault(_chapter(utt_id), []).append(utt_id)

    chapter_id, utt_ids = max(by_chapter.items(), key=lambda kv: len(kv[1]))
    utt_ids = sorted(utt_ids)
    print(f"longest chapter: {chapter_id} ({len(utt_ids)} utterances)")

    pcm_by_id: dict[str, array[int]] = {}
    with open_split(tar_path) as tar:
        wanted = set(utt_ids)
        for member in tar:
            if not (member.isfile() and member.name.endswith(".flac")):
                continue
            utt_id = Path(member.name).stem
            if utt_id in wanted:
                pcm_by_id[utt_id] = decode_audio(_read_member(tar, member))
                wanted.discard(utt_id)
                if not wanted:
                    break

    gap = array("h", bytes(2 * int(LONG_FORM_GAP_SECONDS * RATE)))
    samples = array("h")
    texts: list[str] = []
    used = 0
    for utt_id in utt_ids:
        if utt_id not in pcm_by_id or utt_id not in text:
            continue
        if samples:
            samples.extend(gap)
        samples.extend(pcm_by_id[utt_id])
        texts.append(text[utt_id])
        used += 1
        if len(samples) / RATE >= target_seconds:
            break
    if not samples:
        raise SystemExit(f"chapter {chapter_id} yielded no usable audio")
    if len(samples) / RATE < target_seconds:
        print(
            f"warning: chapter {chapter_id} only has {len(samples) / RATE:.1f}s "
            f"({used} utterances) — short of the {target_seconds:.0f}s target"
        )

    audio_dir = out_dir / "audio"
    audio_dir.mkdir(parents=True, exist_ok=True)
    clip_id = f"librispeech-{chapter_id}-longform"
    duration = write_wav(audio_dir / f"{clip_id}.wav", samples, RATE)
    print(f"  {clip_id:<30} long-form {duration:6.2f}s  ({used} utterances)")

    return {
        "id": clip_id,
        "path": f"audio/{clip_id}.wav",
        "text": " ".join(texts),
        "language": "en",
        "category": "long-form",
        "duration_seconds": round(duration, 3),
        "sample_rate_hz": RATE,
        "channels": 1,
        "source": (
            f"librispeech:{subset}:{chapter_id} "
            f"({used} utterances concatenated, {LONG_FORM_GAP_SECONDS}s silence gap)"
        ),
        "license": LICENSE,
    }


def build(
    out_dir: Path,
    tar_path: Path,
    n: int,
    *,
    subset: str = "dev-clean",
    select: str = "archive",
    manifest_name: str = "manifest.json",
    long_form_minutes: float | None = None,
    keyword_set: Path = KEYWORD_SET,
) -> Path:
    prefix = f"LibriSpeech/{subset}/"
    # UD129 category: the "-other" splits are LibriSpeech's harder half —
    # accented and lower-fidelity recordings — so they land in "accent", not
    # "quiet". Keeps `bench.py --category` honest across tiers.
    category = "accent" if subset.endswith("-other") else "quiet"
    audio_dir = out_dir / "audio"
    audio_dir.mkdir(parents=True, exist_ok=True)
    keywords: dict[str, list[str]] = {}
    if select == "keywords":
        clips, keywords = collect_keyword_set(tar_path, prefix, subset, keyword_set)
        n = len(clips)
    elif select == "balanced":
        clips = collect_balanced(tar_path, n, prefix)
    else:
        clips = collect(tar_path, n, prefix)
    if not clips and not long_form_minutes:
        raise SystemExit(f"no clips selected — is this the LibriSpeech {subset} tarball?")

    entries: list[dict[str, object]] = []

    def add(
        clip_id: str,
        samples: array[int],
        txt: str,
        category: str,
        source: str,
        clip_keywords: list[str] | None = None,
    ) -> None:
        duration = write_wav(audio_dir / f"{clip_id}.wav", samples, RATE)
        entries.append(
            {
                **({"keywords": clip_keywords} if clip_keywords else {}),
                "id": clip_id,
                "path": f"audio/{clip_id}.wav",
                "text": txt,
                "language": "en",
                "category": category,
                "duration_seconds": round(duration, 3),
                "sample_rate_hz": RATE,
                "channels": 1,
                "source": source,
                "license": LICENSE,
            }
        )
        print(f"  {clip_id:<30} {category:<6} {duration:6.2f}s")

    for utt_id, samples, txt in clips:
        add(
            f"librispeech-{utt_id}",
            samples,
            txt,
            category,
            f"librispeech:{subset}:{utt_id}",
            keywords.get(utt_id),
        )
    # The keyword tier measures vocabulary, not noise robustness.
    for utt_id, samples, txt in [] if keywords else clips[:N_NOISE]:
        add(
            f"librispeech-{utt_id}-noise-snr{int(NOISE_SNR_DB)}",
            mix_noise(samples, NOISE_SNR_DB, NOISE_SEED),
            txt,
            "noise",
            f"librispeech:{subset}:{utt_id}+noise",
        )

    if long_form_minutes:
        entries.append(long_form_entry(out_dir, tar_path, long_form_minutes, subset))

    # One split per output dir: the NOTICE carries the split's provenance, so
    # mixing splits would silently overwrite one tier's attribution.
    notice_path = out_dir / "NOTICE"
    if notice_path.exists() and f"corpus ({subset})" not in notice_path.read_text(encoding="utf-8"):
        raise SystemExit(
            f"{out_dir} already holds a different LibriSpeech split "
            f"(see its NOTICE) — pass --out for a separate {subset} tier"
        )
    notice_path.write_text(notice_for(subset), encoding="utf-8")
    manifest = out_dir / manifest_name
    manifest.write_text(
        json.dumps(
            {
                "schema_version": 1,
                "generator": "myna-bench download-corpus",
                "generated": {
                    "dataset": "librispeech",
                    "subset": subset,
                    "select": select,
                    "n": n,
                    "noise_snr_db": NOISE_SNR_DB,
                    "noise_seed": NOISE_SEED,
                    "long_form_minutes": long_form_minutes,
                },
                "clips": entries,
            },
            indent=2,
            ensure_ascii=False,
        )
        + "\n",
        encoding="utf-8",
    )
    print(f"corpus id {stamp_corpus(manifest)}")
    return manifest


def is_complete(out_dir: Path, manifest_name: str, n: int, subset: str) -> bool:
    """True when ``out_dir`` already holds exactly the corpus these args build.

    Lets a caller that only needs *a* corpus (CI, which restores one from a
    cache) skip the ~330 MB download. Deliberately strict: a manifest from a
    different split or clip count is not the corpus that was asked for, and a
    missing WAV means a half-written tier, so both re-generate.
    """
    manifest = out_dir / manifest_name
    if not manifest.is_file():
        return False
    try:
        clips = json.loads(manifest.read_text(encoding="utf-8"))["clips"]
    except (ValueError, KeyError):
        return False
    if len(clips) != n + N_NOISE:
        return False
    return all(
        clip.get("source", "").startswith(f"librispeech:{subset}:")
        and (out_dir / clip["path"]).is_file()
        for clip in clips
    )


def require_ffmpeg() -> None:
    """Refuse before the 330 MB download, not after it.

    Every clip is decoded from FLAC through ffmpeg, so a machine without it
    cannot build a corpus at all - and finding that out on the first clip means
    the download was wasted.
    """
    try:
        subprocess.run(["ffmpeg", "-version"], capture_output=True, check=True)  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
    except (OSError, subprocess.SubprocessError) as err:
        raise SystemExit("ffmpeg is required for FLAC decode: sudo apt install ffmpeg") from err


def cmd_download(args: argparse.Namespace) -> None:
    """``download-corpus``: fetch (or reuse) a split and write its manifest."""
    out = Path(args.out)
    manifest_name = args.manifest_name

    if (
        not args.long_form_minutes
        and args.skip_complete
        and is_complete(out, manifest_name, args.n, args.subset)
    ):
        manifest_path = out / manifest_name
        # Stamp even on the skip path: a tier restored from a cache, or built
        # before ids existed, still has to say which corpus it is.
        print(f"{out} already holds this corpus (id {stamp_corpus(manifest_path)}); skipping fetch")
        return

    require_ffmpeg()
    tar_path = (
        Path(args.tarball)
        if args.tarball
        else download(
            f"{BASE_URL}/{args.subset}.tar.gz",
            Path(args.cache) / f"{args.subset}.tar.gz",
        )
    )
    manifest = build(
        out,
        tar_path,
        args.n,
        subset=args.subset,
        select=args.select,
        manifest_name=manifest_name,
        long_form_minutes=args.long_form_minutes,
    )
    print(f"\nwrote {manifest}")
    print(f"Use in bench.yaml:  manifest: {manifest}")
