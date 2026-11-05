# shadow-provider — Provider 能力模型与 LLM 适配器

agent core 只依赖 `Provider` trait 与 `ProviderCapability`，**从不分支于厂商特例**（004/021/028）。

## 模块

- `provider.rs` / `capability.rs` — trait 与能力模型；适配器声明上游缓存方式（`automatic` DeepSeek/Anthropic vs `explicit` OpenAI），core 据此决定 cache-control 标记与 usage 命中计数读取
- `deepseek/` `openai/` `anthropic/` — 三适配器；OpenAI **仅 `/chat/completions`，禁止 Responses API**（PRD §1.3）
- `identity.rs` — 客户端身份头的两个注入点（UA 装在共享 client、会话头按请求装）；三家适配器只许调用这里，不得各写一份（REQ-SHADOW-050）
- `sse_frame.rs` — SSE 流帧解析（三适配器共用）；`backoff.rs` — 重试/退避共享（080 起 mcp/hooks 同源）
- `credential.rs` / `error.rs` — 凭证（不入日志/会话）与类型化错误

## 边界（合约硬约束）

- 上游 API 版本基线钉在 `shadow-contract` `upstream` 模块，适配器改动必须同步，漂移即回归失败
- 可靠性常数（重试/退避/超时）来自 HLD §7.8 定案，改动须对齐文档
- API key 等敏感值不得出现在错误信息、日志或会话事件中（redaction 清单单源在 `shadow-protocol`）

## 验证

```bash
cargo test -p shadow-provider
cargo clippy -p shadow-provider --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-provider.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-provider.spec.md   # 跨 crate 一律 --code .
cargo clippy -p shadow-provider --all-targets   # 零警告
```
