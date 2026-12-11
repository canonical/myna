# Self-repair eval, French (draft: not yet read by a French speaker)

Same rules and format as `self-repair-en.md`. A speaker has to confirm that each repair sounds like one they would make, that the span taken back is right, and that no literal case reads as a repair.

```setup
task: text.cleanup
model: myna-disfluency-en
language: fr
voice: fr
```

```case
id: r01
tags: repair
options: default
prompt: On se voit mardi, non, mercredi.
golden: On se voit mercredi.
```

```case
id: r02
tags: repair
options: default
prompt: Le train part à huit heures, pardon, à neuf heures.
golden: Le train part à neuf heures.
```

```case
id: r03
tags: repair
options: default
prompt: Envoie-le à Marc, je veux dire, à Marie.
golden: Envoie-le à à Marie.
```

```case
id: r04
tags: repair
options: default
prompt: Il nous faut cinq, non, attends, six chaises.
golden: Il nous faut six chaises.
```

```case
id: r05
tags: repair
options: default
prompt: Ça coûte quarante, ou plutôt, quatorze euros.
golden: Ça coûte quatorze euros.
```

```case
id: r06
tags: repair
options: default
prompt: Réserve pour vendredi, enfin, pour samedi.
golden: Réserve pour samedi.
```

```case
id: r07
tags: repair
options: default
prompt: Appelle Jean, pardon, Jeanne avant midi.
golden: Appelle Jeanne avant midi.
```

```case
id: r08
tags: repair
options: default
prompt: La réunion est en salle deux, non, en salle trois.
golden: La réunion est en salle trois.
```

```case
id: r09
tags: repair
options: default
prompt: Tourne à gauche, non, pardon, à droite.
golden: Tourne à droite.
```

```case
id: r10
tags: repair
options: default
prompt: Commande dix cartons, non, douze cartons.
golden: Commande douze cartons.
```

```case
id: r11
tags: repair
options: default
prompt: On voudrait, enfin, nous aimerions réserver une chambre.
golden: Nous aimerions réserver une chambre.
```

```case
id: r12
tags: repair
options: default
prompt: Ajoute deux, euh, non, trois œufs.
golden: Ajoute trois œufs.
```

```case
id: r13
tags: repair
options: default
prompt: Le fichier est sur le bureau, pardon, dans le dossier partagé.
golden: Le fichier est dans le dossier partagé.
```

```case
id: r14
tags: repair
options: default
prompt: J'arrive à six heures, disons sept heures.
golden: J'arrive à sept heures.
```

```case
id: r15
tags: repair
options: default
prompt: Envoie-le ce soir. Non, attends. Envoie-le demain.
golden: Envoie-le demain.
```

```case
id: l01
tags: literal
options: default
prompt: Tu vois ce que je veux dire ?
golden: Tu vois ce que je veux dire ?
```

```case
id: l02
tags: literal
options: default
prompt: Non, je ne crois pas.
golden: Non, je ne crois pas.
```

```case
id: l03
tags: literal
options: default
prompt: Il n'y a pas de lait, pas de pain et pas d'œufs.
golden: Il n'y a pas de lait, pas de pain et pas d'œufs.
```

```case
id: l04
tags: literal
options: default
prompt: C'est mardi ? Non, mercredi.
golden: C'est mardi ? Non, mercredi.
```

```case
id: l05
tags: literal
options: default
prompt: Pardon, je suis en retard.
golden: Pardon, je suis en retard.
```

```case
id: l06
tags: literal
options: default
prompt: Attends-moi devant la gare.
golden: Attends-moi devant la gare.
```

```case
id: l07
tags: literal
options: default
prompt: J'ai hâte, je ne peux pas attendre.
golden: J'ai hâte, je ne peux pas attendre.
```

```case
id: l08
tags: literal
options: default
prompt: Enfin les vacances.
golden: Enfin les vacances.
```

```case
id: l09
tags: literal
options: default
prompt: C'est plutôt joli.
golden: C'est plutôt joli.
```

```case
id: l10
tags: literal
options: default
prompt: Eh bien, je ne m'y attendais pas.
golden: Eh bien, je ne m'y attendais pas.
```

```case
id: l11
tags: literal
options: default
prompt: Il a dit non, et elle a accepté.
golden: Il a dit non, et elle a accepté.
```

```case
id: l12
tags: literal
options: default
prompt: C'est un chemin très, très long.
golden: C'est un chemin très, très long.
```

```case
id: l13
tags: literal
options: default
prompt: Viens, viens, on est en retard.
golden: Viens, viens, on est en retard.
```

```case
id: l14
tags: literal
options: default
prompt: Merci, merci beaucoup.
golden: Merci, merci beaucoup.
```

```case
id: l15
tags: literal
options: default
prompt: Disons que ça va.
golden: Disons que ça va.
```
