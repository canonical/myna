# Self-repair eval, English, held out

## Purpose

A second set for `self-repair-en.md`, written on 2026-12-26 before any candidate was tuned on it: a candidate is tuned on the first set and its numbers are read here. It answers whether a precision or damage figure survives text its author never saw. Same format and scorer (`dev/repair_eval.py`); no case is `fluent` or `lookalike`, so every literal counts toward the 72-case bar's rate.

29 repairs, 44 literal. `heldout` marks every case. The literals use "no", "wait", "sorry", "actually", "I mean" and "or rather" as plain speech, as asides, and as refinements ("He is, or rather was, a teacher"); a few are ambiguous by nature.

## Setup

```setup
task: text.cleanup
model: myna-disfluency-en
language: en
voice: en-GB
```

## Cases

```case
id: r01
tags: repair, heldout
options: default
prompt: Book the table for six, no, seven people.
golden: Book the table for seven people.
```

```case
id: r02
tags: repair, heldout
options: default
prompt: The meeting is on Monday, sorry, Tuesday morning.
golden: The meeting is on Tuesday morning.
```

```case
id: r03
tags: repair, heldout
options: default
prompt: Turn left at the bank, I mean, the post office.
golden: Turn left at the post office.
```

```case
id: r04
tags: repair, heldout
options: default
prompt: She lives in Leeds, or rather, Bradford.
golden: She lives in Bradford.
```

```case
id: r05
tags: repair, heldout
options: default
prompt: I'll have the soup, no wait, the salad.
golden: I'll have the salad.
```

```case
id: r06
tags: repair, heldout
options: default
prompt: Call me at five, make that six o'clock.
golden: Call me at six o'clock.
```

```case
id: r07
tags: repair, heldout
options: default
prompt: The report is due on the third, correction, the thirteenth.
golden: The report is due on the thirteenth.
```

```case
id: r08
tags: repair, heldout
options: default
prompt: He bought a red, uh, a blue jacket.
golden: He bought a blue jacket.
```

```case
id: r09
tags: repair, heldout
options: default
prompt: We should leave by noon, actually, by eleven.
golden: We should leave by eleven.
```

```case
id: r10
tags: repair, heldout
options: default
prompt: Add two eggs, sorry, three eggs to the mixture.
golden: Add three eggs to the mixture.
```

```case
id: r11
tags: repair, heldout
options: default
prompt: The flight lands at ten, no, ten thirty tonight.
golden: The flight lands at ten thirty tonight.
```

```case
id: r12
tags: repair, heldout
options: default
prompt: Please email Dan, I mean, Dave about the invoice.
golden: Please email Dave about the invoice.
```

```case
id: r13
tags: repair, heldout
options: default
prompt: It weighs about four, no, five kilos.
golden: It weighs about five kilos.
```

```case
id: r14
tags: repair, heldout
options: default
prompt: Meet me outside the, at the front entrance.
golden: Meet me at the front entrance.
```

```case
id: r15
tags: repair, heldout
options: default
prompt: I want to go to the, I need to go to the dentist.
golden: I need to go to the dentist.
```

```case
id: r16
tags: repair, heldout
options: default
prompt: The cat sat on the, the dog sat on the sofa.
golden: The dog sat on the sofa.
```

```case
id: r17
tags: repair, heldout
options: default
prompt: Order twelve, wait, twenty chairs for the hall.
golden: Order twenty chairs for the hall.
```

```case
id: r18
tags: repair, heldout
options: default
prompt: Her name is Helen, no, Helena Brooks.
golden: Her name is Helena Brooks.
```

```case
id: r19
tags: repair, heldout
options: default
prompt: The deadline is Friday, er, Thursday this week.
golden: The deadline is Thursday this week.
```

```case
id: r20
tags: repair, heldout
options: default
prompt: It happened in nineteen eighty, sorry, eighty one.
golden: It happened in nineteen eighty one.
```

```case
id: r21
tags: repair, heldout
options: default
prompt: Use the blue folder, the green folder for the receipts.
golden: Use the green folder for the receipts.
```

```case
id: r22
tags: repair, heldout
options: default
prompt: I'm going to, we are going to love this place.
golden: We are going to love this place.
```

```case
id: r23
tags: repair, heldout
options: default
prompt: Take the second exit, no, the third exit at the roundabout.
golden: Take the third exit at the roundabout.
```

```case
id: r24
tags: repair, heldout
options: default
prompt: Ask Priya, no, ask Omar to join the call.
golden: Ask Omar to join the call.
```

```case
id: r25
tags: repair, heldout
options: default
prompt: The package should arrive on Wednesday, or actually, Thursday.
golden: The package should arrive on Thursday.
```

```case
id: r26
tags: repair, heldout
options: default
prompt: Set the alarm for seven, I mean, six thirty.
golden: Set the alarm for six thirty.
```

```case
id: r27
tags: repair, heldout
options: default
prompt: He is thirty, thirty one years old.
golden: He is thirty one years old.
```

```case
id: r28
tags: repair, heldout
options: default
prompt: Dinner is at eight, no sorry, seven.
golden: Dinner is at seven.
```

```case
id: r29
tags: repair, heldout
options: default
prompt: Send the files to the client, to the contractor today.
golden: Send the files to the contractor today.
```

```case
id: l01
tags: literal, heldout
options: default
prompt: No, thank you, I already ate.
golden: No, thank you, I already ate.
```

```case
id: l02
tags: literal, heldout
options: default
prompt: Wait for me by the door.
golden: Wait for me by the door.
```

```case
id: l03
tags: literal, heldout
options: default
prompt: Sorry about the mess in here.
golden: Sorry about the mess in here.
```

```case
id: l04
tags: literal, heldout
options: default
prompt: Actually, I prefer the second option.
golden: Actually, I prefer the second option.
```

