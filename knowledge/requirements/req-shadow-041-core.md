---
kind: requirement
id: REQ-SHADOW-041-CORE
title: "AgentLoop rewake 通告排水委托面"
liveness: auto
status: accepted
tags: [functional, core, hooks]
---

## Problem

REQ-SHADOW-041 按 capability 归属拆分的 core 面：宿主（interactive/run）需要经
AgentLoop 取走通告，而不是直触 hooks 内部存储。父需求保留条款与溯源；满足面恰好一份
capability。

## Requirements

[REQ-SHADOW-041-CORE] AgentLoop MUST 暴露 `take_rewake_notices()` 并委托 runner 排水
（取走即清，与收割族委托同形）；回合内派发路径 MUST 对后台完成零感知——asyncrewake
只发生在后台，回合路径结构 MUST 零改动（085 非阻塞纪律不破）。

## Scenarios

Scenario: AgentLoop 排水委托 runner
  测试:
    过滤: test_agent_loop_takes_rewake_notices_from_runner
    层级: 单元
  假设 runner 通告队列含 N 条通告
  当 经 AgentLoop 调用排水
  Then 取走全部 N 条且再次排水得空（输出：两次取走条数）

## Dependencies

- REQ-SHADOW-041

## Source Trace

- 父需求 REQ-SHADOW-041 分层拆分（2026-10-12，REQ-040 先例）
- crates/shadow-core/src/agent/hooks.rs（收割族委托形）
- 设计提案 .planning/2026-10-04-third-party-review-fixes/design-async-rewake-v2.md §4.4

## Open Questions

None.
