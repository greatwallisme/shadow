spec: task
name: "shadow-054-m1r5-core-loop"
inherits: project
tags: [m1, review-fix, core, done]
depends: [shadow-002-core-loop, shadow-038-m1r3-core-loop-semantics, shadow-044-m1r4-core-loop]
estimate: 2d
---
## 意图

处置 M1 第五轮评审发现的核心循环残余缺陷（5 项，全部 CONFIRMED）。核心问题：整轮超时中途 drop
`execute_tool_calls` 留下「未冻结 assistant_tool_calls（tool_calls 填充）+ 0 条 tool_result」消息在 store，
`try_mutate` 只改 content 不清 tool_calls、无删除路径，下轮发 tool calls 无匹配 tool 消息 → provider 永久
400（R4 mark_sent 后移只消除了「冻结」变体，未清 tool_calls）；provider 空流（0 text + 0 tool_calls）被当
成功轮（无 assistant 消息、无错误事件、Ok(())），违反 037「无空成功」纪律；`is_first` 取自 `turn_counter==1`
而非「无先前 recorded usage」，首轮在 Usage 前失败后次轮冷缓存全 miss 被计入稳态窗口 → 99% 门假跌破；
`prefix_fingerprint` 硬编码 `latches: 0` 使 LatchFlipped 归因不可达；`set_system_prompt` 只写 ContextManager
字段从不 push system 角色消息、`build_request` 只发 `messages.get()`、`ChatRequest` 无 system 字段 → 系统
提示（project instructions）对每个 provider 静默丢弃，而指纹哈希的是 provider 从不见到的字节。修复后超时
残态可恢复、空流报错、稳态统计正确、latch 归因可达、系统提示真正上到 wire。

## 已定决策

- 超时/失败残态清理：执行段被 drop 后，若 store 中存在 `tool_calls` 非空但无后续 tool_result 的
  assistant 消息，则清空其 `tool_calls`（或移除该消息），使下一轮可发且不发孤立 tool calls；
  `try_mutate` 增加清 tool_calls 的能力或新增恢复路径
- 空流即错误：provider 流返回 0 text + 0 tool_calls 时返回可区分错误（`LoopError::EmptyResponse`），
  push `Error` 事件，不 Ok(())；CLI `--json` ok:false 非零退出
- `is_first` 语义改为「无先前 recorded usage」：记录前检查缓存诊断是否已存在任一 `TurnUsage`，而非
  `turn_counter == 1`
- `prefix_fingerprint` 的 `latches` 字段读取 ContextManager 实时 `Latch` 状态，latch 翻转改变指纹使
  `LatchFlipped` 归因可达
- 系统提示接线：`build_request` 将 `ContextManager.system_prompt()` 作为 system 消息前置到 `messages`，
  或 `ChatRequest` 增加 system 字段并在各 provider 适配器序列化；`set_system_prompt` 与指纹哈希的字节
  一致

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/context/mod.rs
- crates/shadow-core/src/diagnostics/mod.rs
- crates/shadow-provider/src/provider.rs
- crates/shadow-provider/src/deepseek/mod.rs
- crates/shadow-provider/src/openai/mod.rs
- crates/shadow-provider/src/anthropic/mod.rs

### 禁止做
- 不改变缓存前缀（system prompt/date/tool schema）本身的字节构成（第一法则）
- 不改变 020 稳态命中率 ≥99% 的门禁阈值
- 不把系统提示改为每次轮询重新生成（须冻结且与指纹一致）

## 完成条件

### Rule: timeout-state-recoverable — 超时残态可恢复

场景: 工具执行段超时后下轮不再发孤立 tool calls（critical）
  标签: critical
  测试:
    过滤: test_timeout_clears_orphaned_tool_calls
    层级: 集成
  假设 整轮超时在工具执行段触发
  当 后续 run_turn 构建请求
  那么 请求不含无 tool_result 匹配的 tool_calls，且 provider 不因 400 拒绝

场景: 超时后 store 可通过 try_mutate 恢复内容
  测试:
    过滤: test_timeout_store_recoverable_via_mutate
    层级: 单元
  假设 超时残留 assistant_tool_calls 消息
  当 调用 try_mutate 修改其内容
  那么 成功且该消息可再次参与请求（不因 tool_calls 残留而不可恢复）

### Rule: empty-stream-errors — 空流不静默成功

场景: 空 provider 流返回错误（critical）
  标签: critical
  测试:
    过滤: test_empty_stream_returns_error
    层级: 集成
  假设 provider 返回空流（0 text + 0 tool_calls）
  当 run_turn 执行
  那么 返回 `LoopError::EmptyResponse` 且 push `Error` 事件，不 Ok(()) 不静默成功

场景: 空流 CLI --json 非零退出
  测试:
    过滤: test_empty_stream_cli_json_fails
    层级: 集成
  假设 provider 返回空流
  当 `shadow run --json` 执行
  那么 stdout 输出 `{"ok":false,...}` 且退出码非零

### Rule: is-first-semantics — 首轮语义按 usage 判定

场景: 首轮失败后次轮计入稳态统计正确（critical）
  标签: critical
  测试:
    过滤: test_failed_first_turn_not_misclassify_second
    层级: 单元
  假设 首轮 provider 错误（无 Usage 记录），次轮为真实首次请求且缓存冷
  当 记录次轮 TurnUsage
  那么 `is_first` 为 true（不计入稳态窗口）

### Rule: latch-fingerprint-live — latch 归因可达

场景: latch 翻转改变指纹使 LatchFlipped 可达（critical）
  标签: critical
  测试:
    过滤: test_latch_flip_attributed_latch_flipped
    层级: 单元
  假设 轮 A 未 latch、轮 B latch 后 wire 前缀改变
  当 attribute 归因两轮指纹
  那么 原因为 `LatchFlipped`（非落入 ServerSide/IdleGap）

### Rule: system-prompt-on-wire — 系统提示上到 wire

场景: project instructions 出现在 provider 请求（critical）
  标签: critical
  测试:
    过滤: test_project_instructions_in_request
    层级: 集成
  假设 配置了 project instructions 且通过 apply_project_instructions 设置
  当 build_request 构建请求
  那么 请求包含系统提示（messages 首条或 system 字段），且与指纹哈希字节一致

场景: 全部适配器序列化 system 字段（critical）
  标签: critical
  测试:
    过滤: test_all_adapters_serialize_system
    层级: 集成
  假设 ChatRequest 携带 system 提示且分别经 deepseek/openai/anthropic 适配器构建请求体
  当 各适配器序列化
  那么 三个请求体都包含系统提示（无任一适配器静默丢弃）

场景: 未设置系统提示时请求结构不变
  测试:
    过滤: test_no_system_prompt_request_shape
    层级: 单元
  假设 未设置系统提示
  当 build_request 构建请求
  那么 请求不含 system 消息/字段且不 panic

## 排除范围

- 缓存破检测的 server-side/ttl 归因逻辑重构（合约 020/051 覆盖）
- compaction 接线（合约 051 覆盖）
- provider 适配器流式解析本身（合约 055 覆盖）