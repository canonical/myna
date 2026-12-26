# Spoken punctuation eval, English (en-GB)

## Purpose

Charles reads each `prompt` aloud in British English. The runner transcribes it through Myna with the Spoken punctuation step, then compares the typed output to `golden`. Tables under test: `text-snap/builtin/punctuation/commands/en.conf` (`status = reviewed`). Written 2026-12-03.

## How to read

1. Natural pace, everyday intonation. Say each punctuation word as written (`full stop`, `new line`, `open quote`...).
2. Give each command its own beat: a natural breath before and after it, as in the table's own examples ("Dear Sam, new line, thanks."). This is the product rule (design `spoken-commands-data.md` section 3), not an extra demand: a command fires only when the speech model's own marks bound it. Cases tagged `false-friend` are read straight through, with no beat, and must stay words.
3. Do not say digits as digits: read `3` as "three", `9:30` as "nine thirty", `£4` as "four pounds".
4. `\n` in `golden` is one line feed. `golden` is the whole typed text, no trailing newline.

## Assumed options

- `default`: groups `layout quotes brackets marks` (new line, new paragraph, quotes, brackets, colon, semicolon). This is `[meta] default` in `en.conf`. The `sentence` group (comma, full stop, period, question mark, exclamation mark and point) is OFF.
- `+sentence`: default plus the `sentence` group on, i.e. the step's `marks` param opted in (`processing-step-settings-page`).
- Each case states which one it runs under. Under `default`, sentence-group words are not commands and the speech model's own marks stand.

## Notes for the runner

- Engine rules: `~` glues to the neighbour, `^` capitalises the next word. A command also swallows the model's marks around it ("Dear Sam, new line, thanks" gives `Dear Sam\nThanks`).
- After `open quote`, `open bracket` and kin the first word is a proper noun, `I` or a number wherever possible, so the speech model's capitalisation cannot disturb the golden.
- Tag `itn` means the golden relies on the speech model's number or time formatting; compare after normalising if it flaps.
- Tag `caret-through-glue` means the golden assumes a pending capital survives a glued `”` or `)`; if the engine differs, that is a finding, not a bad case.
- Controls and false friends: the golden is the plain sentence the model should type with the engine doing nothing.

## Setup

What the runner (`dev/plugin_eval.py`) needs; one `key: value` per line.

```setup
task: text.punctuation
model: myna-commands
language: en
voice: en-GB
commands: ../../../client/myna-text/data/builtin/punctuation/commands/en.conf
options.default: groups=layout quotes brackets marks
options.+sentence: groups=layout quotes brackets marks sentence
```

- `options.<name>` is the step's settings for a case that names `<name>` in its `options` field (`k=v`, separated by ` | `).
- `commands` is read only by the synthetic-audio generator, to know where a person pauses.
- Scoring: per case, exact match of the whole typed text and the character edit distance to `golden` (newlines count); per speech model, exact matches out of 50 and the character error rate (sum of distances over sum of golden lengths). The run also scores the speech model's raw text with no step, so the step's own contribution is visible.

## Format

Each case is one fenced block with the fields `id`, `tags`, `options`, `prompt`, `golden`, one per line, in that order. Parse by splitting each line on the first `: `.

## Cases

```case
id: 01
tags: comma, full-stop, sentence-end, sentence-middle
options: +sentence
prompt: Dear Sam comma thanks for the quick reply full stop
golden: Dear Sam, thanks for the quick reply.
```

```case
id: 02
tags: comma, question-mark, sentence-end
options: +sentence
prompt: Hi Priya comma could you send the report by Friday question mark
golden: Hi Priya, could you send the report by Friday?
```

```case
id: 03
tags: exclamation-mark, sentence-end
options: +sentence
prompt: What a lovely surprise exclamation mark
golden: What a lovely surprise!
```

```case
id: 04
tags: exclamation-point, full-stop, capital-after-mark
options: +sentence
prompt: Happy birthday Tom exclamation point see you on Saturday full stop
golden: Happy birthday Tom! See you on Saturday.
```

```case
id: 05
tags: period, capital-after-mark, itn
options: +sentence
prompt: The meeting is at ten period bring your laptop period
golden: The meeting is at ten. Bring your laptop.
```

```case
id: 06
tags: period, full-stop, mixed-synonyms, message
options: +sentence
prompt: I will call tomorrow period please keep your phone on full stop
golden: I will call tomorrow. Please keep your phone on.
```

```case
id: 07
tags: semicolon, mid-sentence
options: default
prompt: I like tea semicolon my sister prefers coffee
golden: I like tea; my sister prefers coffee.
```

