---
kind: requirement
id: REQ-SHADOW-044-CORE
title: "中流重试预算跨轮重臂应用面"
liveness: auto
status: proposed
tags: [functional, core]
---

## Problem

REQ-SHADOW-044 的 core 应用面：中流重试预算（contract 216）作用域从回合级纠正为
每次派发轮——旧形态一波中流重试的消耗残额被回合内后续工具轮继承，后轮首个停顿直接
顶到 attempt 3、再一停即整轮失败。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-044-CORE] 中流重试预算 MUST 在每轮派发头重臂为配置值并在 198 反应链
重派发臂同面重臂（仅 216 自身重发消耗预算）；预算为 0 时循环 MUST 仍派发一次并
浮出真实错误；`StreamRetried` 事件的 max_retries MUST 携带生效配置值；同轮内
连续停顿 MUST 沿退避梯递增。

## Scenarios

Scenario: 跨轮派发预算重臂
  测试:
    过滤: test_stream_retry_budget_rearms_each_dispatch_round
    层级: 单元
  假设 第 1 轮两次停顿后以工具调用完成
  当 第 2 轮再次两次停顿
  Then `StreamRetried` 面恰 4 条（输出：事件面 attempt 序列 1..2..1..2）
  并且 共 6 次派发后回合成功

Scenario: 预算 0 单次尝试不重发
  测试:
    过滤: test_stream_retry_budget_zero_single_attempt
    层级: 单元
  假设 预算经 `with_stream_retry_budget(0)` 置零且首轮派发以瞬态流错误终止
  当 回合驱动消费该错误
  Then 零 `StreamRetried` 面且回合以真实错误失败（输出：负场景拒绝面）

## Dependencies

- REQ-SHADOW-044

## Source Trace

- 同父 REQ-SHADOW-044

## Open Questions

None.
