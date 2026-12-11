# Self-repair eval, Spanish (draft: not yet read by a Spanish speaker)

Same rules and format as `self-repair-en.md`. A speaker has to confirm that each repair sounds like one they would make, that the span taken back is right, and that no literal case reads as a repair.

```setup
task: text.cleanup
model: myna-disfluency-en
language: es
voice: es
```

```case
id: r01
tags: repair
options: default
prompt: Quedamos el martes, no, el miércoles.
golden: Quedamos el miércoles.
```

```case
id: r02
tags: repair
options: default
prompt: El tren sale a las ocho, perdón, a las nueve.
golden: El tren sale a las nueve.
```

```case
id: r03
tags: repair
options: default
prompt: Envíaselo a Marcos, digo, a María.
golden: Envíaselo a a María.
```

```case
id: r04
tags: repair
options: default
prompt: Necesitamos cinco, no, espera, seis sillas.
golden: Necesitamos seis sillas.
```

```case
id: r05
tags: repair
options: default
prompt: Cuesta cuarenta, mejor dicho, catorce euros.
golden: Cuesta catorce euros.
```

```case
id: r06
tags: repair
options: default
prompt: Reserva para el viernes, bueno, para el sábado.
golden: Reserva para el sábado.
```

```case
id: r07
tags: repair
options: default
prompt: Llama a Juan, perdón, a Juana antes de comer.
golden: Llama a Juana antes de comer.
```

```case
id: r08
tags: repair
options: default
prompt: La reunión es en la sala dos, no, en la sala tres.
golden: La reunión es en la sala tres.
```

```case
id: r09
tags: repair
options: default
prompt: Gira a la izquierda, no, perdón, a la derecha.
golden: Gira a la derecha.
```

```case
id: r10
tags: repair
options: default
prompt: Pide diez cajas, no, doce cajas.
golden: Pide doce cajas.
```

```case
id: r11
tags: repair
options: default
prompt: Queremos, o sea, nos gustaría reservar una habitación.
golden: Nos gustaría reservar una habitación.
```

```case
id: r12
tags: repair
options: default
prompt: Añade dos, eh, no, tres huevos.
golden: Añade tres huevos.
```

```case
id: r13
tags: repair
options: default
prompt: El archivo está en el escritorio, perdón, en la carpeta compartida.
golden: El archivo está en la carpeta compartida.
```

```case
id: r14
tags: repair
options: default
prompt: Llego a las seis, mejor a las siete.
golden: Llego a las siete.
```

```case
id: r15
tags: repair
options: default
prompt: Mándalo hoy. No, espera. Mándalo mañana.
golden: Mándalo mañana.
```

```case
id: l01
tags: literal
options: default
prompt: ¿Sabes lo que te digo?
golden: ¿Sabes lo que te digo?
```

```case
id: l02
tags: literal
options: default
prompt: No, no creo.
golden: No, no creo.
```

```case
id: l03
tags: literal
options: default
prompt: No hay leche, no hay pan y no hay huevos.
golden: No hay leche, no hay pan y no hay huevos.
```

```case
id: l04
tags: literal
options: default
prompt: ¿Es el martes? No, el miércoles.
golden: ¿Es el martes? No, el miércoles.
```

```case
id: l05
tags: literal
options: default
prompt: Perdón, llego tarde.
golden: Perdón, llego tarde.
```

```case
id: l06
tags: literal
options: default
prompt: Espera un momento en la puerta.
golden: Espera un momento en la puerta.
```

```case
id: l07
tags: literal
options: default
prompt: No puedo esperar a verte.
golden: No puedo esperar a verte.
```

```case
id: l08
tags: literal
options: default
prompt: Digo la verdad.
golden: Digo la verdad.
```

```case
id: l09
tags: literal
options: default
prompt: Está mejor dicho así que antes.
golden: Está mejor dicho así que antes.
```

```case
id: l10
tags: literal
options: default
prompt: Bueno, no me lo esperaba.
golden: Bueno, no me lo esperaba.
```

```case
id: l11
tags: literal
options: default
prompt: El resultado es bueno para todos.
golden: El resultado es bueno para todos.
```

```case
id: l12
tags: literal
options: default
prompt: Es un camino muy, muy largo.
golden: Es un camino muy, muy largo.
```

```case
id: l13
tags: literal
options: default
prompt: Ven, ven, que llegamos tarde.
golden: Ven, ven, que llegamos tarde.
```

```case
id: l14
tags: literal
options: default
prompt: Gracias, muchas gracias.
golden: Gracias, muchas gracias.
```

```case
id: l15
tags: literal
options: default
prompt: O sea que al final vienes.
golden: O sea que al final vienes.
```
