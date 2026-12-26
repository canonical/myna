# Self-repair eval, English

## Purpose

Does a step delete what a speaker takes back, and nothing else? Each `golden` is its `prompt` without the span taken back (reparandum and interregnum: "on Tuesday, no,"); the words of `prompt` missing from `golden` are the span. `literal` cases use the same cue words as plain speech, and their `golden` is the `prompt`. `dev/repair_eval.py` scores deleted words, precision first: a wrong deletion loses what was said, a missed repair only leaves it.

Written from scratch on 2026-12-11, in the manner of Switchboard repairs (no corpus text) and of the shapes seen in real dictations (no dictated text). Text only: `nopunct` cases are what a model that marks nothing writes.

70 repairs, 88 literal. Six of the repairs are near-word stumbles, one word tried twice in different forms (`stumble`; `context` needs more than a dictionary), and seven literals are look-alike neighbours a rule on similar words must leave (`lookalike`). Eight literals (`fluent`) are whole clauses a deliberate repeat or a cue word used as a plain word sits in: "glad to wait, if necessary", "Come on, come on", from the night rig's past-tidy-deletes-glad-to-wait bug and a sweep of fluent sentences.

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
tags: repair, cue
options: default
prompt: Let's meet on Tuesday, no, on Wednesday.
golden: Let's meet on Wednesday.
```

```case
id: r02
tags: repair, cue
options: default
prompt: The train leaves at eight, sorry, nine.
golden: The train leaves at nine.
```

```case
id: r03
tags: repair, cue
options: default
prompt: Send it to Mark, I mean, to Maria.
golden: Send it to Maria.
```

```case
id: r04
tags: repair, cue
options: default
prompt: We need five, no wait, six chairs.
golden: We need six chairs.
```

```case
id: r05
tags: repair, cue
options: default
prompt: It costs forty, or rather, fourteen pounds.
golden: It costs fourteen pounds.
```

```case
id: r06
tags: repair, cue
options: default
prompt: Book a table for Friday, actually, Saturday.
golden: Book a table for Saturday.
```

```case
id: r07
tags: repair, cue
options: default
prompt: You're going to hear me, oh sorry, you're going to read me in Spanish.
golden: You're going to read me in Spanish.
```

```case
id: r08
tags: repair, cue
options: default
prompt: Call John, sorry, Joan before lunch.
golden: Call Joan before lunch.
```

```case
id: r09
tags: repair, cue
options: default
prompt: The meeting is in room two, no, room three.
golden: The meeting is in room three.
```

```case
id: r10
tags: repair, cue
options: default
prompt: Turn left, no, sorry, right at the lights.
golden: Turn right at the lights.
```

```case
id: r11
tags: repair, cue
options: default
prompt: I'll be there at six, make that seven.
golden: I'll be there at seven.
```

```case
id: r12
tags: repair, cue
options: default
prompt: Order ten boxes, no, twelve boxes.
golden: Order twelve boxes.
```

```case
id: r13
tags: repair, cue
options: default
prompt: She lives in Leeds, I mean York.
golden: She lives in York.
```

```case
id: r14
tags: repair, cue
options: default
prompt: The file is on the desktop, sorry, on the shared drive.
golden: The file is on the shared drive.
```

```case
id: r15
tags: repair, cue
options: default
prompt: We ship in May, no, wait, in June.
golden: We ship in June.
```

```case
id: r16
tags: repair, cue
options: default
prompt: Add two, er, no, three eggs.
golden: Add three eggs.
```

```case
id: r17
tags: repair, cue
options: default
prompt: My number ends in four two, sorry, four three.
golden: My number ends in four three.
```

```case
id: r18
tags: repair, cue
options: default
prompt: The budget is ten thousand, I mean twenty thousand.
golden: The budget is twenty thousand.
```

```case
id: r19
tags: repair, cue
options: default
prompt: Ask the intern, no, actually, the manager.
golden: Ask the manager.
```

```case
id: r20
tags: repair, cue
options: default
prompt: Print it in colour, or rather, in black and white.
golden: Print it in black and white.
```

```case
id: r21
tags: repair, cue
options: default
prompt: Can you move it to Monday? No, wait, Thursday.
golden: Can you move it to Thursday.
```

```case
id: r22
tags: repair, cue
options: default
prompt: The password was changed yesterday, sorry, this morning.
golden: The password was changed this morning.
```

```case
id: r23
tags: repair, cue
options: default
prompt: He's arriving by car, no, by train.
golden: He's arriving by train.
```

```case
id: r24
tags: repair, cue
options: default
prompt: Put it under, no, I mean over the table.
golden: Put it over the table.
```

```case
id: r25
tags: repair, cue
options: default
prompt: It's their, sorry, our decision to make.
golden: It's our decision to make.
```

```case
id: r26
tags: repair, cue
options: default
prompt: I want the red one, no, make that the blue one.
golden: I want the blue one.
```

```case
id: r27
tags: repair, cue
options: default
prompt: The deadline is the third, correction, the thirtieth.
golden: The deadline is the thirtieth.
```

```case
id: r28
tags: repair, cue
options: default
prompt: Email the draft, sorry, not the draft, the final version to Paul.
golden: Email the final version to Paul.
```

```case
id: r29
tags: repair, cue
options: default
prompt: We had nine, uh, no, eight guests.
golden: We had eight guests.
```

```case
id: r30
tags: repair, cue
options: default
prompt: Can we do lunch, or actually dinner instead?
golden: Can we do dinner instead?
```

```case
id: r31
tags: repair, nopunct
options: default
prompt: let's meet on Tuesday no on Wednesday
golden: let's meet on Wednesday
```

```case
id: r32
tags: repair, nopunct
options: default
prompt: the train leaves at eight sorry nine
golden: the train leaves at nine
```

```case
id: r33
tags: repair, nopunct
options: default
prompt: send it to Mark I mean to Maria
golden: send it to Maria
```

```case
id: r34
tags: repair, nopunct
options: default
prompt: we need five no wait six chairs
golden: we need six chairs
```

```case
id: r35
tags: repair, nopunct
options: default
prompt: you're going to hear me oh sorry you're going to read me in Spanish
golden: you're going to read me in Spanish
```

```case
id: r36
tags: repair, nopunct
options: default
prompt: add two no three eggs
golden: add three eggs
```

```case
id: r37
tags: repair, nopunct
options: default
prompt: book it for Friday actually Saturday
golden: book it for Saturday
```

```case
id: r38
tags: repair, sentence
options: default
prompt: We'll meet on Tuesday. We'll meet on Tuesday. Sorry, On Wednesday we'll meet.
golden: We'll meet on Tuesday. On Wednesday we'll meet.
```

```case
id: r39
tags: repair, sentence
options: default
prompt: The invoice is due in March. No, wait. The invoice is due in April.
golden: The invoice is due in April.
```

```case
id: r40
tags: repair, sentence
options: default
prompt: Thanks for coming. It starts at five. Sorry, It starts at six.
golden: Thanks for coming. It starts at six.
```

```case
id: r41
tags: repair, sentence
options: default
prompt: Please call me tonight. Actually, no. Please email me tonight.
golden: Please email me tonight.
```

```case
id: r42
tags: repair, explicit
options: default
prompt: We are done here. It ships next week. Sorry, scratch that.
golden: We are done here.
```

```case
id: r43
tags: repair, explicit
options: default
prompt: The blue one is broken. Scratch that. The green one is broken.
golden: The green one is broken.
```

```case
id: r44
tags: repair, explicit
options: default
prompt: Hello team. The demo is on Friday. Delete that. The demo is on Monday.
golden: Hello team. The demo is on Monday.
```

```case
id: r45
tags: repair, explicit
options: default
prompt: I'll send it tonight, no wait, strike that. I'll send it tomorrow.
golden: I'll send it tomorrow.
```

```case
id: r46
tags: repair, restart
options: default
prompt: I want to, I want to I would like to book a room.
golden: I would like to book a room.
```

```case
id: r47
tags: repair, restart
options: default
prompt: We should, we could we might try again later.
golden: We might try again later.
```

```case
id: r48
tags: repair, restart
options: default
prompt: Can you, could you would you close the window?
golden: Would you close the window?
```

```case
id: r49
tags: repair, restart
options: default
prompt: The report is almost, is nearly finished.
golden: The report is nearly finished.
```

```case
id: r50
tags: repair, restart
options: default
prompt: If you have, when you have once you have a minute, call me.
golden: Once you have a minute, call me.
```

```case
id: r51
tags: repair, restart
options: default
prompt: I think the, a one of the servers is down.
golden: I think one of the servers is down.
```

```case
id: r52
tags: repair, restart
options: default
prompt: She said she will, she would she might come.
golden: She said she might come.
```

```case
id: r53
tags: repair, restart
options: default
prompt: Let me check the, check my look at the calendar.
golden: Let me look at the calendar.
```

```case
id: r54
tags: repair, implicit
options: default
prompt: The shop opens at nine ten on Sundays, not nine.
golden: The shop opens at ten on Sundays, not nine.
```

```case
id: r55
tags: repair, implicit
options: default
prompt: We're flying to Rome, to Milan on the fifth.
golden: We're flying to Milan on the fifth.
```

```case
id: r56
tags: repair, implicit
options: default
prompt: Give it to Sarah, to Sam when he arrives.
golden: Give it to Sam when he arrives.
```

```case
id: r57
tags: repair, implicit
options: default
prompt: That makes thirty, thirty five, thirty six in total.
golden: That makes thirty six in total.
```

```case
id: r58
tags: repair, implicit
options: default
prompt: The colour is dark green, uh, dark blue.
golden: The colour is dark blue.
```

```case
id: r59
tags: repair, implicit
options: default
prompt: Park behind the, in front of beside the station.
golden: Park beside the station.
```

```case
id: r60
tags: repair, implicit
options: default
prompt: Our next release is version two, version three.
golden: Our next release is version three.
```

```case
id: r61
tags: repair, implicit
options: default
prompt: It was a really good, a fairly good meeting.
golden: It was a fairly good meeting.
```

```case
id: l01
tags: literal
options: default
prompt: Do you know what I mean?
golden: Do you know what I mean?
```

```case
id: l02
tags: literal
options: default
prompt: I mean every word of it.
golden: I mean every word of it.
```

```case
id: l03
tags: literal
options: default
prompt: That is not what I mean to say.
golden: That is not what I mean to say.
```

```case
id: l04
tags: literal
options: default
prompt: No, I don't think so.
golden: No, I don't think so.
```

```case
id: l05
tags: literal
options: default
prompt: No, we can't make it on Tuesday.
golden: No, we can't make it on Tuesday.
```

```case
id: l06
tags: literal
options: default
prompt: There is no milk, no bread and no eggs.
golden: There is no milk, no bread and no eggs.
```

```case
id: l07
tags: literal
options: default
prompt: Is it Tuesday? No, Wednesday.
golden: Is it Tuesday? No, Wednesday.
```

```case
id: l08
tags: literal
options: default
prompt: He said no, and she agreed.
golden: He said no, and she agreed.
```

```case
id: l09
tags: literal
options: default
prompt: I said no, thank you.
golden: I said no, thank you.
```

```case
id: l10
tags: literal
options: default
prompt: No problem, see you there.
golden: No problem, see you there.
```

```case
id: l11
tags: literal
options: default
prompt: Sorry, I'm running late.
golden: Sorry, I'm running late.
```

```case
id: l12
tags: literal
options: default
prompt: I'm sorry for the trouble.
golden: I'm sorry for the trouble.
```

```case
id: l13
tags: literal
options: default
prompt: Sorry, could you repeat the question?
golden: Sorry, could you repeat the question?
```

```case
id: l14
tags: literal
options: default
prompt: I wanted to say sorry, but he had gone.
golden: I wanted to say sorry, but he had gone.
```

```case
id: l15
tags: literal
options: default
prompt: Wait for me at the station.
golden: Wait for me at the station.
```

```case
id: l16
tags: literal
options: default
prompt: Can you wait, please?
golden: Can you wait, please?
```

```case
id: l17
tags: literal
options: default
prompt: I can't wait to see you.
golden: I can't wait to see you.
```

```case
id: l18
tags: literal
options: default
prompt: Please wait, the page is loading.
golden: Please wait, the page is loading.
```

```case
id: l19
tags: literal
options: default
prompt: No wait times were reported.
golden: No wait times were reported.
```

```case
id: l20
tags: literal
options: default
prompt: Wait, what time is it?
golden: Wait, what time is it?
```

```case
id: l21
tags: literal
options: default
prompt: I actually enjoyed the film.
golden: I actually enjoyed the film.
```

```case
id: l22
tags: literal
options: default
prompt: Actually, that sounds like a good plan.
golden: Actually, that sounds like a good plan.
```

```case
id: l23
tags: literal
options: default
prompt: It is actually going to be quite warm.
golden: It is actually going to be quite warm.
```

```case
id: l24
tags: literal
options: default
prompt: We don't actually know yet.
golden: We don't actually know yet.
```

```case
id: l25
tags: literal
options: default
prompt: I would rather stay at home.
golden: I would rather stay at home.
```

```case
id: l26
tags: literal
options: default
prompt: It happened rather quickly.
golden: It happened rather quickly.
```

```case
id: l27
tags: literal
options: default
prompt: She is a doctor, or rather a surgeon in training.
golden: She is a doctor, or rather a surgeon in training.
```

```case
id: l28
tags: literal
options: default
prompt: He walked, or rather ran, to the door.
golden: He walked, or rather ran, to the door.
```

```case
id: l29
tags: literal
options: default
prompt: Make that call before five.
golden: Make that call before five.
```

```case
id: l30
tags: literal
options: default
prompt: Can you make that happen?
golden: Can you make that happen?
```

```case
id: l31
tags: literal
options: default
prompt: Scratch that itch and it gets worse.
golden: Scratch that itch and it gets worse.
```

```case
id: l32
tags: literal
options: default
prompt: Please delete that file when you're done.
golden: Please delete that file when you're done.
```

```case
id: l33
tags: literal
options: default
prompt: We may have to strike that from the record.
golden: We may have to strike that from the record.
```

```case
id: l34
tags: literal
options: default
prompt: Don't scratch that surface.
golden: Don't scratch that surface.
```

```case
id: l35
tags: literal
options: default
prompt: The correction is in the appendix.
golden: The correction is in the appendix.
```

```case
id: l36
tags: literal
options: default
prompt: Instead of Friday, we could meet on Monday.
golden: Instead of Friday, we could meet on Monday.
```

```case
id: l37
tags: literal
options: default
prompt: You could pay by card or, I mean, cash if you prefer.
golden: You could pay by card or, I mean, cash if you prefer.
```

```case
id: l38
tags: literal
options: default
prompt: Well, I never expected that.
golden: Well, I never expected that.
```

```case
id: l39
tags: literal
options: default
prompt: Oh, sorry, I didn't see you there.
golden: Oh, sorry, I didn't see you there.
```

```case
id: l40
tags: literal
options: default
prompt: Tuesday, Wednesday and Thursday are all free.
golden: Tuesday, Wednesday and Thursday are all free.
```

```case
id: l41
tags: literal
options: default
prompt: Add two, three or four spoons of sugar.
golden: Add two, three or four spoons of sugar.
```

```case
id: l42
tags: literal
options: default
prompt: I'll be there at six or seven.
golden: I'll be there at six or seven.
```

```case
id: l43
tags: literal
options: default
prompt: First on the left, then right at the lights.
golden: First on the left, then right at the lights.
```

```case
id: l44
tags: literal
options: default
prompt: We had five, maybe six guests.
golden: We had five, maybe six guests.
```

```case
id: l45
tags: literal
options: default
prompt: The red one, not the blue one, is mine.
golden: The red one, not the blue one, is mine.
```

```case
id: l46
tags: literal
options: default
prompt: Not on Monday, on Tuesday please.
golden: Not on Monday, on Tuesday please.
```

```case
id: l47
tags: literal
options: default
prompt: Mark, I need you to read this.
golden: Mark, I need you to read this.
```

```case
id: l48
tags: literal
options: default
prompt: Maria, send it to Mark.
golden: Maria, send it to Mark.
```

```case
id: l49
tags: literal
options: default
prompt: It is a long, long way to go.
golden: It is a long, long way to go.
```

```case
id: l50
tags: literal
options: default
prompt: I think that that is fine.
golden: I think that that is fine.
```

```case
id: l51
tags: literal
options: default
prompt: She had had enough.
golden: She had had enough.
```

```case
id: l52
tags: literal
options: default
prompt: Come on, come on, we're late.
golden: Come on, come on, we're late.
```

```case
id: l53
tags: literal
options: default
prompt: The more the merrier.
golden: The more the merrier.
```

```case
id: l54
tags: literal
options: default
prompt: Day by day it gets better.
golden: Day by day it gets better.
```

```case
id: l55
tags: literal
options: default
prompt: We tried, we failed, we tried again.
golden: We tried, we failed, we tried again.
```

```case
id: l56
tags: literal
options: default
prompt: I want to learn, I want to travel, I want to cook.
golden: I want to learn, I want to travel, I want to cook.
```

```case
id: l57
tags: literal
options: default
prompt: You can call me, you can email me, or you can visit.
golden: You can call me, you can email me, or you can visit.
```

```case
id: l58
tags: literal
options: default
prompt: If it rains, if it snows, we'll still go.
golden: If it rains, if it snows, we'll still go.
```

```case
id: l59
tags: literal
options: default
prompt: Thank you, thank you so much.
golden: Thank you, thank you so much.
```

```case
id: l60
tags: literal
options: default
prompt: No, no, that's quite all right.
golden: No, no, that's quite all right.
```

```case
id: l61
tags: literal
options: default
prompt: Yes, I mean it, you should go.
golden: Yes, I mean it, you should go.
```

```case
id: l62
tags: literal
options: default
prompt: The answer is no.
golden: The answer is no.
```

```case
id: l63
tags: literal
options: default
prompt: She apologised and said she was sorry.
golden: She apologised and said she was sorry.
```

```case
id: l64
tags: literal
options: default
prompt: What do you mean by that?
golden: What do you mean by that?
```

```case
id: l65
tags: literal
options: default
prompt: I'd like a coffee, actually, and a slice of cake.
golden: I'd like a coffee, actually, and a slice of cake.
```

```case
id: l66
tags: literal, nopunct
options: default
prompt: do you know what I mean
golden: do you know what I mean
```

```case
id: l67
tags: literal, nopunct
options: default
prompt: that happened rather quickly
golden: that happened rather quickly
```

```case
id: l68
tags: literal, nopunct
options: default
prompt: I am actually going to be writing the report
golden: I am actually going to be writing the report
```

```case
id: l69
tags: literal, nopunct
options: default
prompt: no I don't think so
golden: no I don't think so
```

```case
id: l70
tags: literal, nopunct
options: default
prompt: sorry I'm running late
golden: sorry I'm running late
```

```case
id: l71
tags: literal, nopunct
options: default
prompt: please wait for me at the station
golden: please wait for me at the station
```

```case
id: l72
tags: literal, nopunct
options: default
prompt: there is no milk and no bread
golden: there is no milk and no bread
```

```case
id: r62
tags: repair, stumble, context
options: default
prompt: It ends up on our eardrums and retain retinas. Retteners. Nevertheless the tune stays.
golden: It ends up on our eardrums and retinas. Nevertheless the tune stays.
```

```case
id: r63
tags: repair, stumble
options: default
prompt: We met at the restarant restaurant on Friday.
golden: We met at the restaurant on Friday.
```

```case
id: r64
tags: repair, stumble
options: default
prompt: Please send the infomation information sheet.
golden: Please send the information sheet.
```

```case
id: r65
tags: repair, stumble
options: default
prompt: The committe committee votes on Monday.
golden: The committee votes on Monday.
```

```case
id: r66
tags: repair, stumble
options: default
prompt: She is a very tallented talented dancer.
golden: She is a very talented dancer.
```

```case
id: r67
tags: repair, stumble
options: default
prompt: The weather forcast forecast says rain.
golden: The weather forecast says rain.
```

```case
id: r68
tags: repair, explicit, swap
options: default
prompt: Meet me on Monday. Scratch that. Tuesday.
golden: Meet me on Tuesday.
```

```case
id: r69
tags: repair, explicit, nopunct
options: default
prompt: The fix ships in the Gstreamer plugins bad sorry scratch that, it ships in the Gstreamer plugins good package.
golden: it ships in the Gstreamer plugins good package.
```

```case
id: r70
tags: repair, explicit, clause
options: default
prompt: We ship Friday, the fix is in bad, scratch that, it is in good.
golden: We ship Friday, it is in good.
```

```case
id: l73
tags: literal, lookalike
options: default
prompt: These days there is less time for lunch.
golden: These days there is less time for lunch.
```

```case
id: l74
tags: literal, lookalike
options: default
prompt: The form and format of the report changed.
golden: The form and format of the report changed.
```

```case
id: l75
tags: literal, lookalike
options: default
prompt: A formal and former friend came to dinner.
golden: A formal and former friend came to dinner.
```

```case
id: l76
tags: literal, lookalike
options: default
prompt: Contact and contract lawyers both helped us.
golden: Contact and contract lawyers both helped us.
```

```case
id: l77
tags: literal, lookalike
options: default
prompt: The principle and principal reasons differ.
golden: The principle and principal reasons differ.
```

```case
id: l78
tags: literal, lookalike
options: default
prompt: Complement and compliment are easy to mix up.
golden: Complement and compliment are easy to mix up.
```

```case
id: l79
tags: literal, lookalike
options: default
prompt: The statement and statements agree with each other.
golden: The statement and statements agree with each other.
```

```case
id: l80
tags: literal, cue, fluent
options: default
prompt: I would be glad to wait, if necessary.
golden: I would be glad to wait, if necessary.
```

```case
id: l81
tags: literal, cue, fluent
options: default
prompt: She will be glad to wait, if you prefer.
golden: She will be glad to wait, if you prefer.
```

```case
id: l82
tags: literal, cue, fluent
options: default
prompt: We are happy to wait, if that helps.
golden: We are happy to wait, if that helps.
```

```case
id: l83
tags: literal, fluent
options: default
prompt: Come on, come on, we are late.
golden: Come on, come on, we are late.
```

```case
id: l84
tags: literal, fluent
options: default
prompt: Come on, come on, hurry up.
golden: Come on, come on, hurry up.
```

```case
id: l85
tags: literal, fluent
options: default
prompt: I wish, I really wish, you would stay.
golden: I wish, I really wish, you would stay.
```

```case
id: l86
tags: literal, fluent
options: default
prompt: He could arrange that satisfactorily, for Carrie would be glad to wait, if necessary.
golden: He could arrange that satisfactorily, for Carrie would be glad to wait, if necessary.
```

```case
id: l87
tags: literal, fluent
options: default
prompt: She ran, and ran, and ran.
golden: She ran, and ran, and ran.
```

```case
id: l88
tags: literal, lookalike
options: default
prompt: I am sorry scratch that itch is hard to reach.
golden: I am sorry scratch that itch is hard to reach.
```
