spec: capability
name: "shadow-mcp"
tags: [capability]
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
