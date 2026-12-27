# Spoken punctuation eval, Urdu (text only)

## Purpose

Does the Urdu command table type what a speaker of the language meant, and leave their ordinary sentences alone? Text only: each `prompt` is what a speech model would write for a dictation that uses the table's own phrases, with the marks it puts around a spoken command, and `golden` is what the table must type. Every command is a row of `ur.conf`; none is invented here. The table is a draft until a speaker has read it, so these cases pin what the table does today and are for the reader to correct: a wrong `golden` is a finding for the table. Written 2026-12-27; no recording, no audio.

## Setup

```setup
task: text.punctuation
model: myna-commands
language: ur
voice: ur-PK
commands: ../../../client/myna-text/data/builtin/punctuation/commands/ur.conf
options.default: groups=layout quotes brackets marks
options.+sentence: groups=layout quotes brackets marks sentence
```

## Cases

```case
id: ur01
tags: layout
options: default
prompt: محترم سمیر، نئی لائن، شکریہ۔
golden: محترم سمیر\nشکریہ۔
```

```case
id: ur02
tags: layout
options: default
prompt: پہلا حصہ۔ نیا پیراگراف۔ دوسرا حصہ۔
golden: پہلا حصہ۔\n\nدوسرا حصہ۔
```

```case
id: ur03
tags: brackets
options: default
prompt: قوسین کھولیں۔ ہیلو پیٹر۔ قوسین بند کریں۔
golden: (ہیلو پیٹر۔)
```

```case
id: ur04
tags: quotes
options: default
prompt: اس نے کہا، اقتباس شروع، ہیلو پیٹر، اقتباس ختم، اور چلا گیا۔
golden: اس نے کہا “ہیلو پیٹر” اور چلا گیا۔
```

```case
id: ur05
tags: marks
options: default
prompt: نوٹ، کولن۔ میں کل فون کروں گا۔
golden: نوٹ: میں کل فون کروں گا۔
```

```case
id: ur06
tags: marks
options: default
prompt: مجھے چائے پسند ہے، سیمی کولن۔ میری بہن کو کافی پسند ہے۔
golden: مجھے چائے پسند ہے؛ میری بہن کو کافی پسند ہے۔
```

```case
id: ur07
tags: sentence
options: +sentence
prompt: ہیلو پیٹر، کوما۔ کیا تم آؤ گے، سوالیہ نشان۔ ہاں، ختمہ۔ ٹھیک ہے۔
golden: ہیلو پیٹر، کیا تم آؤ گے؟ ہاں۔ ٹھیک ہے۔
```

```case
id: ur08
tags: literal
options: default
prompt: یہاں حرفی نئی لائن لکھو۔
golden: یہاں نئی لائن لکھو۔
```

```case
id: ur09
tags: false-friend
options: default
prompt: ہم نے فہرست میں نئی لائن شامل کی۔
golden: ہم نے فہرست میں نئی لائن شامل کی۔
```
