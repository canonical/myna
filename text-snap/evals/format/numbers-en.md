# Numbers rule eval, English

## Purpose

Does the `text.numbers` rule write what a speaker meant, and leave alone what they did not? `golden` is what the rule returns for `prompt`, one speech-model sentence. `literal` cases must come back unchanged: a missed conversion is typed as said, a wrong one corrupts the text. Written from scratch on 2026-12-27 from the shapes the rule is meant for and the wrong outputs a probe found; text only, no audio, no recorded dictation.

## Setup

```setup
task: text.numbers
model: myna-numbers-en
language: en
voice: en-GB
```

## Cases

```case
id: n01
tags: clock
options: default
prompt: ten past two
golden: ten past two
```

```case
id: n02
tags: clock
options: default
prompt: ten to two
golden: ten to two
```

```case
id: n03
tags: clock
options: default
prompt: twenty past eight in the morning
golden: twenty past eight in the morning
```

```case
id: n04
tags: scale
options: default
prompt: one thousand billion
golden: one thousand billion
```

```case
id: n05
tags: scale
options: default
prompt: one million billion billion
golden: one million billion billion
```

```case
id: n06
tags: decade
options: default
prompt: the nineteen sixties
golden: the 1960s
```

```case
id: n07
tags: decade
options: default
prompt: in the twenty twenties
golden: in the 2020s
```

```case
id: n08
tags: partial
options: default
prompt: a hundred and fifty
golden: a hundred and fifty
```

```case
id: n09
tags: partial
options: default
prompt: a thousand and one nights
golden: a thousand and one nights
```

```case
id: n10
tags: cardinal
options: default
prompt: one hundred and one
golden: 101
```

```case
id: n11
tags: cardinal
options: default
prompt: one hundred twenty three thousand four hundred fifty six
golden: 123,456
```

```case
id: n12
tags: year
options: default
prompt: two thousand and twenty five
golden: 2025
```

```case
id: n13
tags: year
options: default
prompt: twenty twenty five
golden: 2025
```

```case
id: n14
tags: year
options: default
prompt: nineteen ninety
golden: 1990
```

```case
id: n15
tags: quantity
options: default
prompt: two point five percent
golden: 2.5%
```

```case
id: n16
tags: quantity
options: default
prompt: five dollars and fifty cents
golden: $5.50
```

```case
id: n17
tags: quantity
options: default
prompt: one hundred thousand dollars
golden: $100,000
```

```case
id: n18
tags: quantity
options: default
prompt: I have two hundred euros and three point one four
golden: I have €200 and 3.14
```

```case
id: n19
tags: quantity
options: default
prompt: It costs twenty-five dollars.
golden: It costs $25.
```

```case
id: n20
tags: cardinal
options: default
prompt: fifteen hundred
golden: 1500
```

```case
id: n21
tags: cardinal
options: default
prompt: forty-two
golden: 42
```

```case
id: n22
tags: cardinal
options: default
prompt: Forty-two.
golden: 42.
```

```case
id: n23
tags: time
options: default
prompt: three o'clock
golden: 3 o'clock
```

```case
id: n24
tags: time
options: default
prompt: five p.m. on March third
golden: 5 p.m. on March 3rd
```

```case
id: n25
tags: date
options: default
prompt: the twenty first of March
golden: the 21st of March
```

```case
id: n26
tags: date
options: default
prompt: march twenty first twenty twenty six
golden: march 21st 2026
```

```case
id: n27
tags: literal
options: default
prompt: zero zero seven
golden: zero zero seven
```

```case
id: n28
tags: literal
options: default
prompt: one of them
golden: one of them
```

```case
id: n29
tags: literal
options: default
prompt: a second
golden: a second
```

```case
id: n30
tags: literal
options: default
prompt: I have two apples
golden: I have two apples
```

```case
id: n31
tags: literal
options: default
prompt: one two three four
golden: one two three four
```

```case
id: n32
tags: literal
options: default
prompt: nine one one
golden: nine one one
```

```case
id: n33
tags: literal
options: default
prompt: one and a half
golden: one and a half
```

```case
id: n34
tags: literal
options: default
prompt: a hundred
golden: a hundred
```

```case
id: n35
tags: odd,rtl
options: default
prompt: שלום twenty percent مرحبا
golden: שלום 20% مرحبا
```

```case
id: n36
tags: odd,rtl
options: default
prompt: مرحبا twenty five dollars
golden: مرحبا $25
```

```case
id: n37
tags: odd,cjk
options: default
prompt: 你好 twenty five percent 谢谢
golden: 你好 25% 谢谢
```

```case
id: n38
tags: odd,emoji
options: default
prompt: 👍 twenty percent 🎉
golden: 👍 20% 🎉
```

```case
id: n40
tags: odd,whitespace
options: default
prompt: twenty five dollars
golden: $25
```

```case
id: n41
tags: odd,case
options: default
prompt: TWENTY FIVE PERCENT
golden: 25%
```

```case
id: n42
tags: odd,case
options: default
prompt: Twenty.
golden: 20.
```

```case
id: n43
tags: odd,digits
options: default
prompt: ١٢٣ twenty percent
golden: ١٢٣ 20%
```
