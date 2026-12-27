# Spoken punctuation eval, Spanish (text only)

## Purpose

Does the Spanish command table type what a speaker of the language meant, and leave their ordinary sentences alone? Text only: each `prompt` is what a speech model would write for a dictation that uses the table's own phrases, with the marks it puts around a spoken command, and `golden` is what the table must type. Every command is a row of `es.conf`; none is invented here. The table is a draft until a speaker has read it, so these cases pin what the table does today and are for the reader to correct: a wrong `golden` is a finding for the table. Written 2026-12-27; no recording, no audio.

## Setup

```setup
task: text.punctuation
model: myna-commands
language: es
voice: es-ES
commands: ../../../client/myna-text/data/builtin/punctuation/commands/es.conf
options.default: groups=layout quotes brackets marks
options.+sentence: groups=layout quotes brackets marks sentence
```

## Cases

```case
id: es01
tags: layout
options: default
prompt: Querida Ana, nueva línea, gracias.
golden: Querida Ana\nGracias.
```

```case
id: es02
tags: layout
options: default
prompt: Querida Ana, salto de línea, gracias.
golden: Querida Ana\nGracias.
```

```case
id: es03
tags: layout
options: default
prompt: Primera parte. Nuevo párrafo. Segunda parte.
golden: Primera parte.\n\nSegunda parte.
```

```case
id: es04
tags: layout
options: default
prompt: Primera parte. Párrafo nuevo. Segunda parte.
golden: Primera parte.\n\nSegunda parte.
```

```case
id: es05
tags: brackets
options: default
prompt: Abrir paréntesis. Hola Pedro. Cerrar paréntesis.
golden: (Hola Pedro.)
```

```case
id: es06
tags: brackets
options: default
prompt: La estación, abre paréntesis Atocha, cierra paréntesis, está cerrada.
golden: La estación (Atocha) está cerrada.
```

```case
id: es07
tags: quotes
options: default
prompt: Dijo, abrir comillas, hola Ana, cerrar comillas, y se fue.
golden: Dijo «hola Ana» y se fue.
```

```case
id: es08
tags: marks
options: default
prompt: Nota, dos puntos. Llamaré mañana.
golden: Nota: llamaré mañana.
```

```case
id: es09
tags: marks
options: default
prompt: Me gusta el té, punto y coma. Mi hermana prefiere el café.
golden: Me gusta el té; mi hermana prefiere el café.
```

```case
id: es10
tags: sentence
options: +sentence
prompt: Hola Ana, coma. ¿Puedes venir? Gracias, punto final. Adiós.
golden: Hola Ana, ¿puedes venir? Gracias. Adiós.
```

```case
id: es11
tags: literal
options: default
prompt: Escribe literal nueva línea aquí.
golden: Escribe nueva línea aquí.
```

```case
id: es12
tags: false-friend
options: default
prompt: Compré una nueva línea de productos.
golden: Compré una nueva línea de productos.
```

```case
id: es13
tags: false-friend
options: default
prompt: El punto de vista es otro.
golden: El punto de vista es otro.
```

```case
id: es14
tags: false-friend
options: default
prompt: Cierra la puerta al salir.
golden: Cierra la puerta al salir.
```
