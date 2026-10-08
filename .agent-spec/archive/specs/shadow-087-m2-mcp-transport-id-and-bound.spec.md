spec: task
name: "shadow-087-m2-mcp-transport-id-and-bound"
inherits: project
tags: [m2, review-fix, mcp, class-level, done]
depends: [shadow-082-m2-http-parse-hardening, shadow-083-m2-mcp-sse-reconnect-bound, shadow-086-m2-single-source-constants-and-reload-observability]
estimate: 1d
---

## 意图

处置 M2 三轮评审确认的 MCP 传输层三个类级缺陷（均在 078/082/083 修复的姊妹路径上残留）：
（1）`HttpTransport::request_once` 只解析 POST 响应 SSE 体的**第一个事件**且从不校验 JSON-RPC `id`——先到的 server-to-client notification 被错当响应，报假错 `response carried no result`，而 stdio 与 SSE 双传输均已按 id 过滤（家族正确范本 `StdioTransport::request_once` 的 skip 语义）；
（2）`SseTransport::reconnect_and_await` 的 `connect_unbounded` 在 `RESPONSE_REDELIVERY_WINDOW` 超时包裹**之外**执行——重连 TCP connect + endpoint 事件读取全程无界，重启后接受 TCP 但不发 endpoint 的服务器使请求永久悬挂，绕过 083「永不重投则报错而非挂起」的承诺；
（3）`SseTransport::connect_unbounded` 手写 GET 的 `Host: {host}` 丢端口、`parse_http_url` 本地重实现 URL 解析——082 在 `shadow-protocol` 单源修掉的 authority-verbatim 问题（"dropping a non-default port breaks strict virtual-host routing"）在本路径残留，且违反 081/086 单源纪律；连带 `message_url` 前缀拼接用裸 host，IPv6 authority 拼出 `http://::1:8080` 畸形 URL。

## 已定决策

- **id 匹配对齐 stdio 家族范本**：`HttpTransport::request_once` 改为逐事件扫描 POST 响应体——SSE 体按空行切分事件、逐事件重组 `data:` 行、解析为 `RpcResponse` 后**跳过无 `id`（notification）与 `id` 不匹配**的帧，返回首个匹配 `id` 的帧；非 SSE 单 JSON 体按同一 `RpcResponse` 解析且要求 `id` 匹配。全部事件扫描完毕仍无匹配 `id` 才报错，错误归入新错误族 `no matching response for id {id}`（沿用 `McpError::Transport` 变体）。`extract_result` 若不再被任何路径消费则删除，禁止留死代码。
- **重连全程单窗口有界**：`reconnect_and_await` 的**整体**（`connect_unbounded` + 等待循环）包裹进 `tokio::time::timeout(RESPONSE_REDELIVERY_WINDOW, ..)`——connect 挂死与永不重投落入同一超时分支、同一错误族（`no response re-delivered within {RESPONSE_REDELIVERY_WINDOW:?}`）。`RESPONSE_REDELIVERY_WINDOW` 常数值 2s 与每请求预算 1 均**维持 083 既定值不变**，本合约不 re-litigate。
- **URL 解析单源化**：`shadow_protocol::http::parse_url` 升为 `pub`（返回 `(host, port, path, authority)` 四元组，语义与 082 已测家族一致），`shadow-mcp` 删除本地 `parse_http_url` 改为消费单源（错误映射为 `McpError::Transport`）。既有 `parse_http_url` 单元测试迁移为消费单源的等价家族测试（IPv6 括号/带端口/畸形 port 家族表保持覆盖不降级）。
- **authority 全程 verbatim**：SSE 手写 GET 的 Host header 改用 authority 原样（含显式端口与 IPv6 括号，对齐 082 的 `host_header` 语义）；`message_url` 相对 endpoint 的前缀拼接由 `http://{host}:{port}` 改为 `http://{authority}`，消灭 IPv6 畸形 URL。
- **结构守卫（类级封死）**：`transport.rs` 测试内新增守卫——断言非测试源码不存在本地 `fn parse_http_url` 重定义（对齐 086 封死本地 `MAX_*` 重定义的守卫写法），且 `HttpTransport` 路径存在 `id` 匹配（源码含 `as_u64` skip 家族或等价结构，由守卫测试断言特征存在）。
- 零回归纪律：`test_sse_connect` 等既有传输测试原样通过（绑定见「既有语义零回归」场景），本合约不放宽任何既有断言。

## 边界

### 允许修改
- crates/shadow-mcp/src/transport.rs（id 匹配 + 重连窗口 + authority + 守卫测试）
- crates/shadow-mcp/src/tests.rs、crates/shadow-mcp/tests/transports.rs（新场景 + parse_http_url 测试迁移）
- crates/shadow-protocol/src/http.rs（仅 `parse_url` 可见性提升 `pub`；不改其解析语义与既有测试断言）

