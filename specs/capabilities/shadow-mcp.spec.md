spec: capability
name: "shadow-mcp"
tags: [capability]
satisfies: [REQ-SHADOW-013, REQ-SHADOW-040-MCP, REQ-SHADOW-042-MCP]
---

## 意图

MCP 客户端传输与集成的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-012-mcp-client -->
### Rule: transport — 传输

场景: stdio 传输连接（critical）
  标签: critical
  测试:
    过滤: test_stdio_transport_connect
    层级: 集成
  假设 一个 `stdio` 型 MCP server 配置
  当 客户端连接并调用一个工具
  那么 返回工具结果且无传输错误

场景: streamable HTTP 连接
  测试:
    过滤: test_streamable_http_connect
    层级: 集成
  假设 一个 `streamable HTTP` 型 MCP server
  当 客户端连接并调用一个工具
  那么 返回工具结果

场景: SSE 连接
  测试:
    过滤: test_sse_connect
    层级: 集成
  假设 一个 `SSE` 型 MCP server
  当 客户端连接并调用一个工具
  那么 返回工具结果

<!-- 来源: shadow-012-mcp-client -->
### Rule: tool-integration — 工具集成

场景: MCP 工具同审批管线
  测试:
    过滤: test_mcp_tool_uses_permission_pipeline
    层级: 单元
  假设 一个声明破坏性的 MCP 工具且未获批准
  当 agent 调用该工具
  那么 决策为 `ask` 且工具被阻断

场景: 不可信 server 强制清洗
  测试:
    过滤: test_untrusted_server_sanitized
    层级: 单元
  假设 一个不可信 MCP server 返回含不可见字符的内容
  当 注入模型上下文
  那么 内容经清洗后以数据边界注入

场景: server 连接失败
  测试:
    过滤: test_mcp_connect_failure
    层级: 单元
  假设 MCP server 不可达或断连（`timeout`）
  当 发起连接
  那么 返回明确错误且错误进入会话事件流

场景: 接线失败写入会话事件流（2026-09-27 新增）
  测试:
    包: shadow-cli
    过滤: test_mcp_wiring_failure_emits_session_error_event
    层级: 集成
  假设 一个不可达的 MCP server 已声明且会话以 run 入口执行
  当 接线落地完成
  那么 会话事件流含 EventKind::Error 事件且 kind 为 mcp_transport
  并且 该事件消息含 server 名（事件 kind 与 warning kind 标签同源派生）

场景: 注册诊断不写入会话事件流（2026-09-28 新增）
  测试:
    包: shadow-cli
    过滤: test_registration_diagnostics_produce_no_session_events
    层级: 单元
  当 接线产出 registration 类诊断（077 跳过/164 接管）
  那么 共享事件映射面产出零事件
  并且 stderr/timeline 告警面不受影响

场景: 非法工具名拒绝注册（2026-09-26 新增）
  测试:
    过滤: test_mcp_tool_name_validation_rejects_invalid
    层级: 单元
  假设 server 广告携带非法形态工具名（含点/斜杠/超长/空串）
  当 注册该工具
  那么 拒绝注册并出诊断点名非法名（wire 工具表与提示词清单不出现该名），
  合法形态工具照常注册

<!-- 来源: shadow-078-m2-mcp-transport-lifecycle -->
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

<!-- 来源: shadow-078-m2-mcp-transport-lifecycle -->
### Rule: child-lifecycle — server 进程随客户端终结

场景: drop McpClient 终结 stdio server 进程（critical）
  标签: critical
  测试:
    过滤: test_stdio_child_killed_on_drop
    层级: 集成
  假设 mock server 忽略 stdin EOF（不因读 EOF 退出）
  当 `McpClient` 被 drop
  那么 server 进程在 2 秒内退出（`kill_on_drop(true)` + Drop 收口，无孤儿）

<!-- 来源: shadow-078-m2-mcp-transport-lifecycle -->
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

<!-- 来源: shadow-078-m2-mcp-transport-lifecycle -->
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

<!-- 来源: shadow-078-m2-mcp-transport-lifecycle -->
### Rule: regression-frozen — 既有传输语义不回归

场景: 入站通知跳过与多行 SSE 帧重组不回归（负例）
  测试:
    过滤: test_stdio_notification_skipped_not_fatal
    层级: 集成
  当 既有传输测试套运行
  那么 `test_stdio_notification_skipped_not_fatal` 与
  `test_streamable_http_multiline_sse_frame` 均通过（冻结行为零变化）

<!-- 来源: shadow-083-m2-mcp-sse-reconnect-bound -->
### Rule: sse-reconnect-budget — 单请求重连预算有界

场景: 断流循环下重连预算耗尽报错（critical）
  标签: critical
  测试:
    过滤: test_sse_reconnect_budget_exhausted
    层级: 集成
  假设 mock server 每次接受 GET 后发 endpoint 事件即关闭事件流（断流循环），请求 `tools/list`
  当 `request_once` 在预算 1 下发起该请求
  那么 返回 Err 且错误含 `reconnect budget exhausted` 家族措辞
  并且 mock server 收到的 POST 次数恰为 1（同一请求不因重连二次 POST）

场景: 单次断流重连成功语义不回归（critical）
  标签: critical
  测试:
    过滤: test_sse_reconnects_after_stream_drop
    层级: 集成
  假设 mock server 断流一次后恢复（078 既有场景）
  当 客户端请求 `tools/list`
  那么 重连一次成功返回工具列表（预算 1 覆盖单次断流，078 语义保留）

场景: POST 已发出的请求不重发（负例）
  测试:
    过滤: test_sse_no_duplicate_post_after_reconnect
    层级: 集成
  假设 mock server 收到 POST 并记账后断流，重连后的 GET 流上重投该 id 的响应
  当 客户端请求经历断流与重连（`post_json` 已 Ok 发出）
  那么 `message_url` 的 POST 计数为 1（重连后等待响应重投，不再二次 POST）
  并且 请求最终成功（重投响应被消费）

