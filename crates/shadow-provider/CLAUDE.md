# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-provider — Provider 能力模型与 LLM 适配器

agent core 只依赖 `Provider` trait 与 `ProviderCapability`，**从不分支于厂商特例**（合约 004/021/028）。

## 模块

- `provider.rs` / `capability.rs` — `Provider` trait、能力模型。
  每个适配器声明其上游缓存方式（`automatic` 如 DeepSeek/Anthropic vs `explicit` 如 OpenAI），
  core 据此决定是否发射 cache-control 标记、如何从 `usage` 字段读取命中/未命中计数
- `deepseek/` — 首个适配器（004）
- `openai/` — OpenAI 兼容适配器（021）；**仅 `/chat/completions`，禁止 Responses API**（PRD §1.3 硬约束）
- `anthropic/` — Anthropic 适配器（028），显式 cache_control 断点
- `sse_frame.rs` — SSE 流帧解析（三适配器共用）
- `credential.rs` / `error.rs` — 凭证（不入日志/会话）与类型化错误

## 边界（合约硬约束）

- Provider 顺序：DeepSeek → OpenAI/兼容 → Anthropic；上游 API 版本基线钉在
  `shadow-contract` `upstream` 模块，漂移即回归失败
- 可靠性常数（重试/退避/超时）来自 HLD 定案，改动须对齐文档
- API key 等敏感值不得出现在错误信息、日志或会话事件中（redaction 清单单源在 `shadow-protocol`）

## 验证

```bash
cargo test -p shadow-provider
cargo clippy -p shadow-provider --all-targets   # 零警告
```
