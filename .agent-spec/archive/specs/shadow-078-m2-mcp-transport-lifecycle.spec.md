spec: task
name: "shadow-078-m2-mcp-transport-lifecycle"
inherits: project
tags: [m2, review-fix, mcp, transport, lifecycle, class-level, done]
depends: [shadow-012-mcp-client]
estimate: 2d
---

## 意图

处置 M2 max 评审在 shadow-mcp 传输层发现的**五处缺陷**，根因同属一类——「与不受信
server 的连接是有生命周期、有界的资源」这一约束没有任何单源：

1. **初始化握手不完整（MEDIUM，代码直证）**：`client.rs:122 initialize()` 只发 `initialize`
   请求；MCP 生命周期要求客户端在收到 initialize 响应后、发其他请求前**必须**发
   `notifications/initialized` 通知。`protocol.rs` 的 `RpcRequest::new` 恒带 id，协议层
   **无法表达**通知；严格 server 会在 `tools/list` 阶段拒绝。
2. **stdio 子进程孤儿（MEDIUM，代码直证）**：`transport.rs:58 StdioTransport::spawn` 未设
   `kill_on_drop`、无 Drop/shutdown；`_child: Child` 被静默丢弃。drop `McpClient` 后不自退
   （不读 stdin EOF）的 server 进程泄漏整个宿主生命周期。兄弟面 shadow-hooks 的
   `run_process` 已设 `kill_on_drop(true)`（runner.rs:478）。
3. **HTTP 响应帧解析三缺陷（MEDIUM，代码直证）**：`transport.rs:522 post_json` 手写
   HTTP/1.1：不解析状态码（404/500 HTML 错误页直接喂 serde_json 报"malformed response"）、
   不解码 `Transfer-Encoding: chunked`（Node/Python server 的 SSE 模式响应全是十六进制
   块长 + 尾块，JSON-RPC 全数解析失败）、`read_to_end` 无字节上限。
4. **无界读两条路径（MEDIUM，代码直证）**：`post_json` 的 `read_to_end` 与
   `read_endpoint_event`（transport.rs:385-397）逐字节读 HTTP head 的 Vec 均无上限；
   `MAX_LINE_BYTES`（16MB）只封单行，不封这两条。不受信 server 可涓流推送至宿主 OOM。
5. **SSE 断流永久失效（LOW，代码直证）**：`read_sse_loop` 任一 read 错误即 break、
   channel 关闭，此后所有请求永远报 "server closed the event stream"；NAT 超时/ server
   重启这类瞬时断流后无任何恢复路径。

## 已定决策

- **协议层可表达通知**：`protocol.rs` 新增 `RpcNotification`（method + params，无 id）与
  `JsonRpcTransport::notify(notification)`（fire-and-forget 写出，不读响应）；
  `McpClient::initialize` 在 initialize 响应成功后立即发送
  `notifications/initialized`，再返回。通知写出失败按 transport 错误上浮（不静默）。
- **子进程生命周期收口**：`StdioTransport::spawn` 设 `kill_on_drop(true)`，并实现
  `Drop`（关闭 stdin 触发 EOF + kill），保证 `McpClient` drop 时 server 进程树终结；
  与 hooks 的 kill_on_drop 纪律对齐为**同一类不变量**。
- **HTTP 帧解析单源化（crate 内）**：`post_json` 重写为：解析状态行（非 2xx →
  `McpError::Transport` 携带状态码与截断 body）、支持 `Content-Length` 与
  `Transfer-Encoding: chunked` 两种定界、body 读取封顶 `MAX_RESPONSE_BYTES`（16MB，
  与 MAX_LINE_BYTES 同级常量族）；HTTP head 循环同样封顶（64KB）。解析函数独立成
  `parse_http_response(bytes) -> (status, body)` 纯函数以便测试与 081 收敛。
- **SSE 断流重连**：`SseTransport` 记录 base_url；`request_once` 发现 channel 关闭
  （recv 返回 None）时**重建连接**（重走 connect_unbounded：重 GET、重读 endpoint 事件）
  再重发当前请求一次；重连仍失败按 transport 错误上浮。断流时**在途**的请求不重试
  （POST 可能已生效），只恢复后续请求。
- 既有行为零变化：`test_stdio_notification_skipped_not_fatal`（入站通知跳过）、
  `test_streamable_http_multiline_sse_frame`（多行 data 重组）、
  `test_call_tool_is_error_surfaces`、`test_sse_connect` 不回归。

## 边界