场景: 重连失败错误家族措辞稳定（负例）
  测试:
    过滤: test_sse_reconnect_failure_bounded
    层级: 单元
  假设 重连本身失败（server 拒绝重建连接）
  当 客户端请求
  那么 返回 Err 含 `event stream dropped` 语义（078 既有错误家族措辞不漂移）

场景: 重连预算单源守卫（负例）
  测试:
    过滤: test_sse_reconnect_budget_single_source
    层级: 单元
  当 `test_sse_reconnect_budget_single_source` 守卫扫描 transport.rs 的 `SseTransport` 方法签名族
  那么 不存在「无预算参数的 request/reconnect 递归对」（预算参数是签名结构事实，未来新方法同样受守卫约束）

场景: SSE 既有行为零回归（负例）
  测试:
    过滤: test_sse_connect
    层级: 集成
  当 `test_sse_connect` 与 `test_streamable_http_multiline_sse_frame` 与 `test_sse_head_bounded`
    与 `test_streamable_http_body_bounded` 运行
  那么 全部通过（预算机制不改变无断流场景的行为）

<!-- 来源: shadow-086-m2-single-source-constants-and-reload-observability -->
### Rule: http-consts-single-source — HTTP 上限常量单源消费

场景: mcp 本地 HTTP 上限常量定义删除（critical）
  标签: critical
  测试:
    过滤: test_http_consts_single_source
    层级: 单元
  当 `test_http_consts_single_source` 守卫扫描 transport.rs 非测试源码
  那么 不含本地 `const MAX_HEAD_BYTES` / `const MAX_LINE_BYTES` 定义
    并且 SSE 头读取上限引用 `shadow_protocol::http::MAX_HEAD_BYTES`
    并且 SSE 行读取上限引用 `shadow_protocol::http::MAX_BODY_BYTES`（上限家族唯一来源为单源）

场景: SSE 头上限行为不回归（负例）
  测试:
    过滤: test_sse_head_bounded
    层级: 单元
  假设 本地 stub server（127.0.0.1）无限涓流 head 不发 `\r\n\r\n`
  当 SSE 连接建立读取头
  那么 64KB 上限报错语义不变（`test_sse_head_bounded` 值与措辞来自单源消费，行为零变化）

场景: SSE 行上限行为不回归（负例）
  测试:
    过滤: test_sse_line_bounded
    层级: 单元
  假设 本地 stub server（127.0.0.1）无限涓流单行不发换行
  当 SSE 事件流读取
  那么 16MB 上限报错语义不变（`MAX_BODY_BYTES` 同值消费，行为零变化）

场景: 激活树 IO 错误与帽命中可见
  测试:
    过滤: test_skill_activation_tree_errors_and_cap_visible
    层级: 集成
  假设 激活树走遇不可读条目或扫描帽命中
  当 激活证据收集完成
  那么 IO 错误上浮诊断、帽命中记截断 note——证据少计不再静默

<!-- 来源: shadow-086-m2-single-source-constants-and-reload-observability -->
### Rule: reload-io-observable — reload 读取失败可见且不污染基线

场景: 读取失败的 skill 跳过并报告（critical）
  标签: critical
  测试:
    过滤: test_reload_unreadable_skill_rejects_class
    层级: 集成
  假设 项目内某 skill 文件在 discover 后、读取前被删除（TOCTOU）
  当 `reload_cmd` 执行
  那么 stderr 含 `shadow: skill unreadable: <path>` 家族错误
  并且 该路径不写入 `.shadow/reload-fingerprints.json`（跳过项无指纹）
  并且 exit code 非 0（与既有 skill rejected 报告纪律一致，实际为 1）

场景: 文件恢复后下次 reload 正常 diff（负例）
  测试:
    过滤: test_reload_revert_to_baseline_reapplies
    层级: 集成
  假设 上轮 reload 报告某 skill unreadable 且未入基线
  当 文件恢复后再次 reload
  那么 该 skill 按新增/变更正常报告（基线未污染，恢复正常 diff）

场景: reload 既有基线面不回归（负例；2026-10-07 M1.2 改绑）
  测试:
    过滤: test_reload_no_changes_reports_zero
    层级: 集成
  当 `test_reload_no_changes_reports_zero` 与 `test_reload_config_baseline_advances_on_apply`
    与 `test_reload_revert_to_baseline_reapplies` 运行（228 接线后的基线三态：
    零变更/推进/回退；原独立命令面四测试随 228 退役）
  那么 全部通过（指纹算法/基线路径语义不变）

<!-- 来源: shadow-086-m2-single-source-constants-and-reload-observability -->
### Rule: no-redundant-copy — 热路径与连接建立路径无冗余拷贝

场景: endpoint 行 move 语义（负例）
  测试:
    过滤: test_sse_connect
    层级: 集成
  当 SSE 连接建立（endpoint 事件读取）
  那么 连接成功且 endpoint 路径正确（move 替代 clone 后行为不变，由既有 connect 测试背书）

场景: 请求参数不再深拷贝（负例）
  测试:
    过滤: test_sse_reconnects_after_stream_drop
    层级: 集成
  当 请求经历断流重连（既有 078 场景）
  那么 重连后请求成功（body 复用替代 params.clone 后行为不变，由既有重连测试背书）

<!-- 来源: shadow-087-m2-mcp-transport-id-and-bound -->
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

<!-- 来源: shadow-087-m2-mcp-transport-id-and-bound -->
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

<!-- 来源: shadow-087-m2-mcp-transport-id-and-bound -->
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

