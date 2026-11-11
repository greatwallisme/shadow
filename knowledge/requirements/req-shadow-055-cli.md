---
kind: requirement
id: REQ-SHADOW-055-CLI
title: "键路由：滚轮步长、半屏翻页、跳最新、Shift+Enter 换行"
liveness: auto
status: accepted
tags: [cli, tui, editing]
---

## Problem

REQ-SHADOW-055 的 CLI 面。`key_router` 是交互面的唯一决策点（合约 131），所有键语义都在
那里定型；执行点在四个循环里各自消费返回的 `UiAction`。这一层的责任是：动作词汇要能表达
「翻一页」与「跳最新」，并且每一个动作在四个执行点都有接线——漏接的臂会让按键静默无效。

Shift+Enter 的缺口在这一层：modified-Enter 分支只判 `CONTROL` 与 `ALT`，`SHIFT` 落进
`Submit`。传统终端不区分 Shift+Enter（送裸 `\r`），所以补上 SHIFT 判定不会改变那些终端的
提交行为；只有启用 kitty 键盘协议的终端会把它送到换行分支。

## Requirements

[REQ-SHADOW-055-CLI] `Ctrl+Enter` / `Alt+Enter` / `Shift+Enter` / `Ctrl+J` / 行尾 `\`+Enter
MUST 全部路由到换行；未带修饰键的 Enter MUST 仍然提交。

[REQ-SHADOW-055-CLI] 滚轮上/下 MUST 路由为每格 3 行的滚动（引用 shadow-tui 导出的常量）。

[REQ-SHADOW-055-CLI] PageUp/PageDown MUST 路由为「翻一页」的独立动作，MUST NOT 是固定 ±5 行；
该动作在每个执行点按内容窗高度折半落地。

[REQ-SHADOW-055-CLI] `Ctrl+G` MUST 路由为「跳最新」，并且在四个执行点（空闲编辑器、压缩转圈、
回合内、`!` 执行）都必须接线到渲染层的跳最新操作。

[REQ-SHADOW-055-CLI] `Ctrl+U` MUST 保持「删到光标所在硬行行首」；单行输入时等价于清空该行，
MUST NOT 改为删除整行含换行符。

[REQ-SHADOW-055-CLI] 运行期帮助面（`?` 浮层）MUST 列出半屏翻页、跳最新与 Shift+Enter 换行。

## Scenarios

Scenario: Shift+Enter 换行而裸 Enter 提交
  Given Shift+Enter、Ctrl+Enter、Alt+Enter、Ctrl+J、行尾 `\`+Enter 与裸 Enter
  When 路由
  Then 前五者都被路由为换行，裸 Enter 被路由为提交

Scenario: 滚轮与翻页的步长
  Given 滚轮上/下与 PageUp/PageDown
  When 路由
  Then 滚轮给出每格 3 行，PageUp/PageDown 给出翻页动作（不是固定 5 行）

Scenario: Ctrl+G 跳最新在四处执行点都接线
  Given 生产源码的四个按键执行点
  When 扫描 Ctrl+G 的接线
  Then 空闲编辑器、压缩转圈、回合内与 `!` 执行四处都能把跳最新落到渲染层

Scenario: Ctrl+U 仍删到行首
  Given 多行缓冲，光标在第二行中间
  When 按 Ctrl+U
  Then 只删除第二行光标之前的部分，第一行与第二行光标之后的内容保留

## Dependencies

- REQ-SHADOW-055
- REQ-SHADOW-055-TUI

## Source Trace

- specs/generated/shadow-cli.spec.md：Rule `cli-interactive-shell`（场景「键路由细节」）

## Open Questions

None.
