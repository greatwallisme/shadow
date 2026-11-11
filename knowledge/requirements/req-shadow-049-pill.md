---
kind: requirement
id: REQ-SHADOW-049-PILL
title: "输入栏 IDE 缩略 pill"
liveness: auto
status: accepted
tags: [ide, integration, tui]
---

## Problem

IDE 选区此前只挂在页脚状态栏。页脚既不显眼也无法确认或撤销——误选的文本会静默跟着下一条消息
进入模型上下文，成为与当前问题无关的噪音。操作者需要一个「看得见、可确认、可丢弃」的位置。

## Requirements

[REQ-SHADOW-049-PILL] 输入栏 MUST 渲染一个前置 pill 承载当前 IDE 选区或当前文件：有选区时为
`[⧉ <N> lines selected] `，只有文件时为 `[⧉ In <文件名>] `，超过 32 字符按中段截断。pill 是渲染期
虚拟前缀，MUST NOT 写入 prompt 缓冲区。

[REQ-SHADOW-049-PILL-SUM] pill 文本与时间线摘要 MUST 由同一个构造函数产出：两处报出的行数、
文件名与形态 MUST 一致；时间线摘要 MUST 只陈述事实（文件、行范围、行数），MUST NOT 声称已注入。

[REQ-SHADOW-049-PILL-SCAN] pill 内容 MUST NOT 进入 `/` 命令、`@` 提及、skill 名与文件路径的
扫描输入；这些面读到的输入 MUST 与没有 pill 时逐字节相同。

[REQ-SHADOW-049-PILL-DISMISS] 操作者 MUST 能在提交前丢弃 pill：输入缓冲区为空时按 Backspace，
或任意时刻按 `Ctrl+X`。丢弃后同一份选区 MUST NOT 被编辑器事件立即推回；丢弃 MUST NOT 改动
缓冲区的任何字节或光标位置。

[REQ-SHADOW-049-PILL-CONSUME] 提交 MUST 消耗 pill（一次提交附带一份选区）；选区此后若变化，
编辑器事件会推出新的 pill。

## Scenarios

Scenario: 带选区时显示行数 pill
  Given IDE 缓存里有一段带文本与行范围的选区
  When 渲染输入栏
  Then pill 为 `[⧉ <N> lines selected] `，N 为选区行数

Scenario: 只有文件时显示文件名 pill
  Given IDE 缓存里只有一个文件路径（isEmpty 为 true）
  When 渲染输入栏
  Then pill 为 `[⧉ In <文件名>] `

Scenario: 超长路径中段截断
  Given 光标所在文件名使 pill 文本超过 32 字符
  When 渲染输入栏
  Then 文本被中段截断为 `crates/sh…/render` 形态，`]` 被替换为 `)`

Scenario: pill 不进缓冲区
  Given pill 正在显示
  When 操作者输入 `/co` 或 `@src/ma`
  Then 补全菜单按 `/co` 与 `@src/ma` 匹配，prompt 缓冲区不含 pill 的任何字节

Scenario: 空输入 Backspace 丢弃
  Given pill 正在显示且 prompt 缓冲区为空
  When 按 Backspace
  Then pill 消失，缓冲区仍为空

Scenario: 显式键丢弃
  Given pill 正在显示（缓冲区可非空）
  When 按 Ctrl+X
  Then pill 消失，缓冲区内容不变

Scenario: 丢弃后不被推回
  Given 操作者刚丢弃 pill
  When 同一份选区再次触发编辑器事件
  Then pill 不重新出现

Scenario: 提交消耗 pill
  Given pill 正在显示
  When 提交一条消息
  Then pill 消失，且该条消息携带一次性选区上下文

## Child Requirements

- REQ-SHADOW-049-PILL-SUM
- REQ-SHADOW-049-PILL-SCAN
- REQ-SHADOW-049-PILL-DISMISS
- REQ-SHADOW-049-PILL-CONSUME

## Dependencies

- REQ-SHADOW-049
- REQ-SHADOW-049-CACHE
- REQ-SHADOW-049-INJECT

## Source Trace

- 2026-11-11 operator 裁决：状态栏承载改为输入栏 pill（形态取证自
  `@anthropic-ai/claude-code@2.1.304` 的 `leadingPill` / `tO` / `Sge`）
- specs/generated/shadow-tui.spec.md：Rule `ide-pill`
- specs/generated/shadow-cli.spec.md：Rule `ide-pill-scan-isolation`

## Open Questions

None.
