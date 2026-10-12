---
kind: requirement
id: REQ-SHADOW-041-HOOKS
title: "asyncrewake 完成通告面：blocking 判定单源 + 有界通告队列 + 排水 API"
liveness: auto
status: accepted
tags: [functional, hooks]
---

## Problem

REQ-SHADOW-041 按 capability 归属拆分的运行时通告面：v1 的 Rewakes 记录只有
outcome 摘要，无 blocking 判定、无排水语义，宿主无从投递。父需求保留条款与溯源；
满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-041-HOOKS] asyncrewake 钩子后台完成时，runner MUST 在保留 v1 Rewakes
记录（079 语义不破）之外追加一条通告 `{label, event, outcome, blocking, output_tail}`：
blocking 判定 MUST 走单源函数——退出码 2 或 stdout JSON 公告 `decision=blocked`（复用
013 公告解析面）二者其一即 blocking；通告队列 MUST 有界（256 丢最旧，与
REWAKE_RECORD_CAP 同纪律）；`output_tail` MUST 为 stdout+stderr 合并尾部、过协议
redaction 单源且受字节帽约束；排水 API `take_rewake_notices` MUST 取走即清；普通
`async` 与 `sync` 派发面 MUST 零扰动。

## Scenarios

Scenario: 退出码 2 判 blocking
  测试:
    过滤: test_rewake_notice_blocking_exit_two
    层级: 单元
  假设 一个 asyncrewake 钩子以退出码 2 结束
  当 后台任务完成收割
  Then 通告 blocking 为真且 outcome 含失败事实（输出：通告字段值）

Scenario: 公告 decision=blocked 判 blocking
  测试:
    过滤: test_rewake_notice_blocking_blocked_announcement
    层级: 单元
  假设 一个 asyncrewake 钩子以退出码 0 结束但 stdout 输出 `decision=blocked` 公告
  当 后台任务完成收割
  Then 通告 blocking 为真（输出：通告字段值）

Scenario: 正常完成仍通告但不判 blocking
  测试:
    过滤: test_rewake_notice_nonblocking_enqueued
    层级: 单元
  假设 一个 asyncrewake 钩子以退出码 0 且无 blocking 公告结束
  当 后台任务完成收割
  Then 通告入队且 blocking 为假（输出：通告字段值）

Scenario: 通告队列有界丢最旧且排水取走即清
  测试:
    过滤: test_rewake_notices_bounded_drop_oldest
    层级: 单元
  假设 连续完成超过帽值的 asyncrewake 钩子
  当 排水 API 取走
  Then 队列保序丢最旧且排水后队列为空（输出：取走条数与首尾 label）

Scenario: output_tail 过 redaction 且受字节帽
  测试:
    过滤: test_rewake_notice_output_tail_capped_redacted
    层级: 单元
  假设 钩子 stdout 含敏感键与超过字节帽的输出
  当 后台任务完成收割
  Then 通告 output_tail 已脱敏且不超过字节帽（输出：尾部文本）

## Dependencies

- REQ-SHADOW-041

## Source Trace

- 父需求 REQ-SHADOW-041 分层拆分（2026-10-12，REQ-040 先例）
- crates/shadow-hooks/src/runner.rs（Rewakes 存储 / REWAKE_RECORD_CAP / 完成收割点）
- 设计提案 .planning/2026-10-04-third-party-review-fixes/design-async-rewake-v2.md
  §4.3、§五

## Open Questions

None.
