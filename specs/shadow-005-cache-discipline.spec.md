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
- 门闩（`latch`）：TTL 资格、功能开关、beta 头等可变旗标首次确定后锁定，/clear 与 /compact 时重置
- 预算常量：`effectiveWindow` = model.contextWindow - reservedForSummary(<=20k)；`autocompactThreshold` = effectiveWindow - 13k；输出预留 4k 安全余量
- 当前日期注入会话内固定，`currentDate` 不随轮次漂移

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
  那么 请求字节保持不变，直至 /clear 或 /compact 重置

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
