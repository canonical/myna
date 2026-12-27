# Spoken punctuation eval, Bengali (text only)

## Purpose

Does the Bengali command table type what a speaker of the language meant, and leave their ordinary sentences alone? Text only: each `prompt` is what a speech model would write for a dictation that uses the table's own phrases, with the marks it puts around a spoken command, and `golden` is what the table must type. Every command is a row of `bn.conf`; none is invented here. The table is a draft until a speaker has read it, so these cases pin what the table does today and are for the reader to correct: a wrong `golden` is a finding for the table. Written 2026-12-27; no recording, no audio.

## Setup

```setup
task: text.punctuation
model: myna-commands
language: bn
voice: bn-BD
commands: ../../../client/myna-text/data/builtin/punctuation/commands/bn.conf
options.default: groups=layout quotes brackets marks
options.+sentence: groups=layout quotes brackets marks sentence
```

## Cases

```case
id: bn01
tags: layout
options: default
prompt: প্রিয় রহিম, নতুন লাইন, ধন্যবাদ।
golden: প্রিয় রহিম\nধন্যবাদ।
```

```case
id: bn02
tags: layout
options: default
prompt: প্রথম অংশ। নতুন অনুচ্ছেদ। দ্বিতীয় অংশ।
golden: প্রথম অংশ।\n\nদ্বিতীয় অংশ।
```

```case
id: bn03
tags: brackets
options: default
prompt: বন্ধনী খুলুন। হ্যালো পিটার। বন্ধনী বন্ধ করুন।
golden: (হ্যালো পিটার।)
```

```case
id: bn04
tags: quotes
options: default
prompt: সে বলল, উদ্ধৃতি শুরু, হ্যালো পিটার, উদ্ধৃতি শেষ, এবং চলে গেল।
golden: সে বলল “হ্যালো পিটার” এবং চলে গেল।
```

```case
id: bn05
tags: marks
options: default
prompt: নোট, কোলন। আমি কাল ফোন করব।
golden: নোট: আমি কাল ফোন করব।
```

```case
id: bn06
tags: marks
options: default
prompt: আমি চা পছন্দ করি, সেমিকোলন। আমার বোন কফি পছন্দ করে।
golden: আমি চা পছন্দ করি; আমার বোন কফি পছন্দ করে।
```

```case
id: bn07
tags: sentence
options: +sentence
prompt: হ্যালো পিটার, কমা। তুমি কি আসবে, প্রশ্নবোধক চিহ্ন। হ্যাঁ, দাঁড়ি। ঠিক আছে।
golden: হ্যালো পিটার, তুমি কি আসবে? হ্যাঁ। ঠিক আছে।
```

```case
id: bn08
tags: literal
options: default
prompt: এখানে আক্ষরিক নতুন লাইন লেখো।
golden: এখানে নতুন লাইন লেখো।
```

```case
id: bn09
tags: false-friend
options: default
prompt: আমরা তালিকায় নতুন লাইন যোগ করেছি।
golden: আমরা তালিকায় নতুন লাইন যোগ করেছি।
```
