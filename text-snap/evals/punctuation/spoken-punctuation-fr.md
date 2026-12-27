# Spoken punctuation eval, French (text only)

## Purpose

Does the French command table type what a speaker of the language meant, and leave their ordinary sentences alone? Text only: each `prompt` is what a speech model would write for a dictation that uses the table's own phrases, with the marks it puts around a spoken command, and `golden` is what the table must type. Every command is a row of `fr.conf`; none is invented here. The table is a draft until a speaker has read it, so these cases pin what the table does today and are for the reader to correct: a wrong `golden` is a finding for the table. Written 2026-12-27; no recording, no audio.

## Setup

```setup
task: text.punctuation
model: myna-commands
language: fr
voice: fr-FR
commands: ../../../client/myna-text/data/builtin/punctuation/commands/fr.conf
options.default: groups=layout quotes brackets marks
options.+sentence: groups=layout quotes brackets marks sentence
```

## Cases

```case
id: fr01
tags: layout
options: default
prompt: Chère Marie, à la ligne, merci.
golden: Chère Marie\nMerci.
```

```case
id: fr02
tags: layout
options: default
prompt: Chère Marie, nouvelle ligne, merci.
golden: Chère Marie\nMerci.
```

```case
id: fr03
tags: layout
options: default
prompt: Chère Marie, retour à la ligne, merci.
golden: Chère Marie\nMerci.
```

```case
id: fr04
tags: layout
options: default
prompt: Première partie. Nouveau paragraphe. Deuxième partie.
golden: Première partie.\n\nDeuxième partie.
```

```case
id: fr05
tags: brackets
options: default
prompt: Ouvrir la parenthèse. Bonjour Paul. Fermer la parenthèse.
golden: (Bonjour Paul.)
```

```case
id: fr06
tags: quotes
options: default
prompt: Il a dit, ouvrir les guillemets, bonjour Paul, fermer les guillemets, et il est parti.
golden: Il a dit « bonjour Paul » et il est parti.
```

```case
id: fr07
tags: marks
options: default
prompt: Note, deux points. Je rappellerai.
golden: Note : je rappellerai.
```

```case
id: fr08
tags: marks
options: default
prompt: J'aime le thé, point-virgule. Ma sœur préfère le café.
golden: J'aime le thé ; ma sœur préfère le café.
```

```case
id: fr09
tags: sentence
options: +sentence
prompt: Bonjour Paul, virgule. Tu viens, point d'interrogation. Oui, point d'exclamation. Super.
golden: Bonjour Paul, tu viens ? Oui ! Super.
```

```case
id: fr10
tags: literal
options: default
prompt: Écris littéral nouvelle ligne ici.
golden: Écris nouvelle ligne ici.
```

```case
id: fr11
tags: false-friend
options: default
prompt: Il a ouvert une nouvelle ligne de produits.
golden: Il a ouvert une nouvelle ligne de produits.
```

```case
id: fr12
tags: false-friend
options: default
prompt: Le point de vue est différent.
golden: Le point de vue est différent.
```
