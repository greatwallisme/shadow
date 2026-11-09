spec: capability
name: "shadow-mcp"
tags: [capability]
satisfies: [REQ-SHADOW-013, REQ-SHADOW-040-MCP, REQ-SHADOW-042-MCP]
---

## 意图

MCP 客户端：把外部 server 的工具、资源、prompt 接进 shadow 的工具表与斜杠命令面（合约 012/078/
082-089/161/183/186/226）。

三条传输（stdio / SSE / streamable HTTP）只是搬运；这个 crate 保证的是**搬运之外的四件事**：

1. **信任分级只有一层含义。** `trusted=true` 只跳过 MCP 本地的清洗与归因前缀；**所有** server 输出
   （trusted 与否）在编排器的 033 咽喉点仍被 `<external-data>` 数据边界幂等包裹。trusted 不是直通——
   把它读成直通，就等于让一个第三方服务器的输出以「自己人」的身份进入模型上下文。
2. **反向请求永不污染在途响应。** 三传输的读面是后台读循环 + `FrameHub`（pending 表 + 反请求分发）：
   带 `method` 的 server→client 帧**永不入 pending 表**，未知方法回 -32601，任意合法 id 形状都应答；
   分发与应答写入在独立任务里跑（应答停摆不得迟滞在途响应）；写失败/超时会闭锁 hub，让后续请求
   立即失败而不是挂死。id 路由单点只在 `FrameHub::handle_frame`。
3. **一切有时限、有上限、有帽。** 连接超时来自 server 的 `connect_timeout`（30s 硬编码已退役）；
   `prompts` 列表取的是**共享 deadline 的余量**而不是独立预算；帧体、响应头、`nextCursor` 页数、
   blob 解码字节各有上限。没有上限的第三方交互面，就是一个可以被远端拖死的面。
4. **一个服务器坏掉不等于整体坏掉。** 单个 server 握手失败只降级它自己（一条点名 server 与错误类的
   警告），其余正常注册；错误以类型化 `McpError` / `McpWiringWarning` 浮出，接线失败写会话事件流
   （`mcp_transport` / `mcp_protocol` / `mcp_handshake`，与 warning kind 同源派生），而**注册诊断
   （077 跳过 / 164 接管）不入**事件流。

