"""Synthetic dictation for the disfluency tagger: clean sentences with
fillers, repairs and restarts put in, and literal uses of the same words.

    python gen.py <data_dir> <out_dir> [--holdout FILE]... [--train N] [--dev N]

Clean text is SODA and Synthetic-Persona-Chat (sources.py; CC-BY-4.0). The
edits and the templates are written here. A text is whitespace words,
punctuation attached, as a speech model writes it, with one tag a word:
0 KEEP, 1 DELETE, 2 KEEP_STRIP_COMMA, 3 KEEP_CAPITALIZE.

What a repair looks like, beyond what the first tagger saw:
- the cue in any punctuation: "at eight, sorry, nine", "at eight sorry
  nine", "at eight. Sorry, nine.", and none at all (`nopunct`: what a speech
  model that marks nothing writes, lowercase);
- across sentences: "We leave at six. Sorry, we leave at seven.";
- restarts with no cue: "Can you send, can you forward the file";
- explicit commands: "... Scratch that. ...".
And the literal side: the cue words as plain speech ("no wait times",
"please wait", "I'd rather not", "Sorry I'm late."), a cue opening a new
sentence that says something new, and lists of like items.

Every eval set given with --holdout is kept out: an example sharing any
HOLD-word run with one of its prompts or goldens, or a whole one of SHORT
words or more, is dropped, and the count is printed. Sentences are split
into train and dev by dialogue.
"""

from __future__ import annotations

import argparse
import glob
import hashlib
import json
import os
import random
import re
from collections import Counter
from pathlib import Path
from typing import ClassVar

KEEP, DELETE, STRIP, CAP = 0, 1, 2, 3
HOLD = 6
SHORT = 4  # shorter eval texts are too common to hold out

DAYS = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"]
MONTHS = [
    "January", "February", "March", "April", "May", "June", "July", "August",
    "September", "October", "November", "December",
]  # fmt: skip
NUMS = [
    "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    "twelve", "fifteen", "twenty", "thirty", "forty", "fifty", "a hundred",
]  # fmt: skip
COLORS = ["red", "blue", "green", "yellow", "black", "white", "orange", "purple", "grey"]
PLACES = [
    "Paris",
    "London",
    "Berlin",
    "Madrid",
    "Rome",
    "Boston",
    "Denver",
    "Austin",
    "Seattle",
    "Leeds",
]
NAMES = [
    "John",
    "Mary",
    "Alice",
    "Bob",
    "Carol",
    "David",
    "Emma",
    "Frank",
    "Grace",
    "Henry",
    "Priya",
    "Tom",
]
GROUPS = [DAYS, MONTHS, NUMS, COLORS, PLACES, NAMES]
SWAP: dict[str, list[str]] = {w.lower(): g for g in GROUPS for w in g}
SWAP.update(
    {
        "morning": ["afternoon", "evening"], "afternoon": ["morning", "evening"],
        "left": ["right"], "right": ["left"], "bus": ["train", "tram"], "train": ["bus", "plane"],
        "car": ["bike", "bus"], "dog": ["cat"], "cat": ["dog"], "tea": ["coffee"],
        "coffee": ["tea"], "today": ["tomorrow"], "tomorrow": ["today", "yesterday"],
        "yesterday": ["today"], "before": ["after"], "after": ["before"],
        "first": ["second", "last"], "last": ["first", "next"], "big": ["small"],
        "small": ["big"], "early": ["late"], "late": ["early"], "up": ["down"],
        "down": ["up"], "north": ["south"], "south": ["north"], "east": ["west"],
        "west": ["east"], "buy": ["sell"], "open": ["close"], "close": ["open"],
        "upstairs": ["downstairs"], "week": ["month", "fortnight"], "month": ["week", "year"],
        "he": ["she"], "she": ["he"], "his": ["her"], "her": ["his"], "this": ["that", "next"],
    }
)  # fmt: skip

