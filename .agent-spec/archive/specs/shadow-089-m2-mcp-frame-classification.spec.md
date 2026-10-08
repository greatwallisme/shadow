spec: task
name: "shadow-089-m2-mcp-frame-classification"
inherits: project
tags: [m2, review-fix, mcp, class-level, done]
depends: [shadow-087-m2-mcp-transport-id-and-bound]
estimate: 1d
---

## 意图

处置 M2 四轮评审确认的 MCP 帧分类四个类级缺陷（087「逐事件按 id 扫描」修复的半完成形态）：
（1）`HttpTransport::request_once` 用 `trimmed.starts_with("data:")` 首行嗅探判定 SSE 分支——首行为 `event:` 行、注释行（`: keep-alive`）或 `id:` 行的合规 SSE 体（SSE 规范允许，真实 MCP 服务器常见形态）落入单 JSON 帧分支，整段 serde 解析失败报 `malformed response` 假错；
（2）frames 循环遇到第一个 serde 解析失败的帧即整体报错——合法的非 JSON data 载荷（如 `data: ping` 心跳）在 id 匹配响应帧之前会杀死请求，与家族范本 `read_sse_loop`（`if let Ok` 跳过不可解析帧）的 skip 语义不一致；
（3）三传输（stdio / streamable HTTP / SSE 后台循环）的 id 匹配均不检查 `method` 字段——server→client 请求帧（如 `sampling/createMessage`）与 pending 请求 id 撞号时被误当「无 result 的响应」报 `carried no result` 假错（serde 忽略未知 `method` 字段所致）；
（4）`SseTransport::request_once`/`reconnect_and_await` 把 `read_sse_loop` 已构造的结构化 `McpError::Protocol{code}` 经 `error.to_string()` 重包成 `Transport` 变体——JSON-RPC 错误码与 `mcp_protocol` 事件分类丢失，而 stdio/http 传输直接透传 `Protocol{code}`。
本合约把「入站帧分类」（SSE 体切分 / 不可解析帧 / method-skip / 错误保真）固化为三传输共享的类级不变量。

## 已定决策

- **SSE 体检测去首行嗅探**：`HttpTransport::request_once` 不再用 `starts_with("data:")` 判定响应体形态。判定规则：对响应体逐行做 SSE 事件扫描（复用/收敛 `sse_events` 的切分语义），**同时**把「整体是一个 JSON 对象」作为另一分支——两分支的取舍规则必须使以下三类体都进入事件扫描路径并成功取帧：首行为 `data:` 的体现状（零回归）；首行为 `event:` 行、`id:` 行或注释行（`:` 开头）后跟 `data:` 行的体；空行前导的体（`trim()` 后首行即 `data:` 的现状已覆盖，保持）。单 JSON 体（Content-Type 为 JSON 或体本身解析为单个 JSON 对象且不含 SSE 事件结构）仍走单帧路径。实现形态不限（如：先尝试单 JSON 解析、失败或非对象则事件扫描；或逐行检测含 `data:`/`event:` 行即事件扫描），但**四类形态的行为由场景表钉死**。
- **不可解析帧 skip 家族对齐**：frames 循环中 serde 解析失败的帧**跳过**（`continue`），不报错——与 `read_sse_loop` 的 `if let Ok` 范本一致。仅当全部事件扫描完毕仍无 id 匹配帧时才报 `no matching response for id {id}`（087 既定错误族，不变）。单 JSON 体分支保留 `malformed response` 错误族（单帧体的解析失败无处可跳，087 前语义）。
  [2026-09-27 审核修订 MC-1] 单帧体判据与可解析性正交：「非 SSE 形态」（`frames.len()==1` 且 `frames[0]==trimmed`）即为单 JSON 体路径——其解析失败报 `malformed response: {serde 错误}`，错误载荷在构造时一次性取得（禁「重解析 + `expect_err`」脆性形态）。此前判据混入 `is_ok()` 使该分支不可达（死代码 + 潜在 panic 隐雷），非 JSON 单帧体（200 + HTML 错误页 / 非 JSON-RPC 形态对象）错误错误落入 `no matching response for id` 族。
