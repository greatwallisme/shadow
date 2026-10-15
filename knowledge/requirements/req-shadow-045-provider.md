---
kind: requirement
id: REQ-SHADOW-045-PROVIDER
title: "参数自适应剥离重试与端点粘住应用面"
liveness: auto
status: proposed
tags: [functional, provider]
---

## Problem

REQ-SHADOW-045 的 provider 应用面：严格校验端点（生产实锤 BytePlus GLM）对注入
可选参数逐请求 400，适配器无能力发现机制。父需求保留条款与溯源；满足面恰好一份
capability（shadow-provider）。

## Requirements

[REQ-SHADOW-045-PROVIDER] 适配器 MUST 仅在 400 且错误体点名注入参数（且该参数
确实在本次请求体中）时记录（端点，模型）能力并上抛 `ParamRejected`；错误体未点名
任何注入参数的 400 MUST 按普通上游错误上浮；重试请求 MUST 不含被拒参数且保留其余
参数；能力 MUST 按（端点，模型）隔离；双参数连续拒绝 MUST 有界收敛（至多两次
修正）；能力 MUST 进程级存续（适配器重建不遗忘）。

## Scenarios

Scenario: 严格端点参数拒绝自适应剥离
  测试:
    过滤: test_openai_rejected_param_strips_retries_and_sticks
    层级: 单元
  假设 端点以 400 点名 `prompt_cache_retention`
  当 适配器处理该响应
  那么 能力入账并上抛类型化信号；重试请求不含 retention 且保留 key

Scenario: 参数能力按端点与模型二元组隔离
  测试:
    过滤: test_openai_stripped_param_capability_is_model_scoped
    层级: 单元
  假设 模型 A 被点名拒绝 `prompt_cache_key`
  当 重试与同端点模型 B 分别请求
  那么 重试请求不含 key；模型 B 携带全部参数

Scenario: 双参数连续拒绝有界收敛
  测试:
    过滤: test_openai_double_rejection_converges_without_loop
    层级: 单元
  当 retention 与 key 先后被点名拒绝
  那么 第三次请求为裸形且成功（循环受参数数约束不旋转）

Scenario: 非点名 400 不触发剥离
  测试:
    过滤: test_openai_unnamed_400_stays_upstream_error
    层级: 单元
  假设 400 错误体仅报普通请求缺陷
  当 适配器处理
  那么 上浮普通上游错误，不剥离不重试

## Notes

- 能力单例键（端点，模型）：测试以随机端口天然隔离，无 reset 钩子
- 通知面（`provider_adapted` 事件 + TUI 提示）锚定见父单 Verification

## Source Trace

- 父单 REQ-SHADOW-045 的生产溯源与用户定夺；实现面
  crates/shadow-provider/src/openai/mod.rs（能力单例 ledger + named_rejected_param
  + attempt_once 拦截）与 error.rs `ParamRejected`

## Open Questions

None.