<!-- 来源: shadow-087-m2-mcp-transport-id-and-bound -->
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

<!-- 来源: shadow-089-m2-mcp-frame-classification -->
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

<!-- 来源: shadow-089-m2-mcp-frame-classification -->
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

<!-- 来源: shadow-089-m2-mcp-frame-classification -->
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

<!-- 来源: shadow-089-m2-mcp-frame-classification -->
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

<!-- 来源: shadow-089-m2-mcp-frame-classification -->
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

<!-- 来源: shadow-186-m5-mcp-concurrent-startup -->
### Rule: shadow-186-m5-mcp-concurrent-startup — 无归组场景收编（M3 全量搬定夺）


<!-- 收编子规则: concurrent-handshake — 并发握手限流 4 且注册序不漂移 -->

场景: 多 server 并发握手且注册序保持声明序
  测试:
    过滤: test_wire_mcp_servers_concurrent_declaration_order
    层级: 集成
  假设 三个 mock stdio server 声明为 s1、s2、s3 且 s2 握手慢于 s1、s3
  当 并发接线完成
  那么 registry 中 s1、s2、s3 的工具注册序与声明序一致
  并且 报告列表的 server 顺序与声明序一致

场景: 并发上限为 4（第五个 server 等待许可）
  测试:
    过滤: test_mcp_connect_semaphore_caps_concurrency
    层级: 集成
  假设 五个 mock server 同时开始握手
  当 握手进行中
  那么 任意时刻同时在握手的 server 数不超过 4
  并且 全部五个最终完成握手

场景: 单 server 失败不阻塞其它 server（并发下逐个降级）
  测试:
    过滤: test_concurrent_wiring_degrades_failed_server_only
    层级: 集成
  假设 三个 mock server 其中 s2 启动即失败
  当 并发接线完成
  那么 s1 与 s3 的工具注册成功
  并且 s2 出现在 failed 列表且不产生报告

场景: 握手排队计入连接预算
  测试:
    过滤: test_handshake_queue_wait_bounded_by_connect_budget
    层级: 集成
    替身: mock stdio MCP server（握手延迟与排队位可编程）
  假设 五台 server 声明（限流 4）且第 5 台在最坏排队位
  当 全部握手执行
  那么 第 5 台在 connect_timeout 预算内得到确定结果（成功或超时）
  并且 纯握手超时先行报出时错误文本仍含更精确的握手超时描述
  并且 第 5 台总耗时不超过 1.5 倍 connect_timeout（单一 deadline，区分 1 倍与 2 倍，2026-09-27 修订）

场景: remove 剥离项目层声明
  测试:
    过滤: test_mcp_remove_strips_project_declaration
    层级: 集成
  假设 add 已把 server 声明写入项目层 shadow.toml
  当 `shadow mcp remove <name>` 执行
  那么 目录条目与声明同删且再次 add 成功（声明在 global 层时保留并提示）

场景: add env 缺等号警告
  测试:
    过滤: test_mcp_add_env_missing_equals_warns
    层级: 集成
  假设 `--env` 携带 `KEY`（无 `=`）与 `K2=V2`
  当 add 执行
  那么 stderr 警告点名 `KEY` 被弃且 `K2=V2` 照常生效

<!-- 收编子规则: interactive-first-frame — interactive 首帧不等 MCP -->

场景: 首帧先于 MCP 就绪渲染
  测试:
    过滤: test_interactive_first_frame_precedes_mcp_ready
    层级: 集成
    替身: mock stdio MCP server（握手延迟可编程）
  假设 一个握手需 500ms 的 mock server 已声明
  当 interactive 会话启动
  那么 首帧（提示符可交互）在 MCP 握手完成前渲染
  并且 首帧耗时与无 MCP 基线的差小于 200ms

场景: 就绪 server 迟到注册并提示
  测试:
    过滤: test_late_mcp_registration_notice_and_toolset_rebuild
    层级: 单元
  假设 MCP 握手在首帧后完成
  当 wiring 臂消费就绪报告
  那么 该 server 工具进入 registry 且下一请求工具表包含它们
  并且 timeline 出现 mcp `<name>` ready (N tools) 通知
  并且 系统提示词经 toolset_changed_rebuild 重建（schema 缓存被清）

场景: 首回合抢在 MCP 就绪前发出
  测试:
    过滤: test_first_turn_without_mcp_tools_still_completes
    层级: 单元
  假设 用户在 MCP 就绪前提交首回合
  当 该回合执行
  那么 回合正常完成且不因工具缺席报错
  并且 就绪后的下一回合工具表包含 MCP 工具

场景: 后台接线失败在 timeline 可见
  测试:
    过滤: test_background_mcp_failure_lands_on_timeline
    层级: 单元
  假设 声明的 server 握手即失败
  当 wiring 臂消费失败报告
  那么 timeline 出现 mcp `<name>` failed 通知
  并且 会话不中断、后续回合可继续提交
  并且 失败明细不经 stderr 直写（alternate screen phantom-row 纪律）

场景: 全命中落地零重建
  测试:
    过滤: test_catalog_all_hit_landing_skips_rebuild
    层级: 单元
  假设 全部声明 server 目录命中（工具 T0 已在表）
  当 wiring 臂消费握手结果
  那么 schema memo 保持有效（不发生 toolset_changed_rebuild）
  并且 timeline 无 ready 通知

场景: 部分命中只对真实新注册重建
  测试:
    过滤: test_partial_catalog_hit_rebuilds_only_on_new_registration
    层级: 单元
  假设 两台声明 server 一台目录命中一台 miss 且握手成功
  当 wiring 臂消费握手结果
  那么 miss server 工具经注册进表且发生一次 toolset_changed_rebuild
  并且 timeline 仅对 miss server 出现 ready 通知