- **method 字段捕获 + 三传输统一 skip**：`RpcResponse` 增加 `#[serde(default)] pub method: Option<String>` 字段（入站帧的 `method` 存在性可判定；serde 忽略未知字段的现状不背锅）。三传输的 id 匹配统一改为：帧带 `method` 字段（server→client 请求或通知）→ skip，无论其 id 为何；帧无 `method` 且 id 匹配 → 返回。落点：`StdioTransport::request_once`、`HttpTransport::request_once`、`read_sse_loop` 三处（read_sse_loop 的 skip 在后台循环内完成，channel 只投递无 `method` 的帧）。
- **SSE 错误管道保真**：`read_sse_loop` 构造的 `McpError::Protocol{code}` / `Handshake` 分类必须原样到达 `SseTransport::request_once` / `reconnect_and_await` 的调用者——错误经 channel（`mpsc<(u64, Result<Value, McpError>)>`）透传本体，两处消费端删除 `result.map_err(|error| McpError::Transport { message: error.to_string() })` 重包，直接 `return result.map_err(...)` 等价透传（server 字段回填允许：`McpError` 若需携带 server 名，透传时补全 server 字段的映射是允许的，错误变体与 code 不得改变）。`McpError` 当前不 `Clone` 且 channel 单消费者——传错误本体无需 Clone；若实现需要（如 reconnect 路径重复消费），在 `McpError` 上派生 `Clone` 属允许修改。
  [2026-09-27 审核修订 MC-13] 保真面扩至 `client.rs` 的 `initialize` notify 臂：notify 错误经 `fill_server` 同法只回填 server 字段直传（删除 `to_string().replace` 文本手术重包与对错误文本恰好含 `` `name`: `` 的脆性依赖）；「错误不重包」守卫的扫描面同步扩到 client.rs（原守卫只切 `impl SseTransport` 区段，管不到该重包点）。
- **mock server 模式开关**：`shadow-mcp-mock` 增加可选 argv 开关（如 `--prefix-server-request`、`--prefix-non-json-line`）：对每个请求先写出一行指定形态的帧再写响应行。**无开关时行为与现状逐字节一致**（既有 stdio 集成测试零改动通过）。
- 零回归纪律：087 全部既有场景（id 匹配三态 / 重连单窗口 / authority verbatim / 守卫）与 012/078 既有传输测试原样通过（绑定见「既有语义零回归」场景）。
  [2026-09-30 修订（随 226）] method-skip 语义演进为 method-dispatch：三传输读架构重构为后台读
  循环后，server→client 请求帧不再静默跳过而是分发到已注册反向处理器（未知方法应答 -32601）。
  本合约类级不变量「method 帧永不误读为 pending 响应」原样保真——下方三场景断言目标
  （请求成功返回响应 result 且无假错）不变；三个测试的 mock 面同步演进（server 侧按 id 读
  响应，容忍客户端对反向请求的 -32601 应答帧先行到达）。Rule 名 method-field-skip 为历史名
  （id 为锚），语义以本条为准。

## 排除范围

- 全量收集导致的先到帧延迟与 `sse_events` 物化内存放大：属 `post_json`/`shadow-protocol` 单源机制层（效率项），非帧分类缺陷，留待后续合约；本合约不引入增量流式扫描。

## 边界

### 允许修改
- crates/shadow-mcp/src/transport.rs（体检测 / 帧 skip / method-skip / 错误透传 + 守卫测试）
- crates/shadow-mcp/src/client.rs（[2026-09-27 修订 MC-13] initialize notify 臂错误直传 + 守卫）
- crates/shadow-mcp/src/protocol.rs（仅 `RpcResponse` 增加 `method` 可选字段；不改 `RpcRequest`/`RpcNotification` 形状）
- crates/shadow-mcp/src/error.rs（仅当透传需要时为 `McpError` 派生 `Clone`；不改变体形状）
- crates/shadow-mcp/src/tests.rs、crates/shadow-mcp/tests/transports.rs（新场景 + 守卫）
- crates/shadow-mcp/src/bin/mock_server.rs（argv 模式开关，只增不改默认行为）

