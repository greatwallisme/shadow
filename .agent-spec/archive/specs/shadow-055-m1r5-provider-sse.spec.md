spec: task
name: "shadow-055-m1r5-provider-sse"
inherits: project
tags: [m1, review-fix, provider, done]
depends: [shadow-004-provider-deepseek, shadow-045-m1r4-provider-reliability]
estimate: 1d
---
## 意图

处置 M1 第五轮评审发现的 provider SSE / 流解析缺陷（7 项，全部 CONFIRMED）。核心问题：Anthropic SSE 解析器
`ping` 事件与 `message_stop` 同臂匹配，keep-alive ping 在工具块中流时立即 flush 全部开放累积器 → 截断 JSON
触发 BadFrame 或发不完整工具调用；EOF（content_block_delta 后、stop 前断连）返回 None 不 flush `tool_use` →
工具调用静默丢失（共享解析器会 flush）；非 JSON `data:` 帧被静默吞（`Err(_)=>Ok(vec![])`），违 045 BadFrame
纪律且与共享 chat-completions 解析器分歧；共享解析器 Usage 帧无去重（Anthropic 端有 usage_emitted，共享端没有）
→ 中流 cached_tokens + 最终 include_usage 双帧 → TurnUsage 双记；`sse_frame` 4 MiB cap 只在无终止符分支检查，
有终止符的超大单事件（1 GiB data 行）绕过 cap 全缓冲；`ProviderError::MissingUsage` 全仓仅定义零构造，
代理缺最终 usage 帧 → 该轮零缓存诊断、命中率门静默排除；parse_data 用 if/else-if，同 chunk 带
content+tool_calls 时 content 静默丢弃。修复后 Anthropic 解析与共享解析器纪律一致、Usage 单帧去重、
帧缓冲有界、MissingUsage 真正上浮、同帧文本不丢。

## 已定决策

- Anthropic `ping` 独立处理为无操作：不 flush 开放 tool_use 累积器（与 `message_stop` 拆臂）
- Anthropic 流结束（Ok(None)/EOF）flush 遗留 `tool_use`，与共享 chat-completions 解析器一致；EOF 中断不静默丢调用
- Anthropic 非 JSON `data:` 帧 → `ProviderError::BadFrame`（含帧摘要），不静默 `Ok(vec![])`；共享解析器维持 045 行为
- 共享 chat-completions 解析器 Usage 帧去重：`SseState` 增 `usage_emitted` 标志，每流至多 emit 一次 `Usage`
  chunk（与 Anthropic 端一致）
- `sse_frame` 4 MiB cap 移到终止符判定之前：无论是否含终止符，缓冲超限即报错，杜绝单超大事件全缓冲
- `ProviderError::MissingUsage` 接线：chat-completions 流结束且能力声明需要 usage 时未收到 usage → 上浮该错误
  （或按 provider 能力位判定是否必需）
- `parse_data` 对同时含 tool_calls 与 content 的 delta 两者都处理：content 仍 emit 文本，不因 tool_calls 分支丢弃

## 边界

### 允许修改
- crates/shadow-provider/src/anthropic/sse.rs
- crates/shadow-provider/src/chat_completions_sse.rs
- crates/shadow-provider/src/sse_frame.rs
- crates/shadow-provider/src/error.rs

### 禁止做
- 不改变消息_开头的 usage 权威方向（message_start 权威 + delta 兜底去重，合约 045 定）
- 不把注释/keepalive 行（以 `:` 开头）当坏帧——仅非 JSON 的 `data:` 负载算 BadFrame
- 不改变 4 MiB 帧上限的值（只修检查时机）

## 完成条件

### Rule: anthropic-ping-noop — ping 不打断工具流

场景: 工具块中流时 ping 不 flush 累积器（critical）
  标签: critical
  测试:
    过滤: test_anthropic_ping_keeps_tool_accumulator
    层级: 单元
  假设 已收到 content_block_start(tool_use) 与部分 input_json_delta
  当 收到 `{"type":"ping"}` 事件
  那么 工具累积器保留，流继续，后续 delta 仍拼接到同一 tool_use

### Rule: anthropic-eof-flush — EOF 不丢工具调用

场景: EOF 中断 flush 遗留 tool_use（critical）
  标签: critical
  测试:
    过滤: test_anthropic_eof_flushes_pending_tool_use
    层级: 单元
  假设 content_block_delta 已收、content_block_stop 未收
  当 流 EOF（Ok(None)）
  那么 遗留 tool_use 被 emit 为工具调用（不静默丢失）

### Rule: anthropic-bad-frame — 非 JSON data 帧报错

场景: 非 JSON data 帧返回 BadFrame（critical）
  标签: critical
  测试:
    过滤: test_anthropic_bad_json_frame_errors
    层级: 单元
  当 `data:` 帧内容为 `{"type":"content_block_delta",` （截断非法 JSON）
  那么 返回 `ProviderError::BadFrame`（不静默空成功）

场景: 共享与 anthropic 解析器坏帧行为一致（critical）
  标签: critical
  测试:
    过滤: test_parsers_bad_frame_behavior_consistent
    层级: 单元
  当 共享 chat-completions 解析器与 anthropic 解析器各收到等价非 JSON `data:` 帧
  那么 两者都返回 `ProviderError::BadFrame`（无任一静默吞帧）

### Rule: usage-single-frame — Usage 单帧去重

场景: 双 usage 帧不双记 TurnUsage（critical）
  标签: critical
  测试:
    过滤: test_chat_completions_usage_dedup
    层级: 单元
  假设 流中收到两次带 usage 的帧（中流 cached_tokens + 最终 include_usage）
  当 parse_data 解析整流
  那么 至多 emit 一次 `Usage` chunk

### Rule: frame-cap-always — 帧缓冲上限始终生效

场景: 有终止符的超大事件被拒（critical）
  标签: critical
  测试:
    过滤: test_sse_terminated_huge_event_capped
    层级: 单元
  当 单次写入超 4 MiB 且含终止符的 data 负载
  那么 返回帧超限错误而非全缓冲

### Rule: missing-usage-surfaced — 缺 usage 帧上浮

场景: 能力声明需 usage 而流缺 usage → 报错（critical）
  标签: critical
  测试:
    过滤: test_missing_usage_error_surfaced
    层级: 集成
  假设 provider 能力声明需要 usage 且流结束未收到 usage 帧
  当 流解析结束
  那么 返回 `ProviderError::MissingUsage`（非静默零诊断）

### Rule: content-with-tool-calls — 同帧文本不丢

场景: 同 chunk 带 content 与 tool_calls 时文本保留（critical）
  标签: critical
  测试:
    过滤: test_delta_content_with_tool_calls_preserved
    层级: 单元
  当 单个 delta 同时含 `content` 与 `tool_calls`
  那么 文本被 emit 且工具调用也被 emit（两者都不丢）

## 排除范围

- 缓存前缀/usage 权威方向调整（合约 045 覆盖）
- provider 适配器 HTTP 层（连接/超时/熔断，合约 056 覆盖）
- OpenAI/Anthropic 端到端真实网络测试（依赖凭证，不在本合约）