场景: wiring 臂在装配层未就绪时安全降级
  测试:
    过滤: test_wiring_arm_degrades_when_layers_unfilled
    层级: 单元
  假设 wiring 臂触发时装配层快照尚未填充
  当 臂体执行
  那么 跳过 prompt 重建且 timeline 出现说明性 notice
  并且 不 panic、事件循环继续

场景: /mcp 面板在 wiring 未落地时显示连接中状态
  测试:
    过滤: test_mcp_panel_shows_connecting_before_landing
    层级: 单元
  假设 声明了两台 server 且握手未完成
  当 首帧后落地前执行 /mcp
  那么 面板显示 connecting 提示（含声明数）
  并且 不显示 no MCP servers connected（误导性空态）

<!-- 收编子规则: entry-semantic-parity — run/rpc/serve 语义不变 -->

场景: run 入口等待全部 MCP 就绪后再首请求
  测试:
    过滤: test_run_entry_awaits_all_mcp_before_first_request
    层级: 集成
  假设 两个 mock server 声明且握手需数百毫秒
  当 run 一次性执行
  那么 首请求的工具表已包含全部 MCP 工具

场景: rpc 与 serve 入口语义与 run 一致
  测试:
    包: shadow-cli
    过滤: test_rpc_serve_entries_await_mcp_semantics
    层级: 集成
  假设 rpc 与 serve 的装配路径声明了 mock server
  当 各自完成装配
  那么 两入口的 registry 工具表在首个请求处理前完整

<!-- 收编子规则: registry-internal-mutability — ToolRegistry 内建可变性 -->

场景: 共享 Arc 下迟到注册可见
  测试:
    过滤: test_registry_late_registration_visible_through_shared_arc
    层级: 单元
  假设 ToolRegistry 已包装进 Arc 并被多方共享
  当 通过内部写锁注册新工具
  那么 所有共享方立即可 get 到该工具
  并且 schema 序保持注册序

场景: 既有 get 调用面迁移后行为等价
  测试:
    过滤: test_registry_get_migration_equivalence
    层级: 单元
  假设 registry 含内建与扩展工具
  当 调用迁移后的 get
  那么 返回 Option<Arc<dyn Tool>> 且查找语义与迁移前一致

<!-- 收编子规则: doc-npx-suggestion — npx 文档建议 -->

场景: 样例模板含 @latest 建议
  测试:
    过滤: test_example_mcp_section_advises_against_latest
    层级: 单元
  假设 模板样例含 MCP server 声明段
  当 读取 shadow.toml.example 的 MCP 段
  那么 注释包含 @latest 后缀与 registry 查询成本提示
  并且 字节镜像守卫 test_shadow_toml_example_is_byte_mirror_of_sample 通过

场景: 分段与聚合接线形态同源
  测试:
    过滤: test_guard_wire_mcp_split_single_source
    层级: 集成
  假设 run.rs 同时存在 interactive 分段形态与 run/rpc/serve 聚合形态的 wire_mcp_into_registry 调用
  当 扫描两形态的调用链
  那么 两者消费同一握手与注册实现
  并且 聚合形态按声明序注册（与分段形态零漂移）

<!-- 收编子规则: catalog-cache — 磁盘目录缓存与 T0 完整表 -->

场景: 目录命中时首请求工具表完整且无通知
  测试:
    过滤: test_catalog_hit_full_table_at_t0_and_silent_landing
    层级: 集成
  假设 一个 server 的目录缓存已存在且指纹匹配
  当 interactive 会话启动并立即检查 registry
  那么 该 server 的工具已在 registry 中（占位形态）
  并且 首请求的 wire 工具表包含它们（前缀从 T0 完整）
  并且 握手落地后 schema 字节零变化且 timeline 无 ready 通知

场景: 占位工具在握手前调用返回不可达
  测试:
    过滤: test_reserved_tool_reports_unreachable_before_landing
    层级: 集成
  假设 占位工具已注册但握手尚未完成
  当 调用该工具
  那么 返回 server 不可达执行错误（非 panic）
  并且 错误文本含 server 名与 handshake 字样

场景: 指纹失效降级为迟到注册
  测试:
    过滤: test_fingerprint_mismatch_degrades_to_late_landing
    层级: 集成
  假设 目录缓存存在但声明指纹已变化（配置被编辑）
  当 会话启动
  那么 目录不被读取（registry 无该 server 工具）
  并且 握手成功后经迟到注册路径进表（schema_memo 被清）
  并且 新目录随握手落盘

场景: 握手失败保留表位
  测试:
    过滤: test_handshake_failure_keeps_catalog_tools_in_table
    层级: 单元
  假设 目录命中且工具已 T0 注册，但该 server 握手失败
  当 会话继续
  那么 该 server 工具仍在 wire 工具表中（前缀不变）
  并且 timeline 出现该 server 的 failed 通知

场景: 握手成功刷新目录条目
  测试:
    过滤: test_handshake_success_persists_catalog
    层级: 集成
  假设 一个 server 握手成功并列出工具
  当 接线完成
  那么 目录条目按声明指纹落盘
  并且 下次启动同指纹可读取

场景: 目录条目按声明指纹寻址且不因同名清洗碰撞
  测试:
    过滤: test_catalog_entries_fingerprint_addressed_no_collision
    层级: 集成
    替身: mock stdio MCP server
  假设 两个声明名清洗后同文件名（如 a/b 与 a_b）的 server 先后握手
  当 各自落盘目录条目
  那么 条目文件按声明指纹寻址（`<fingerprint>.json`），两个条目文件独立存在互不覆盖
  并且 各自 load 按声明指纹读回自己的工具集

