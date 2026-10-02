# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-server — `shadow serve` 远程服务器（合约 029/031/162/231）

tokio + axum。暴露会话 over WebSocket + JSON：

- `GET /`、`/app.js`、`/style.css` — 内嵌 Web UI（零构建 Vanilla JS，资产在 `shadow-webui`）
- `GET /healthz` — 健康检查（无认证）
- `GET /ws?token=...` — 认证双向事件流（`auth.rs` `TokenAuth`；`ws_auth_middleware` 前置于
  WS upgrade extractor，未认证拿不到升级）
- 传输面只做一类自有决策：忙或驱动（`driver.rs` `ServeRunner` 单飞忙判定）；执行决策全在
  装配侧——`driver.rs` `ServeDriver` trait 之后的 `ServeHarness` 包装 CLI 装配好的
  `shadow_sdk::AgentHarness`（128 嵌入者先例），回合真实驱动（162）、逐事件流式推送、
  权威批次落盘（先落盘后关流）
- `driver.rs` 职责面：`ServeDriver` trait（对象安全，`submit` 收 TurnLease + prompt 文本，
  返回 live `TurnStream`）、`TurnGuard` 原子 CAS 单飞 + owned RAII lease（lease 随回合任务
  移交，回合+落盘全程持槽）、`SubmitError::{Busy,Invalid}` 两类（回合失败不再是提交错误类：
  失败回合流内携带分类 error 事件 + `turn_completed` 终局边界，线面=盘面同一词汇）

## 边界

- WS 错误帧也必须带正确 `seq`（含 idle 心跳与 token 失效路径——M4 评审修复点）
- 审计管道接 `shadow-audit`；敏感键 redaction 单源在 `shadow-protocol`
- CLI 装配接线在 `shadow-cli/src/serve.rs`（provider/registry/权限门/沙箱/MCP/提示词层/
  MemoryRecaller 全部经 crate::run 单源 helper，server 零装配决策）；新端点改动须同步契约检查
- 提交拒绝两类永不塌缩：busy（传输面应答）与 invalid_prompt（协议面拒绝）；回合失败走事件流
  （`error` + `turn_completed{failure}`），禁止再引入 `turn_failed` 类塌缩帧（162 评审定案）
- 流终局判据是 `turn_completed` 事件（protocol 单源），不是 `text_delta` 也不是 `turn_usage`
  （usage 帧仅 provider 回报时出现）

## 验证

```bash
cargo test -p shadow-server --test serve
cargo clippy -p shadow-server --all-targets
agent-spec lifecycle --code crates/shadow-server specs/shadow-029-remote-server.spec.md
agent-spec lifecycle --code . specs/shadow-162-m4-serve-real-execution-chain.spec.md
```