### 禁止做
- 不改 `JsonRpcTransport` trait 对外形状（`request`/`notify` 签名不变）
- 不改 stdio 传输与 `read_sse_loop` 的 id 过滤行为（二者是家族正确范本，只许 HttpTransport 向其对齐）
- 不改 `RESPONSE_REDELIVERY_WINDOW`（2s）与每请求重连预算（1）的既定值
- 不引入重连退避/定时器（预算是停止机制，退避属未来合约）
- 不在 `shadow-protocol` 新增任何解析行为变更（仅可见性）；不改 `post_json`/`shadow_protocol::http::request` 既有语义
- 不改 mock server bin 的既有协议行为（mock 适配新测试场景时只增不改）

## 完成条件

### Rule: http-id-match — streamable HTTP 按 id 匹配响应

场景: notification 先到被跳过（critical）
  标签: critical
  测试:
    过滤: test_http_notification_before_response_skipped
    层级: 集成
  假设 streamable HTTP 服务器对 POST 先回一个无 `id` 的 notification 事件、再回携带请求 `id` 的响应事件
  当 客户端发起该请求
  那么 请求成功返回响应 result 且不产生 `response carried no result` 假错

场景: id 不匹配的响应被忽略
  测试:
    过滤: test_http_ignores_mismatched_id
    层级: 集成
  假设 服务器先回一个 `id` 不匹配的响应事件、再回匹配 `id` 的响应事件
  当 客户端发起该请求
  那么 跳过不匹配帧并返回匹配帧的 result

场景: 全事件扫描无匹配 id 报错
  测试:
    过滤: test_http_no_matching_response_errors
    层级: 集成
  假设 服务器对 POST 只回 notification 事件（无任何匹配 `id` 帧）
  当 客户端发起该请求
  那么 报错归入 `no matching response` 错误族

### Rule: reconnect-single-window — 重连全程单窗口有界

场景: 重连 connect 挂死有界报错（critical）
  标签: critical
  测试:
    过滤: test_sse_reconnect_hang_bounded
    层级: 集成
  假设 服务器首发 endpoint 后断流，重连时接受 TCP 但永不发 endpoint 事件
  当 客户端请求触发重连
  那么 在 `RESPONSE_REDELIVERY_WINDOW` 有界时间内报错（错误含 `no response re-delivered within` 族措辞），绝不永久悬挂

场景: 既有单次断流重连语义不回归
  测试:
    过滤: test_sse_reconnects_after_stream_drop
    层级: 集成
  假设 一次断流后服务器重投响应
  当 客户端请求
  那么 重连一次并成功拿到响应（083 语义原样保持）

### Rule: authority-verbatim — authority 原样进 Host 与 message_url

场景: GET 的 Host header 携带显式端口
  测试:
    过滤: test_sse_get_host_header_carries_port
    层级: 集成
  假设 SSE 服务器监听非默认端口
  当 客户端建立 SSE 连接
  那么 录制的请求行中 Host header 等于 `authority` 原样（含端口）

场景: message_url 前缀保留 IPv6 括号
  测试:
    过滤: test_sse_message_url_keeps_ipv6_brackets
    层级: 集成
  假设 base_url 为 `http://[::1]:{port}/sse` 且 endpoint 事件返回相对路径
  当 客户端解析 message_url
  那么 前缀为 `http://[::1]:{port}`（括号原样，无畸形裸 host 拼接）

### Rule: single-source-guard — URL 解析单源守卫

场景: 本地 parse_http_url 重定义被封死
  测试:
    过滤: test_transport_url_parsing_single_source
    层级: 守卫
  当 守卫扫描 transport.rs 非测试源码
  那么 不存在本地 `fn parse_http_url` 定义（URL 解析唯一来源为 `shadow_protocol::http::parse_url`）

场景: 重连预算结构守卫不回归
  测试:
    过滤: test_sse_reconnect_budget_single_source
    层级: 单元
  当 守卫扫描 SseTransport 方法签名
  那么 request/reconnect 递归对均携带预算参数（083 守卫原样保持）

场景: 既有语义零回归
  测试:
    过滤: test_sse_connect
    层级: 集成
  假设 078/082/083 修复后的传输测试基线
  当 全量传输测试执行
  那么 `test_sse_connect` / `test_sse_reconnects_after_stream_drop` / `test_sse_reconnect_budget_exhausted` / `test_sse_head_bounded` / `test_streamable_http_body_bounded` / `test_streamable_http_multiline_sse_frame` 全部原样通过