场景: 空工具表握手收敛删除旧条目
  测试:
    过滤: test_empty_toolset_handshake_removes_stale_catalog
    层级: 集成
  假设 一个 server 的目录条目存在（旧工具非空）
  当 该 server 升级后握手成功且 tools/list 返回空表
  那么 旧目录条目被删除
  并且 下次启动不再经目录读到旧工具（降级迟到注册）

场景: 目录命中但服务器工具集已变时重建（2026-09-27 新增）
  测试:
    过滤: test_catalog_hit_with_changed_toolset_rebuilds
    层级: 集成
  假设 目录条目携工具集 [a, b] 且同声明指纹的服务器本次广告 [b, c]
  当 reserved 落地执行握手后核对
  那么 会话工具表为 [b, c]（陈旧 a 卸载、新增 c 注册）
  并且 发生 toolset_changed_rebuild（前缀变化=用户可见纠正）
  并且 timeline 出现点名该 server 工具集变化的 notice
  并且 目录条目刷新为 [b, c]
  [2026-09-28 评审修订] 对比基准=落地集合+定义字节（2026-09-27 决策行的
  「名字集合对比」由本修订接替）；notice 子句的文本单源与点名见证见
  下方工具集变化 notice 场景

场景: 不可落地工具名不触发每会话重建（2026-09-28 评审新增）
  测试:
    过滤: test_catalog_hit_with_unlandable_name_stays_put
    层级: 集成
  假设 目录条目携一个恒被 077 守卫拒绝的名（撞内建）与一个字节忠实的可落地工具
  当 reserved 落地执行握手后核对
  那么 判定为一致（toolset_changed=false，零重建零修正 notice）
  并且 reserved 槽原样保持连接、内建槽原样在位
  并且 不产生任何落地告警

场景: 同名工具定义漂移触发重建（2026-09-28 评审新增）
  测试:
    过滤: test_catalog_hit_with_drifted_definition_rebuilds
    层级: 集成
  假设 目录条目与本次广告的工具同名但 description 已漂移
  当 reserved 落地执行握手后核对
  那么 判定为 toolset_changed（会话表按新定义重建）
  并且 会话表内该工具的 description 不再是目录陈旧字节

场景: 工具集变化 notice 点名单源（2026-09-28 评审新增）
  测试:
    包: shadow-cli
    过滤: test_late_registration_notice_text_shape
    层级: 单元
  当 wiring 臂对 toolset_changed 报告渲染修正 notice
  那么 notice 文本由单源 helper 产出且逐台点名
  并且 仅 toolset_changed 服务器出现（一致落地零修正 notice）

场景: store 回收同名异指纹孤儿条目（2026-09-27 新增）
  测试:
    过滤: test_catalog_store_collects_orphan_fingerprints
    层级: 集成
  假设 同一 server 的声明编辑前后为两个指纹且旧指纹条目已在盘
  当 新指纹握手成功并 store
  那么 盘上仅存新指纹条目（旧指纹孤儿被回收）
  并且 list 面该 server 只出现一条

场景: 声明指纹 golden 稳定守卫（2026-09-27 新增）
  测试:
    过滤: test_catalog_fingerprint_golden_stable
    层级: 单元
  假设 固定声明（name/argv/env/url/trusted 全字面量）
  当 计算声明指纹
  那么 指纹等于 golden 常量（SHA-256 截断 16 hex；换哈希方案必须自觉破此守卫并修订决策）

<!-- 收编子规则: mcp-cli — 未启动预接线命令面 -->

场景: add 握手成功后写配置与目录
  测试:
    过滤: test_mcp_add_handshakes_catalogs_then_writes
    层级: 集成
  假设 一个 mock stdio server 已就绪
  当 shadow mcp add <name> --env K=V -- <argv> 执行
  那么 目录条目按指纹落盘且声明写入配置层
  并且 写入的 shadow.toml 可被 ConfigLoader 原样解析（合法 TOML）
  并且 stdout 报告工具数量
  并且 下次会话启动 T0 即含该 server 工具

场景: add 握手失败则声明不落盘
  测试:
    过滤: test_mcp_add_failure_keeps_declaration_out
    层级: 集成
  假设 目标端口无监听
  当 shadow mcp add <name> --url <dead> 执行
  那么 退出码非 0 且配置层无该声明
  并且 stderr 报告传输类错误（含 kind 与 message，非静默退出）

场景: add 拒绝重复声明且在握手前发现
  测试:
    过滤: test_mcp_add_rejects_duplicate_before_handshake
    层级: 集成
  假设 配置层已有同名 [mcp.servers.<name>] 段
  当 shadow mcp add <name> ... 执行
  那么 以重复声明错误退出（退出码 2）
  并且 不发生握手、不产生目录条目

场景: add 写入的声明 env 元素为合法 TOML 字符串
  测试:
    过滤: test_mcp_add_declaration_env_toml_roundtrip
    层级: 集成
  假设 已声明环境变量对 "API_KEY=abc" 与可用目标 server
  当 add 命令带该 --env 对执行成功
  当 重新加载该配置文件
  那么 env 解析为 ["API_KEY=abc"]（整元素引号包裹）
  并且 不出现非法 TOML 解析错误

场景: refresh 重握手并刷新条目
  测试:
    过滤: test_mcp_refresh_rehandshakes_and_updates
    层级: 集成
  假设 一个已声明的 server 目录条目已过期
  当 shadow mcp refresh <name> 执行
  那么 条目按新握手结果重写
  并且 失败时删除条目（下会话降级迟到注册）

场景: refresh 未知名字报错但部分失败不吞掉健康 server
  测试:
    过滤: test_mcp_refresh_unknown_name_and_per_server_isolation
    层级: 集成
  假设 声明含 docs 与 web 两台且目录含未知名 ghost 的刷新请求
  当 shadow mcp refresh ghost 执行
  那么 报 no such declared server 且退出码 1
  当 shadow mcp refresh（全量）执行且 web 握手失败
  那么 docs 条目仍被刷新（健康 server 不被个别失败拖累）
  并且 web 报失败并删除其条目

