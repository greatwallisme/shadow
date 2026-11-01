# shadow-mcp — MCP 客户端（012 + 226）

连接 Model Context Protocol 服务器，三传输（`transport.rs` 单文件）：`stdio` / `streamable HTTP` / `SSE`（`sse://` 明文、`sse+tls://` TLS——经 tokio-rustls，信任面取 `shadow_protocol::http::tls_client_config()` 单源，081 第五轮修订）。远端工具经与内置工具**相同的 `shadow_core::Tool` schema 与审批管道**暴露（`tool/`）。

## 反向请求分发（226）

- 三传输读面为后台读循环 + `FrameHub`（pending 表 + `ReverseDispatcher`）：带 `method` 的 server→client 帧分发应答（`roots/list` → cwd 的 `file://` URI（RFC 8089 形，路径段百分号编码）；未知方法 -32601；任意 JSON-RPC 合法 id 形状均应答），永不入 pending 表（089 不变量原样）；入站 id 路由单点在 `FrameHub::handle_frame`（结构守卫钉三读点）；2026-10-01 评审修订：分发与应答写入在独立任务执行（应答停摆不迟滞在途响应），stdio 应答写臂带预算，写失败/超时闭锁 FrameHub（循环死亡后请求立即失败），应答 POST 响应体帧回同一路由（深度帽 2）
- HTTP 反向通道 = POST 响应体帧（GET 事件流面推迟：常驻 GET 连接对串行 accept 的 server 是结构性挂死）；SSE 应答 POST 写回 message endpoint（`message_url` 经 `Arc<RwLock<>>` 共享，重连重解析对写面可见，083 重连语义原样）；stdio 应答经共享 `Arc<Mutex<ChildStdin>>`
- `initialize` 广告 `roots`（`listChanged=false`）；`ServerCapabilities`（resources/prompts）从 initialize 结果留存做能力门；客户端列举面（resources/prompts/tools）跟随 `nextCursor` 分页取尽（页数帽）
- 资源双工具 `ListMcpResourcesTool` / `ReadMcpResourceTool`（CC 逐字命名与描述，`resource_tool.rs`）：只读、`external_output`（033 咽喉点包裹）、blob base64 解码 spawn_blocking 落临时文件返路径（字节帽，超帽具名拒绝）；wiring 注册面在 ≥1 已连 server 时挂接，tier guard 拒收出诊断（`McpCapabilityFace` = hub + prompt 命令清单，`register_wired_with_capabilities` 返回）；wiring 的 prompts 顺取计入 186 共享 deadline 的余量预算（MF-3，批4c2：`prompts_budget = connect_timeout − 已用时`，不再独立于共享 deadline），失败降级零命令并出 wiring warning


## 信任分级与安全边界

- 信任语义（MC-5 措辞归真）：`trusted=true` 只跳过 MCP 本地清洗与归因前缀；**所有** MCP 工具输出（trusted 与否）在编排器 033 咽喉点仍被 `<external-data>` 数据边界幂等包裹——trusted 不是直通
- 传输失败以类型化 `McpError` / `McpWiringWarning` 浮出；接线失败经 `McpWiringWarning::event_kind()` 写入会话事件流（`mcp_transport`/`mcp_protocol`/`mcp_handshake`，与 warning kind 同由 `McpErrorKind` 单源派生，MC-4）；注册诊断（077 跳过/164 接管）走 `registration` 类**不入**事件流（2026-09-28 修订）；SSE 错误保真：`Protocol{code}` 透传不重包（`fill_server` 单点，含 `client.rs` initialize notify 臂，MC-13）
- SSE 绝对 endpoint 纪律（MC-6）：https 会话遇绝对 `http://` 端点直接拒绝（永不降级）
- HTTP 单请求超时取 server `connect_timeout`（MC-11：30s 硬编码已退役）；阻塞线程不可取消属平台事实
- MCP 配置格式受 shadow-034 契约冻结

## 传输与目录纪律（012/078/082-089/186 家族守卫）

- stdio 子进程 `kill_on_drop` + Drop 收尸；重连全程单窗口有界，POST 已发出不重投；握手排队与握手共用**单一** `connect_timeout` deadline（MC-3）
- HTTP 解析单源 `shadow-protocol::http`（16MB 封顶）；SSE 方言判定单源 `is_sse_dialect`（MC-14）；响应帧按 id 匹配且查 `method` 字段；单帧体解析失败报 `malformed response`（089，MC-1 归真）
- `headers` 声明头（remote 形 `[mcp.servers.<n>.headers]` 表，非串值分类报错）经三传输线程化（Http/Sse 结构字段 + `WriteFace::Post` post_json 合并 + SSE GET 流附头 + 重连路径）；vault 引用值**不过本 crate**——解析上移 cli 转换面（per-server 隔离：Err→named stderr 行+跳过），本 crate 零 vault 依赖
- 目录缓存（186）：声明指纹 = SHA-256 截断（稳定哈希，golden 守卫钉定，MC-9）；`store` 后回收同名异指纹孤儿（MC-10，盘上字节一致时跳过写与扫）；reserved 落地做握手后核对，对比基准=落地集合+定义字节（恒不可落地名不参与对比、同名重定义也判变化），变化=卸载 stale 槽按迟到注册重建（注册表 `unregister_extension` 受限面 + `extension_would_land` 只读判定面，MC-2 + 2026-09-28 复审收严）；家目录解析消费 `shadow_protocol::platform::home_dir()` 单源（MC-8）

## 配置变量展开面（REQ-SHADOW-042-MCP）

server 配置的 stdio `command`/`args`/`env` 各值与 http/sse/ws `url`/`headers` 各值在
**连接时**经 `shadow-protocol::env_expand` 单源展开（本 crate 不自写展开器）：

- `${VAR}`——取进程环境变量；`${VAR:-default}`——缺失时取默认值（bash 风格语法）；
- 被引用变量缺失且无默认 → **连接失败**，错误一次性列出全部缺失名（不静默置空）；
- 展开值不再二次扫描（env 值无法走私第二次展开）；
- `vault://` 引用不经过本 crate（040 纪律：cli 上移面先行解析，引用值不过 shadow-mcp）。

```toml
[mcp.servers.context7]
command = "npx"
args = ["-y", "@context7/mcp"]
[mcp.servers.context7.env]
API_KEY = "${CONTEXT7_API_KEY}"              # 必填：缺失即连接失败并点名
RUST_LOG = "${MCP_LOGLEVEL:-info}"           # 可选：缺失取默认
```

## 验证

```bash
cargo test -p shadow-mcp                                   # 全量：lib 内联 + transports + wiring
cargo clippy -p shadow-mcp --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-mcp.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-mcp.spec.md   # 跨 crate 一律 --code .
```

`src/bin/mock_server.rs`（bin 名 `shadow-mcp-mock`）供集成测试。
