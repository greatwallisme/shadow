# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-server — `shadow serve` 远程服务器（合约 029/031）

tokio + axum。暴露会话 over WebSocket + JSON：

- `GET /`、`/app.js`、`/style.css` — 内嵌 Web UI（零构建 Vanilla JS，资产在 `shadow-webui`）
- `GET /healthz` — 健康检查（无认证）
- `GET /ws?token=...` — 认证双向事件流（`auth.rs` `TokenAuth`；`ws_auth_middleware` 前置于
  WS upgrade extractor，未认证拿不到升级）
- server 只是传输：在远程客户端与会话 driver 之间转发类型化 `shadow_protocol::Event`，
  **没有业务决策落在这里**（029 边界）

## 边界

- WS 错误帧也必须带正确 `seq`（含 idle 心跳与 token 失效路径——M4 评审修复点）
- 审计管道接 `shadow-audit`；敏感键 redaction 单源在 `shadow-protocol`
- CLI 接线在 `shadow-cli/src/serve.rs`；新端点改动须同步契约检查

## 验证

```bash
cargo test -p shadow-server --test serve
cargo clippy -p shadow-server --all-targets
agent-spec lifecycle --code crates/shadow-server specs/shadow-029-remote-server.spec.md
```
