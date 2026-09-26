spec: task
name: "shadow-005-cache-discipline"
inherits: project
tags: [m1, cache, prefix]
depends: [shadow-004-provider-deepseek]
estimate: 5d
satisfies: [REQ-SHADOW-008, REQ-SHADOW-006]
---
## 意图

落实缓存第一法则——前缀稳定性纪律：系统提示会话内冻结、工具表字节稳定、消息不可变、可变旗标门闩；
并建立上下文预算模型，为 ≥99% 稳态命中率与自动压缩铺路。

## 已定决策

- `system_prompt` 仅构建一次，只在工具集变化时重建
- 工具 schema 会话内序列化一次并缓存，`JSON` key 顺序固定
- 消息不可变：发送后禁止改动已存储的 assistant 消息，UI 回填一律克隆
- 门闩（`latch`）：会话内影响请求字节的可变旗标首次确定后锁定，/clear 时重置门闩表（[005 修订 2026-09-12 随 190] 范围措辞定稿：TTL 资格不由门闩承载——由 provider 能力模型 `TtlPolicy` 声明，1h TTL 官方已 GA、无 beta 头需求，beta 头全仓无实现载体；门闩生产实例 = effort 追踪旗标（`latch_override` 覆盖写，经 `AgentLoop::set_effort` 每次翻转改写，破缓存归因 LatchFlipped）+ embedder 锁定旗标（`set_latch` 首写锁定）；/compact 保留门闩不清——effort 档位跨压缩续存，`end_session_compact(false)` 若重置则指纹翻回空集、对压缩前基线误归因 LatchFlipped）
- 预算常量：`effectiveWindow` = model.contextWindow - reservedForSummary(<=20k)；`autocompactThreshold` = effectiveWindow - 13k；输出预留 4k 安全余量
- 当前日期注入会话内固定，`currentDate` 不随轮次漂移
  （[005 修订 2026-09-26 PR-3/D3] 两日期源分离定案：wire 前缀指纹面的
  `current_date`（ContextManager，UTC 语义）不动；158 提示词尾行日期改由装配
  快照承载**本地日历日**——指纹面与提示词面的日期语义各自成文，不再同词双义）

## 边界

### 允许修改
- crates/shadow-core/src/context/**

### 禁止做
- 不在发送后改动已存 assistant 消息
- 不引入任何与缓存键无关的随机字节进入请求前缀
- 不把内部一次性请求写入主缓存命名空间

## 完成条件

### Rule: prefix-stability — 前缀稳定

场景: 跨轮前缀字节一致（critical）
  标签: critical
  测试:
    过滤: test_wire_prefix_bytes_stable_across_turns
    层级: 单元
  假设 一个活动会话与 mock provider 及 fixture 转录
  当 连续三轮请求
  那么 每轮请求 wire 前缀字节逐一一致

场景: 系统提示会话内冻结
  测试:
    过滤: test_system_prompt_frozen_in_session
    层级: 单元
  假设 工具集未变化
  当 跨多轮发起请求
  那么 `system_prompt` 字节不变且 `currentDate` 不漂移

场景: 工具集变更触发前缀重建
  测试:
    过滤: test_toolset_change_rebuilds_prefix
    层级: 单元
  假设 工具集发生变更
  当 检查下一轮请求系统提示字节
  那么 前缀按新工具集重建且变更归因可诊断

场景: 门闩锁定可变旗标
  测试:
    过滤: test_latch_locks_flags
    层级: 单元
  假设 会话内一个功能开关首次确定为开启
  当 会话内试图翻转 `latch`
  那么 请求字节保持不变，直至门闩表重置（/clear 触发；/compact 保留不清——190 决策）

### Rule: budget-and-immutability — 预算与不可变

场景: 工具 schema 序列化缓存
  测试:
    过滤: test_tool_schema_serialized_once
    层级: 单元
  假设 同一工具集
  当 跨轮序列化工具 schema
  那么 schema 字节不变且 `JSON` key 顺序固定

场景: 消息不可变（禁止改动）
  测试:
    过滤: test_assistant_message_immutable
    层级: 单元
  假设 一条已发送的 assistant 消息
  当 尝试改动其存储内容
  那么 禁止生效且存储字节不变

场景: 上下文超过阈值压缩无异常
  测试:
    过滤: test_context_over_threshold_compacts
    层级: 单元
  假设 上下文接近 `autocompactThreshold`
  当 继续处理请求
  那么 触发压缩事件且无异常中断