# Editing terms between what is taken back and its repair: (term, weight).
ET = [
    ("no", 6), ("I mean", 7), ("sorry", 6), ("wait", 3), ("no wait", 3), ("or rather", 3),
    ("actually", 3), ("make that", 2), ("correction", 1), ("I should say", 1),
    ("sorry, I mean", 1), ("no sorry", 2), ("oh sorry", 2), ("hold on", 1), ("er, I mean", 1),
    ("um, no", 1), ("sorry, no", 1), ("no, no", 1), ("oops", 1), ("let me correct that", 1),
]  # fmt: skip
ET_TERMS = [t for t, w in ET for _ in range(w)]
RESTART_ET = [
    "",
    "",
    "",
    "",
    "sorry",
    "I mean",
    "let me start over",
    "let me start again",
    "okay so",
    "um",
]
EXPLICIT = ["scratch that", "strike that", "delete that", "forget that", "let me rephrase that",
            "cancel that", "never mind that", "ignore that", "let me say that again"]  # fmt: skip
# Not "I mean": between commas it is a repair's cue, and deleting it alone
# leaves the words it takes back ("Send it to John Mary").
HEDGES = ["like", "like", "like", "you know", "sort of", "kind of", "basically",
          "honestly", "right", "you see"]  # fmt: skip
# Hedges taught as removable, only between commas.
FILLER_DELETE = {
    "like",
    "you know",
    "you see",
    "sort of",
    "kind of",
    "basically",
    "honestly",
}
NUMW = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "twenty",
        "thirty", "forty", "fifty", "hundred"]  # fmt: skip
AUX = ["should", "can", "will", "would", "could", "do", "does", "did", "is", "are", "was",
       "were", "have", "has", "must", "might"]  # fmt: skip
NEG_CONTR = {
    "should": "shouldn't", "can": "can't", "will": "won't", "would": "wouldn't",
    "could": "couldn't", "do": "don't", "does": "doesn't", "did": "didn't",
    "is": "isn't", "are": "aren't", "was": "wasn't", "were": "weren't",
    "have": "haven't", "has": "hasn't", "must": "mustn't", "might": "mightn't",
}  # fmt: skip
# Words that open a sentence after a cue and say something new, not again.
CUE_OPENERS = ("No,", "No", "Sorry,", "Sorry", "Actually,", "Actually", "Wait,", "Wait", "Oh,",
               "Oh", "I mean,", "Well,", "Oh sorry,", "No wait,", "Hold on,")  # fmt: skip
STARTS_CUE = re.compile(
    r"^(no|sorry|actually|wait|oh|i mean|hold on|correction|or rather|make that)\b", re.I
)

