# Addresses rule eval, English

## Purpose

Does the `text.addresses` rule write what a speaker meant, and leave alone what they did not? `golden` is what the rule returns for `prompt`, one speech-model sentence. `literal` cases must come back unchanged: a missed conversion is typed as said, a wrong one corrupts the text. Written from scratch on 2026-12-27 from the shapes the rule is meant for and the wrong outputs a probe found; text only, no audio, no recorded dictation.

## Setup

```setup
task: text.addresses
model: myna-addresses-en
language: en
voice: en-GB
```

## Cases

```case
id: a01
tags: email
options: default
prompt: john at example dot com
golden: john@example.com
```

```case
id: a02
tags: email
options: default
prompt: John at Example dot com.
golden: john@example.com.
```

```case
id: a03
tags: email
options: default
prompt: john dot smith at example dot co dot uk
golden: john.smith@example.co.uk
```

```case
id: a04
tags: web
options: default
prompt: www dot example dot com slash path
golden: www.example.com/path
```

```case
id: a05
tags: literal
options: default
prompt: look at the dot com boom
golden: look at the dot com boom
```

```case
id: a06
tags: web
options: default
prompt: look at google dot com
golden: look at google.com
```

```case
id: a07
tags: literal
options: default
prompt: meet me at the station
golden: meet me at the station
```

```case
id: a08
tags: literal
options: default
prompt: at dot com
golden: at dot com
```

```case
id: a09
tags: odd,rtl
options: default
prompt: שלום john at example dot com
golden: שלום john@example.com
```

```case
id: a10
tags: odd,cjk
options: default
prompt: 你好 john at example dot com 谢谢
golden: 你好 john@example.com 谢谢
```

