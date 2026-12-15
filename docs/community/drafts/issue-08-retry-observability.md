# 单轮会话的上游请求次数缺跨层汇总观测

## 环境信息

- shadow 版本 / commit：master `85e97d5e`
- 涉及 crate：shadow-core（agent/turn）、shadow-provider（reliability）

## 问题描述

一轮用户请求的最坏上游请求次数没有单一可查的数字：provider adapter 层重试与 core 流中断重连是两层独立计数，各层各自打日志，无法回答「这轮到底对上游打了多少次请求」。

两层结构：

- adapter 层：`run_reliable_dispatch` 最多 max_retries+1 次尝试，默认 4 次（`shadow-provider/src/reliability.rs:132-219`；默认值 `openai/mod.rs:142` 等）；每次重试一条 `warn`（`reliability.rs:194-203`）。
- core 层：流中断重连预算 `STREAM_RETRY_BUDGET = 3`（`shadow-core/src/agent/turn.rs:370,1352-1403`），发 `StreamRetried` 事件。

两层叠加最坏 ≈ 12 个请求/轮。多 provider 实例（主模型与压缩模型 `collapse_model` 各自持有断路器）时连「全局视角」也没有。重试策略本身（退避、抖动、Retry-After、断路器）已完备，不在本 issue 范围——缺的只是可观测性。

## 改进方案

会话级「上游请求计数」汇总：一轮 turn 结束时在 debug 事件流输出该轮请求总数（含首请求、adapter 重试、流重连三个分项）；adapter 重试日志与 core `StreamRetried` 事件带同一关联 id（turn id 已存在，透传即可）。实现落点：core 层在 turn 结束处汇总（计数从两层各自已有的计数器透传），不动重试逻辑、不动断路器。

## 验收设想

1. 构造流中断场景，debug 事件流出现该轮汇总：总数 = adapter 尝试 × 流重连分项之和（具名测试断言计数关系）。
2. adapter 重试日志与 `StreamRetried` 事件携带相同 turn 关联 id（断言字段存在且一致）。
