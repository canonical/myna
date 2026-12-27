# Spoken punctuation eval, Hindi (text only)

## Purpose

Does the Hindi command table type what a speaker of the language meant, and leave their ordinary sentences alone? Text only: each `prompt` is what a speech model would write for a dictation that uses the table's own phrases, with the marks it puts around a spoken command, and `golden` is what the table must type. Every command is a row of `hi.conf`; none is invented here. The table is a draft until a speaker has read it, so these cases pin what the table does today and are for the reader to correct: a wrong `golden` is a finding for the table. Written 2026-12-27; no recording, no audio.

## Setup

```setup
task: text.punctuation
model: myna-commands
language: hi
voice: hi-IN
commands: ../../../client/myna-text/data/builtin/punctuation/commands/hi.conf
options.default: groups=layout quotes brackets marks
options.+sentence: groups=layout quotes brackets marks sentence
```

## Cases

```case
id: hi01
tags: layout
options: default
prompt: नमस्ते, नई लाइन, धन्यवाद।
golden: नमस्ते\nधन्यवाद।
```

```case
id: hi02
tags: layout
options: default
prompt: पहला भाग। नया पैराग्राफ। दूसरा भाग।
golden: पहला भाग।\n\nदूसरा भाग।
```

```case
id: hi03
tags: brackets
options: default
prompt: कोष्ठक खोलें। नमस्ते पीटर। कोष्ठक बंद करें।
golden: (नमस्ते पीटर।)
```

```case
id: hi04
tags: quotes
options: default
prompt: उसने कहा, कोट खोलें, नमस्ते पीटर, कोट बंद करें, और चला गया।
golden: उसने कहा “नमस्ते पीटर” और चला गया।
```

```case
id: hi05
tags: marks
options: default
prompt: नोट, कोलन। मैं कल फोन करूँगा।
golden: नोट: मैं कल फोन करूँगा।
```

```case
id: hi06
tags: marks
options: default
prompt: मुझे चाय पसंद है, अर्धविराम। मेरी बहन को कॉफी पसंद है।
golden: मुझे चाय पसंद है; मेरी बहन को कॉफी पसंद है।
```

```case
id: hi07
tags: sentence
options: +sentence
prompt: नमस्ते पीटर, अल्पविराम। क्या तुम आओगे, प्रश्नवाचक चिह्न। हाँ, पूर्ण विराम। ठीक है।
golden: नमस्ते पीटर, क्या तुम आओगे? हाँ। ठीक है।
```

```case
id: hi08
tags: literal
options: default
prompt: यहाँ लिटरल नई लाइन लिखो।
golden: यहाँ नई लाइन लिखो।
```

```case
id: hi09
tags: false-friend
options: default
prompt: हमने तालिका में नई लाइन जोड़ी।
golden: हमने तालिका में नई लाइन जोड़ी।
```
