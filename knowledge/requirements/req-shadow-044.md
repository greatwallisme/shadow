---
kind: requirement
id: REQ-SHADOW-044
title: "重试次数配置化与中流预算跨轮重臂"
liveness: auto
status: proposed
tags: [functional, provider, config]
---

## Problem

用户 2026-10-15 报告（定谳为缺陷非设计）：连接失败重试三次，一波消耗两次后成功，
后续再失败时预算残留一次不清零、在旧值上累加——core 中流重试预算（contract 216）
只在回合开头复位，回合内后续派发轮继承残额，偏离 codex 参照（retry state 声明在
每采样步函数内 = 每次派发新预算）。同时两处重试次数全部硬编码：派发层 `max_retries
= 3`（三适配器 config 默认）与中流层 `STREAM_RETRY_BUDGET = 3`，shadow.toml
不可达。

## Requirements

[REQ-SHADOW-044] 中流重试预算 MUST 在每次请求派发轮重臂（回合内前一轮消耗不影响
后一轮；198 反应链重派发同面）；派发层与中流层重试次数 MUST 各有
`[provider.<name>]` 配置键（缺省 3、0 合法、类型严格），并经装配漏斗送达循环与
适配器。本需求为分组节点：配置键解析面 MUST 经 REQ-SHADOW-044-CONFIG 的验收场景
裁定；中流预算应用与重臂面 MUST 经 REQ-SHADOW-044-CORE 的验收场景裁定。

## Child Requirements

- REQ-SHADOW-044-CONFIG
- REQ-SHADOW-044-CORE

## Dependencies

None.

## Source Trace

- 用户报告 2026-10-15：重试计数跨失败批次累加不清零 + 「重试次数凭什么定三次」
- codex 参照：session/turn.rs:1351 retry_state 每采样步新建；config
  stream_max_retries 配置键（config_tests.rs `stream_max_retries = 10`）
- 修复档 .planning/2026-10-15-provider-retry-budget-reset/

## Open Questions

None.
