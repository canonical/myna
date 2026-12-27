# Script conversion eval, Chinese (text only)

## Purpose

Does `text.script` write the script and the regional words a reader of the target expects, and leave everything else alone? Text only: each `prompt` is what a speech model wrote, `golden` what the converter must return for the `to` named in `options`. Characters that read two ways (后/後, 干/幹/乾, 发/髮, 只/隻, 范/範), place names and surnames that keep their character (皇后, 周恩来, 乾隆), regional words (软件 / 軟體 / 軟件), and mixed Latin, digits, emoji and Hebrew. Cases tagged `known-miss` carry the golden a reader expects: the converter does not return it today (the test says so, and fails when it starts to, so the tag is then removed). Written 2026-12-27 from the shapes the dictionaries are known for; checked by me, not by a native reader; no recording, no audio.

## Setup

```setup
task: text.script
model: opencc
language: zh
voice: zh-CN
options.zh-Hant: to=zh-Hant
options.zh-Hans: to=zh-Hans
options.zh-Hant-TW: to=zh-Hant-TW
options.zh-Hant-HK: to=zh-Hant-HK
```

## Cases

```case
id: z01
tags: hard
options: zh-Hant
prompt: 我的头发
golden: 我的頭髮
```

```case
id: z02
tags: hard
options: zh-Hant
prompt: 我们出发
golden: 我們出發
```

```case
id: z03
tags: hard
options: zh-Hant
prompt: 后天
golden: 後天
```

```case
id: z04
tags: hard
options: zh-Hant
prompt: 皇后
golden: 皇后
```

```case
id: z05
tags: hard
options: zh-Hant
prompt: 皇后大道
golden: 皇后大道
```

```case
id: z06
tags: hard
options: zh-Hant
prompt: 干净
golden: 乾淨
```

```case
id: z07
tags: hard
options: zh-Hant
prompt: 干部
golden: 幹部
```

```case
id: z08
tags: hard
options: zh-Hant
prompt: 树干
golden: 樹幹
```

```case
id: z09
tags: hard
options: zh-Hant
prompt: 面条
golden: 麵條
```

```case
id: z10
tags: hard
options: zh-Hant
prompt: 里面
golden: 裡面
```

```case
id: z11
tags: hard
options: zh-Hant
prompt: 公里
golden: 公里
```

```case
id: z12
tags: hard
options: zh-Hant
prompt: 松弛
golden: 鬆弛
```

```case
id: z13
tags: hard
options: zh-Hant
prompt: 一只猫
golden: 一隻貓
```

```case
id: z14
tags: hard
options: zh-Hant
prompt: 征求意见
golden: 徵求意見
```

```case
id: z15
tags: hard
options: zh-Hant
prompt: 制作
golden: 製作
```

```case
id: z16
tags: hard
options: zh-Hant
prompt: 制度
golden: 制度
```

```case
id: z17
tags: hard
options: zh-Hant
prompt: 手表
golden: 手錶
```

```case
id: z18
tags: hard
options: zh-Hant
prompt: 表格
golden: 表格
```

```case
id: z19
tags: hard
options: zh-Hant
prompt: 周末
golden: 週末
```

```case
id: z20
tags: hard
options: zh-Hant
prompt: 周恩来
golden: 周恩來
```

```case
id: z21
tags: hard
options: zh-Hant
prompt: 丑陋
golden: 醜陋
```

```case
id: z22
tags: hard
options: zh-Hant
prompt: 小丑
golden: 小丑
```

```case
id: z23
tags: hard
options: zh-Hant
prompt: 几个
golden: 幾個
```

```case
id: z24
tags: hard
options: zh-Hant
prompt: 茶几
golden: 茶几
```

```case
id: z25
tags: hard
options: zh-Hant
prompt: 复杂
golden: 複雜
```

```case
id: z26
tags: hard
options: zh-Hant
prompt: 恢复
golden: 恢復
```

```case
id: z27
tags: hard
options: zh-Hant
prompt: 理发
golden: 理髮
```

```case
id: z28
tags: hard
options: zh-Hant
prompt: 范围
golden: 範圍
```

```case
id: z29
tags: hard
options: zh-Hant
prompt: 余额
golden: 餘額
```

```case
id: z30
tags: hard
options: zh-Hant
prompt: 胡须
golden: 鬍鬚
```

```case
id: z31
tags: hard
options: zh-Hant
prompt: 联系
golden: 聯繫
```

