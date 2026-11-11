---
kind: requirement
id: REQ-SHADOW-055-TUI
title: "输出区滚动的步长与跳最新（渲染层）"
liveness: auto
status: accepted
tags: [tui, scroll]
---

## Problem

REQ-SHADOW-055 的 TUI 面。滚动行为的两个量必须由渲染层单点定义，否则 router 里的魔法数
与真实视口高度会分叉：滚轮步长是固定的行数（用户感知的「一格轮多少行」），翻页步长依赖
内容窗的真实高度（高终端一页就该多走几行）。

「跳最新」不是 `scroll_by(+N)` 的极端值：它的语义是**重新挂上自动跟随**。若只把偏移推到
上限而不置 `follow`，下一次流式追加就会把视图留在原地，操作者会看到「按了跳最新，新内容
仍然不进来」。所以它是独立的状态转换，不是滚动量的特例。

## Requirements

[REQ-SHADOW-055-TUI] 滚轮步长 MUST 是渲染层导出的具名常量（一格轮 3 行），router MUST 引用它
而不是内联字面量。

[REQ-SHADOW-055-TUI] 翻页步长 MUST 由内容窗真实高度折半得出（`viewport_rows / 2`，下限 1），
MUST NOT 是固定行数；视口高度尚未测得时 MUST 退化为一个非零的保守值。

[REQ-SHADOW-055-TUI] 「跳最新」MUST 置自动跟随为真并把偏移推到内容上界，使后续流式追加继续
可见；它与普通滚动方向性不同：普通滚动到底才恢复跟随，跳最新无条件恢复。

[REQ-SHADOW-055-TUI] 跳最新 MUST 在无可滚动内容时是无害的（偏移归零、跟随为真），MUST NOT
越界或渲染空白窗格。

## Scenarios

Scenario: 滚轮步长是导出常量
  Given 渲染层导出的滚轮步长常量
  When 读取该常量的值
  Then 它等于 3，且 CLI 键路由引用的就是这个符号（源码守卫：router 不出现 `Scroll(-3)` 字面量）

Scenario: 翻页步长随视口折半
  Given 内容窗 40 行 / 5 行 / 1 行
  When 取翻页步长
  Then 依次是 20 / 2 / 1（下限 1，永不为 0）

Scenario: 跳最新恢复自动跟随
  Given 已手动上滚、follow 为假的长内容
  When 跳最新
  Then follow 为真、偏移等于内容上界；随后追加流式内容，视图仍在底部

Scenario: 无内容时跳最新无害
  Given 空时间线
  When 跳最新
  Then 偏移为 0、follow 为真、渲染不出现空白窗格

## Dependencies

- REQ-SHADOW-055

## Source Trace

- specs/generated/shadow-tui.spec.md：Rule `scroll-navigation`

## Open Questions

None.