场景: list 与 remove 维护目录
  测试:
    过滤: test_mcp_list_and_remove_faces
    层级: 集成
  假设 目录含若干条目
  当 shadow mcp list 执行
  那么 逐条报告 server 名与工具数
  当 shadow mcp remove <name> 执行
  那么 该条目删除且 list 不再显示

<!-- 收编子规则: regression-guards — 结构守卫 -->

场景: 接线并发原语与上限守卫
  测试:
    过滤: test_guard_mcp_wiring_concurrency_limited
    层级: 集成
  假设 生产源码处于当前形态
  当 扫描 wiring.rs 的并发原语
  那么 存在 Semaphore 且常量值为 4
  并且 不存在逐 server 串行 await 的接线循环（分段聚合形态除外）

场景: 注册决策留在事件循环臂守卫
  测试:
    过滤: test_guard_mcp_registration_runs_in_event_loop_arm
    层级: 集成
  假设 interactive.rs 处于当前形态
  当 扫描后台任务与 wiring 臂
  那么 register_mcp_tools 与 toolset_changed_rebuild 的调用点位于事件循环 wiring 臂内
  并且 后台任务源码不含这两个调用

场景: 家目录解析单源守卫（2026-09-27 新增）
  测试:
    过滤: test_home_dir_resolution_single_source
    层级: 守卫
  假设 生产源码处于当前形态
  当 守卫扫描 shadow-mcp 非测试源码
  那么 不存在本地家目录解析（HOME/USERPROFILE 环境读取）
  并且 catalog_dir 消费 shadow-protocol 单源

<!-- 来源: shadow-226-mcp-client-capabilities -->
### Rule: reverse-dispatch — 三传输反向请求分发

场景: stdio 反向请求获应答（critical）
  标签: critical
  测试:
    包: shadow-mcp
    过滤: test_stdio_roots_list_answered
    层级: 集成
  假设 一个 stdio MCP server 在客户端发起 tools/list 期间发送 roots/list 反向请求
  当 客户端后台读循环收到该反向请求
  那么 server 收到携带 roots 结果的响应帧
  并且 客户端仍正确收到自己的 tools/list 响应

场景: streamable HTTP 反向请求获应答
  测试:
    包: shadow-mcp
    过滤: test_http_roots_list_answered
    层级: 集成
  假设 一个 streamable HTTP MCP server 在 POST 响应体内嵌 roots/list 反向请求帧后回送在途响应帧
  当 客户端路由该响应体各帧
  那么 server 收到携带 roots 结果的响应帧（POST 写回）
  并且 在途请求照常收到自己的响应

场景: SSE 反向请求获应答
  测试:
    包: shadow-mcp
    过滤: test_sse_roots_list_answered
    层级: 集成
  假设 一个 SSE MCP server 在事件流上发送 roots/list 反向请求
  当 客户端后台读循环收到该反向请求
  那么 server 在 message endpoint 收到携带 roots 结果的响应帧

场景: 未知反向方法应答 -32601
  测试:
    包: shadow-mcp
    过滤: test_unknown_server_request_method_not_found
    层级: 集成
  假设 一个 MCP server 发送客户端未注册方法的反向请求
  当 客户端后台读循环收到该反向请求
  那么 server 收到错误码 -32601 的错误响应

场景: 反向请求与 pending 响应交错不串线
  测试:
    包: shadow-mcp
    过滤: test_server_request_interleave_keeps_id_matching
    层级: 集成
  假设 客户端有一个等待响应的在途请求且 server 先发送反向请求再发送在途响应
  当 后台读循环依次处理两帧
  那么 在途请求按 id 匹配收到自己的响应
  并且 反向请求独立获得应答

场景: 读循环死亡后请求快速失败
  测试:
    包: shadow-mcp
    过滤: test_stdio_request_after_read_loop_death_fails_fast
    层级: 集成
  假设 server 在握手后发出超长行使读循环死亡而子进程仍存活
  当 客户端在此之后发起请求
  那么 请求立即以闭锁错误失败而不等满超时

场景: 非数值 id 反向请求获应答
  测试:
    包: shadow-mcp
    过滤: test_stdio_roots_list_string_id_answered
    层级: 集成
  假设 server 发送携带字符串 id 的 roots/list 反向请求
  当 客户端后台读循环收到该帧
  那么 server 收到以同一字符串 id 为键的 roots 结果响应帧

场景: 反向应答停摆不迟滞在途响应
  测试:
    包: shadow-mcp
    过滤: test_http_answer_post_stall_does_not_delay_response
    层级: 集成
  假设 streamable HTTP server 在 POST 响应体内嵌 roots/list 后对应答 POST 永不应答
  当 客户端路由该响应体
  那么 在途请求仍按期收到自己的响应（分发应答在独立任务执行）

场景: 应答响应体帧回路由
  测试:
    包: shadow-mcp
    过滤: test_http_answer_body_frames_routed
    层级: 集成
  假设 server 对客户端的反向应答 POST 回以携带第二帧 server→client 请求的响应体
  当 客户端处理该应答响应体
  那么 第二帧同样获得应答（深度帽内回同一路由）

<!-- 来源: shadow-226-mcp-client-capabilities -->
### Rule: roots — 能力广告与应答内容

场景: initialize 广告 roots 能力
  测试:
    包: shadow-mcp
    过滤: test_initialize_advertises_roots_capability
    层级: 集成
  当 客户端发起 initialize
  那么 请求 params 的 capabilities 含 roots
  并且 roots 广告带 listChanged=false