```case
id: z32
tags: hard
options: zh-Hant
prompt: 云南
golden: 雲南
```

```case
id: z33
tags: hard
options: zh-Hant
prompt: 谷歌
golden: 谷歌
```

```case
id: z34
tags: hard
options: zh-Hant
prompt: 乾隆
golden: 乾隆
```

```case
id: z35
tags: known-miss
options: zh-Hant
prompt: 姓范
golden: 姓范
```

```case
id: z36
tags: hard
options: zh-Hans
prompt: 頭髮
golden: 头发
```

```case
id: z37
tags: hard
options: zh-Hans
prompt: 後天
golden: 后天
```

```case
id: z38
tags: hard
options: zh-Hans
prompt: 皇后
golden: 皇后
```

```case
id: z39
tags: hard
options: zh-Hans
prompt: 乾淨
golden: 干净
```

```case
id: z40
tags: hard
options: zh-Hans
prompt: 幹部
golden: 干部
```

```case
id: z41
tags: hard
options: zh-Hans
prompt: 麵條
golden: 面条
```

```case
id: z42
tags: hard
options: zh-Hans
prompt: 裡面
golden: 里面
```

```case
id: z43
tags: hard
options: zh-Hans
prompt: 公里
golden: 公里
```

```case
id: z44
tags: hard
options: zh-Hans
prompt: 週末
golden: 周末
```

```case
id: z45
tags: hard
options: zh-Hans
prompt: 臺灣
golden: 台湾
```

```case
id: z46
tags: hard
options: zh-Hans
prompt: 幾個
golden: 几个
```

```case
id: z47
tags: hard
options: zh-Hans
prompt: 茶几
golden: 茶几
```

```case
id: z48
tags: hard
options: zh-Hans
prompt: 複雜
golden: 复杂
```

```case
id: z49
tags: hard
options: zh-Hans
prompt: 乾隆
golden: 乾隆
```

```case
id: z50
tags: hard
options: zh-Hans
prompt: 一隻貓
golden: 一只猫
```

```case
id: z51
tags: hard
options: zh-Hans
prompt: 製作
golden: 制作
```

```case
id: z52
tags: hard
options: zh-Hans
prompt: 徵求
golden: 征求
```

```case
id: z53
tags: hard
options: zh-Hans
prompt: 軟體
golden: 软件
```

```case
id: z54
tags: hard
options: zh-Hans
prompt: 網路
golden: 网络
```

```case
id: z55
tags: hard
options: zh-Hans
prompt: 滑鼠
golden: 鼠标
```

```case
id: z56
tags: hard
options: zh-Hans
prompt: 資訊
golden: 信息
```

```case
id: z57
tags: hard
options: zh-Hans
prompt: 記憶體
golden: 内存
```

```case
id: z58
tags: hard
options: zh-Hans
prompt: 影片
golden: 视频
```

```case
id: z59
tags: hard
options: zh-Hans
prompt: 計程車
golden: 出租车
```

```case
id: z60
tags: known-miss
options: zh-Hans
prompt: 鍾馗
golden: 钟馗
```

```case
id: z61
tags: known-miss
options: zh-Hans
prompt: 預設
golden: 默认
```

```case
id: z62
tags: known-miss
options: zh-Hans
prompt: 優格
golden: 酸奶
```

```case
id: z63
tags: region
options: zh-Hant-TW
prompt: 软件
golden: 軟體
```

```case
id: z64
tags: region
options: zh-Hant-TW
prompt: 网络
golden: 網路
```

```case
id: z65
tags: region
options: zh-Hant-TW
prompt: 鼠标
golden: 滑鼠
```

```case
id: z66
tags: region
options: zh-Hant-TW
prompt: 信息
golden: 資訊
```

```case
id: z67
tags: region
options: zh-Hant-TW
prompt: 内存
golden: 記憶體
```

```case
id: z68
tags: region
options: zh-Hant-TW
prompt: 视频
golden: 影片
```

```case
id: z69
tags: region
options: zh-Hant-TW
prompt: 服务器
golden: 伺服器
```

```case
id: z70
tags: region
options: zh-Hant-TW
prompt: 文件夹
golden: 資料夾
```

```case
id: z71
tags: region
options: zh-Hant-TW
prompt: 出租车
golden: 計程車
```

