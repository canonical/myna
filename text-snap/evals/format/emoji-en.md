# Emoji rule eval, English

## Purpose

Does the `text.emoji` rule write what a speaker meant, and leave alone what they did not? `golden` is what the rule returns for `prompt`, one speech-model sentence. `literal` cases must come back unchanged: a missed conversion is typed as said, a wrong one corrupts the text. Written from scratch on 2026-12-27 from the shapes the rule is meant for and the wrong outputs a probe found; text only, no audio, no recorded dictation.

## Setup

```setup
task: text.emoji
model: myna-emoji-en
language: en
voice: en-GB
```

## Cases

```case
id: e01
tags: emoji
options: default
prompt: smiley face emoji
golden: 🙂
```

```case
id: e02
tags: emoji
options: default
prompt: thumbs up emoji.
golden: 👍.
```

```case
id: e03
tags: emoji
options: default
prompt: heart emoji heart emoji
golden: ❤️ ❤️
```

```case
id: e04
tags: odd,rtl
options: default
prompt: שלום thumbs up emoji مرحبا
golden: שלום 👍 مرحبا
```

```case
id: e05
tags: odd,cjk
options: default
prompt: 你好 thumbs up emoji 谢谢
golden: 你好 👍 谢谢
```

```case
id: e06
tags: literal
options: default
prompt: the emoji
golden: the emoji
```

```case
id: e07
tags: literal
options: default
prompt: emoji
golden: emoji
```

```case
id: e08
tags: literal
options: default
prompt: I like thumbs up
golden: I like thumbs up
```