SSE 绝对 endpoint 纪律：https 会话遇到绝对 `http://` 端点直接拒绝，永不降级；未知 scheme 同样拒绝。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-mcp/**：：；`transport.rs`（三传输：stdio / SSE / streamable HTTP，含重连预算与代理拨号）；`client.rs`（握手、能力门、列举面分页）；`protocol.rs`（wire 类型与 id 形状）、`error.rs`（`McpError` / `McpErrorKind`）；`catalog.rs`（工具目录与指纹）；`wiring.rs`（装配面：注册、降级、warning 与报告）；`tool.rs`、`resource_tool.rs`（资源双工具）；`tests.rs`、`tests/`（`transports.rs`）、`bin/mock_server.rs`（测试夹具）

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁把 `trusted=true` 读成直通——它只跳过本地清洗与归因前缀，033 数据边界对所有 server 输出仍 幂等包裹；trusted 不是「自己人」
- 禁让带 `method` 的 server→client 帧进入 pending 表（反请求分发永不占用在途响应槽）
- 禁让未知 server 请求被静默丢弃（必须回 -32601 应答）
- 禁在 `FrameHub::handle_frame` 之外再加 id 路由点（单点有一条结构守卫钉着）
- 禁把反请求的分发与应答写入做在路由线程上（应答停摆会迟滞所有在途响应）
- 禁在 hub 闭锁后让请求继续排队（写失败/超时后请求必须立即失败，不挂死）
- 禁让 https 会话接受绝对 `http://` endpoint（MC-6：永不降级）；禁接受未知 scheme
- 禁硬编码 30s 连接超时（必须取 server 的 `connect_timeout`）
- 禁为 `prompts` 列表开独立预算（必须取共享 deadline 的余量）
- 禁让帧体 / 响应头 / 分页 / blob 解码无上限
- 禁让单个 server 失败拖垮整体装配（只降级它自己，一条点名 server 与错误类的警告）
- 禁把注册诊断（077 跳过 / 164 接管）写进会话事件流（它们走 `registration` 类）
- 禁让 SSE 错误重包（`Protocol{code}` 必须透传）
- 禁在本 crate 自建 HTTP 客户端或 TLS 信任面（单源在 `shadow-protocol::http`）， 禁自建代理解析（单源在 `shadow-protocol::proxy`）
- 禁让 MCP 配置格式变更绕过 `shadow-034` 的版本化迁移
- 禁把 mock server 当作生产路径的一部分

## 完成条件

### Rule: transport — 传输

场景: stdio 传输连接 等 3 项见证
  标签: critical
  测试:
    过滤: test_stdio_transport_connect
    过滤: test_streamable_http_connect
    过滤: test_sse_connect
    层级: 集成
  假设 stdio 传输连接：一个 `stdio` 型 MCP server 配置；streamable HTTP 连接：一个 `streamable HTTP` 型 MCP server；SSE 连接：一个 `SSE` 型 MCP server
  当 stdio 传输连接：客户端连接并调用一个工具；streamable HTTP 连接：客户端连接并调用一个工具；SSE 连接：客户端连接并调用一个工具
  那么 以下各条同时成立：
    - stdio 传输连接：返回工具结果且无传输错误
    - streamable HTTP 连接：返回工具结果
    - SSE 连接：返回工具结果；endpoint 行按 move 语义接走，不留冗余拷贝（move 替代 clone 后行为不变）

### Rule: stdio-unparsed-diagnostic — stdio 不可解析行留具名诊断

stdio 读循环跳过不可解析行是合约 089 的要求（服务器会发心跳等非 JSON 流量），但**静默**跳过
让「真的发坏了」与「心跳」在日志里完全同形：请求随后超时，却没有任何线索指向那一行。跳过
保留，同时留一条带上限的诊断。

场景: 不可解析行被具名记录
  测试:
    过滤: test_stdio_read_loop_names_unparseable_lines
    层级: 单元
  假设 stdio server 依次发出若干不可解析的行与一条正常响应
  当 读循环处理这些行
  那么 不可解析行被跳过（不影响后续响应），且每一条都留下 server 名、错误原因与截断摘录的告警；告警自身有上限（前几条 + 之后每百条），聊天型或恶意 server 不能刷屏

### Rule: tool-integration — 工具集成

场景: MCP 工具同审批管线 等 4 项见证
  测试:
    过滤: test_mcp_tool_uses_permission_pipeline
    过滤: test_untrusted_server_sanitized
    过滤: test_mcp_connect_failure
    过滤: test_mcp_tool_name_validation_rejects_invalid
    层级: 单元
  假设 MCP 工具同审批管线：一个声明破坏性的 MCP 工具且未获批准；不可信 server 强制清洗：一个不可信 MCP server 返回含不可见字符的内容；server 连接失败：MCP server 不可达或断连（`timeout`）；非法工具名拒绝注册：server 广告携带非法形态工具名（含点/斜杠/超长/空串）
  当 MCP 工具同审批管线：agent 调用该工具；不可信 server 强制清洗：注入模型上下文；server 连接失败：发起连接；非法工具名拒绝注册：注册该工具
  那么 以下各条同时成立：
    - MCP 工具同审批管线：决策为 `ask` 且工具被阻断
    - 不可信 server 强制清洗：内容经清洗后以数据边界注入
    - server 连接失败：返回明确错误且错误进入会话事件流
    - 非法工具名拒绝注册：拒绝注册并出诊断点名非法名（wire 工具表与提示词清单不出现该名）， 合法形态工具照常注册

### Rule: initialize-notification — 握手按规范完成

场景: initialize 后发送 notifications/initialized 等 2 项见证
  标签: critical
  测试:
    过滤: test_initialize_sends_initialized_notification
    过滤: test_initialized_notification_write_failure_surfaces
    层级: 集成
  假设 initialize 后发送 notifications/initialized：mock server 强制按序校验（未收到 `notifications/initialized` 前对 `tools/list` 回错）；通知写出失败上浮为 transport 错误：mock server 在 initialize 响应后关闭写端
  当 initialize 后发送 notifications/initialized：`McpClient::connect` + `initialize`（经 `RpcNotification` 发出通知）+ `list_tools`；通知写出失败上浮为 transport 错误：`initialize` 发送 `notifications/initialized`
  那么 以下各条同时成立：
    - initialize 后发送 notifications/initialized：mock server 收到 `notifications/initialized` 且 `tools/list` 成功（严格 server 语义下握手完整）
    - 通知写出失败上浮为 transport 错误：返回 `McpErrorKind::Transport` 错误（不静默吞掉）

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

场景: chunked 响应正确解码 等 4 项见证
  标签: critical
  测试:
    过滤: test_http_chunked_response_decoded
    过滤: test_http_error_status_surfaced
    过滤: test_response_body_bounded
    过滤: test_sse_head_bounded
    层级: 集成
  假设 chunked 响应正确解码：mock server 以 `Transfer-Encoding: chunked` 回 JSON-RPC 响应；非 2xx 状态以状态码上浮：mock server 回 `404` + HTML 错误页；响应 body 封顶：mock server 无终止地涓流推送 body；HTTP head 读取封顶：server 持续发送不含 `\r\n\r\n` 的 head 字节
  当 chunked 响应正确解码：streamable-HTTP 传输发起 `tools/list`；非 2xx 状态以状态码上浮：发起请求；响应 body 封顶：读取超过 `MAX_RESPONSE_BYTES`；HTTP head 读取封顶：`read_endpoint_event` 累计超过 head 上限
  那么 以下各条同时成立：
    - chunked 响应正确解码：响应被解码、请求成功（不再报 malformed response）
    - 非 2xx 状态以状态码上浮：错误为 Transport 且消息含 `404`（不报 malformed response）
    - 响应 body 封顶：返回封顶错误且进程内存不再增长（有界缓冲）
    - HTTP head 读取封顶：返回封顶错误（不再无限累积）

### Rule: inbound-bounds — 入站面有界

MCP 的服务器是第三方代码。三个入站面过去都没有上限：SSE 的 `data:` 行只有单行帽、没有事件
聚合帽；server→client 请求每帧无条件 `tokio::spawn`；stdio 子进程只 `kill_on_drop` 直接子进程。

场景: 事件聚合有界 等 3 项见证
  测试:
    过滤: test_sse_event_accumulation_is_bounded
    过滤: test_mcp_stdio_transport_spawns_in_its_own_process_group
    过滤: test_inbound_request_permits_bound_the_task_population
    层级: 单元
  假设 一个不发事件终止空行、持续吐 `data:` 行的 server；一个 `npx` 形态的 stdio server（会派生 node 孙进程）；一次反向请求洪流
  当 读 SSE 流；drop 传输；server 连续发 `method` 帧
  那么 以下各条同时成立：
    - 单个事件（全部 `data:` 行拼接后）超过 `MAX_EVENT_BYTES` 即放弃该事件并关流——单行帽管不住行数，无终止符时可无限累积
    - stdio 子进程以 `process_group(0)` 派生，Drop 时组杀整棵树——只管直接子进程会让孙进程继续持有管道写端，读端永不 EOF；MCP 是继 hooks/bash/lua 之后第五个必须这么做的 spawn 面
    - 反向请求处理受 `MAX_INBOUND_REQUESTS` 信号量约束（与 lsp 同图），许可在派生任务内获取——在 spawn 前获取会把读循环连同响应路由一起堵住

### Rule: sse-reconnect — 瞬时断流可恢复

场景: 断流后下一请求自动重连 等 2 项见证
  标签: critical
  测试:
    过滤: test_sse_reconnects_after_stream_drop
    过滤: test_sse_reconnect_failure_bounded
    层级: 集成
  假设 断流后下一请求自动重连：mock server 支持重复 GET endpoint 事件且首个事件流被主动断开；重连失败按 transport 错误上浮：server 断流后拒绝新连接
  当 断流后下一请求自动重连：首次 `tools/list` 成功后断流，再次发起 `tools/list`；重连失败按 transport 错误上浮：发起请求触发重连
  那么 以下各条同时成立：
    - 断流后下一请求自动重连：传输重连（重读 endpoint 事件）且第二次请求成功；重连复用已持有的请求参数而非深拷贝（body 复用替代 `params.clone` 后行为不变）
    - 重连失败按 transport 错误上浮：恰好一次重连后返回 Transport 错误（无重连风暴）

### Rule: regression-frozen — 既有传输语义不回归

场景: 入站通知跳过与多行 SSE 帧重组不回归（负例）
  测试:
    过滤: test_stdio_notification_skipped_not_fatal
    层级: 集成
  当 既有传输测试套运行
  那么 `test_stdio_notification_skipped_not_fatal` 与 `test_streamable_http_multiline_sse_frame` 均通过（冻结行为零变化）

### Rule: sse-reconnect-budget — 单请求重连预算有界

场景: 断流循环下重连预算耗尽报错 等 6 项见证
  标签: critical
  测试:
    过滤: test_sse_reconnect_budget_exhausted
    过滤: test_sse_no_duplicate_post_after_reconnect
    过滤: test_sse_reconnect_budget_single_source
    层级: 集成
  假设 断流循环下重连预算耗尽报错：mock server 每次接受 GET 后发 endpoint 事件即关闭事件流（断流循环），请求 `tools/list`；单次断流重连成功语义不回归：mock server 断流一次后恢复（078 既有场景）；POST 已发出的请求不重发：mock server 收到 POST 并记账后断流，重连后的 GET 流上重投该 id 的响应；重连失败错误家族措辞稳定：重连本身失败（server 拒绝重建连接）
  当 断流循环下重连预算耗尽报错：`request_once` 在预算 1 下发起该请求；单次断流重连成功语义不回归：客户端请求 `tools/list`；POST 已发出的请求不重发：客户端请求经历断流与重连（`post_json` 已 Ok 发出）；重连失败错误家族措辞稳定：客户端请求；重连预算单源守卫：`test_sse_reconnect_budget_single_source` 守卫扫描 transport.rs 的 `SseTransport` 方法签名族；SSE 既有行为零回归：`test_sse_connect` 与 `test_streamable_http_multiline_sse_frame` 与 `test_sse_head_bounded` 与 `test_streamable_http_body_bounded` 运行
  那么 以下各条同时成立：
    - 断流循环下重连预算耗尽报错：返回 Err 且错误含 `reconnect budget exhausted` 家族措辞；mock server 收到的 POST 次数恰为 1（同一请求不因重连二次 POST）
    - 单次断流重连成功语义不回归：重连一次成功返回工具列表（预算 1 覆盖单次断流，078 语义保留）
    - POST 已发出的请求不重发：`message_url` 的 POST 计数为 1（重连后等待响应重投，不再二次 POST）；请求最终成功（重投响应被消费）
    - 重连失败错误家族措辞稳定：返回 Err 含 `event stream dropped` 语义（078 既有错误家族措辞不漂移）
    - 重连预算单源守卫：不存在「无预算参数的 request/reconnect 递归对」（预算参数是签名结构事实，未来新方法同样受守卫约束）
    - SSE 既有行为零回归：全部通过（预算机制不改变无断流场景的行为）

### Rule: http-consts-single-source — HTTP 上限常量单源消费

场景: mcp 本地 HTTP 上限常量定义删除 等 3 项见证
  标签: critical
  测试:
    过滤: test_http_consts_single_source
    过滤: test_sse_line_bounded
    层级: 单元
  假设 SSE 头上限行为不回归：本地 stub server（127.0.0.1）无限涓流 head 不发 `\r\n\r\n`；SSE 行上限行为不回归：本地 stub server（127.0.0.1）无限涓流单行不发换行
  当 mcp 本地 HTTP 上限常量定义删除：`test_http_consts_single_source` 守卫扫描 transport.rs 非测试源码；SSE 头上限行为不回归：SSE 连接建立读取头；SSE 行上限行为不回归：SSE 事件流读取
  那么 以下各条同时成立：
    - mcp 本地 HTTP 上限常量定义删除：不含本地 `const MAX_HEAD_BYTES` / `const MAX_LINE_BYTES` 定义；SSE 头读取上限引用 `shadow_protocol::http::MAX_HEAD_BYTES`；SSE 行读取上限引用 `shadow_protocol::http::MAX_BODY_BYTES`（上限家族唯一来源为单源）
    - SSE 头上限行为不回归：64KB 上限报错语义不变（`test_sse_head_bounded` 值与措辞来自单源消费，行为零变化）
    - SSE 行上限行为不回归：16MB 上限报错语义不变（`MAX_BODY_BYTES` 同值消费，行为零变化）
### Rule: http-id-match — streamable HTTP 按 id 匹配响应

场景: notification 先到被跳过 等 3 项见证
  标签: critical
  测试:
    过滤: test_http_notification_before_response_skipped
    过滤: test_http_ignores_mismatched_id
    过滤: test_http_no_matching_response_errors
    层级: 集成
  假设 notification 先到被跳过：streamable HTTP 服务器对 POST 先回一个无 `id` 的 notification 事件、再回携带请求 `id` 的响应事件；id 不匹配的响应被忽略：服务器先回一个 `id` 不匹配的响应事件、再回匹配 `id` 的响应事件；全事件扫描无匹配 id 报错：服务器对 POST 只回 notification 事件（无任何匹配 `id` 帧）
  当 notification 先到被跳过：客户端发起该请求；id 不匹配的响应被忽略：客户端发起该请求；全事件扫描无匹配 id 报错：客户端发起该请求
  那么 以下各条同时成立：
    - notification 先到被跳过：请求成功返回响应 result 且不产生 `response carried no result` 假错
    - id 不匹配的响应被忽略：跳过不匹配帧并返回匹配帧的 result
    - 全事件扫描无匹配 id 报错：报错归入 `no matching response` 错误族

### Rule: reconnect-single-window — 重连全程单窗口有界

场景: 重连 connect 挂死有界报错 等 2 项见证
  标签: critical
  测试:
    过滤: test_sse_reconnect_hang_bounded
    层级: 集成
  假设 重连 connect 挂死有界报错：服务器首发 endpoint 后断流，重连时接受 TCP 但永不发 endpoint 事件；既有单次断流重连语义不回归：一次断流后服务器重投响应
  当 重连 connect 挂死有界报错：客户端请求触发重连；既有单次断流重连语义不回归：客户端请求
  那么 以下各条同时成立：
    - 重连 connect 挂死有界报错：在 `RESPONSE_REDELIVERY_WINDOW` 有界时间内报错（错误含 `no response re-delivered within` 族措辞），绝不永久悬挂
    - 既有单次断流重连语义不回归：重连一次并成功拿到响应（083 语义原样保持）

### Rule: authority-verbatim — authority 原样进 Host 与 message_url

场景: GET 的 Host header 携带显式端口 等 2 项见证
  测试:
    过滤: test_sse_get_host_header_carries_port
    过滤: test_sse_message_url_keeps_ipv6_brackets
    层级: 集成
  假设 GET 的 Host header 携带显式端口：SSE 服务器监听非默认端口；message_url 前缀保留 IPv6 括号：base_url 为 `http://[::1]:{port}/sse` 且 endpoint 事件返回相对路径
  当 GET 的 Host header 携带显式端口：客户端建立 SSE 连接；message_url 前缀保留 IPv6 括号：客户端解析 message_url
  那么 以下各条同时成立：
    - GET 的 Host header 携带显式端口：录制的请求行中 Host header 等于 `authority` 原样（含端口）
    - message_url 前缀保留 IPv6 括号：前缀为 `http://[::1]:{port}`（括号原样，无畸形裸 host 拼接）

### Rule: single-source-guard — URL 解析单源守卫

场景: 本地 parse_http_url 重定义被封死 等 3 项见证
  测试:
    过滤: test_transport_url_parsing_single_source
    层级: 守卫
  假设 既有语义零回归：078/082/083 修复后的传输测试基线
  当 本地 parse_http_url 重定义被封死：守卫扫描 transport.rs 非测试源码；重连预算结构守卫不回归：守卫扫描 SseTransport 方法签名；既有语义零回归：全量传输测试执行
  那么 以下各条同时成立：
    - 本地 parse_http_url 重定义被封死：不存在本地 `fn parse_http_url` 定义（URL 解析唯一来源为 `shadow_protocol::http::parse_url`）
    - 重连预算结构守卫不回归：request/reconnect 递归对均携带预算参数（083 守卫原样保持）
    - 既有语义零回归：`test_sse_connect` / `test_sse_reconnects_after_stream_drop` / `test_sse_reconnect_budget_exhausted` / `test_sse_head_bounded` / `test_streamable_http_body_bounded` / `test_streamable_http_multiline_sse_frame` 全部原样通过

### Rule: sse-body-mode — SSE 体检测不依赖首行形态

场景: event 行前导的 SSE 体被正确切分 等 5 项见证
  标签: critical
  测试:
    过滤: test_http_event_line_first_sse_body
    过滤: test_http_comment_line_first_sse_body
    过滤: test_http_id_line_first_sse_body
    过滤: test_response_frames_body_mode_family
    过滤: test_http_non_json_single_frame_reports_malformed
    层级: 集成
  假设 event 行前导的 SSE 体被正确切分：streamable HTTP 服务器对 POST 回 SSE 体 `event: message\ndata: {携带请求 id 的响应 JSON}\n\n`；注释行前导的 SSE 体被正确切分：服务器回 SSE 体 `: keep-alive\ndata: {携带请求 id 的响应 JSON}\n\n`；id 行前导的 SSE 体被正确切分：服务器回 SSE 体 `id: 1\ndata: {携带请求 id 的响应 JSON}\n\n`；单 JSON 体路径零回归：服务器以 JSON 内容类型回单个 JSON 对象响应体（非 SSE 形态）；非 JSON 单帧体报 malformed response：服务器对 POST 回 200 与非 JSON 单帧体（HTML 错误页或 JSON-RPC 信封外形态）
  当 event 行前导的 SSE 体被正确切分：客户端发起该请求；注释行前导的 SSE 体被正确切分：客户端发起该请求；id 行前导的 SSE 体被正确切分：客户端发起该请求；单 JSON 体路径零回归：客户端发起该请求；非 JSON 单帧体报 malformed response：客户端发起该请求
  那么 以下各条同时成立：
    - event 行前导的 SSE 体被正确切分：请求成功返回响应 result 且不产生 `malformed response` 假错
    - 注释行前导的 SSE 体被正确切分：请求成功返回响应 result
    - id 行前导的 SSE 体被正确切分：请求成功返回响应 result
    - 单 JSON 体路径零回归：既有单帧解析行为原样保持（错误分类不变）
    - 非 JSON 单帧体报 malformed response：错误消息含 malformed response 且分类为 Transport；不落入 no matching response for id 错误族

### Rule: unparseable-frame-skip — 不可解析帧跳过

场景: 非 JSON data 载荷先到被跳过 等 2 项见证
  标签: critical
  测试:
    过滤: test_http_non_json_data_frame_skipped
    过滤: test_http_all_frames_unparseable_errors
    层级: 集成
  假设 非 JSON data 载荷先到被跳过：服务器回 SSE 体 `data: ping\n\n` 后跟 `data: {携带请求 id 的响应 JSON}\n\n`；全部帧不可解析时报无匹配错误：服务器回 SSE 体只含非 JSON 载荷帧（无任何可解析 JSON 帧）
  当 非 JSON data 载荷先到被跳过：客户端发起该请求；全部帧不可解析时报无匹配错误：客户端发起该请求
  那么 以下各条同时成立：
    - 非 JSON data 载荷先到被跳过：请求成功返回响应 result 且不产生 `malformed response` 假错
    - 全部帧不可解析时报无匹配错误：报错归入 `no matching response for id` 错误族

### Rule: method-field-skip — server 请求帧三传输统一跳过

场景: HTTP 传输撞号 server 请求帧被跳过 等 4 项见证
  标签: critical
  测试:
    过滤: test_http_server_request_frame_skipped
    过滤: test_stdio_server_request_frame_skipped
    过滤: test_sse_server_request_frame_skipped
    层级: 集成
  假设 HTTP 传输撞号 server 请求帧被跳过：服务器回 SSE 体先含 `{"jsonrpc":"2.0","id":1,"method":"sampling/createMessage","params":{...}}` 帧后跟携带请求 id 的正常响应帧；stdio 传输撞号 server 请求帧被跳过：mock server（`--prefix-server-request` 模式）对请求先写出一行携带相同 id 与 `method` 字段的 server 请求帧、再写响应行；SSE 传输撞号 server 请求帧被跳过：SSE 服务器在事件流上先投递携带撞号 id 与 `method` 字段的 server 请求帧、再投递正常响应帧；无 method 通知帧跳过零回归：087 修复后的基线（无 id 的 notification 帧先到）
  当 HTTP 传输撞号 server 请求帧被跳过：客户端发起 id 为该撞号 id 的请求；stdio 传输撞号 server 请求帧被跳过：客户端经 stdio 发起该请求；SSE 传输撞号 server 请求帧被跳过：客户端发起该请求；无 method 通知帧跳过零回归：全量传输测试执行
  那么 以下各条同时成立：
    - HTTP 传输撞号 server 请求帧被跳过：请求成功返回响应 result 且不产生 `carried no result` 假错
    - stdio 传输撞号 server 请求帧被跳过：请求成功返回响应 result
    - SSE 传输撞号 server 请求帧被跳过：请求成功返回响应 result
    - 无 method 通知帧跳过零回归：087 既有 id 匹配三态场景原样通过

### Rule: sse-error-fidelity — SSE 错误管道保真

场景: SSE 传输结构化错误码透传 等 2 项见证
  标签: critical
  测试:
    过滤: test_sse_protocol_error_code_preserved
    层级: 集成
  假设 SSE 传输结构化错误码透传：SSE 服务器在事件流上对请求投递 `{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"tool not found"}}` 帧；SSE 传输断流后重连路径错误同样保真：087 修复后的基线（断流 + 预算耗尽路径）
  当 SSE 传输结构化错误码透传：客户端发起该请求；SSE 传输断流后重连路径错误同样保真：全量传输测试执行
  那么 以下各条同时成立：
    - SSE 传输结构化错误码透传：错误的 `kind()` 为 `McpErrorKind::Protocol` 且错误消息含 `code -32601`（不降级为 Transport 分类）
    - SSE 传输断流后重连路径错误同样保真：既有重连/预算/超时错误族原样通过（透传改造不改变这些路径的错误分类）

### Rule: frame-classification-guard — 帧分类结构守卫

场景: 首行嗅探模式被封死 等 4 项见证
  测试:
    过滤: test_frame_classification_single_source
    过滤: test_sse_error_pipe_no_rewrap
    过滤: test_initialize_notify_error_passthrough_guard
    层级: 守卫
  假设 既有语义零回归：087/088 修复后的传输测试基线
  当 首行嗅探模式被封死：守卫扫描 transport.rs 非测试源码；错误重包模式被封死：守卫扫描 transport.rs 非测试源码的 SseTransport 消费端；initialize notify 错误透传守卫：守卫扫描 client.rs 非测试源码的 initialize notify 臂；既有语义零回归：全量传输测试执行
  那么 以下各条同时成立：
    - 首行嗅探模式被封死：不存在首行前缀嗅探分支（SSE 体检测不得依赖响应体首行是否以 data 前缀开头），且 `RpcResponse` 消费面存在 `method` skip 特征（如 `response.method.is_some()` 或等价结构）
    - 错误重包模式被封死：不存在 `error.to_string()` 塞回 `McpError::Transport` 的重包模式（SSE 消费端错误透传，分类保真）
    - initialize notify 错误透传守卫：不存在 to_string 文本手术重包（notify 错误直传仅回填 server 字段，分类保真）
    - 既有语义零回归：`test_http_notification_before_response_skipped` / `test_http_ignores_mismatched_id` / `test_http_no_matching_response_errors` / `test_sse_reconnect_hang_bounded` / `test_streamable_http_multiline_sse_frame` 全部原样通过

### Rule: concurrent-startup — 多 server 并发启动（contract 186 收编）

场景: 多 server 并发握手且注册序保持声明序 等 6 项见证
  测试:
    过滤: test_wire_mcp_servers_concurrent_declaration_order
    过滤: test_mcp_connect_semaphore_caps_concurrency
    过滤: test_concurrent_wiring_degrades_failed_server_only
    过滤: test_handshake_queue_wait_bounded_by_connect_budget
    过滤: test_reserved_tool_reports_unreachable_before_landing
    过滤: test_fingerprint_mismatch_degrades_to_late_landing
    层级: 集成
  假设 多 server 并发握手且注册序保持声明序：三个 mock stdio server 声明为 s1、s2、s3 且 s2 握手慢于 s1、s3；并发上限为 4：五个 mock server 同时开始握手；单 server 失败不阻塞其它 server：三个 mock server 其中 s2 启动即失败；握手排队计入连接预算：五台 server 声明（限流 4）且第 5 台在最坏排队位；占位工具在握手前调用返回不可达：占位工具已注册但握手尚未完成；指纹失效降级为迟到注册：目录缓存存在但声明指纹已变化（配置被编辑）
  当 多 server 并发握手且注册序保持声明序：并发接线完成；并发上限为 4：握手进行中；单 server 失败不阻塞其它 server：并发接线完成；握手排队计入连接预算：全部握手执行；占位工具在握手前调用返回不可达：调用该工具；指纹失效降级为迟到注册：会话启动
  那么 以下各条同时成立：
    - 多 server 并发握手且注册序保持声明序：registry 中 s1、s2、s3 的工具注册序与声明序一致；报告列表的 server 顺序与声明序一致
    - 并发上限为 4：任意时刻同时在握手的 server 数不超过 4；全部五个最终完成握手
    - 单 server 失败不阻塞其它 server：s1 与 s3 的工具注册成功；s2 出现在 failed 列表且不产生报告
    - 握手排队计入连接预算：第 5 台在 connect_timeout 预算内得到确定结果（成功或超时）；纯握手超时先行报出时错误文本仍含更精确的握手超时描述；第 5 台总耗时不超过 1.5 倍 connect_timeout（单一 deadline，区分 1 倍与 2 倍，2026-09-27 修订）
    - 占位工具在握手前调用返回不可达：返回 server 不可达执行错误（非 panic）；错误文本含 server 名与 handshake 字样
    - 指纹失效降级为迟到注册：目录不被读取（registry 无该 server 工具）；握手成功后经迟到注册路径进表（schema_memo 被清）；新目录随握手落盘

场景: 握手成功刷新目录条目 等 6 项见证
  测试:
    过滤: test_handshake_success_persists_catalog
    过滤: test_catalog_entries_fingerprint_addressed_no_collision
    过滤: test_empty_toolset_handshake_removes_stale_catalog
    过滤: test_catalog_hit_with_changed_toolset_rebuilds
    过滤: test_catalog_hit_with_unlandable_name_stays_put
    过滤: test_catalog_hit_with_drifted_definition_rebuilds
    层级: 集成
  假设 握手成功刷新目录条目：一个 server 握手成功并列出工具；目录条目按声明指纹寻址且不因同名清洗碰撞：两个声明名清洗后同文件名（如 a/b 与 a_b）的 server 先后握手；空工具表握手收敛删除旧条目：一个 server 的目录条目存在（旧工具非空）；目录命中但服务器工具集已变时重建：目录条目携工具集 [a, b] 且同声明指纹的服务器本次广告 [b, c]；不可落地工具名不触发每会话重建：目录条目携一个恒被 077 守卫拒绝的名（撞内建）与一个字节忠实的可落地工具；同名工具定义漂移触发重建：目录条目与本次广告的工具同名但 description 已漂移
  当 握手成功刷新目录条目：接线完成；目录条目按声明指纹寻址且不因同名清洗碰撞：各自落盘目录条目；空工具表握手收敛删除旧条目：该 server 升级后握手成功且 tools/list 返回空表；目录命中但服务器工具集已变时重建：reserved 落地执行握手后核对；不可落地工具名不触发每会话重建：reserved 落地执行握手后核对；同名工具定义漂移触发重建：reserved 落地执行握手后核对
  那么 以下各条同时成立：
    - 握手成功刷新目录条目：目录条目按声明指纹落盘；下次启动同指纹可读取
    - 目录条目按声明指纹寻址且不因同名清洗碰撞：条目文件按声明指纹寻址（`<fingerprint>.json`），两个条目文件独立存在互不覆盖；各自 load 按声明指纹读回自己的工具集
    - 空工具表握手收敛删除旧条目：旧目录条目被删除；下次启动不再经目录读到旧工具（降级迟到注册）
    - 目录命中但服务器工具集已变时重建：会话工具表为 [b, c]（陈旧 a 卸载、新增 c 注册）；发生 toolset_changed_rebuild（前缀变化=用户可见纠正）；timeline 出现点名该 server 工具集变化的 notice；目录条目刷新为 [b, c] [2026-09-28 评审修订] 对比基准=落地集合+定义字节（2026-09-27 决策行的 「名字集合对比」由本修订接替）；notice 子句的文本单源与点名见证见 下方工具集变化 notice 场景
    - 不可落地工具名不触发每会话重建：判定为一致（toolset_changed=false，零重建零修正 notice）；reserved 槽原样保持连接、内建槽原样在位；不产生任何落地告警
    - 同名工具定义漂移触发重建：判定为 toolset_changed（会话表按新定义重建）；会话表内该工具的 description 不再是目录陈旧字节

场景: store 回收同名异指纹孤儿条目 等 4 项见证
  测试:
    过滤: test_catalog_store_collects_orphan_fingerprints
    过滤: test_catalog_fingerprint_golden_stable
    过滤: test_guard_mcp_wiring_concurrency_limited
    过滤: test_home_dir_resolution_single_source
    层级: 集成
  假设 store 回收同名异指纹孤儿条目：同一 server 的声明编辑前后为两个指纹且旧指纹条目已在盘；声明指纹 golden 稳定守卫：固定声明（name/argv/env/url/trusted 全字面量）；接线并发原语与上限守卫：生产源码处于当前形态；家目录解析单源守卫：生产源码处于当前形态
  当 store 回收同名异指纹孤儿条目：新指纹握手成功并 store；声明指纹 golden 稳定守卫：计算声明指纹；接线并发原语与上限守卫：扫描 wiring.rs 的并发原语；家目录解析单源守卫：守卫扫描 shadow-mcp 非测试源码
  那么 以下各条同时成立：
    - store 回收同名异指纹孤儿条目：盘上仅存新指纹条目（旧指纹孤儿被回收）；list 面该 server 只出现一条
    - 声明指纹 golden 稳定守卫：指纹等于 golden 常量（SHA-256 截断 16 hex；换哈希方案必须自觉破此守卫并修订决策）
    - 接线并发原语与上限守卫：存在 Semaphore 且常量值为 4；不存在逐 server 串行 await 的接线循环（分段聚合形态除外）
    - 家目录解析单源守卫：不存在本地家目录解析（HOME/USERPROFILE 环境读取）；catalog_dir 消费 shadow-protocol 单源

### Rule: reverse-dispatch — 三传输反向请求分发

场景: stdio 反向请求获应答 等 6 项见证
  标签: critical
  测试:
    过滤: test_stdio_roots_list_answered
    过滤: test_http_roots_list_answered
    过滤: test_sse_roots_list_answered
    过滤: test_unknown_server_request_method_not_found
    过滤: test_server_request_interleave_keeps_id_matching
    过滤: test_stdio_request_after_read_loop_death_fails_fast
    层级: 集成
  假设 stdio 反向请求获应答：一个 stdio MCP server 在客户端发起 tools/list 期间发送 roots/list 反向请求；streamable HTTP 反向请求获应答：一个 streamable HTTP MCP server 在 POST 响应体内嵌 roots/list 反向请求帧后回送在途响应帧；SSE 反向请求获应答：一个 SSE MCP server 在事件流上发送 roots/list 反向请求；未知反向方法应答 -32601：一个 MCP server 发送客户端未注册方法的反向请求；反向请求与 pending 响应交错不串线：客户端有一个等待响应的在途请求且 server 先发送反向请求再发送在途响应；读循环死亡后请求快速失败：server 在握手后发出超长行使读循环死亡而子进程仍存活
  当 stdio 反向请求获应答：客户端后台读循环收到该反向请求；streamable HTTP 反向请求获应答：客户端路由该响应体各帧；SSE 反向请求获应答：客户端后台读循环收到该反向请求；未知反向方法应答 -32601：客户端后台读循环收到该反向请求；反向请求与 pending 响应交错不串线：后台读循环依次处理两帧；读循环死亡后请求快速失败：客户端在此之后发起请求
  那么 以下各条同时成立：
    - stdio 反向请求获应答：server 收到携带 roots 结果的响应帧；客户端仍正确收到自己的 tools/list 响应
    - streamable HTTP 反向请求获应答：server 收到携带 roots 结果的响应帧（POST 写回）；在途请求照常收到自己的响应
    - SSE 反向请求获应答：server 在 message endpoint 收到携带 roots 结果的响应帧
    - 未知反向方法应答 -32601：server 收到错误码 -32601 的错误响应
    - 反向请求与 pending 响应交错不串线：在途请求按 id 匹配收到自己的响应；反向请求独立获得应答
    - 读循环死亡后请求快速失败：请求立即以闭锁错误失败而不等满超时

场景: 非数值 id 反向请求获应答 等 3 项见证
  测试:
    过滤: test_stdio_roots_list_string_id_answered
    过滤: test_http_answer_post_stall_does_not_delay_response
    过滤: test_http_answer_body_frames_routed
    层级: 集成
  假设 非数值 id 反向请求获应答：server 发送携带字符串 id 的 roots/list 反向请求；反向应答停摆不迟滞在途响应：streamable HTTP server 在 POST 响应体内嵌 roots/list 后对应答 POST 永不应答；应答响应体帧回路由：server 对客户端的反向应答 POST 回以携带第二帧 server→client 请求的响应体
  当 非数值 id 反向请求获应答：客户端后台读循环收到该帧；反向应答停摆不迟滞在途响应：客户端路由该响应体；应答响应体帧回路由：客户端处理该应答响应体
  那么 以下各条同时成立：
    - 非数值 id 反向请求获应答：server 收到以同一字符串 id 为键的 roots 结果响应帧
    - 反向应答停摆不迟滞在途响应：在途请求仍按期收到自己的响应（分发应答在独立任务执行）
    - 应答响应体帧回路由：第二帧同样获得应答（深度帽内回同一路由）

### Rule: roots — 能力广告与应答内容

场景: initialize 广告 roots 能力 等 3 项见证
  测试:
    过滤: test_initialize_advertises_roots_capability
    过滤: test_roots_list_answers_cwd_file_uri
    过滤: test_roots_uri_percent_encodes_special_characters
    层级: 集成
  假设 roots URI 百分号编码特殊字符：进程 cwd 含空格或非 ASCII 字符
  当 initialize 广告 roots 能力：客户端发起 initialize；roots/list 应答 cwd 的 file:// URI：server 发送 roots/list 反向请求；roots URI 百分号编码特殊字符：构建 roots/list 应答
  那么 以下各条同时成立：
    - initialize 广告 roots 能力：请求 params 的 capabilities 含 roots；roots 广告带 listChanged=false
    - roots/list 应答 cwd 的 file:// URI：响应结果含且仅含进程 cwd 的 file:// URI
    - roots URI 百分号编码特殊字符：URI 为合法 file:// 形（路径段百分号编码，Windows 为 file:///C:/... 形）

### Rule: resources — 模型面双工具

场景: ListMcpResourcesTool 跨 server 列举 等 6 项见证
  标签: critical
  测试:
    过滤: test_list_mcp_resources_lists_all_servers
    过滤: test_list_mcp_resources_filters_by_server
    过滤: test_read_mcp_resource_returns_text
    过滤: test_read_mcp_resource_blob_persisted
    过滤: test_read_mcp_resource_capability_gated
    过滤: test_read_mcp_resource_unknown_server_errors
    层级: 集成
  假设 ListMcpResourcesTool 跨 server 列举：两个已连 server 各自广告 resources 能力并经客户端方法 resources/list 返回资源；ReadMcpResourceTool 读文本资源：一个 server 经客户端方法 resources/read 返回 text 内容；ReadMcpResourceTool 的 blob 落盘返路径：一个 server 经 resources/read 返回 base64 blob 内容；server 无 resources 能力时调用被拒：一个已连 server 未广告 resources 能力
  当 ListMcpResourcesTool 跨 server 列举：调用 ListMcpResourcesTool 且不带 server 入参；ListMcpResourcesTool 按 server 过滤：调用 ListMcpResourcesTool 且 server 入参指向其中一个 server；ReadMcpResourceTool 读文本资源：调用 ReadMcpResourceTool 传入该 server 与 uri；ReadMcpResourceTool 的 blob 落盘返路径：调用 ReadMcpResourceTool；server 无 resources 能力时调用被拒：调用 ReadMcpResourceTool 指向该 server；ReadMcpResourceTool 未知 server 报错：调用 ReadMcpResourceTool 传入未配置的 server 名
  那么 以下各条同时成立：
    - ListMcpResourcesTool 跨 server 列举：输出含两个 server 的资源条目且每条标注来源 server
    - ListMcpResourcesTool 按 server 过滤：输出仅含该 server 的资源条目
    - ReadMcpResourceTool 读文本资源：输出含该文本内容
    - ReadMcpResourceTool 的 blob 落盘返路径：blob 解码写入临时文件且输出为该文件路径；文件字节与解码后内容一致
    - server 无 resources 能力时调用被拒：返回能力缺失错误且不发 resources/read 请求
    - ReadMcpResourceTool 未知 server 报错：返回错误且消息列出可用 server 名

场景: 资源内容过清洗 等 3 项见证
  测试:
    过滤: test_resource_content_sanitized
    过滤: test_list_mcp_resources_follows_pagination
    过滤: test_persist_blob_refuses_oversize
    层级: 单元
  假设 资源内容过清洗：一个 server 返回含不可见字符的文本资源内容；分页 server 全量列举：一个 server 的 resources/list 分页返回（首页带 nextCursor）；blob 超帽具名拒绝：一个 blob 解码后超过落盘字节帽
  当 资源内容过清洗：ReadMcpResourceTool 结果注入模型上下文；分页 server 全量列举：调用 ListMcpResourcesTool；blob 超帽具名拒绝：调用 ReadMcpResourceTool
  那么 以下各条同时成立：
    - 资源内容过清洗：内容经 sanitize_for_model_context 清洗并以数据边界包裹
    - 分页 server 全量列举：输出含全部页的资源条目（跟随 nextCursor 取尽）
    - blob 超帽具名拒绝：不落盘且输出具名拒绝（字节计数与帽值）

### Rule: prompts — 斜杠命令

场景: server 无 prompts 能力零注册 等 4 项见证
  测试:
    过滤: test_prompts_capability_gated_no_commands
    过滤: test_prompts_listing_failure_warns_and_keeps_tools
    过滤: test_paged_prompts_register
    过滤: test_resource_tool_name_collision_warns
    层级: 集成
  假设 server 无 prompts 能力零注册：一个已连 server 未广告 prompts 能力；prompts 列举失败降级并告警不停摆工具：一个广告 prompts 能力的 server 其 prompts/list 挂起不答；分页 prompts 全量注册：一个 server 的 prompts/list 分页返回（首页带 nextCursor）；资源工具撞名出诊断：注册表已有同名工具占位
  当 server 无 prompts 能力零注册：wiring 注册阶段完成；prompts 列举失败降级并告警不停摆工具：wiring 握手窗口结束；分页 prompts 全量注册：wiring 注册阶段完成；资源工具撞名出诊断：wiring 落地资源双工具
  那么 以下各条同时成立：
    - server 无 prompts 能力零注册：该 server 零 prompt 命令注册
    - prompts 列举失败降级并告警不停摆工具：该 server 工具照常接线（零 prompt 命令）且出列举失败 warning
    - 分页 prompts 全量注册：全部页的 prompt 都注册为斜杠命令
    - 资源工具撞名出诊断：拒收结果出 wiring warning 而非静默

### Rule: mcp-env-vault-reference — mcp env/header 的 vault 引用

场景: http header 引用出站携带
  测试:
    过滤: test_mcp_http_header_vault_reference_sent
    层级: 单元
  假设 http 服务器声明 Authorization header 为 vault 引用
  当 向 mock http 服务器发起 initialize
  Then 请求携带解析值且 mock 断言头值正确（输出：出站头可断言）

### Rule: config-var-expansion — 配置变量展开

场景: env 值展开 等 5 项见证
  标签: critical
  测试:
    过滤: test_mcp_config_env_expands_variables
    过滤: test_mcp_config_expand_default_syntax
    过滤: test_mcp_config_missing_variable_reported
    过滤: test_mcp_config_url_headers_expand
    过滤: test_mcp_plain_config_rides_through_untouched
    层级: 单元
  假设 env 值展开：进程 env 有 PROBE_TOKEN 且 server env 配 `API_KEY=${PROBE_TOKEN}`；默认值语法：进程 env 无 MISSING_VAR 且配置含 `${MISSING_VAR:-fallback}`；缺失变量收集报错：配置含 `${ABSENT_VAR_A}` 与 `${ABSENT_VAR_B}` 且两者均无默认值；url 与 headers 展开：http server 配置 url 与 headers 值含 `${PROBE_HOST}` 与 `${PROBE_TOKEN}`；无变量配置直传回归：server 配置各值均不含 `${` 形式
  当 env 值展开：server 配置解析展开；默认值语法：展开执行；缺失变量收集报错：展开执行；url 与 headers 展开：展开执行；无变量配置直传回归：展开执行
  那么 以下各条同时成立：
    - env 值展开：env 值为 PROBE_TOKEN 实值
    - 默认值语法：产物为 fallback 且不报错
    - 缺失变量收集报错：返回错误且错误信息同时含两个变量名
    - url 与 headers 展开：url 与各 header 值替换为实值
    - 无变量配置直传回归：全部值逐字节不变（040 直传语义零扰动）

### Rule: mcp-wiring — 装配与调用链

场景: stdio 服务器工具注册 等 6 项见证
  标签: critical
  测试:
    过滤: test_mcp_stdio_server_tools_registered
    过滤: test_mcp_stdio_env_reaches_child_process
    过滤: test_mcp_end_to_end_tool_invocation
    过滤: test_mcp_register_has_production_caller_structural
    过滤: test_mcp_name_collision_surfaces_warning
    过滤: test_collision_does_not_overwrite_builtin
    过滤: test_mcp_single_server_failure_degrades
    层级: 集成
  假设 stdio 服务器工具注册：一个配到真实 mock 二进制的 stdio 服务器；声明的 env 抵达子进程：服务器声明了一个探针环境变量；端到端调用闭合：已装配的服务器；装配面有生产调用方：生产源码；名称冲突只告警：服务器提供的内建同名工具；单服务器失败降级：两个服务器，其中一个命令不存在
  当 stdio 服务器工具注册：装配；声明的 env 抵达子进程：子进程执行 `tools/call`；端到端调用闭合：模型发起一次调用；装配面有生产调用方：扫描；名称冲突只告警：装配；单服务器失败降级：装配
  那么 以下各条同时成立：
    - stdio 服务器工具注册：它的工具出现在注册表里且可枚举
    - 声明的 env 抵达子进程：输出里带着从它自己进程环境读到的值——声明的 env 真的传到了子进程
    - 端到端调用闭合：请求真的上线、mock 的应答落进工具输出（枚举与调用都走同一个已装配注册表）
    - 装配面有生产调用方：`register_mcp_tools` 与 `McpClient` 在本 crate 的非测试文件里各有真实调用点 （P-01 排除标准的机械化：不是只被测试用到）
    - 名称冲突只告警：产生一条点名被跳过工具与会话 id 的警告，内建不被覆盖（077 守卫）
    - 单服务器失败降级：只降级该服务器（一条点名服务器与错误类的警告），另一个服务器的工具正常注册，装配整体 正常返回

场景: 握手超时分类 等 6 项见证
  测试:
    过滤: test_mcp_connect_timeout_classified
    过滤: test_mcp_remote_http_form_wires
    过滤: test_mcp_tool_call_permission_gated
    过滤: test_mcp_untrusted_output_sanitized_boundary
    过滤: test_trusted_mcp_output_still_boundary_wrapped
    过滤: test_untrusted_mcp_findings_single_layer_through_orchestrator
    过滤: test_mcp_report_tool_summaries
    过滤: test_mcp_report_transport_labels
    过滤: test_mcp_wire_with_reports_skips_and_tools
    过滤: test_catalog_fingerprint_matches_declaration_shape
    层级: 集成
  假设 握手超时分类：一个在 `connect_timeout` 内完不成握手的服务器；远端 HTTP 形态装配：一个真实本地监听的远端（streamable HTTP）服务器；工具调用过权限门：一个已装配的 MCP 工具与一个 ask 判定的权限门；不可信输出过数据边界：不可信服务器的输出；以及声明 trusted 的服务器输出；报告面：装配后的报告面；以及一条被 077 冲突跳过的工具；catalog 指纹与声明形状一致：一份服务器声明
  当 握手超时分类：装配；远端 HTTP 形态装配：装配；工具调用过权限门：调用；不可信输出过数据边界：进入工具输出；报告面：取报告；catalog 指纹与声明形状一致：计算 catalog 指纹
  那么 以下各条同时成立：
    - 握手超时分类：归为分类超时：一条警告，注册表保持完整
    - 远端 HTTP 形态装配：枚举与调用都落进注册表（两种形态走同一条装配面）
    - 工具调用过权限门：在任何服务器请求发出之前就被拦下（无门即拒，headless ask 语义）
    - 不可信输出过数据边界：不可信输出被清洗并裹上 033 数据边界；**即便声明 trusted 也仍然裹边界**（trusted 只影响 是否需要清洗，不取消边界）；经编排面走一遍时只有一层边界，不叠套
    - 报告面：工具摘要来自服务器广告的 `tools/list`（与 TUI 快照和 rpc JSON 同一投影）；传输标签来自 与拨号相同的 argv/url 拆分与 `sse://` 判定；带报告的 wire 在普通 wire 的警告之外为每个已装配 服务器产出一条报告，其工具列表不含被跳过的工具
    - catalog 指纹与声明形状一致：它与声明形状一致（指纹是缓存与重建的判据）

场景: 挂死的 prompts 列表在共享预算内返回 等 2 项见证
  测试:
    过滤: test_hung_prompts_list_lands_within_shared_budget
    过滤: test_sse_scheme_rewrite_keeps_https_explicit
    层级: 集成
  假设 挂死的 prompts 列表在共享预算内返回：一个对 `prompts/list` 永不回应的服务器；sse scheme 重写保留 https：一个 `sse+tls://` 形式的端点
  当 挂死的 prompts 列表在共享预算内返回：装配；sse scheme 重写保留 https：重写 scheme
  那么 以下各条同时成立：
    - 挂死的 prompts 列表在共享预算内返回：在共享预算内返回（不挂死，而且用的是共享的预算而不是第二个超时常数）
    - sse scheme 重写保留 https：结果显式是 `https`（不得降级成明文）

### Rule: mcp-transport-detail — 传输细节与边界

场景: SSE 绝对端点拒绝降级与未知 scheme 等 6 项见证
  标签: critical
  测试:
    过滤: test_sse_absolute_http_endpoint_downgrade_rejected
    过滤: test_sse_absolute_unknown_scheme_endpoint_rejected
    过滤: test_sse_relative_endpoint_with_embedded_scheme_url_resolves
    过滤: test_sse_get_extra_headers_managed_skipped_ctl_refused
    过滤: test_sse_head_bounded_86
    过滤: test_sse_reader_accepts_plain_and_tls_streams
    过滤: test_sse_transport_https_connect_tls
    过滤: test_sse_transport_https_round_trip_tls
    过滤: test_sse_reconnects_after_stream_drop_83
    过滤: test_sse_reconnects_after_stream_drop_86
    过滤: test_sse_reconnects_after_stream_drop_87
    过滤: test_sse_reconnect_failure_bounded_83
    过滤: test_sse_reconnect_budget_exhausted_89
    过滤: test_sse_reconnect_budget_single_source_87
    过滤: test_sse_connect_83
    过滤: test_sse_connect_86
    过滤: test_sse_connect_87
    层级: 单元
  假设 SSE 绝对端点拒绝降级与未知 scheme：服务器广告的绝对端点分别是明文 http（相对 https 基址）、未知 scheme、以及一个路径里内嵌了 另一条 URL 的相对端点；托管头被跳过、控制字符被拒：额外 header 里含托管帧键与含控制字符的值；SSE 响应头有界：一个不发送头部终止的响应；读器同时接受明文与 TLS 流：明文流与 TLS 流；断流可恢复且预算有界：一次瞬时断流；一次持续失败的连接；以及耗尽的预算；SSE 连接建立：一个本地 SSE 端点
  当 SSE 绝对端点拒绝降级与未知 scheme：解析端点；托管头被跳过、控制字符被拒：构造请求；SSE 响应头有界：读取响应头；读器同时接受明文与 TLS 流：读取 SSE 帧；断流可恢复且预算有界：处理；SSE 连接建立：建立连接
  那么 以下各条同时成立：
    - SSE 绝对端点拒绝降级与未知 scheme：前两者被拒（降级到明文与未知 scheme 都不接受），第三者正确解析出相对端点的真实目标
    - 托管头被跳过、控制字符被拒：托管键被跳过（由单源派生），含控制字符的值被拒
    - SSE 响应头有界：在上限处停止（不无限缓冲）
    - 读器同时接受明文与 TLS 流：两种流都能读（读器不关心下层是否 TLS），https 传输能完成握手并往返
    - 断流可恢复且预算有界：瞬时断流被重连；持续失败在有界次数后放弃；预算耗尽时停止且不无限重试；预算只有一处来源
    - SSE 连接建立：握手完成并读到事件流（三代别名钉的是同一条连接语义）

场景: 经真实代理拨号 等 6 项见证
  测试:
    过滤: test_sse_proxy_dial_negotiates_through_a_real_proxy
    过滤: test_call_tool_is_error_surfaces
    过滤: test_stdio_empty_command_errors_not_panics
    过滤: test_stdio_notification_skipped_not_fatal_89
    过滤: test_stdio_non_json_prefix_line_skipped
    过滤: test_stdio_transport_connect_89
    过滤: test_streamable_http_multiline_sse_frame
    过滤: test_parse_http_response_delimiting_precedence
    过滤: test_parse_url_single_source_family
    层级: 集成
  假设 经真实代理拨号：一个真实的本地代理；返回内容为错误时可见：服务器把 `tools/call` 的结果标为 isError；空命令与通知不致命：空命令的 stdio 服务器；一条通知帧；一个以非 JSON 前缀开头的行；以及一条正常 stdio 连接；streamable HTTP 多行 SSE 帧：一条被拆成多行的 SSE 帧；HTTP 响应分帧优先级：一个同时给出 Content-Length 与 chunked 的响应，以及缺二者的情形；URL 解析单源族：各类 URL 形态
  当 经真实代理拨号：SSE 拨号；返回内容为错误时可见：处理应答；空命令与通知不致命：分别处理；streamable HTTP 多行 SSE 帧：解析；HTTP 响应分帧优先级：分帧；URL 解析单源族：解析
  那么 以下各条同时成立：
    - 经真实代理拨号：请求经代理协商出去（走 proxy 单源，不自建拨号）
    - 返回内容为错误时可见：该错误面被呈现出来（不当作成功结果吞掉）
    - 空命令与通知不致命：空命令报错而不 panic、通知被跳过且不致命、非 JSON 行被跳过、正常连接建立
    - streamable HTTP 多行 SSE 帧：多行按 SSE 语义拼接成一个事件（不把每一行当独立帧）
    - HTTP 响应分帧优先级：按优先级选用（chunked 优先于长度；两者皆缺时按读到连接关闭），不混用两种分帧
    - URL 解析单源族：全部走同一份解析实现（不自建第二份）

场景: POST 超时跟随连接超时 等 3 项见证
  测试:
    过滤: test_post_json_timeout_follows_connect_timeout
    过滤: test_registration_diagnostics_map_to_no_session_event
    过滤: test_frame_hub_insert_shares_close_lock_order_structural
    层级: 单元
  假设 POST 超时跟随连接超时：配置了连接超时；注册诊断不产会话事件：若干注册期诊断；帧 hub 的锁序：frame hub 的插入与关闭实现
  当 POST 超时跟随连接超时：发 POST；注册诊断不产会话事件：映射；帧 hub 的锁序：扫描锁的获取顺序
  那么 以下各条同时成立：
    - POST 超时跟随连接超时：POST 超时跟随同一配置（没有第二个独立超时）
    - 注册诊断不产会话事件：它们不映射成会话事件（装配期诊断走警告面，不污染时间线）
    - 帧 hub 的锁序：两条路径共享同一锁序（否则并发下会锁序反转）
