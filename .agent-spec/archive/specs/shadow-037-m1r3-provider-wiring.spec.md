spec: task
name: "shadow-037-m1r3-provider-wiring"
inherits: project
tags: [m1, review-fix, provider, done]
depends: [shadow-004-provider-deepseek, shadow-021-provider-openai, shadow-028-provider-anthropic]
estimate: 1d
---
## 意图

处置 M1 第三轮评审发现的 provider 装配缺陷：`build_provider` 仅支持 deepseek，OpenAI/Anthropic
适配器零生产调用者（配置 `default="openai"` 启动即 exit 2，021/028 产品功能不可达）；SSE 帧 JSON
解析失败被静默丢弃导致异常流降级为空成功；`ScriptedProvider::capability()` 静态绑定 deepseek 能力
导致测试无法模拟 openai/anthropic 缓存行为。修复后三个适配器经同一装配路径可达，异常流必须可观测。

## 已定决策

- `build_provider` 按 `default` 配置分发：`deepseek` → DeepSeekProvider、`openai` → OpenAIProvider、
  `anthropic` → AnthropicProvider；未知名称仍返回明确错误
- SSE 帧解析：`parse_data` 对不可解析的 data 帧返回 `BadFrame` 错误（携带帧内容摘要），
  AgentLoop 将其转为 `EventKind::Error`，不静默丢弃
- `ScriptedProvider` 增加可配置能力字段（构造时可注入 `ProviderCapability`），默认仍为 deepseek

## 边界

### 允许修改
- crates/shadow-cli/src/run.rs
- crates/shadow-provider/src/deepseek/sse.rs
- crates/shadow-provider/src/provider.rs
- crates/shadow-provider/src/error.rs
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/diagnostics/mod.rs

### 禁止做
- 不引入 Responses API（红线）
- 不改变 DeepSeek 的默认适配器语义（未配置时仍走 deepseek）
- 不把厂商名硬编码进 shadow-core 的 AgentLoop（能力模型驱动）

## 完成条件

### Rule: provider-selection — provider 按配置分发

场景: default=openai 构造 OpenAI 适配器（critical）
  标签: critical
  测试:
    过滤: test_build_provider_openai
    层级: 集成
  假设 配置 `default = "openai"` 且存在 OpenAI 兼容的 key
  当 调用 `build_provider`
  那么 返回的 provider 模型名与 OpenAI 兼容端点一致且启动不报错

场景: default=anthropic 构造 Anthropic 适配器
  测试:
    过滤: test_build_provider_anthropic
    层级: 集成
  假设 配置 `default = "anthropic"` 且存在 Anthropic key
  当 调用 `build_provider`
  那么 返回的 provider 为 Anthropic 适配器且启动不报错

场景: 未配置时默认 deepseek
  测试:
    过滤: test_build_provider_default_deepseek
    层级: 集成
  假设 无 default 配置
  当 调用 `build_provider`
  那么 返回 DeepSeekProvider

场景: 未知 provider 报错
  测试:
    过滤: test_build_provider_unknown_errors
    层级: 集成
  假设 配置 `default = "groq"`
  当 调用 `build_provider`
  那么 返回明确的错误且不启动

### Rule: sse-error-surfaced — SSE 异常帧可观测

场景: 帧解析失败产生错误（critical）
  标签: critical
  测试:
    过滤: test_openai_bad_frame_surfaces_error
    层级: 单元
  假设 流内注入非 JSON 的 data 帧
  当 解析该帧
  那么 返回 `BadFrame` 错误而非空结果

场景: 合法帧正常解析
  测试:
    过滤: test_shared_parser_text_and_usage_deepseek
    层级: 单元
  假设 data 帧为合法的 DeepSeek 聊天块
  当 解析该帧
  那么 返回对应的文本或工具调用块

场景: 错误事件进入事件流
  测试:
    过滤: test_sse_error_emits_event
    层级: 集成
  假设 provider 流中途出现坏帧
  当 AgentLoop 消费该流
  那么 事件流出现 `EventKind::Error` 且 turn 以错误结束而非空成功

### Rule: scripted-capability-configurable — ScriptedProvider 能力可注入

场景: 注入 OpenAI 能力
  测试:
    过滤: test_scripted_provider_configurable_capability
    层级: 单元
  假设 构造 ScriptedProvider 时注入 OpenAI 的 `ProviderCapability`
  当 读取 `capability()`
  那么 返回注入的能力而非 deepseek 默认值

场景: 默认能力仍为 deepseek
  测试:
    过滤: test_scripted_provider_default_capability
    层级: 单元
  假设 以默认方式构造 ScriptedProvider
  当 读取 `capability()`
  那么 返回 deepseek 能力

## 排除范围

- openai/anthropic 适配器内部实现缺陷（其各自合约 021/028 覆盖）
- SSE keep-alive 与 idle 超时语义（合约 002 覆盖）