### 禁止做
- 不改 `JsonRpcTransport` trait 对外形状（`request`/`notify` 签名不变）
- 不改 087 既定错误族措辞：`no matching response for id {id}`、`no response re-delivered within {RESPONSE_REDELIVERY_WINDOW:?}` 原样保留
- 不改 `RESPONSE_REDELIVERY_WINDOW`（2s）与每请求重连预算（1）
- 不改 `read_sse_loop` 的多行 `data:` 重组与 channel 投递协议形状（`(u64, Result<Value, McpError>)>`）——只改投递前的帧过滤（method-skip）与消费端的错误透传
- 不在 stdio 路径引入按行 SSE 切分（stdio 是行协议，一行一帧，`event:` 行不出现于该通道）
- 不引入增量/流式响应体扫描（post_json 全量收集机制不动，效率项留待后续合约）
- 不引入新依赖（含 sse_stream 等 SSE 解析 crate；切分逻辑沿用 crate 内实现）
- 不改 `parse_url`/`post_json`/`shadow_protocol::http::request` 既有语义

## 完成条件

### Rule: sse-body-mode — SSE 体检测不依赖首行形态

场景: event 行前导的 SSE 体被正确切分（critical）
  标签: critical
  测试:
    过滤: test_http_event_line_first_sse_body
    层级: 集成
  假设 streamable HTTP 服务器对 POST 回 SSE 体 `event: message\ndata: {携带请求 id 的响应 JSON}\n\n`
  当 客户端发起该请求
  那么 请求成功返回响应 result 且不产生 `malformed response` 假错

场景: 注释行前导的 SSE 体被正确切分
  测试:
    过滤: test_http_comment_line_first_sse_body
    层级: 集成
  假设 服务器回 SSE 体 `: keep-alive\ndata: {携带请求 id 的响应 JSON}\n\n`
  当 客户端发起该请求
  那么 请求成功返回响应 result

场景: id 行前导的 SSE 体被正确切分
  测试:
    过滤: test_http_id_line_first_sse_body
    层级: 集成
  假设 服务器回 SSE 体 `id: 1\ndata: {携带请求 id 的响应 JSON}\n\n`
  当 客户端发起该请求
  那么 请求成功返回响应 result

场景: 单 JSON 体路径零回归
  测试:
    过滤: test_response_frames_body_mode_family
    层级: 单元
  假设 服务器以 JSON 内容类型回单个 JSON 对象响应体（非 SSE 形态）
  当 客户端发起该请求
  那么 既有单帧解析行为原样保持（错误分类不变）

场景: 非 JSON 单帧体报 malformed response（2026-09-27 新增）
  测试:
    过滤: test_http_non_json_single_frame_reports_malformed
    层级: 集成
  假设 服务器对 POST 回 200 与非 JSON 单帧体（HTML 错误页或 JSON-RPC 信封外形态）
  当 客户端发起该请求
  那么 错误消息含 malformed response 且分类为 Transport
  并且 不落入 no matching response for id 错误族

### Rule: unparseable-frame-skip — 不可解析帧跳过

场景: 非 JSON data 载荷先到被跳过（critical）
  标签: critical
  测试:
    过滤: test_http_non_json_data_frame_skipped
    层级: 集成
  假设 服务器回 SSE 体 `data: ping\n\n` 后跟 `data: {携带请求 id 的响应 JSON}\n\n`
  当 客户端发起该请求
  那么 请求成功返回响应 result 且不产生 `malformed response` 假错

场景: 全部帧不可解析时报无匹配错误
  测试:
    过滤: test_http_all_frames_unparseable_errors
    层级: 集成
  假设 服务器回 SSE 体只含非 JSON 载荷帧（无任何可解析 JSON 帧）
  当 客户端发起该请求
  那么 报错归入 `no matching response for id` 错误族

