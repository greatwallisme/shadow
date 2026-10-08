spec: task
name: "shadow-005-cache-discipline"
inherits: project
tags: [m1, cache, prefix, done]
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
  （[005 修订 2026-09-26 CTX-8] 序列化单源 = `AgentLoop.schema_memo`（miss 才调
  `registry.schema_json()`）；`ContextManager.tool_schema` 是第二层，只对调用方已序列化
  字节做相等比对缓存，不承担序列化——两层职责据此分清，039「经 ContextManager 取字节」
  接线纪律不变）
- 消息不可变：发送后禁止改动已存储的 assistant 消息，UI 回填一律克隆
- 门闩（`latch`）：会话内影响请求字节的可变旗标首次确定后锁定，/clear 时重置门闩表（[005 修订 2026-09-12 随 190] 范围措辞定稿：TTL 资格不由门闩承载——由 provider 能力模型 `TtlPolicy` 声明，1h TTL 官方已 GA、无 beta 头需求，beta 头全仓无实现载体；门闩生产实例 = effort 追踪旗标（`latch_override` 覆盖写，经 `AgentLoop::set_effort` 每次翻转改写，破缓存归因 LatchFlipped）+ embedder 锁定旗标（`set_latch` 首写锁定）；/compact 保留门闩不清——effort 档位跨压缩续存，`end_session_compact(false)` 若重置则指纹翻回空集、对压缩前基线误归因 LatchFlipped）
- 预算常量：`effectiveWindow` = resolvedWindow - reservedForSummary(<=20k)；`autocompactThreshold` = effectiveWindow - 13k；输出预留 4k 安全余量
  （[005 修订 2026-09-26 CTX-4] reservedForSummary 精确化 = min(resolvedMaxOutput, 20k)——
  CC `contextWindowManager.ts:31-34` 真语义：摘要不可能超过模型输出能力，预留随输出能力缩、
  20k 封顶，不随窗口比例缩放；原实现误写 `min(20k, window)` 使小窗口模型整窗被吞。resolved
  窗与 resolved 输出上限的解析链、以及最低窗口硬下限（window ≤ min(maxOutput,20k)+13k 拒绝
  加载）归合约 144 承载）
- 当前日期注入会话内固定，`currentDate` 不随轮次漂移
  （[005 修订 2026-09-26 PR-3/D3] 两日期源分离定案：wire 前缀指纹面的
  `current_date`（ContextManager，UTC 语义）不动；158 提示词尾行日期改由装配
  快照承载**本地日历日**——指纹面与提示词面的日期语义各自成文，不再同词双义）
  （[005 修订 2026-10-06 批4b CTX-10 归真] 上注「wire 前缀指纹面的 current_date」措辞
  失真：现行指纹面 = `AgentLoop::prefix_fingerprint`（system_prompt + tool_schema +
  model + latches + conversation 节点），**不含 current_date**，wire 请求体同样不含；
  `ContextManager::wire_prefix` 死面（生产零调用、唯一含日期的旧构造）本批退役，
  其两个专属测试同批退役；`current_date` 保留为会话冻结日期只读访问器（UTC 语义
  不动，不进指纹、不进请求））

## 边界

### 允许修改
- crates/shadow-core/src/context/**
- crates/shadow-core/src/agent/mod.rs（仅测试：跨轮请求捕获守卫——critical 场景改绑
  真实请求面；2026-09-26 复审随车：`with_context_window`/`with_max_output_tokens` 经
  `rebuild_budget` 的预算重建面归合约 144 承载）

### 禁止做
- 不在发送后改动已存 assistant 消息
- 不引入任何与缓存键无关的随机字节进入请求前缀
- 不把内部一次性请求写入主缓存命名空间

## 完成条件

### Rule: prefix-stability — 前缀稳定

场景: 跨轮前缀字节一致（critical）
  标签: critical
  测试:
    过滤: test_wire_requests_prefix_bytes_stable_across_turns
    层级: 单元
  假设 一个活动会话与 mock provider 及 fixture 转录
  当 连续三轮请求（ScriptedProvider 逐轮捕获真实请求）
  那么 每轮请求的 `messages[0]`（system）与 `tools` 段逐字节一致
    （[005 修订 2026-09-26 CTX-3] 改绑真实请求面：原绑定 `ContextManager::wire_prefix`
    生产零调用且字节语义与真实请求不同构（无分隔符拼接、current_date 不进 wire），该函数
    降级为 introspection helper，005 不再以其为证据面）

场景: 系统提示会话内冻结
  测试:
    过滤: test_system_prompt_frozen_in_session
    层级: 单元
  假设 工具集未变化
  当 跨多轮发起请求
  那么 `system_prompt` 字节不变且 `currentDate` 不漂移

场景: 工具集变更触发前缀重建
  测试:
    过滤: test_toolset_change_rebuilds_request_schema
    层级: 单元
  假设 工具集发生变更
  当 `toolset_changed_rebuild` 后发起下一轮请求（捕获真实请求）
  那么 请求 `tools` 段与系统提示按新工具集重建，`schema_bytes()` 与指纹 `tool_schema`
    节随之变化且变更归因可诊断
    （[005 修订 2026-09-26 CTX-3] 同 critical 场景改绑真实请求面）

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

场景: 部分回填孤儿修剪保持 wire 合法
  测试:
    过滤: test_prune_partial_backfill_keeps_wellformed
    层级: 单元
  假设 unsent 公告 assistant(calls=a,b) 其后仅 tool(a) 已回填（hook 拒绝已落、
    批量被整轮超时丢掉），公告有正文与无正文两形态；另 tool(a) 重复落地两份的
    重复结果形态
  当 `prune_orphaned_tool_calls`
  那么 公告 `tool_calls` 改写为已回填子集 [a]（有正文保正文），不存在任何失去
    assistant `tool_calls` 承载的 `tool` 消息；重复结果形态同样改写为 [a]
    （已回填 id 按 DISTINCT 计数，重复 tool(a) 不得掩盖悬空的 b）
  并且 输出满足配对不变量：任何 `tool_calls` 非空的 assistant 消息，其后紧邻
    `tool` 消息段覆盖其全部 call_id（064 同款类级不变量）
    （[005 修订 2026-09-26 CTX-1] 原实现对部分回填形态只删/清公告、留下失配 `tool`
    消息（wire 非法且 store 不自愈）；仅 backfilled == 0 才维持删消息/清 calls；
    unsent-only 语义不变。
    [005 修订 2026-09-26 复审随车 F5/F4] 配对不变量承诺限定在执行段产出的连续
    `tool` 段形状——被非 tool 消息隔开的结果不在此修复域（生产推送路径不产出该
    形状）；prune 扫描仅克隆 id，完整 `ToolCall` 载荷（含 arguments）只在部分
    回填改写臂取，消每回合 O(store × payload) 克隆抖动）

场景: 上下文超过阈值压缩无异常
  测试:
    过滤: test_context_over_threshold_compacts
    层级: 单元
  假设 上下文接近 `autocompactThreshold`
  当 继续处理请求
  那么 触发压缩事件且无异常中断
