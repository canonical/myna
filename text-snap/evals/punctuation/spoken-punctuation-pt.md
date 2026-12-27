# Spoken punctuation eval, Portuguese (text only)

## Purpose

Does the Portuguese command table type what a speaker of the language meant, and leave their ordinary sentences alone? Text only: each `prompt` is what a speech model would write for a dictation that uses the table's own phrases, with the marks it puts around a spoken command, and `golden` is what the table must type. Every command is a row of `pt.conf`; none is invented here. The table is a draft until a speaker has read it, so these cases pin what the table does today and are for the reader to correct: a wrong `golden` is a finding for the table. Written 2026-12-27; no recording, no audio.

## Setup

```setup
task: text.punctuation
model: myna-commands
language: pt
voice: pt-BR
commands: ../../../client/myna-text/data/builtin/punctuation/commands/pt.conf
options.default: groups=layout quotes brackets marks
options.+sentence: groups=layout quotes brackets marks sentence
```

## Cases

```case
id: pt01
tags: layout
options: default
prompt: Querida Ana, nova linha, obrigado.
golden: Querida Ana\nObrigado.
```

```case
id: pt02
tags: layout
options: default
prompt: Primeira parte. Novo parágrafo. Segunda parte.
golden: Primeira parte.\n\nSegunda parte.
```

```case
id: pt03
tags: brackets
options: default
prompt: Abrir parênteses. Olá Pedro. Fechar parênteses.
golden: (Olá Pedro.)
```

```case
id: pt04
tags: quotes
options: default
prompt: Ele disse, abrir aspas, olá Pedro, fechar aspas, e saiu.
golden: Ele disse “olá Pedro” e saiu.
```

```case
id: pt05
tags: marks
options: default
prompt: Nota, dois pontos. Eu ligo amanhã.
golden: Nota: eu ligo amanhã.
```

```case
id: pt06
tags: marks
options: default
prompt: Eu gosto de chá, ponto e vírgula. Minha irmã prefere café.
golden: Eu gosto de chá; minha irmã prefere café.
```

```case
id: pt07
tags: sentence
options: +sentence
prompt: Olá Pedro, vírgula. Você vem, ponto de interrogação. Sim, ponto final. Tchau.
golden: Olá Pedro, você vem? Sim. Tchau.
```

```case
id: pt08
tags: literal
options: default
prompt: Escreva literal nova linha aqui.
golden: Escreva nova linha aqui.
```

```case
id: pt09
tags: false-friend
options: default
prompt: Ele sempre pula linha no caderno.
golden: Ele sempre pula linha no caderno.
```

```case
id: pt10
tags: false-friend
options: default
prompt: Lançamos uma nova linha de produtos.
golden: Lançamos uma nova linha de produtos.
```
