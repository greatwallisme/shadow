---
kind: requirement
id: REQ-SHADOW-044-CONFIG
title: "provider 重试次数两键解析面"
liveness: auto
status: proposed
tags: [functional, config]
---

## Problem

REQ-SHADOW-044 的配置键面：`[provider.<name>] max_retries`（派发层，喂三适配器
config）与 `provider.<active>.stream_max_retries`（中流层，喂 core 循环预算）。
父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-044-CONFIG] 两键 MUST 按非负整数解析（0 合法 = 单次尝试不补发），缺省
分别落 3 / 3；错类型、负值、超 u32 域 MUST 以命名全键的分类错误启动失败，绝不静默
回退；中流键 MUST 经 SessionLimits 单解析面并经 apply_session_limits 漏斗
（run / rpc / serve）与 SDK `new_with_limits` 送达循环。

## Scenarios

Scenario: 两键解析默认与显式覆盖
  测试:
    过滤: test_provider_retry_keys_resolution
    层级: 单元
  假设 无配置层与带 `[provider.deepseek]` 两键的配置各一份
  当 解析 `max_retries` 与 `stream_max_retries`
  Then 缺省分别解析为 3 / 3 且显式值覆盖两键（输出：两键解析值）

Scenario: 类型严格
  测试:
    过滤: test_provider_retry_keys_type_strict
    层级: 单元
  假设 `max_retries` 为字符串、`stream_max_retries` 为负值
  当 解析两键
  Then 分类错误命名全键名且启动失败

Scenario: 漏斗送达
  测试:
    过滤: test_apply_session_limits_transfers_stream_retry_budget
    层级: 单元
  假设 SessionLimits 携带解析值
  当 装配
  Then 循环预算读数等于该值（输出：循环预算读数）

## Dependencies

- REQ-SHADOW-044

## Source Trace

- 同父 REQ-SHADOW-044

## Open Questions

None.