```case
id: 08
tags: semi-colon, mid-sentence
options: default
prompt: We left early semi colon the traffic was dreadful
golden: We left early; the traffic was dreadful.
```

```case
id: 09
tags: semicolon, semi-colon, repeated, list
options: default
prompt: Invite Priya semicolon Tom semi colon and Aisha
golden: Invite Priya; Tom; and Aisha.
```

```case
id: 10
tags: colon, mid-sentence, no-capital-after
options: default
prompt: Reminder colon the bins go out tonight
golden: Reminder: the bins go out tonight.
```

```case
id: 11
tags: colon, comma, full-stop, list
options: +sentence
prompt: You will need three things colon flour comma eggs and milk full stop
golden: You will need three things: flour, eggs and milk.
```

```case
id: 12
tags: new-line, capital-after-mark
options: default
prompt: Dear Sam new line thanks for lunch new line Charles
golden: Dear Sam\nThanks for lunch\nCharles
```

```case
id: 13
tags: newline, capital-after-mark
options: default
prompt: Hello team newline the build is green newline cheers
golden: Hello team\nThe build is green\nCheers
```

```case
id: 14
tags: colon, new-line, list, consecutive
options: default
prompt: Shopping list colon new line eggs new line milk new line bread
golden: Shopping list:\nEggs\nMilk\nBread
```

```case
id: 15
tags: new-line, repeated, blank-line, sentence-start
options: default
prompt: Subject lunch new line new line hi all
golden: Subject lunch\n\nHi all
```

```case
id: 16
tags: new-paragraph, capital-after-mark
options: default
prompt: Thanks for coming to the talk new paragraph I have attached the slides new paragraph best wishes Charles
golden: Thanks for coming to the talk\n\nI have attached the slides\n\nBest wishes Charles
```

```case
id: 17
tags: new-paragraph, full-stop, note
options: +sentence
prompt: The fridge is nearly empty full stop new paragraph I will shop on Thursday full stop new paragraph Do not buy milk full stop
golden: The fridge is nearly empty.\n\nI will shop on Thursday.\n\nDo not buy milk.
```

```case
id: 18
tags: quotes, quote, unquote, mid-sentence
options: default
prompt: She said quote I will be late unquote and hung up
golden: She said “I will be late” and hung up.
```

```case
id: 19
tags: quotes, open-quotes, close-quotes, full-stop, consecutive
options: +sentence
prompt: The sign read open quotes closed for lunch full stop close quotes
golden: The sign read “closed for lunch.”
```

```case
id: 20
tags: quotes, end-quote, mid-sentence
options: default
prompt: Tom told me open quote I am done end quote then left
golden: Tom told me “I am done” then left.
```

```case
id: 21
tags: quotes, open-quote, sentence-start, close-quote
options: default
prompt: Open quote Hello Sam close quote was all it said
golden: “Hello Sam” was all it said.
```

```case
id: 22
tags: quotes, exclamation-mark, consecutive, caret-through-glue
options: +sentence
prompt: He shouted open quote stop exclamation mark close quote she stopped full stop
golden: He shouted “stop!” She stopped.
```

```case
id: 23
tags: brackets, open-bracket, close-bracket, mid-sentence
options: default
prompt: The station open bracket Paddington close bracket is closed today
golden: The station (Paddington) is closed today.
```

```case
id: 24
tags: brackets, open-parentheses, close-parentheses
options: default
prompt: The new rota open parentheses Tuesday to Friday close parentheses starts next week
golden: The new rota (Tuesday to Friday) starts next week.
```

```case
id: 25
tags: brackets, open-parenthesis, close-parenthesis
options: default
prompt: Ask Aisha open parenthesis Aisha Khan from accounts close parenthesis about the invoice
golden: Ask Aisha (Aisha Khan from accounts) about the invoice.
```

```case
id: 26
tags: brackets, open-parenthesis, end-brackets
options: default
prompt: Parking is free open parenthesis Saturdays only end brackets
golden: Parking is free (Saturdays only).
```

```case
id: 27
tags: brackets, open-brackets, end-of-brackets
options: default
prompt: Lunch is free open brackets Friday only end of brackets
golden: Lunch is free (Friday only).
```

```case
id: 28
tags: control, no-punctuation-words, long, itn
options: default
prompt: We should leave by seven if we want to avoid the traffic on the ring road
golden: We should leave by seven if we want to avoid the traffic on the ring road.
```

```case
id: 29
tags: nesting, quotes, brackets, consecutive
options: default
prompt: The note open bracket open quote back at noon close quote close bracket was on the door
golden: The note (“back at noon”) was on the door.
```