### Rule: method-field-skip — server 请求帧三传输统一跳过

场景: HTTP 传输撞号 server 请求帧被跳过（critical）
  标签: critical
  测试:
    过滤: test_http_server_request_frame_skipped
    层级: 集成
  假设 服务器回 SSE 体先含 `{"jsonrpc":"2.0","id":1,"method":"sampling/createMessage","params":{...}}` 帧后跟携带请求 id 的正常响应帧
  当 客户端发起 id 为该撞号 id 的请求
  那么 请求成功返回响应 result 且不产生 `carried no result` 假错

场景: stdio 传输撞号 server 请求帧被跳过
  测试:
    过滤: test_stdio_server_request_frame_skipped
    层级: 集成
  假设 mock server（`--prefix-server-request` 模式）对请求先写出一行携带相同 id 与 `method` 字段的 server 请求帧、再写响应行
  当 客户端经 stdio 发起该请求
  那么 请求成功返回响应 result

场景: SSE 传输撞号 server 请求帧被跳过
  测试:
    过滤: test_sse_server_request_frame_skipped
    层级: 集成
  假设 SSE 服务器在事件流上先投递携带撞号 id 与 `method` 字段的 server 请求帧、再投递正常响应帧
  当 客户端发起该请求
  那么 请求成功返回响应 result

场景: 无 method 通知帧跳过零回归
  测试:
    过滤: test_stdio_notification_skipped_not_fatal
    层级: 集成
  假设 087 修复后的基线（无 id 的 notification 帧先到）
  当 全量传输测试执行
  那么 087 既有 id 匹配三态场景原样通过

### Rule: sse-error-fidelity — SSE 错误管道保真

场景: SSE 传输结构化错误码透传（critical）
  标签: critical
  测试:
    过滤: test_sse_protocol_error_code_preserved
    层级: 集成
  假设 SSE 服务器在事件流上对请求投递 `{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"tool not found"}}` 帧
  当 客户端发起该请求
  那么 错误的 `kind()` 为 `McpErrorKind::Protocol` 且错误消息含 `code -32601`（不降级为 Transport 分类）

场景: SSE 传输断流后重连路径错误同样保真
  测试:
    过滤: test_sse_reconnect_budget_exhausted
    层级: 集成
  假设 087 修复后的基线（断流 + 预算耗尽路径）
  当 全量传输测试执行
  那么 既有重连/预算/超时错误族原样通过（透传改造不改变这些路径的错误分类）

### Rule: frame-classification-guard — 帧分类结构守卫

场景: 首行嗅探模式被封死
  测试:
    过滤: test_frame_classification_single_source
    层级: 守卫
  当 守卫扫描 transport.rs 非测试源码
  那么 不存在首行前缀嗅探分支（SSE 体检测不得依赖响应体首行是否以 data 前缀开头），且 `RpcResponse` 消费面存在 `method` skip 特征（如 `response.method.is_some()` 或等价结构）

场景: 错误重包模式被封死
  测试:
    过滤: test_sse_error_pipe_no_rewrap
    层级: 守卫
  当 守卫扫描 transport.rs 非测试源码的 SseTransport 消费端
  那么 不存在 `error.to_string()` 塞回 `McpError::Transport` 的重包模式（SSE 消费端错误透传，分类保真）

场景: initialize notify 错误透传守卫（2026-09-27 新增）
  测试:
    过滤: test_initialize_notify_error_passthrough_guard
    层级: 单元
  当 守卫扫描 client.rs 非测试源码的 initialize notify 臂
  那么 不存在 to_string 文本手术重包（notify 错误直传仅回填 server 字段，分类保真）

场景: 既有语义零回归
  测试:
    过滤: test_stdio_transport_connect
    层级: 集成
  假设 087/088 修复后的传输测试基线
  当 全量传输测试执行
  那么 `test_http_notification_before_response_skipped` / `test_http_ignores_mismatched_id` / `test_http_no_matching_response_errors` / `test_sse_reconnect_hang_bounded` / `test_streamable_http_multiline_sse_frame` 全部原样通过
