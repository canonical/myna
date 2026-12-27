# Spoken punctuation eval, Chinese (text only)

## Purpose

Does the Chinese command table type what a speaker of the language meant, and leave their ordinary sentences alone? Text only: each `prompt` is what a speech model would write for a dictation that uses the table's own phrases, with the marks it puts around a spoken command, and `golden` is what the table must type. Every command is a row of `zh.conf`; none is invented here. The table is a draft until a speaker has read it, so these cases pin what the table does today and are for the reader to correct: a wrong `golden` is a finding for the table. Written 2026-12-27; no recording, no audio.

## Setup

```setup
task: text.punctuation
model: myna-commands
language: zh
voice: zh-CN
commands: ../../../client/myna-text/data/builtin/punctuation/commands/zh.conf
options.default: groups=layout quotes brackets marks
options.+sentence: groups=layout quotes brackets marks sentence
```

## Cases

```case
id: zh01
tags: layout
options: default
prompt: 你好，换行，谢谢。
golden: 你好\n谢谢。
```

```case
id: zh02
tags: layout
options: default
prompt: 你好，另起一行，谢谢。
golden: 你好\n谢谢。
```

```case
id: zh03
tags: layout
options: default
prompt: 第一部分。新段落。第二部分。
golden: 第一部分。\n\n第二部分。
```

```case
id: zh04
tags: layout
options: default
prompt: 第一部分。換行。第二部分。
golden: 第一部分。\n第二部分。
```

```case
id: zh05
tags: brackets
options: default
prompt: 左括号。你好彼得。右括号。
golden: （你好彼得。）
```

```case
id: zh06
tags: quotes
options: default
prompt: 他说，开引号，你好彼得，关引号，然后走了。
golden: 他说“你好彼得”然后走了。
```

```case
id: zh07
tags: marks
options: default
prompt: 备注，冒号。我明天打电话。
golden: 备注：我明天打电话。
```

```case
id: zh08
tags: marks
options: default
prompt: 我喜欢茶，分号。我妹妹喜欢咖啡。
golden: 我喜欢茶；我妹妹喜欢咖啡。
```

```case
id: zh09
tags: sentence
options: +sentence
prompt: 你好彼得，逗号。你来吗，问号。来，句号。好的。
golden: 你好彼得，你来吗？来。好的。
```

```case
id: zh10
tags: literal
options: default
prompt: 请写字面换行在这里。
golden: 请写换行在这里。
```

```case
id: zh11
tags: false-friend
options: default
prompt: 我们在表格里加了一个新行。
golden: 我们在表格里加了一个新行。
```

```case
id: zh12
tags: false-friend
options: default
prompt: 这个分号用得不对。
golden: 这个分号用得不对。
```