```case
id: 30
tags: nesting, quotes, brackets, consecutive
options: default
prompt: He called it open quote Greenfield open bracket really a garage close brackets close quote
golden: He called it “Greenfield (really a garage)”.
```

```case
id: 31
tags: question-mark, exclamation-mark, consecutive, sentence-end
options: +sentence
prompt: Really question mark exclamation mark
golden: Really?!
```

```case
id: 32
tags: comma, question-mark, sentence-middle, short
options: +sentence
prompt: Wait comma what question mark
golden: Wait, what?
```

```case
id: 33
tags: email, comma, new-line, full-stop, consecutive
options: +sentence
prompt: Hi Anna comma new line thanks for the update full stop I will review it tonight full stop new line best comma new line Charles
golden: Hi Anna,\nThanks for the update. I will review it tonight.\nBest,\nCharles
```

```case
id: 34
tags: address, new-line, itn
options: default
prompt: Sam Taylor new line twelve Marsh Road new line Leeds new line L S one four A B
golden: Sam Taylor\n12 Marsh Road\nLeeds\nLS1 4AB
```

```case
id: 35
tags: recipe, comma, full-stop, new-paragraph
options: +sentence
prompt: Mix the flour and sugar comma then add the eggs full stop stir until smooth full stop new paragraph pour the batter into a tin full stop bake until golden full stop
golden: Mix the flour and sugar, then add the eggs. Stir until smooth.\n\nPour the batter into a tin. Bake until golden.
```

```case
id: 36
tags: message, comma, exclamation-mark, full-stop, capital-after-mark
options: +sentence
prompt: Running late comma sorry exclamation mark be there in ten minutes full stop
golden: Running late, sorry! Be there in ten minutes.
```

```case
id: 37
tags: time, full-stop, itn
options: +sentence
prompt: The train leaves at nine thirty full stop please be on the platform by nine fifteen full stop
golden: The train leaves at 9:30. Please be on the platform by 9:15.
```

```case
id: 38
tags: number, full-stop, date, itn
options: +sentence
prompt: The invoice is due on the fourteenth of March full stop please pay by then full stop
golden: The invoice is due on the 14th of March. Please pay by then.
```

```case
id: 39
tags: number, colon, itn
options: default
prompt: Room twelve colon the projector is broken
golden: Room 12: the projector is broken.
```

```case
id: 40
tags: number, comma, currency, itn
options: +sentence
prompt: The tickets cost four pounds comma six pounds and nine pounds full stop
golden: The tickets cost £4, £6 and £9.
```

```case
id: 41
tags: false-friend, comma
options: +sentence
prompt: Export it as a comma-separated list
golden: Export it as a comma-separated list.
```

```case
id: 42
tags: false-friend, full-stop
options: +sentence
prompt: The full stop at the end of the sentence is missing
golden: The full stop at the end of the sentence is missing.
```

```case
id: 43
tags: false-friend, period
options: +sentence
prompt: After a long period of time the paint began to peel
golden: After a long period of time the paint began to peel.
```

```case
id: 44
tags: false-friend, new-line
options: default
prompt: Add a new line of products to the shop
golden: Add a new line of products to the shop.
```

```case
id: 45
tags: false-friend, colon
options: default
prompt: Press the colon key twice
golden: Press the colon key twice.
```

```case
id: 46
tags: false-friend, question-mark
options: +sentence
prompt: The question mark key is next to the shift key
golden: The question mark key is next to the shift key.
```

```case
id: 47
tags: false-friend, close-quote
options: default
prompt: Please close quote requests older than a week
golden: Please close quote requests older than a week.
```

```case
id: 48
tags: literal, colon
options: default
prompt: Type literal colon here
golden: Type colon here.
```

```case
id: 49
tags: literal, full-stop
options: +sentence
prompt: Say literal full stop to end the sentence
golden: Say full stop to end the sentence.
```

```case
id: 50
tags: control, no-punctuation-words, question
options: +sentence
prompt: Could you let me know when the parcel arrives
golden: Could you let me know when the parcel arrives?
```


```case
id: 51
tags: comma, semicolon, colon, proper-noun
options: +sentence
prompt: We met Sarah comma then London semicolon then Paris colon all good
golden: We met Sarah, then London; then Paris: all good
```

```case
id: 52
tags: full-stop, exclamation-mark, new-line, sentence-end
options: +sentence
prompt: Ship it full stop new line thanks exclamation mark
golden: Ship it.\nThanks!
```