```case
id: z72
tags: region
options: zh-Hant-TW
prompt: 默认
golden: 預設
```

```case
id: z73
tags: region
options: zh-Hant-HK
prompt: 软件
golden: 軟件
```

```case
id: z74
tags: region
options: zh-Hant-HK
prompt: 网络
golden: 網絡
```

```case
id: z75
tags: region
options: zh-Hant-HK
prompt: 鼠标
golden: 鼠標
```

```case
id: z76
tags: region
options: zh-Hant-HK
prompt: 打印机
golden: 打印機
```

```case
id: z77
tags: region
options: zh-Hant-HK
prompt: 出租车
golden: 出租車
```

```case
id: z78
tags: passthrough
options: zh-Hant
prompt: ok 123 😀 שלום
golden: ok 123 😀 שלום
```

```case
id: z79
tags: passthrough
options: zh-Hant
prompt: Hello world
golden: Hello world
```

```case
id: z80
tags: passthrough
options: zh-Hant
prompt: 你好，世界！
golden: 你好，世界！
```

```case
id: z81
tags: passthrough
options: zh-Hant
prompt: AI 很好
golden: AI 很好
```

```case
id: z82
tags: passthrough
options: zh-Hant
prompt: 3.14
golden: 3.14
```

```case
id: z83
tags: passthrough
options: zh-Hant
prompt: 日本語
golden: 日本語
```

```case
id: z84
tags: passthrough
options: zh-Hant
prompt: 한국어
golden: 한국어
```

```case
id: z85
tags: passthrough
options: zh-Hans
prompt: ok 123 😀 שלום
golden: ok 123 😀 שלום
```

```case
id: z86
tags: passthrough
options: zh-Hans
prompt: Hello world
golden: Hello world
```

```case
id: z87
tags: passthrough
options: zh-Hans
prompt: 你好，世界！
golden: 你好，世界！
```

```case
id: z88
tags: passthrough
options: zh-Hans
prompt: AI 很好
golden: AI 很好
```

```case
id: z89
tags: passthrough
options: zh-Hans
prompt: 3.14
golden: 3.14
```

```case
id: z90
tags: known-miss
options: zh-Hans
prompt: 日本語
golden: 日本語
```

```case
id: z91
tags: passthrough
options: zh-Hans
prompt: 한국어
golden: 한국어
```

```case
id: z92
tags: passthrough
options: zh-Hant-TW
prompt: ok 123 😀 שלום
golden: ok 123 😀 שלום
```

```case
id: z93
tags: passthrough
options: zh-Hant-TW
prompt: Hello world
golden: Hello world
```

```case
id: z94
tags: passthrough
options: zh-Hant-TW
prompt: 你好，世界！
golden: 你好，世界！
```

```case
id: z95
tags: passthrough
options: zh-Hant-TW
prompt: AI 很好
golden: AI 很好
```

```case
id: z96
tags: passthrough
options: zh-Hant-TW
prompt: 3.14
golden: 3.14
```

```case
id: z97
tags: passthrough
options: zh-Hant-TW
prompt: 日本語
golden: 日本語
```

```case
id: z98
tags: passthrough
options: zh-Hant-TW
prompt: 한국어
golden: 한국어
```

```case
id: z99
tags: passthrough
options: zh-Hant-HK
prompt: ok 123 😀 שלום
golden: ok 123 😀 שלום
```

```case
id: z100
tags: passthrough
options: zh-Hant-HK
prompt: Hello world
golden: Hello world
```

```case
id: z101
tags: passthrough
options: zh-Hant-HK
prompt: 你好，世界！
golden: 你好，世界！
```

```case
id: z102
tags: passthrough
options: zh-Hant-HK
prompt: AI 很好
golden: AI 很好
```

```case
id: z103
tags: passthrough
options: zh-Hant-HK
prompt: 3.14
golden: 3.14
```

```case
id: z104
tags: passthrough
options: zh-Hant-HK
prompt: 日本語
golden: 日本語
```

```case
id: z105
tags: passthrough
options: zh-Hant-HK
prompt: 한국어
golden: 한국어
```

```case
id: z107
tags: odd
options: zh-Hant
prompt: “引号”
golden: “引號”
```

```case
id: z108
tags: odd
options: zh-Hans
prompt: 「引號」
golden: 「引号」
```

```case
id: z109
tags: odd
options: zh-Hans
prompt: 《水滸傳》
golden: 《水浒传》
```