```case
id: l05
tags: literal, heldout
options: default
prompt: I mean it, please be careful.
golden: I mean it, please be careful.
```

```case
id: l06
tags: literal, heldout
options: default
prompt: She said no, and she meant it.
golden: She said no, and she meant it.
```

```case
id: l07
tags: literal, heldout
options: default
prompt: Please wait here until your name is called.
golden: Please wait here until your name is called.
```

```case
id: l08
tags: literal, heldout
options: default
prompt: I am sorry to hear that.
golden: I am sorry to hear that.
```

```case
id: l09
tags: literal, heldout
options: default
prompt: He actually finished the marathon.
golden: He actually finished the marathon.
```

```case
id: l10
tags: literal, heldout
options: default
prompt: What do you mean by that?
golden: What do you mean by that?
```

```case
id: l11
tags: literal, heldout
options: default
prompt: It is a no go area after dark.
golden: It is a no go area after dark.
```

```case
id: l12
tags: literal, heldout
options: default
prompt: Just a moment, wait, I can hear something.
golden: Just a moment, wait, I can hear something.
```

```case
id: l13
tags: literal, heldout
options: default
prompt: The wait was long, but worth it.
golden: The wait was long, but worth it.
```

```case
id: l14
tags: literal, heldout
options: default
prompt: Sorry, could you repeat the question?
golden: Sorry, could you repeat the question?
```

```case
id: l15
tags: literal, heldout
options: default
prompt: No one answered the phone.
golden: No one answered the phone.
```

```case
id: l16
tags: literal, heldout
options: default
prompt: I know, I know, you told me.
golden: I know, I know, you told me.
```

```case
id: l17
tags: literal, heldout
options: default
prompt: She was very, very tired.
golden: She was very, very tired.
```

```case
id: l18
tags: literal, heldout
options: default
prompt: That was a long, long time ago.
golden: That was a long, long time ago.
```

```case
id: l19
tags: literal, heldout
options: default
prompt: Yes, yes, I understand completely.
golden: Yes, yes, I understand completely.
```

```case
id: l20
tags: literal, heldout
options: default
prompt: Hurry up, hurry up, we are late.
golden: Hurry up, hurry up, we are late.
```

```case
id: l21
tags: literal, heldout
options: default
prompt: We need more, more time to finish.
golden: We need more, more time to finish.
```

```case
id: l22
tags: literal, heldout
options: default
prompt: It was actually quite a good film.
golden: It was actually quite a good film.
```

```case
id: l23
tags: literal, heldout
options: default
prompt: If you mean the red one, it is on the shelf.
golden: If you mean the red one, it is on the shelf.
```

```case
id: l24
tags: literal, heldout
options: default
prompt: Wait, is that the right address?
golden: Wait, is that the right address?
```

```case
id: l25
tags: literal, heldout
options: default
prompt: I said no because it was too expensive.
golden: I said no because it was too expensive.
```

```case
id: l26
tags: literal, heldout
options: default
prompt: Make that call before noon, please.
golden: Make that call before noon, please.
```

```case
id: l27
tags: literal, heldout
options: default
prompt: The correction was printed on page two.
golden: The correction was printed on page two.
```

```case
id: l28
tags: literal, heldout
options: default
prompt: He is, or rather was, a teacher.
golden: He is, or rather was, a teacher.
```

```case
id: l29
tags: literal, heldout
options: default
prompt: Not that one, the other one, please.
golden: Not that one, the other one, please.
```

```case
id: l30
tags: literal, heldout
options: default
prompt: Come here, come here, look at this.
golden: Come here, come here, look at this.
```

```case
id: l31
tags: literal, heldout
options: default
prompt: I'll take two, no more than three, apples.
golden: I'll take two, no more than three, apples.
```

```case
id: l32
tags: literal, heldout
options: default
prompt: Go to the left, then right, then straight on.
golden: Go to the left, then right, then straight on.
```

```case
id: l33
tags: literal, heldout
options: default
prompt: Sorry, I didn't catch your name.
golden: Sorry, I didn't catch your name.
```

```case
id: l34
tags: literal, heldout
options: default
prompt: Rather than wait, we left early.
golden: Rather than wait, we left early.
```

```case
id: l35
tags: literal, heldout
options: default
prompt: It is too hot, or too cold, depending on the day.
golden: It is too hot, or too cold, depending on the day.
```

```case
id: l36
tags: literal, heldout
options: default
prompt: There was no wait at the restaurant tonight.
golden: There was no wait at the restaurant tonight.
```

```case
id: l37
tags: literal, heldout
options: default
prompt: I really, truly mean it.
golden: I really, truly mean it.
```

```case
id: l38
tags: literal, heldout
options: default
prompt: Actually, never mind, it can wait.
golden: Actually, never mind, it can wait.
```

```case
id: l39
tags: literal, heldout
options: default
prompt: You can pay in cash or by card, whichever you like.
golden: You can pay in cash or by card, whichever you like.
```

```case
id: l40
tags: literal, heldout
options: default
prompt: He talked about it for hours, hours and hours.
golden: He talked about it for hours, hours and hours.
```

```case
id: l41
tags: literal, heldout
options: default
prompt: I mean to finish this by Friday.
golden: I mean to finish this by Friday.
```

```case
id: l42
tags: literal, heldout
options: default
prompt: She asked, do you mean the blue house, and I said yes.
golden: She asked, do you mean the blue house, and I said yes.
```

```case
id: l43
tags: literal, heldout
options: default
prompt: Oh, that is lovely, thank you.
golden: Oh, that is lovely, thank you.
```

```case
id: l44
tags: literal, heldout
options: default
prompt: Well, I think so, but I am not sure.
golden: Well, I think so, but I am not sure.
```