# The cue words in plain speech. {n} and {m} are noun phrases, {N} capitalised.
KEEP_TEMPLATES = [
    "I like {n}.", "Do you like {n}?", "We would like {n}.", "It looks like {n}.",
    "It feels like {n}.", "I'd like to see {n}.", "That sounds like {n}.", "Do you know {n}?",
    "You know {n} is closed.", "What I mean is {n}.", "I mean it, {n}.", "Well, {n} is fine.",
    "Actually, {n} works.", "Something like {n} would do.", "Do you mean {n}?", "No, {n}.",
    "No, I want {n}.", "I said no, thanks.", "That is not {n}.", "It is kind of {n}.",
    "The {n}, or {m}, is old.", "{N}, that is, {m}, is fine.", "There is no one here.",
    "We have no more {n}.", "It makes no difference.", "Whether or not {n} matters.",
    "Either {n} or {m} will do.", "In other words, {n} is late.", "It is no longer {n}.",
    "No matter what, {n} stays.", "Not {n}, but {m}.", "We do not have {n}, or {m}.",
    "Is it {n} or {m}?", "It isn't {n}, it is {m}.", "{N}, not {m}.", "Not {n}, {m}.",
    # no
    "No one asked about {n}.", "No way, {n} again?",
    "No, thank you, I already have {n}.", "No problem, {n} can wait.", "We had no choice but {n}.",
    "The answer is no.", "She said no to {n}.", "No, not yet.", "No news about {n} yet.",
    "It's a no from me.", "There is no rush with {n}.", "No worries, {n} is sorted.",
    # wait
    "Please wait for {n}.", "I can't wait to see {n}.",
    "Wait for me at {n}.", "We had to wait an hour for {n}.", "The wait for {n} was long.",
    "Wait until {n} is ready.", "Could you wait a minute?", "Waiting for {n} took ages.",
    "Just wait and see.", "It was worth the wait.", "Wait, what happened to {n}?",
    # sorry
    "Sorry I'm late.", "Sorry for the delay with {n}.", "I'm sorry about {n}.",
    "I'm so sorry to hear that.", "Sorry, I missed your call.", "Sorry to bother you about {n}.",
    "She felt sorry for {n}.", "Better safe than sorry.", "Sorry, could you repeat that?",
    "I'm sorry, but {n} is sold out.", "Say sorry to {n}.", "Sorry, I can't make it.",
    # actually
    "I actually like {n}.", "It was actually {n}.", "Did you actually see {n}?",
    "{N} actually works now.", "Actually, that's a good idea.",
    "We're actually going to need {n}.", "That actually happened.", "It's actually quite good.",
    "Is that actually true?",
    # I mean
    "I mean what I say.", "You know what I mean.",
    "That's not what I mean.", "I mean, it's up to you.", "I meant {n}.",
    # rather
    "I'd rather not.", "I would rather have {n}.", "That's rather good.",
    "It's rather late for {n}.", "I'd rather walk than take {n}.",
    "Rather than {n}, let's get {m}.", "It was a rather long day.",
    # make that, correction, scratch, hold on, oh
    "Can you make that bigger?", "Let's make that a priority.", "I can make that work.",
    "Make that call before noon.", "We'll make that happen.", "Please make that change today.",
    "There is a correction to {n}.", "I made a correction to the report.",
    "Corrections are due Friday.",
    "Don't scratch that table.", "The cat will scratch that chair.", "Start from scratch.",
    "Hold on to {n}.", "Hold on tight.", "Oh, that's lovely.", "Oh no, {n} broke.",
    "Oh, I see.", "Oh well, {n} can wait.", "Oh sorry, I didn't see you there.",
    "Let me rephrase the question for {n}.", "Forget about {n}.", "Never mind {n}.",
    # parallel items, no cue: a list or a contrast stays
    "We need {n}, {m} and a pen.", "Monday, Tuesday and Friday work.", "One, two, three, go.",
    "Red, blue or green?", "Bring {n}, then {m}.", "Ten, maybe twelve people.",
    "Six or seven, I think.", "From {n} to {m}.", "{N} and then {m}.",
    # repeats said on purpose
    "Very, very good.",
    "No, no, it's fine.", "Bye bye.", "Sorry, sorry, my fault.", "It's far, far away.",
    "That that is fine is good.", "Had he had {n}, he would know.",
]  # fmt: skip
KEEP_FILL = ["the red car", "pizza", "Friday", "my sister", "a long walk", "tea", "the new plan",
             "rain", "Tuesday", "twenty minutes", "your idea", "this one", "that song", "Berlin",
             "the report", "the kids", "lunch", "the station", "the budget", "my laptop",
             "the doctor", "the garden", "a taxi", "the second draft", "the invoice"]  # fmt: skip

SENT_SPLIT = re.compile(r"(?<=[.!?])\s+(?=[A-Z\"'])")


def words(text: str) -> list[str]:
    return re.findall(r"[^\W_]+(?:'[^\W_]+)*", text.lower().replace("\u2019", "'"))


def holdout_grams(paths: list[str]) -> set[tuple[str, ...]]:
    """HOLD-word runs of every prompt and golden of the eval sets."""
    texts: list[str] = []
    for path in paths:
        body = Path(path).read_text()
        if path.endswith(".md"):
            texts += re.findall(r"^(?:prompt|golden): (.*)$", body, re.M)
        else:
            for line in body.splitlines():
                row = json.loads(line)
                texts += [row.get(k) for k in ("text", "heard", "intended", "input") if row.get(k)]
                texts += row.get("refs", [])
    grams = set()
    for text in texts:
        w = words(text)
        grams.update(tuple(w[i : i + HOLD]) for i in range(len(w) - HOLD + 1))
        if SHORT <= len(w) < HOLD:
            grams.add(tuple(w))
    return grams


