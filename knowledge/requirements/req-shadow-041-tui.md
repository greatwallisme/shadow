---
kind: requirement
id: REQ-SHADOW-041-TUI
title: "HookRewake 事件的 TUI 活动行面"
liveness: auto
status: accepted
tags: [functional, tui, hooks]
---

## Problem

REQ-SHADOW-041 按 capability 归属拆分的呈现面：后台完成事实需要在 TUI 可见，blocking
唤起需要与普通完成可区分。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-041-TUI] `HookRewake` 事件 MUST 渲染为活动行（形如「后台 hook X 完成」，
blocking 态标注已唤起并高亮）；渲染 MUST NOT 遮挡输入栏与状态栏（c8045d4 纪律）。

## Scenarios

Scenario: 活动行渲染与 blocking 高亮
  测试:
    过滤: test_tui_hook_rewake_activity_line
    层级: 单元
  假设 事件流先后到达 blocking 与非 blocking 两条 HookRewake 事件
  当 渲染活动行
  Then 两行均含 hook 名与 outcome、blocking 行带唤起标注且几何不遮输入栏（输出：两行文本）

## Dependencies

- REQ-SHADOW-041

## Source Trace

- 父需求 REQ-SHADOW-041 分层拆分（2026-10-12，REQ-040 先例）
- crates/shadow-tui/src/render/mod.rs（活动行渲染，只订阅 Event 不决策）
- 设计提案 .planning/2026-10-04-third-party-review-fixes/design-async-rewake-v2.md §4.8

## Open Questions

None.