### 允许修改
- crates/shadow-mcp/src/protocol.rs（RpcNotification + notify + 测试）
- crates/shadow-mcp/src/transport.rs（kill_on_drop/Drop、post_json 重写、封顶、重连 + 测试）
- crates/shadow-mcp/src/client.rs（initialize 发通知 + 测试）
- crates/shadow-mcp/src/error.rs（错误信息携带状态码按需配合）
- crates/shadow-mcp/tests/transports.rs（集成测试）

### 禁止做
- 不改 `RpcRequest` 的既有形状（id 恒在；通知用新类型而非可空 id）
- 不改三传输的对外构造签名（`McpServerConfig` 受 034 冻结）
- 不引入新第三方依赖（chunked 解码手写在 crate 内；081 再议收敛）
- 不把重连做成无限循环——每次 request_once 至多重连一次
- 不动 `sanitize_for_context` / 信任分级清洗面（033 冻结）

## 完成条件

### Rule: initialize-notification — 握手按规范完成

场景: initialize 后发送 notifications/initialized（critical）
  标签: critical
  测试:
    过滤: test_initialize_sends_initialized_notification
    层级: 集成
  假设 mock server 强制按序校验（未收到 `notifications/initialized` 前对 `tools/list` 回错）
  当 `McpClient::connect` + `initialize`（经 `RpcNotification` 发出通知）+ `list_tools`
  那么 mock server 收到 `notifications/initialized` 且 `tools/list` 成功（严格 server 语义下握手完整）

场景: 通知写出失败上浮为 transport 错误（负例）
  测试:
    过滤: test_initialized_notification_write_failure_surfaces
    层级: 单元
  假设 mock server 在 initialize 响应后关闭写端
  当 `initialize` 发送 `notifications/initialized`
  那么 返回 `McpErrorKind::Transport` 错误（不静默吞掉）

### Rule: child-lifecycle — server 进程随客户端终结

场景: drop McpClient 终结 stdio server 进程（critical）
  标签: critical
  测试:
    过滤: test_stdio_child_killed_on_drop
    层级: 集成
  假设 mock server 忽略 stdin EOF（不因读 EOF 退出）
  当 `McpClient` 被 drop
  那么 server 进程在 2 秒内退出（`kill_on_drop(true)` + Drop 收口，无孤儿）

### Rule: http-frame — 响应按 HTTP 语义解析且有界

场景: chunked 响应正确解码（critical）
  标签: critical
  测试:
    过滤: test_http_chunked_response_decoded
    层级: 集成
  假设 mock server 以 `Transfer-Encoding: chunked` 回 JSON-RPC 响应
  当 streamable-HTTP 传输发起 `tools/list`
  那么 响应被解码、请求成功（不再报 malformed response）

场景: 非 2xx 状态以状态码上浮（负例）
  测试:
    过滤: test_http_error_status_surfaced
    层级: 集成
  假设 mock server 回 `404` + HTML 错误页
  当 发起请求
  那么 错误为 Transport 且消息含 `404`（不报 malformed response）

场景: 响应 body 封顶（负例，不受信 server OOM 封死）
  测试:
    过滤: test_response_body_bounded
    层级: 集成
  假设 mock server 无终止地涓流推送 body
  当 读取超过 `MAX_RESPONSE_BYTES`
  那么 返回封顶错误且进程内存不再增长（有界缓冲）

场景: HTTP head 读取封顶（负例）
  测试:
    过滤: test_sse_head_bounded
    层级: 单元
  假设 server 持续发送不含 `\r\n\r\n` 的 head 字节
  当 `read_endpoint_event` 累计超过 head 上限
  那么 返回封顶错误（不再无限累积）

### Rule: sse-reconnect — 瞬时断流可恢复

场景: 断流后下一请求自动重连（critical）
  标签: critical
  测试:
    过滤: test_sse_reconnects_after_stream_drop
    层级: 集成
  假设 mock server 支持重复 GET endpoint 事件且首个事件流被主动断开
  当 首次 `tools/list` 成功后断流，再次发起 `tools/list`
  那么 传输重连（重读 endpoint 事件）且第二次请求成功

场景: 重连失败按 transport 错误上浮（负例，不无限重试）
  测试:
    过滤: test_sse_reconnect_failure_bounded
    层级: 单元
  假设 server 断流后拒绝新连接
  当 发起请求触发重连
  那么 恰好一次重连后返回 Transport 错误（无重连风暴）

### Rule: regression-frozen — 既有传输语义不回归

场景: 入站通知跳过与多行 SSE 帧重组不回归（负例）
  测试:
    过滤: test_stdio_notification_skipped_not_fatal
    层级: 集成
  当 既有传输测试套运行
  那么 `test_stdio_notification_skipped_not_fatal` 与
  `test_streamable_http_multiline_sse_frame` 均通过（冻结行为零变化）