def held(toks: list[str], grams: set[tuple[str, ...]]) -> bool:
    """Whether the text has a run of HOLD words, or a whole shorter text,
    of the held-out sets."""
    w = words(" ".join(toks))
    return any(
        tuple(w[i : i + n]) in grams for n in range(SHORT, HOLD + 1) for i in range(len(w) - n + 1)
    )


def dialogues(data_dir: str) -> list[tuple[str, list[str]]]:
    """(key, turns) from SODA and Synthetic-Persona-Chat."""
    import pandas as pd

    out: list[tuple[str, list[str]]] = []
    for path in sorted(glob.glob(os.path.join(data_dir, "soda", "*.parquet"))):
        df = pd.read_parquet(path, columns=["dialogue"])
        for i, turns in enumerate(df["dialogue"]):
            out.append((f"soda/{os.path.basename(path)}/{i}", [str(t) for t in turns]))
    for path in sorted(glob.glob(os.path.join(data_dir, "spc", "data", "*.csv"))):
        df = pd.read_csv(path)
        col = [c for c in df.columns if "onversation" in c][-1]
        for i, conv in enumerate(df[col].dropna()):
            turns = [re.sub(r"^User \d:\s*", "", ln.strip()) for ln in str(conv).split("\n")]
            out.append((f"spc/{os.path.basename(path)}/{i}", [t for t in turns if t]))
    return out


def good(s: str) -> bool:
    n = len(s.split())
    return 3 <= n <= 28 and s[-1] in ".!?" and s.isascii() and s[0].isupper() and '"' not in s


def is_dev(key: str) -> bool:
    return int(hashlib.sha256(key.encode()).hexdigest(), 16) % 50 == 0


class Pool:
    """Sentences, and pairs of sentences said in one turn."""

    def __init__(self) -> None:
        self.sents: list[str] = []
        self.pairs: list[tuple[str, str]] = []

    def add(self, turns: list[str]) -> None:
        for turn in turns:
            ss = [s for s in SENT_SPLIT.split(turn.strip()) if s]
            ok = [good(s) for s in ss]
            self.sents += [s for s, k in zip(ss, ok, strict=True) if k]
            pairs = zip(ss, ss[1:], ok, ok[1:], strict=False)
            self.pairs += [(a, b) for a, b, ka, kb in pairs if ka and kb]


