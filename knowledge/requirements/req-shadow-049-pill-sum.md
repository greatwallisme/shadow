---
kind: requirement
id: REQ-SHADOW-049-PILL-SUM
title: "输入栏 pill 与时间线摘要的单源构造"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

pill 文本与时间线摘要是「这份选区是什么」的两张短投影。两处各写一份拼接，会让行数口径、文件名词形
与形态措辞缓慢分叉，而两处都不可测地互相比对。

## Requirements

[REQ-SHADOW-049-PILL-SUM] pill 文本与时间线摘要 MUST 由本 crate 的构造函数产出：有选区时为
`[⧉ <N> lines selected] ` 与 `⧉ <文件> 第 <起>-<止> 行 · <N> 行`，只有文件时为 `[⧉ In <文件名>] `
与 `⧉ <文件名>`。两处报出的行数 MUST 相同且按 1-based 闭区间计算。pill 内文 MUST NOT 超过 32 字符
（超出按中段截断），内文中的 `]` MUST 替换为 `)`、换行 MUST 压成空格。时间线摘要 MUST 只陈述事实，
MUST NOT 出现「已附加」「将注入」这类承诺句。 `### 归属`

本需求由 `specs/generated/shadow-ide.spec.md` 的 Rule `ide-summary` 见证。

## Scenarios

Scenario: 由合约场景见证
  Given a prerequisite holds
  When 运行该 Rule 的场景
  Then 本条款的每条 MUST 由 Rule `ide-summary` 中至少一个具名测试判定

## Dependencies

- REQ-SHADOW-049-PILL

## Source Trace

- REQ-SHADOW-049-PILL 分层拆分（2026-11-11：父需求列了 child，graph gate 要求每个 child 有独立文档；
  「一个需求一个 spec」也要求按 crate 拆分，否则 requirement-multiple-specs 报错）
- specs/generated/shadow-ide.spec.md：Rule `ide-summary`

## Open Questions

None.
