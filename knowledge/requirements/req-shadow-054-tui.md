---
kind: requirement
id: REQ-SHADOW-054-TUI
title: "`@` 提及的词法：一份扫描喂两个消费者"
liveness: auto
status: accepted
tags: [tui, completion, context]
---

## Problem

REQ-SHADOW-054 的 TUI 面：提及必须是**输入行本身**的语法，不能是「最后一处 `@` 到行尾的猜测」。
补全菜单与提交展开必须共用同一份扫描，否则菜单补出来的路径与提交点并入的文件会分叉。

## Requirements

[REQ-SHADOW-054-TUI] 提及 token MUST 由输入行唯一确定：以 `@` 开头、位于行首或空白（含多字节空白）
之后，或紧跟在括号/引号等开引之后；同一行 MUST 能给出一行内**全部**提及，且与按光标取提及的结果
逐字节一致（同一份扫描产出两者）。

[REQ-SHADOW-054-TUI] 反斜杠转义 MUST 支持 `\\`（字面反斜杠）、`\ `（路径内空格）、`\@`（字面 `@`）
与 `\<终止符>`（`(`, `,`, `)`, `，`, `」` 等）；转义 MUST 只影响路径解析，MUST NOT 改写操作者所见
文本；奇数个反斜杠才算转义（`\\@` 是真提及）。**不在保留集内的 `\X` MUST 原样保留两个字符**：
Windows 分隔符（`@C:\Users\me\a.rs`）与文件名里的反斜杠都属于这一类，吃掉它们会让一个拼写正确的
路径变成「找不到文件」。补全应用 MUST 用同一个保留集判定转义，保证写出的文本能读回同一路径。

[REQ-SHADOW-054-TUI] token MUST 携带「像不像路径」的判定，供提交点区分「路径打错」与「正文里的
缩写引用」：裸词（不含 `/` 也不含 `.`）不报警。

[REQ-SHADOW-054-TUI] 中文路径与全角空白 MUST 与 ASCII 同等对待；`email@x` 与 `src/@na` MUST NOT
触发（`@` 必须在词首）。

## Scenarios

Scenario: 一行内多个提及按出现顺序返回
  Given 输入 `见 @a.rs 与 @b/c.rs 两处`
  When 取这一行的全部提及
  Then 返回两个提及，路径依次是 `a.rs`、`b/c.rs`；光标停在第一个提及内时按光标取提及给出同一区间

Scenario: 转义让路径里的空格与 `@` 保持字面
  Given 输入 `@my\ notes.txt`、`@a\@b.md`、`@dir\\x.rs`、`@handle`、`@C:\Users\me\a.rs`
  When 取全部提及
  Then 前三条分别给出 `my notes.txt`、`a@b.md`、`dir\x.rs`；第四条被标记为不像路径；第五条原样保留反斜杠分隔符

Scenario: 中文路径与全角空白同样是边界
  Given 输入 `@文档/设计.md 看看`，以及 `甲　@a.rs`
  When 取全部提及
  Then 中文路径整段成为一个提及；全角空格同样终止前一个 token 并让 `@` 开启新提及

## Dependencies

- REQ-SHADOW-054

## Source Trace

- specs/generated/shadow-tui.spec.md：Rule `mention-token-grammar`
- crates/shadow-tui/src/complete.rs（`mentions_in` / `at_mention_at` / `MentionToken`）

## Open Questions

None.