场景: roots/list 应答 cwd 的 file:// URI
  测试:
    包: shadow-mcp
    过滤: test_roots_list_answers_cwd_file_uri
    层级: 集成
  当 server 发送 roots/list 反向请求
  那么 响应结果含且仅含进程 cwd 的 file:// URI

场景: roots URI 百分号编码特殊字符
  测试:
    包: shadow-mcp
    过滤: test_roots_uri_percent_encodes_special_characters
    层级: 单元
  假设 进程 cwd 含空格或非 ASCII 字符
  当 构建 roots/list 应答
  那么 URI 为合法 file:// 形（路径段百分号编码，Windows 为 file:///C:/... 形）

<!-- 来源: shadow-226-mcp-client-capabilities -->
### Rule: resources — 模型面双工具

场景: ListMcpResourcesTool 跨 server 列举（critical）
  标签: critical
  测试:
    包: shadow-mcp
    过滤: test_list_mcp_resources_lists_all_servers
    层级: 集成
  假设 两个已连 server 各自广告 resources 能力并经客户端方法 resources/list 返回资源
  当 调用 ListMcpResourcesTool 且不带 server 入参
  那么 输出含两个 server 的资源条目且每条标注来源 server

场景: ListMcpResourcesTool 按 server 过滤
  测试:
    包: shadow-mcp
    过滤: test_list_mcp_resources_filters_by_server
    层级: 集成
  当 调用 ListMcpResourcesTool 且 server 入参指向其中一个 server
  那么 输出仅含该 server 的资源条目

场景: ReadMcpResourceTool 读文本资源（critical）
  标签: critical
  测试:
    包: shadow-mcp
    过滤: test_read_mcp_resource_returns_text
    层级: 集成
  假设 一个 server 经客户端方法 resources/read 返回 text 内容
  当 调用 ReadMcpResourceTool 传入该 server 与 uri
  那么 输出含该文本内容

场景: ReadMcpResourceTool 的 blob 落盘返路径
  测试:
    包: shadow-mcp
    过滤: test_read_mcp_resource_blob_persisted
    层级: 集成
  假设 一个 server 经 resources/read 返回 base64 blob 内容
  当 调用 ReadMcpResourceTool
  那么 blob 解码写入临时文件且输出为该文件路径
  并且 文件字节与解码后内容一致

场景: server 无 resources 能力时调用被拒
  测试:
    包: shadow-mcp
    过滤: test_read_mcp_resource_capability_gated
    层级: 集成
  假设 一个已连 server 未广告 resources 能力
  当 调用 ReadMcpResourceTool 指向该 server
  那么 返回能力缺失错误且不发 resources/read 请求

场景: ReadMcpResourceTool 未知 server 报错
  测试:
    包: shadow-mcp
    过滤: test_read_mcp_resource_unknown_server_errors
    层级: 集成
  当 调用 ReadMcpResourceTool 传入未配置的 server 名
  那么 返回错误且消息列出可用 server 名

场景: 资源内容过清洗
  测试:
    包: shadow-mcp
    过滤: test_resource_content_sanitized
    层级: 单元
  假设 一个 server 返回含不可见字符的文本资源内容
  当 ReadMcpResourceTool 结果注入模型上下文
  那么 内容经 sanitize_for_model_context 清洗并以数据边界包裹

场景: 分页 server 全量列举
  测试:
    包: shadow-mcp
    过滤: test_list_mcp_resources_follows_pagination
    层级: 集成
  假设 一个 server 的 resources/list 分页返回（首页带 nextCursor）
  当 调用 ListMcpResourcesTool
  那么 输出含全部页的资源条目（跟随 nextCursor 取尽）

场景: blob 超帽具名拒绝
  测试:
    包: shadow-mcp
    过滤: test_persist_blob_refuses_oversize
    层级: 单元
  假设 一个 blob 解码后超过落盘字节帽
  当 调用 ReadMcpResourceTool
  那么 不落盘且输出具名拒绝（字节计数与帽值）

<!-- 来源: shadow-226-mcp-client-capabilities -->
### Rule: prompts — 斜杠命令

场景: prompts 注册为 mcp 斜杠命令（critical）
  标签: critical
  测试:
    包: shadow-commands
    过滤: test_prompts_register_as_mcp_commands
    层级: 集成
  假设 一个已连 server 广告 prompts 能力且 prompts/list 返回两个 prompt
  当 wiring 注册阶段完成
  那么 dispatcher 含 `mcp__<server>__<prompt>` 命名形态的两条命令且可被补全列举

场景: server 无 prompts 能力零注册
  测试:
    包: shadow-mcp
    过滤: test_prompts_capability_gated_no_commands
    层级: 集成
  假设 一个已连 server 未广告 prompts 能力
  当 wiring 注册阶段完成
  那么 该 server 零 prompt 命令注册

场景: prompts 列举失败降级并告警不停摆工具
  测试:
    包: shadow-mcp
    过滤: test_prompts_listing_failure_warns_and_keeps_tools
    层级: 集成
  假设 一个广告 prompts 能力的 server 其 prompts/list 挂起不答
  当 wiring 握手窗口结束
  那么 该 server 工具照常接线（零 prompt 命令）且出列举失败 warning

场景: 分页 prompts 全量注册
  测试:
    包: shadow-mcp
    过滤: test_paged_prompts_register
    层级: 集成
  假设 一个 server 的 prompts/list 分页返回（首页带 nextCursor）
  当 wiring 注册阶段完成
  那么 全部页的 prompt 都注册为斜杠命令

场景: 资源工具撞名出诊断
  测试:
    包: shadow-mcp
    过滤: test_resource_tool_name_collision_warns
    层级: 集成
  假设 注册表已有同名工具占位
  当 wiring 落地资源双工具
  那么 拒收结果出 wiring warning 而非静默

