---
kind: requirement
id: REQ-SHADOW-055
title: "TUI 输出区导航与输入栏换行键"
liveness: auto
status: accepted
tags: [tui, cli, editing, scroll]
---

## Problem

TUI 的输出区有三种导航缺陷，输入栏有一种换行缺口，都已经被操作者实测指认：

1. **滚轮太慢**：一格轮只滚 1 行（`router.rs` 把 `ScrollUp/ScrollDown` 映射为 `Scroll(±1)`）。
   长回答里翻到想看的位置要滚很多下。
2. **回不到最新**：手动上滚会暂停自动跟随（`Model::follow`），要回到最新只能一路向下滚回去。
   流式输出时最新内容一直在增长，滚回去的成本与内容长度成正比。笔记本键盘常常没有
   PageUp/PageDown，MacBook 的 End 需要 Fn+→，`Ctrl+End` 也不是通用姿势。
3. **翻页步长与视口无关**：PageUp/PageDown 固定 ±5 行，高终端一页才动五分之一屏。
4. **Shift+Enter 不换行**：`Ctrl+Enter` / `Alt+Enter` / `Ctrl+J` / 行尾 `\`+Enter 都能换行，
   但 Shift+Enter 没有被识别——它落进提交分支。这与操作者从 CC 带来的肌肉记忆不符。

本需求按 capability 拆成两份子需求：滚动面（步长常量、半屏翻页、跳最新）落 shadow-tui；
键路由与执行点接线落 shadow-cli。

## Requirements

[REQ-SHADOW-055] 本需求为分组节点：规范性条款 SHOULD 分别经 REQ-SHADOW-055-TUI、
REQ-SHADOW-055-CLI 的验收场景裁定后视为此需求被满足。

## Child Requirements

- REQ-SHADOW-055-TUI
- REQ-SHADOW-055-CLI

## Dependencies

None.

## Source Trace

- specs/generated/shadow-tui.spec.md：Rule `scroll-navigation`
- specs/generated/shadow-cli.spec.md：Rule `cli-interactive-shell`（场景「键路由细节」）

## Open Questions

None.