class Gen:
    def __init__(self, pool: Pool, rng: random.Random):
        bad = (", like,", " like,", "you know,", ", you know", ", I mean,", "I mean,", "sort of,",
               "kind of,", "basically,", ", basically", "you see,", "honestly,")  # fmt: skip
        hard = (", or ", " no ", "No ", "that is,", "I mean", "you know", ", well,", "actually",
                "Actually", "No,", "never", " not ", "n't", "sorry", "Sorry", "wait", "Wait",
                "rather", "make that", "like", "correction", "Oh,", ", ")  # fmt: skip
        self.s = [x for x in pool.sents if not any(b in x for b in bad)]
        self.hard = [x for x in self.s if any(m in x for m in hard)]
        self.intro = [x for x in self.s if any(w.endswith(",") for w in x.split()[1:6])]
        # A sentence, then one opening with a cue word that says something new.
        self.cue_pairs = [
            (a, b) for a, b in pool.pairs if STARTS_CUE.match(b) and not any(x in b for x in bad)
        ]
        self.pairs = [(a, b) for a, b in pool.pairs if not any(x in a + b for x in bad)]
        self.rng = rng
        self.follow: dict[str, list[tuple[int, int]]] = {}
        for si, sent in enumerate(self.s[:200000]):
            ws = sent.split()
            for p in range(1, len(ws) - 1):
                lst = self.follow.setdefault(ws[p - 1].lower().strip(".,!?"), [])
                if len(lst) < 300:
                    lst.append((si, p))
        # Names: words written with a capital mid-sentence, and seldom without.
        mid: Counter[str] = Counter()
        low: Counter[str] = Counter()
        for sent in self.s[:200000]:
            for w in sent.split()[1:]:
                b = w.strip(".,!?;:\"'")
                if b and b[0].isupper() and b != "I":
                    mid[b] += 1
                elif b:
                    low[b] += 1
        self.names = {w for w, c in mid.items() if c >= 3 and low[w.lower()] < c}

    # ---- helpers -------------------------------------------------------
    def base(self) -> list[str]:
        return self.rng.choice(self.s).split()

    def proper(self, word: str) -> bool:
        b = word.strip(".,!?;:\"'")
        return b == "I" or b.startswith("I'") or b in self.names

    def lower_first(self, toks: list[str]) -> list[str]:
        """What a speech model writes for a sentence start no longer at the start."""
        t = list(toks)
        if not self.proper(t[0]):
            t[0] = t[0][0].lower() + t[0][1:]
        return t

    @staticmethod
    def cap(tok: str) -> str:
        return tok[0].upper() + tok[1:]

    @staticmethod
    def strip_end(tok: str) -> str:
        return tok.rstrip(".,!?;:")

    def cue(self, style: str) -> list[str]:
        """An editing term in `style`: comma ("no,"), bare ("no") or stop ("No,")."""
        toks = self.rng.choice(ET_TERMS).split()
        if style == "stop":
            toks[0] = self.cap(toks[0])
        if style != "bare" and (self.rng.random() < 0.93 or toks == ["no"]):
            toks[-1] += ","
        if style == "bare":
            toks = [t.rstrip(",") for t in toks]
        return toks

    def alternative(self, t: list[str], i: int, length: int) -> list[str] | None:
        """Words that could stand where t[i:i+length] stands, and differ."""
        span = t[i : i + length]
        core = self.strip_end(span[-1]).lower()
        first = self.strip_end(span[0]).lower()
        if re.fullmatch(r"\d+", first) or first in NUMW:
            if first.isdigit():
                num = str(
                    self.rng.choice(
                        [int(first) + self.rng.randint(1, 50), self.rng.randint(1, 3000)]
                    )
                )
            else:
                num = self.rng.choice(NUMS)
            alt = [num] + [self.strip_end(w) for w in span[1:]]
        elif core in SWAP and length == 1:
            alt = [self.rng.choice(SWAP[core])]
            if span[0][0].isupper() and i == 0:
                alt = [self.cap(alt[0])]
        elif i > 0 and t[i - 1].lower().strip(".,!?") in self.follow and self.rng.random() < 0.7:
            si, p = self.rng.choice(self.follow[t[i - 1].lower().strip(".,!?")])
            ow = self.s[si].split()
            alt = [self.strip_end(w) for w in ow[p : p + length]]
            alt = [w if self.proper(w) else w.lower() for w in alt]
            if len(alt) < length:
                return None
        else:
            other = self.base()
            if len(other) < length:
                return None
            j = self.rng.randrange(0, len(other) - length + 1)
            alt = [self.strip_end(w) for w in other[j : j + length]]
            alt = [w if self.proper(w) else w.lower() for w in alt]
        if [w.lower() for w in alt] == [self.strip_end(w).lower() for w in span]:
            return None
        if not alt or any(not w for w in alt):
            return None
        return alt

    def pick_span(self, t: list[str]) -> tuple[int, int]:
        n = len(t)
        length = min(self.rng.choice([1, 1, 1, 2, 2, 3]), n - 1)
        i = self.rng.randrange(0, n - length)
        cands = [
            k
            for k, w in enumerate(t[:-1])
            if self.strip_end(w).lower() in SWAP or self.strip_end(w) in self.names
        ]
        if cands and self.rng.random() < 0.45:
            return self.rng.choice(cands), 1
        numeric = [
            k
            for k, w in enumerate(t[:-1])
            if re.fullmatch(r"\d+|" + "|".join(NUMW), self.strip_end(w).lower())
        ]
        if numeric and self.rng.random() < 0.3:
            i = self.rng.choice(numeric)
            return i, min(self.rng.choice([1, 2]), n - i)
        return i, length

    # ---- repairs: return (tokens, tags) --------------------------------
    def substitution(self):
        """X, a cue, then Y in X's place: "at eight, sorry, nine"."""
        t = self.base()
        n = len(t)
        if n < 3:
            return None
        i, length = self.pick_span(t)
        span = t[i : i + length]
        alt = self.alternative(t, i, length)
        if alt is None:
            return None
        ctx_n = min(self.rng.choice([1, 1, 2]), i) if i > 0 and self.rng.random() < 0.45 else 0
        ctx = [self.strip_end(w) for w in t[i - ctx_n : i]]
        if any(not w for w in ctx):
            return None
        prefix, suffix = t[: i - ctx_n], t[i + length :]
        style = self.rng.choices(["comma", "bare", "stop"], [0.62, 0.13, 0.25])[0]
        if not prefix and style == "stop":
            style = "comma"
        rep = ctx + alt
        if style == "comma" and self.rng.random() < 0.9:
            rep[-1] += ","
        elif style == "stop":
            rep[-1] += self.rng.choice([".", ".", ".", "?"])
        et = self.cue(style) if self.rng.random() < 0.95 or style == "stop" else []
        fixed = list(ctx) + list(span)
        if not prefix:
            rep[0] = self.cap(rep[0])
            fixed = self.lower_first(fixed)
        elif ctx_n:
            fixed = [
                c.lower() if c.lower() == t[i - ctx_n + k].lower() else c for k, c in enumerate(ctx)
            ] + list(span)
        pre_tags = [KEEP] * len(prefix)
        if style == "comma" and prefix and prefix[-1][-1].isalnum() and self.rng.random() < 0.2:
            prefix = [*prefix[:-1], prefix[-1] + ","]
            pre_tags[-1] = STRIP
        toks = prefix + rep + et + fixed + suffix
        k = len(prefix) + len(rep) + len(et)
        tags = pre_tags + [DELETE] * (len(rep) + len(et)) + [KEEP] * (len(fixed) + len(suffix))
        if not prefix and fixed[0] != (ctx + list(span))[0]:
            tags[k] = CAP
        return toks, tags

    def resay(self):
        """A sentence said again with one thing changed, the first saying
        going: "We leave at six. Sorry, we leave at seven."."""
        t = self.base()
        if len(t) < 4:
            return None
        i, length = self.pick_span(t)
        alt = self.alternative(t, i, length)
        if alt is None:
            return None
        wrong = t[:i] + alt + t[i + length :]
        if wrong[-1][-1] not in ".!?":
            wrong[-1] += t[-1][-1] if t[-1][-1] in ".!?" else "."
        if i == 0:
            wrong[0] = self.cap(wrong[0])
        use_cue = self.rng.random() < 0.7 or i < 2
        et = self.cue("stop") if use_cue else []
        again = self.lower_first(t) if et and et[-1].endswith(",") else list(t)
        toks = wrong + et + again
        k = len(wrong) + len(et)
        tags = [DELETE] * k + [KEEP] * len(again)
        if again[0] != t[0]:
            tags[k] = CAP
        return toks, tags

    def restart(self):
        """The start said again, going another way, with no cue: "Can you
        send, can you forward the file"."""
        t = self.base()
        if len(t) < 4:
            return None
        k = self.rng.randint(1, min(3, len(t) - 2))
        alt = self.alternative(t, k, 1)
        if alt is None:
            return None
        frag = [self.strip_end(w) for w in t[:k]] + alt[: self.rng.choice([1, 1, 2])]
        if self.rng.random() < 0.3:
            frag += [self.rng.choice(["the", "a", "to", "we", "it", "that"])]
        if self.rng.random() < 0.7:
            frag[-1] += ","
        et = self.rng.choice(RESTART_ET).split()
        if et and self.rng.random() < 0.8:
            et[-1] += ","
        again = self.lower_first(t) if self.rng.random() < 0.6 else list(t)
        toks = frag + et + again
        n = len(frag) + len(et)
        tags = [DELETE] * n + [KEEP] * len(again)
        if again[0] != t[0]:
            tags[n] = CAP
        return toks, tags

    def false_start(self):
        """A few words of something else, given up."""
        t = self.base()
        other = self.base()
        m = self.rng.randint(1, min(4, len(other) - 1))
        frag = [self.strip_end(w) for w in other[:m]]
        et = self.rng.choice(
            [*RESTART_ET, "you know what", "never mind", "hold on", "let me think"]
        ).split()
        if et:
            frag[-1] += ","
            et[-1] += ","
        elif self.rng.random() < 0.7:
            frag[-1] += ","
        head = self.lower_first(t) if self.rng.random() < 0.5 else list(t)
        toks = frag + et + head
        tags = [DELETE] * (len(frag) + len(et)) + [KEEP] * len(head)
        if head[0][:1].islower() and t[0][:1].isupper():
            tags[len(frag) + len(et)] = CAP
        return toks, tags

    def explicit(self):
        """A spoken command and what it retracts go: "... Scratch that. ..."."""
        a, b = self.base(), self.base()
        cmd = self.rng.choice(EXPLICIT).split()
        if self.rng.random() < 0.5:
            cmd[0] = self.cap(cmd[0])
            cmd[-1] += "."
            toks = a + cmd + b
            return toks, [DELETE] * (len(a) + len(cmd)) + [KEEP] * len(b)
        # mid sentence: "send it to Mark, scratch that, to Maria"
        i, length = self.pick_span(a)
        if i == 0:
            return None
        alt = self.alternative(a, i, length)
        if alt is None:
            return None
        rep = [*alt[:-1], alt[-1] + ","]
        cmd[-1] += ","
        toks = a[:i] + rep + cmd + a[i:]
        return toks, [KEEP] * i + [DELETE] * (len(rep) + len(cmd)) + [KEEP] * (len(a) - i)

    def polarity(self):
        """A repair that flips polarity: the negation is in what goes."""
        t = self.base()
        a = next((k for k, w in enumerate(t[:6]) if w.strip(".,!?;:").lower() in AUX), None)
        if a is None:
            return None
        aux = t[a].strip(".,!?;:")
        head = [self.strip_end(w) for w in t[: a + 1]]
        has_neg = len(t) > a + 1 and t[a + 1].strip(".,").lower() == "not"
        et = self.rng.choice(
            ["wait", "I mean", "no wait", "sorry", "no", "actually", "or rather"]
        ).split()
        et[-1] += ","
        if has_neg:
            wrong = list(head)
        else:
            neg = self.rng.choice([NEG_CONTR.get(aux.lower(), aux + " not"), aux + " not"])
            wrong = [*head[:-1], neg]
        rest = t[a + 1 :]
        wrong[-1] += ","
        fixed = self.lower_first(head)
        toks = wrong + et + fixed + rest
        k = len(wrong) + len(et)
        tags = [DELETE] * k + [KEEP] * (len(toks) - k)
        if fixed[0] != head[0]:
            tags[k] = CAP
        return toks, tags

    def filler(self):
        t = self.base()
        n = len(t)
        if n < 4:
            return None
        i = self.rng.randrange(1, n - 1)
        if t[i - 1][-1] in ".!?;:":
            return None
        h = self.rng.choice(HEDGES)
        toks, tags = list(t), [KEEP] * n
        ftoks = h.split()
        if h not in FILLER_DELETE:
            return toks, tags  # unhedged "right": stays
        if self.rng.random() < 0.85 and not toks[i - 1].endswith(","):
            toks[i - 1] += ","
            tags[i - 1] = STRIP
        ftoks[-1] += ","
        return toks[:i] + ftoks + toks[i:], tags[:i] + [DELETE] * len(ftoks) + tags[i:]

    # ---- literal: everything stays -------------------------------------
    def clean(self):
        r = self.rng.random()
        pool = self.hard if r < 0.35 else self.intro if r < 0.5 else self.s
        t = self.rng.choice(pool).split()
        return t, [KEEP] * len(t)

    def keep_template(self):
        n, m = self.rng.sample(KEEP_FILL, 2)
        t = self.rng.choice(KEEP_TEMPLATES).format(n=n, m=m, N=n[0].upper() + n[1:]).split()
        return t, [KEEP] * len(t)

    def cue_pair(self):
        """Two sentences of one turn, the second opening with a cue word and
        saying something new: "That's fine. Sorry, I have to go now"."""
        if self.cue_pairs and self.rng.random() < 0.6:
            a, b = self.rng.choice(self.cue_pairs)
        else:
            a, b = self.rng.choice(self.pairs)
            b = self.rng.choice(CUE_OPENERS) + " " + " ".join(self.lower_first(b.split()))
        t = (a + " " + b).split()
        return t, [KEEP] * len(t)

    def pair(self):
        a, b = self.rng.choice(self.pairs)
        t = (a + " " + b).split()
        return t, [KEEP] * len(t)

    def reduplication(self):
        t = self.base()
        i = self.rng.randrange(len(t))
        w = self.rng.choice(
            [
                "very",
                "so",
                "really",
                "bye",
                "no",
                "had",
                "that",
                "now",
                "little",
                "long",
                "far",
                "many",
            ]
        )
        toks = [*t[:i], w + ("," if self.rng.random() < 0.3 else ""), w, *t[i:]]
        if i == 0:
            toks[0] = self.cap(toks[0])
            if not self.proper(toks[2]):
                toks[2] = toks[2][0].lower() + toks[2][1:]
        return toks, [KEEP] * len(toks)

    # ---- composition ---------------------------------------------------
    UNITS: ClassVar[list[object]] = [
        ("clean", 0.21), ("keep_template", 0.08), ("cue_pair", 0.08), ("pair", 0.04),
        ("reduplication", 0.03), ("substitution", 0.17), ("resay", 0.07), ("restart", 0.06),
        ("false_start", 0.05), ("explicit", 0.03), ("filler", 0.10), ("polarity", 0.05),
        ("double", 0.03),
    ]  # fmt: skip

    def one(self):
        names, weights = zip(*self.UNITS, strict=True)
        for _ in range(8):
            x = getattr(self, self.rng.choices(names, weights)[0])()
            if x:
                return x
        return self.clean()

    def double(self):
        a = self.rng.choice([self.substitution, self.filler, self.false_start, self.restart])()
        b = self.rng.choice([self.filler, self.substitution, self.clean])()
        if not a:
            return None
        return (a[0] + b[0], a[1] + b[1]) if b else a

    def example(self) -> tuple[list[str], list[int]]:
        r = self.rng.random()
        parts = [self.one()]
        if r < 0.25:
            parts.append(self.one())
        if r < 0.06:
            parts += [self.one(), self.one()]
        toks: list[str] = []
        tags: list[int] = []
        for t, g in parts:
            toks += t
            tags += g
        if self.rng.random() < 0.12:
            toks, tags = self.unmarked(toks, tags)
        return toks, tags

    def unmarked(self, toks: list[str], tags: list[int]) -> tuple[list[str], list[int]]:
        """What a speech model that writes no marks gives: lowercase, no
        punctuation but the apostrophes, "I" and names as they are."""
        out, out_tags = [], []
        for tok, tag in zip(toks, tags, strict=True):
            bare = re.sub(r"[^\w'\-]", "", tok)
            if not bare:
                continue
            if not self.proper(bare):
                bare = bare.lower()
            out.append(bare)
            out_tags.append(KEEP if tag in (STRIP, CAP) else tag)
        return out, out_tags


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("data_dir")
    ap.add_argument("out_dir")
    ap.add_argument("--holdout", action="append", default=[], help="an eval set to keep out")
    ap.add_argument("--train", type=int, default=600000)
    ap.add_argument("--dev", type=int, default=10000)
    args = ap.parse_args()
    os.makedirs(args.out_dir, exist_ok=True)
    grams = holdout_grams(args.holdout)
    train, dev = Pool(), Pool()
    for key, turns in dialogues(args.data_dir):
        (dev if is_dev(key) else train).add(turns)
    print("sentences", len(train.sents), len(dev.sents), "held-out runs", len(grams))
    for name, pool, n, seed in (("train", train, args.train, 1), ("dev", dev, args.dev, 2)):
        g = Gen(pool, random.Random(seed))  # noqa: S311 - reproducible evaluation randomness, not secrets
        dropped = 0
        with open(os.path.join(args.out_dir, f"{name}.jsonl"), "w") as f:
            written = 0
            while written < n:
                toks, tags = g.example()
                if held(toks, grams):
                    dropped += 1
                    continue
                f.write(json.dumps({"t": toks, "y": tags}) + "\n")
                written += 1
        print(name, n, "written,", dropped, "dropped as held out")


if __name__ == "__main__":
    main()
