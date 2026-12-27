# Spoken punctuation eval, Russian (text only)

## Purpose

Does the Russian command table type what a speaker of the language meant, and leave their ordinary sentences alone? Text only: each `prompt` is what a speech model would write for a dictation that uses the table's own phrases, with the marks it puts around a spoken command, and `golden` is what the table must type. Every command is a row of `ru.conf`; none is invented here. The table is a draft until a speaker has read it, so these cases pin what the table does today and are for the reader to correct: a wrong `golden` is a finding for the table. Written 2026-12-27; no recording, no audio.

## Setup

```setup
task: text.punctuation
model: myna-commands
language: ru
voice: ru-RU
commands: ../../../client/myna-text/data/builtin/punctuation/commands/ru.conf
options.default: groups=layout quotes brackets marks
options.+sentence: groups=layout quotes brackets marks sentence
```

## Cases

```case
id: ru01
tags: layout
options: default
prompt: Дорогой Сэм, новая строка, спасибо.
golden: Дорогой Сэм\nСпасибо.
```

```case
id: ru02
tags: layout
options: default
prompt: Дорогой Сэм, с новой строки, спасибо.
golden: Дорогой Сэм\nСпасибо.
```

```case
id: ru03
tags: layout
options: default
prompt: Первая часть. Новый абзац. Вторая часть.
golden: Первая часть.\n\nВторая часть.
```

```case
id: ru04
tags: brackets
options: default
prompt: Открыть скобку. Привет Пётр. Закрыть скобку.
golden: (Привет Пётр.)
```

```case
id: ru05
tags: quotes
options: default
prompt: Он сказал, открыть кавычки, привет Пётр, закрыть кавычки, и ушёл.
golden: Он сказал «привет Пётр» и ушёл.
```

```case
id: ru06
tags: marks
options: default
prompt: Заметка, двоеточие. Я позвоню.
golden: Заметка: я позвоню.
```

```case
id: ru07
tags: marks
options: default
prompt: Я люблю чай, точка с запятой. Сестра предпочитает кофе.
golden: Я люблю чай; сестра предпочитает кофе.
```

```case
id: ru08
tags: sentence
options: +sentence
prompt: Привет Пётр, запятая. Ты придёшь, вопросительный знак. Да, восклицательный знак. Отлично.
golden: Привет Пётр, ты придёшь? Да! Отлично.
```

```case
id: ru09
tags: literal
options: default
prompt: Напиши буквально новая строка здесь.
golden: Напиши новая строка здесь.
```

```case
id: ru10
tags: false-friend
options: default
prompt: Мы открыли новую строку расходов.
golden: Мы открыли новую строку расходов.
```

```case
id: ru11
tags: false-friend
options: default
prompt: Точка зрения другая.
golden: Точка зрения другая.
```
