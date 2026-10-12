---
kind: requirement
id: REQ-SHADOW-041
title: "hooks asyncrewake 条件唤起（完成恒观测 + 仅 blocking 唤醒）"
liveness: auto
status: accepted
tags: [functional, hooks, events]
---

## Problem

asyncrewake 通道此前「只声明不产出」（第三方评审 NF-4）：配置不可表达、后台完成事实
不可观测、blocking 完成无法唤起 agent。v2 补成全特性：`shadow.toml` 可表达第三执行态
`mode = "asyncrewake"`；后台完成恒以上浮事件进事件流（TUI 活动行、会话 JSONL、audit
投影、透传消费面自动获得）；仅 blocking 完成（exit 2 或 stdout 公告 decision=blocked）
唤起 agent——空闲自动开新回合、忙碌中途注入当前回合。唤醒触发条件取方案甲（仅
blocking，CC 对齐，2026-10-12 用户定夺）；命名纪律：Rust 变体 `AsyncRewake`、配置与
wire 字符串全小写 `asyncrewake`（同日定夺）。跨 crate 特性按 capability 归属拆分七个
子单。

## Requirements

[REQ-SHADOW-041] 本需求为分组节点：配置表达面 MUST 经 REQ-SHADOW-041-CONFIG 的验收
场景裁定；完成通告与 blocking 判定面 MUST 经 REQ-SHADOW-041-HOOKS 的验收场景裁定；
事件与版本面 MUST 经 REQ-SHADOW-041-PROTOCOL 的验收场景裁定；运行时排水委托面 MUST
经 REQ-SHADOW-041-CORE 的验收场景裁定；唤起投递与收割面 MUST 经 REQ-SHADOW-041-CLI
的验收场景裁定；审计投影面 MUST 经 REQ-SHADOW-041-AUDIT 的验收场景裁定；TUI 活动行
面 MUST 经 REQ-SHADOW-041-TUI 的验收场景裁定。

## Child Requirements

- REQ-SHADOW-041-CONFIG
- REQ-SHADOW-041-HOOKS
- REQ-SHADOW-041-PROTOCOL
- REQ-SHADOW-041-CORE
- REQ-SHADOW-041-CLI
- REQ-SHADOW-041-AUDIT
- REQ-SHADOW-041-TUI

## Dependencies

None.

## Source Trace

- 定夺 #43（2026-10-07）：hooks NF-4 选 b) 补成全特性——配置可表达 + 宿主消费唤起
- 2026-10-12 用户定夺：立即实施；唤醒条件选方案甲（仅 blocking）；命名纪律
  asyncrewake / AsyncRewake（camelCase 全仓清偿见 3b16d4b）
- 设计提案：.planning/2026-10-04-third-party-review-fixes/design-async-rewake-v2.md
  （§四 端到端设计 / §五 循环与安全防护）

## Open Questions

None.
