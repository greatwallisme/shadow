# shadow-mcp — MCP 客户端（012）

连接 Model Context Protocol 服务器，三传输（`transport.rs` 单文件）：`stdio` / `streamable HTTP` / `SSE`（`sse://` 明文、`sse+tls://` TLS——经 tokio-rustls，信任面取 `shadow_protocol::http::tls_client_config()` 单源，081 第五轮修订）。远端工具经与内置工具**相同的 `shadow_core::Tool` schema 与审批管道**暴露（`tool/`）。

## 信任分级与安全边界

- `untrusted` 服务器的返回内容强制清洗并包裹数据边界后才能进入模型上下文（`shadow-sanitize`）；`trusted` 输出仍过边界隔离（McpTrust）
- 传输失败以类型化 `McpError` 浮出，映射为会话 error 事件；SSE 错误保真：`Protocol{code}` 透传，不重包 `Transport`
- MCP 配置格式受 shadow-034 契约冻结

## 传输纪律（012/078/082-089 家族守卫）

- stdio 子进程 `kill_on_drop` + Drop 收尸；重连全程单窗口有界（connect + 重投共用 deadline），无上限重连/重投禁止
- HTTP 解析单源 `shadow-protocol::http`（16MB 封顶）；响应帧按 id 匹配且查 `method` 字段，不可解析帧 skip 不报错（心跳/注释先到不得杀请求）
- 生产接线在 CLI `gated_context`（161）；`src/bin/mock_server.rs`（bin 名 `shadow-mcp-mock`）供集成测试

## 验证

```bash
cargo test -p shadow-mcp --test transports
cargo clippy -p shadow-mcp --all-targets
agent-spec lifecycle --code crates/shadow-mcp specs/shadow-012-mcp-client.spec.md
```
