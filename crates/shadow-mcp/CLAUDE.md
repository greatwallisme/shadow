# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-mcp — MCP 客户端（合约 012）

连接 Model Context Protocol 服务器，三传输（`transport.rs` 单文件）：`stdio` / `streamable HTTP` / `SSE`。
远端工具经与内置工具**相同的 `shadow_core::Tool` schema 与审批管道**暴露（`tool/`）。

## 信任分级与安全边界

- `untrusted` 服务器的返回内容被强制清洗并包裹数据边界后才能进入模型上下文（`shadow-sanitize`）；
  `trusted` 输出仍过边界隔离（McpTrust）
- 传输失败以类型化 `McpError` 浮出，映射为会话 error 事件（`shadow-protocol`）
- MCP 配置格式受 shadow-034 契约冻结

## 辅助 bin

`src/bin/mock_server.rs` — 测试用 mock MCP 服务器，bin 名 `shadow-mcp-mock`（集成测试 `tests/transports.rs` 消费）。

## 验证

```bash
cargo test -p shadow-mcp --test transports
cargo clippy -p shadow-mcp --all-targets
agent-spec lifecycle --code crates/shadow-mcp specs/shadow-012-mcp-client.spec.md
```
