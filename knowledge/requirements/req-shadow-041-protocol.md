---
kind: requirement
id: REQ-SHADOW-041-PROTOCOL
title: "HookRewake 事件与 wire v30 单源面"
liveness: auto
status: accepted
tags: [functional, protocol, events]
---

## Problem

REQ-SHADOW-041 按 capability 归属拆分的事件契约面：后台完成事实需要统一的事件词汇
才能进会话 JSONL、TUI、audit 与透传消费面。父需求保留条款与溯源；满足面恰好一份
capability。

## Requirements

[REQ-SHADOW-041-PROTOCOL] 事件词汇表 MUST 新增 `HookRewake { hook, event, outcome,
blocking, output }` 变体（`output` 为字节帽后 stdout+stderr 尾部，无输出时缺省）；其
最低会话版本 MUST 钉 v30（`SESSION_VERSION_HOOK_REWAKE = 30`，CURRENT 随升至 30）；
`min_session_version` 词汇门 MUST 覆盖新变体；pre-v30 历史会话的读取与重建 MUST 零
扰动。

## Scenarios

Scenario: 事件 wire 往返
  测试:
    过滤: test_hook_rewake_event_wire_roundtrip
    层级: 单元
  假设 一条含全部字段与一条缺省 output 的 HookRewake 事件
  当 序列化后反序列化
  Then 字段逐值相等且 type 词汇为 hook_rewake（输出：往返后的字段值）

Scenario: 版本门钉 v30
  测试:
    过滤: test_hook_rewake_event_version_gate
    层级: 单元
  假设 HookRewake 事件与 min_session_version 词汇门
  当 查询其最低会话版本
  Then 恒为 30 且 CURRENT_SESSION_VERSION 为 30（输出：两个版本值）

## Dependencies

- REQ-SHADOW-041

## Source Trace

- 父需求 REQ-SHADOW-041 分层拆分（2026-10-12，REQ-040 先例）
- crates/shadow-protocol/src/event.rs（min_session_version 词汇门；29 已被
  TOOL_RESULT_NOTICE 占用，故取 30）
- 设计提案 .planning/2026-10-04-third-party-review-fixes/design-async-rewake-v2.md §4.5

## Open Questions

None.
