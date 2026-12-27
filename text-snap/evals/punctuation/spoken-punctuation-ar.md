# Spoken punctuation eval, Arabic (text only)

## Purpose

Does the Arabic command table type what a speaker of the language meant, and leave their ordinary sentences alone? Text only: each `prompt` is what a speech model would write for a dictation that uses the table's own phrases, with the marks it puts around a spoken command, and `golden` is what the table must type. Every command is a row of `ar.conf`; none is invented here. The table is a draft until a speaker has read it, so these cases pin what the table does today and are for the reader to correct: a wrong `golden` is a finding for the table. Written 2026-12-27; no recording, no audio.

## Setup

```setup
task: text.punctuation
model: myna-commands
language: ar
voice: ar
commands: ../../../client/myna-text/data/builtin/punctuation/commands/ar.conf
options.default: groups=layout quotes brackets marks
options.+sentence: groups=layout quotes brackets marks sentence
```

## Cases

```case
id: ar01
tags: layout
options: default
prompt: عزيزي سامي، سطر جديد، شكرا.
golden: عزيزي سامي\nشكرا.
```

```case
id: ar02
tags: layout
options: default
prompt: الجزء الأول. فقرة جديدة. الجزء الثاني.
golden: الجزء الأول.\n\nالجزء الثاني.
```

```case
id: ar03
tags: brackets
options: default
prompt: افتح قوس. مرحبا بيتر. اغلق قوس.
golden: (مرحبا بيتر.)
```

```case
id: ar04
tags: quotes
options: default
prompt: قال، افتح الاقتباس، مرحبا بيتر، اغلق الاقتباس، ثم غادر.
golden: قال «مرحبا بيتر» ثم غادر.
```

```case
id: ar05
tags: marks
options: default
prompt: ملاحظة، نقطتان. سأتصل غدا.
golden: ملاحظة: سأتصل غدا.
```

```case
id: ar06
tags: marks
options: default
prompt: أحب الشاي، فاصلة منقوطة. أختي تفضل القهوة.
golden: أحب الشاي؛ أختي تفضل القهوة.
```

```case
id: ar07
tags: sentence
options: +sentence
prompt: مرحبا بيتر، فاصلة. هل ستأتي، علامة استفهام. نعم، نقطة. شكرا.
golden: مرحبا بيتر، هل ستأتي؟ نعم. شكرا.
```

```case
id: ar08
tags: literal
options: default
prompt: اكتب حرفيا سطر جديد هنا.
golden: اكتب سطر جديد هنا.
```

```case
id: ar09
tags: false-friend
options: default
prompt: أضفنا سطر جديد إلى الجدول.
golden: أضفنا سطر جديد إلى الجدول.
```
