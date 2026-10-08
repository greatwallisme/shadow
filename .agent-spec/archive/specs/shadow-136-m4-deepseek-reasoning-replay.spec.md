spec: task
name: "shadow-136-m4-deepseek-reasoning-replay"
inherits: project
tags: [m4, fix, provider, core, deepseek, thinking, correctness, done]
depends:
  - shadow-135-m4-effort-default-wiring
estimate: 0.5d
---

## 意图

DeepSeek 官方思考模式契约（api-docs.deepseek.com thinking_mode，2026-08 抓原文核实）：思考开关
默认 enabled；**工具调用轮的 `reasoning_content` 必须在后续所有请求中回传，否则 API 返 400**。
shadow 三处断裂致回传结构上不可能：共享 SSE 解析器 `SseDelta`（chat_completions_sse.rs）无该
字段被 serde 静默丢弃；`ProviderChunk` 无 reasoning 变体；`ChatMessage` 无字段。默认配置
（deepseek-v4-flash + 思考默认开）下任何工具调用 turn 的第二轮请求即触发 400——默认 provider
的核心工具循环必坏。本合约类级修复捕获→承载→回传链路。

## 已定决策

- **SSE 捕获 reasoning_content**：`SseDelta` 增该字段（serde default）；delta 携带时
  发射新 `ProviderChunk::Reasoning { text }`——不并入 Text（回传需要与可见文本分离，Anthropic
  093 的 Text 透传先例不适用于有回传义务的字段）；分片按到达顺序拼接由消费方累积
- **能力位门控**：`ProviderCapability` 增 `reasoning_replay: bool`——`deepseek()`=true、
  `openai()`=false（OpenAI 兼容端点对未知消息字段校验严格，不回传）、anthropic 构造器同 false；
  core 只读能力位决定是否附加，绝不分支厂商名（004 纪律）
- **承载**：`ChatMessage` 增 `reasoning_content: Option<String>` +
  `skip_serializing_if = "Option::is_none"`；既有构造器语义不变（None）；序列化字段顺序追加在
  结构体末尾，未携带时请求字节与现状逐字节一致（缓存前缀纪律）
- **core 附加规则**：turn 内累积 `Reasoning` chunk 文本；push assistant_tool_calls 消息时，
  仅当 `capability().reasoning_replay` 为真且累积非空才附加到该消息；纯文本回复轮一律不附加
  （官方对非工具轮忽略该字段，最小 wire 变化）

## 边界

### 允许修改
- crates/shadow-provider/src/provider.rs（ChatMessage 字段 + ProviderChunk 变体 + 测试）
- crates/shadow-provider/src/chat_completions_sse.rs（SseDelta 捕获 + 测试）
- crates/shadow-provider/src/capability.rs（reasoning_replay 位 + deepseek()/openai() + 测试）
- crates/shadow-provider/src/anthropic/mod.rs（仅 `anthropic_capability()` 字面量补
  `reasoning_replay: false`——结构体新增字段的机械必改，wire/行为零改动）
- crates/shadow-provider/src/deepseek/**（wire 回传测试）
- crates/shadow-core/src/agent/**（工具循环累积与附加 + 测试）
- specs/shadow-136-*.spec.md（本合约自身）

### 禁止做
- 不允许改 anthropic 适配器行为与 wire（093 定案：thinking 以 Text 透传且 Messages API 无
  回传义务；唯一例外是 `anthropic_capability()` 字面量随结构体字段机械补 `false`）
- 不允许改 135 刚定案的 effort/reasoning_effort 接线与钳制语义
- 不允许向 shadow-protocol 新增事件词汇或改 wire schema（UI 可见性不在本合约：Reasoning
  chunk 由 core 消费用于回传，TUI 展示思维链留待后续合约，现状即不可见无回归）
- 不允许把 reasoning 并入可见 Text 流（会污染会话历史文本）
- 不允许在 openai 能力路径附加 reasoning_content（未知字段 400 风险）
- 不允许用 unwrap()/todo!()

## 完成条件

<!-- lint-ack: error-path — 本合约是字段捕获/承载/回传的纯增量，无新增失败分支；SSE 流错误与坏帧路径由既有 test_sse_error_terminates_stream / test_openai_bad_frame_surfaces_error 家族覆盖且不在本合约边界 -->
### Rule: sse-capture — 思维链 delta 捕获
场景: reasoning delta 发射 Reasoning chunk
  测试:
    过滤: test_reasoning_delta_emits_reasoning_chunk
    层级: 单元
  假设 SseDelta 收到含 reasoning_content 的 delta 帧
  当 共享解析器消费该流
  那么 发射 Reasoning chunk 且文本逐帧对应

场景: 分片按序拼接
  测试:
    过滤: test_reasoning_fragments_concatenate_in_order
    层级: 单元
  假设 连续多个 reasoning_content 分片帧
  当 消费方按序累积
  那么 得到按到达顺序拼接的完整思维链文本

场景: 混合帧三要素保全
  测试:
    过滤: test_delta_reasoning_mixed_with_content_and_tool_calls
    层级: 单元
  假设 单个 delta 同时携带 content 与 tool_calls 与 reasoning_content
  当 解析该帧
  那么 三类信息各自发射互不吞并

场景: 既有混合帧语义不回归
  测试:
    过滤: test_delta_content_with_tool_calls_preserved
    层级: 单元
  假设 既有 content+tool_calls 混合帧测试
  当 运行
  那么 断言原样通过

### Rule: replay-wire — 回传 wire 形状
场景: assistant 消息携带 reasoning 上线
  测试:
    过滤: test_chat_message_reasoning_content_wire_shape
    层级: 单元
  假设 ChatMessage 为带 reasoning_content 的 assistant 消息
  当 序列化
  那么 JSON 含该字段且值逐字对应

场景: 缺省省略键字节稳定
  测试:
    过滤: test_chat_message_without_reasoning_omits_key
    层级: 单元
  假设 ChatMessage 的 reasoning_content 为 None
  当 序列化
  那么 JSON 不含该键且其余字段与现状一致

场景: deepseek 请求体回传
  测试:
    过滤: test_deepseek_replays_reasoning_on_assistant_message
    层级: 单元
  假设 请求历史含带 reasoning_content 的 assistant 工具调用消息
  当 构建 /chat/completions 请求体
  那么 该消息的 reasoning_content 原样上线

### Rule: capability-gated-attach — 能力位门控附加
场景: 能力位取值正确
  测试:
    过滤: test_capability_reasoning_replay_flags
    层级: 单元
  假设 ProviderCapability::deepseek() 与 openai()
  当 读 reasoning_replay
  那么 deepseek 为 true 且 openai 为 false

场景: 工具轮附加累积 reasoning
  测试:
    过滤: test_core_tool_loop_attaches_reasoning_on_tool_rounds
    层级: 单元
  假设 reasoning_replay 为 true 的 provider 且本轮产生思维链与工具调用
  当 core push assistant_tool_calls 消息
  那么 该消息附带完整累积 reasoning_content

场景: 纯文本轮不附加
  测试:
    过滤: test_core_plain_round_omits_reasoning
    层级: 单元
  假设 本轮为纯文本回复无工具调用
  当 core push assistant 消息
  那么 消息不带 reasoning_content 键

场景: 能力位为假不附加
  测试:
    过滤: test_core_never_attaches_when_capability_denies
    层级: 单元
  假设 reasoning_replay 为 false 的 provider 且本轮有思维链与工具调用
  当 core push assistant_tool_calls 消息
  那么 消息不带 reasoning_content 键