场景: 命令参数空格切分按位 zip
  测试:
    包: shadow-commands
    过滤: test_prompt_args_zipped_positionally
    层级: 单元
  假设 一个 prompt 声明两个 arguments
  当 用户以两个空格分隔参数调用该命令
  那么 prompts/get 请求的 arguments 按声明位次逐位对应

场景: 命令携带 description 与 required 旗标
  测试:
    包: shadow-commands
    过滤: test_prompt_command_carries_description_and_required
    层级: 单元
  假设 server 广告的 prompt 带 description 与 required 参数声明
  当 wiring 注册与补全列举
  那么 补全条目携带 description 且命令节点携带 required 旗标

场景: 命令展开消息注入会话
  测试:
    包: shadow-cli
    过滤: test_prompt_command_expansion_lands_in_session_jsonl_pty
    层级: 集成
  假设 一个已注册 prompt 命令且其 prompts/get 返回用户角色消息
  当 用户在 TUI 调用该命令
  那么 展开消息作为该回合用户输入进入请求与会话 JSONL

场景: 空展开不驱动回合
  测试:
    包: shadow-cli
    过滤: test_prompt_expansion_empty_content_notices
    层级: 集成
  假设 一个 prompt 的 prompts/get 返回空消息列表
  当 用户在 TUI 调用该命令
  那么 不驱动回合且出 no content 提示

场景: 缺必填参数本地拒
  测试:
    包: shadow-cli
    过滤: test_prompt_expansion_missing_required_arg_refuses
    层级: 集成
  假设 一个 prompt 声明 required 参数
  当 用户不提供该参数调用命令
  那么 本地出 usage 提示且不发 prompts/get 请求

场景: 命令名碰撞跳过并提示
  测试:
    包: shadow-cli
    过滤: test_prompt_command_collision_skips_with_notice
    层级: 单元
  假设 dispatcher 已有同名命令（用户自定义或先注册 prompt）
  当 landing 注册后到 server 的 prompt 命令
  那么 新命令跳过且出碰撞提示（先注册者胜）

场景: prompt 内容过清洗
  测试:
    包: shadow-cli
    过滤: test_prompt_content_sanitized
    层级: 单元
  假设 一个 prompt 的消息内容含不可见字符
  当 命令展开注入会话
  那么 内容经 sanitize_for_model_context 清洗

<!-- 来源: REQ-SHADOW-040-MCP -->
### Rule: mcp-env-vault-reference — mcp env/header 的 vault 引用

场景: stdio env 引用装配解析
  测试:
    过滤: test_mcp_env_vault_reference_resolved_at_wiring
    层级: 单元
    包: shadow-cli
  假设 服务器 env 值为 vault 引用且解析器含该条目
  当 wiring 装配 McpServerConfig 并 spawn
  Then 子进程环境变量持解析值（输出：探针服务器回显变量名存在）

场景: http header 引用出站携带
  测试:
    过滤: test_mcp_http_header_vault_reference_sent
    层级: 单元
    包: shadow-mcp
  假设 http 服务器声明 Authorization header 为 vault 引用
  当 向 mock http 服务器发起 initialize
  Then 请求携带解析值且 mock 断言头值正确（输出：出站头可断言）

场景: 未知名引用拒绝接入
  测试:
    过滤: test_mcp_unknown_vault_reference_rejects_server
    层级: 单元
    包: shadow-cli
  假设 某 header 引用未知名
  当 wiring 装配
  Then 该服务器以含引用名错误拒绝接入、其余服务器不受影响（输出：错误行点名引用）

场景: 非引用 env 逐字节不变
  测试:
    过滤: test_mcp_non_reference_env_unchanged
    层级: 单元
    包: shadow-cli
  假设 服务器 env 值为普通字符串
  当 spawn
  Then 注入值与配置逐字节相等（输出：回归面零扰动）

<!-- 来源: REQ-SHADOW-042-MCP -->
### Rule: config-var-expansion — 配置变量展开

场景: env 值展开（critical）
  标签: critical
  测试:
    过滤: test_mcp_config_env_expands_variables
    层级: 单元
  假设 进程 env 有 PROBE_TOKEN 且 server env 配 `API_KEY=${PROBE_TOKEN}`
  当 server 配置解析展开
  那么 env 值为 PROBE_TOKEN 实值

场景: 默认值语法
  测试:
    过滤: test_mcp_config_expand_default_syntax
    层级: 单元
  假设 进程 env 无 MISSING_VAR 且配置含 `${MISSING_VAR:-fallback}`
  当 展开执行
  那么 产物为 fallback 且不报错

场景: 缺失变量收集报错
  测试:
    过滤: test_mcp_config_missing_variable_reported
    层级: 单元
  假设 配置含 `${ABSENT_VAR_A}` 与 `${ABSENT_VAR_B}` 且两者均无默认值
  当 展开执行
  那么 返回错误且错误信息同时含两个变量名

场景: url 与 headers 展开
  测试:
    过滤: test_mcp_config_url_headers_expand
    层级: 单元
  假设 http server 配置 url 与 headers 值含 `${PROBE_HOST}` 与 `${PROBE_TOKEN}`
  当 展开执行
  那么 url 与各 header 值替换为实值

场景: vault 引用出进程前解析
  测试:
    过滤: test_resolve_secret_text_single_classification_point
    层级: 单元
  假设 vault 库存有目标键且 server env 配 `SECRET=vault://probe/key`
  当 server spawn 前的解析面执行
  那么 子进程收到解析值；该值不出现在任何诊断/日志面

场景: 无变量配置直传回归
  测试:
    过滤: test_mcp_plain_config_rides_through_untouched
    层级: 单元
  假设 server 配置各值均不含 `${` 形式
  当 展开执行
  那么 全部值逐字节不变（040 直传语义零扰动）
