spec: capability
name: "shadow-protocol"
tags: [capability]
satisfies: [REQ-SHADOW-017-PROTO, REQ-SHADOW-041-PROTOCOL, REQ-SHADOW-043-PROTOCOL, REQ-SHADOW-047-PROTOCOL]
---

## 意图

事件契约与会话 JSONL wire schema 的长寿命行为真相库（M2 建约；规则自 022 等 promote 累积）。

## 完成条件

<!-- 来源: shadow-022-sdk -->
### Rule: wire-single-source — wire 单源

场景: 方法词表单源
  测试:
    过滤: test_rpc_method_table_matches_vocabulary
    层级: 单元
  假设 shadow-protocol 词表携带方法与传输面标注
  当 SDK 参考面对照词表自查
  那么 实现集恰为 Shared 面且 RpcOnly 方法一律 `-32000` 拒绝

场景: 批内无 method 元素 parse error
  测试:
    过滤: test_batch_methodless_element_answers_parse_error
    层级: 单元
  假设 批请求含缺 `method` 的元素
  当 两面参考 dispatch 应答
  那么 该元素得元素级 `-32700` parse error（码向 doc 收敛单点在 `rpc::respond`）

场景: 中断标记构造器单源
  测试:
    过滤: test_interrupt_marker_event_shape
    层级: 单元
  假设 取消中断标记为协议级合成事件
  当 shadow-protocol 单源构造器产出事件
  那么 事件为真 `Event` 形状（`type:"error"` + `interrupted`）且合成 `seq`/`turn_id` 语义成文于构造器 doc

<!-- 来源: shadow-049-m1r4-redaction-audit -->
### Rule: sensitive-keys-coverage — 敏感键覆盖完整

场景: 常见凭据拼写被脱敏（critical）
  标签: critical
  测试:
    过滤: test_common_credential_spellings_redacted
    层级: 单元
  假设 输入 JSON 含 `access_token`/`auth_token`/`client_secret`/`private_key`/`secret_key`/`authorization`/
  `cookie`/`bearer`/`api-key`/`x-api-key` 各键
  当 经 redact_tree
  那么 所有值被替换为 `REDACTED`

<!-- 来源: shadow-049-m1r4-redaction-audit -->
### Rule: export-projection-sanitized — 导出与审计脱敏一致

场景: 导出 UserPrompt 文本被脱敏（critical）
  标签: critical
  测试:
    过滤: test_export_redacts_user_prompt_text
    层级: 集成
  假设 会话含 UserPrompt 文本 `my api key is sk-abc123`
  当 `SessionStore::export`
  那么 导出 JSONL 中该文本经脱敏，不出现 `sk-abc123` 明文

场景: PermissionDenied.reason 被脱敏
  测试:
    过滤: test_permission_denied_reason_sanitized
    层级: 集成
  假设 deny reason 含 `api_key=sk-live-xyz`
  当 audit project 生成 summary
  那么 summary 中该凭据被脱敏

场景: BashExec 导出 command 清洗且 output 清空（2026-09-28 RO-1 修订新增）
  测试:
    过滤: test_export_redacts_bash_exec_output
    层级: 单元
  假设 会话含 `BashExec` 事件（command 内嵌凭据、output 为捕获的命令输出全文）
  当 `SessionStore::export`
  那么 导出中 command 凭据形串被脱敏且 output 为空串，命令输出全文不进入导出

场景: 注入/审批/钩子三族导出文本被清洗（2026-09-28 RO-1 修订新增）
  测试:
    过滤: test_export_redacts_hook_and_permission_text_families
    层级: 单元
  假设 会话分别含 `HookContextInjected`（content 内嵌凭据）、
  `PermissionRequest`（text 内嵌凭据）、`HookFailed`（reason 内嵌凭据）事件
  当 `SessionStore::export`
  那么 三族文本字段在导出中均被脱敏，无凭据明文

场景: 每个审计族都有 export 行为见证案（2026-09-28 bff91a2 复审 F-2 修订：
  原表对齐守卫退役——编译期穷尽下名称对照恒真，改为族集合 ⊆ 行为覆盖集断言）
  测试:
    过滤: test_export_covers_every_audit_family
    层级: 单元
  假设 `is_audit_event` 收录的审计族清单（源扫描提取）
  当 对照行为覆盖集 `audit_family_cases`（每族一个代表事件）
  那么 每个审计族都有行为见证案（新收录族不进表即红）

场景: 全部审计族的真实 export 行为（2026-09-28 bff91a2 复审 F-2 修订新增）
  测试:
    过滤: test_export_audit_family_redaction_shapes
    层级: 单元
  假设 每个审计族各构造一个代表事件（自由文本族内嵌凭据标记）
  当 `SessionStore::export` 全量导出
  那么 自由文本族凭据标记不落盘、identifier-only 族标识原样在场
  （透传臂配自由文本族、清洗缺口、字段静默丢弃均在此变红）

<!-- 来源: shadow-049-m1r4-redaction-audit -->
### Rule: sanitize-no-over-no-under — sanitize 匹配精确

场景: 带空格键值对被脱敏（critical）
  标签: critical
  测试:
    过滤: test_sanitize_matches_spaced_key_value
    层级: 单元
  当 文本含 `api_key = sk-live-abcdef`、`"api_key": "sk-..."`、`Authorization: Bearer sk-...`
  那么 凭据部分被脱敏

场景: 普通词不被误伤
  测试:
    过滤: test_sanitize_no_false_positive_on_substring
    层级: 单元
  当 文本含 `monkey=banana`、`turnkey=value`、`hockey=stick`
  那么 文本不被过度脱敏（保持原样）

<!-- 来源: shadow-049-m1r4-redaction-audit -->
### Rule: audit-projection-single-source — 投影集合单源

场景: audit 与 rollout 投影一致（critical）
  标签: critical
  测试:
    过滤: test_audit_rollout_projection_same_set
    层级: 集成
  当 以同一 EventKind 集合分别经 audit 与 rollout 的 `is_audit_event` 谓词
  那么 两个谓词结果完全一致（来自同一单源，含 error 不含 tool_result）

<!-- 来源: shadow-081-m2-http-single-source -->
### Rule: single-http-source — 手写 HTTP 客户端有且仅有一份

场景: 三消费方均无手写 HTTP 解析（critical）
  标签: critical
  测试:
    过滤: test_single_http_client_source
    层级: 单元
  当 守卫扫描 mcp transport.rs、hooks http.rs、lua stdlib http.rs
  那么 三者均不含 connect+read_to_end+按 `\r\n\r\n` 切分的自建解析（全部经由单源模块）

场景: 单源解析 chunked 与状态码（critical）
  标签: critical
  测试:
    过滤: test_minimal_http_parses_chunked_and_status
    层级: 单元
  假设 字节流为 chunked 404 响应与 chunked 200 JSON 响应
  当 `parse_http_response` 解析
  那么 状态码正确上浮（404 可判错）、chunked body 正确重组（200 可解析 JSON）

场景: 定界优先序 chunked > Content-Length > 读到关闭（负例）
  测试:
    过滤: test_minimal_http_delimiting_precedence
    层级: 单元
  假设 同一响应同时携带 `Transfer-Encoding: chunked` 与误导性 `Content-Length`
  当 `parse_http_response` 解析
  那么 按 chunked 重组（优先序生效，不按 Content-Length 截断出损坏 body）
  并且 无两者时读到流关闭（fallback 链完整）

场景: 单源读取封顶（负例）
  测试:
    过滤: test_minimal_http_body_bounded
    层级: 单元
  假设 server 无限涓流 body
  当 读取超过 `MAX_BODY_BYTES`
  那么 返回封顶错误（有界缓冲，三消费方同享此界）

场景: hooks http 行为不回归（负例）
  测试:
    过滤: test_http_hook_kind_label
    层级: 单元
  当 `test_hook_http_kind_label` 用例运行
  那么 通过（对外 HttpResponse 面不变）

场景: 三 crate 依赖面零新增（负例，reqwest 不引入）
  测试:
    过滤: test_http_consumers_no_new_dependencies
    层级: 单元
  当 检查 mcp/hooks/lua 三 crate 的 Cargo.toml 依赖表
  那么 均无 reqwest 或任何新增第三方依赖（零重依赖红线，收敛手写副本而非换库）

场景: 结构守卫封死第四份手写（负例）
  测试:
    过滤: test_single_http_client_source
    层级: 单元
  当 `test_single_http_client_source` 守卫在三消费方任一文件重新引入手写解析时运行
  那么 守卫失败（read_to_end + split_once("\r\n\r\n") 组合被拒绝，含未来新代码）

场景: TLS 信任面单源守卫封死第二套信任面（负例，第五轮修订）
  测试:
    过滤: test_tls_trust_face_single_source
    层级: 单元
  当 `test_tls_trust_face_single_source` 守卫在三消费方任一文件重新自建
    RootCertStore 或 ClientConfig 时运行
  那么 守卫失败（信任面必须取 shadow_protocol::http::tls_client_config 单源）

场景: lua stdlib http 行为不回归（负例）
  测试:
    过滤: test_all_stdlib_modules_available
    层级: 单元
  当 lua stdlib 模块面用例运行（http 模块改走单源后）
  那么 `test_all_stdlib_modules_available` 通过
  并且 `shadow.http` 对外面（`get_text` 超时参数化）与沙箱超时约束不变

<!-- 来源: shadow-081-m2-http-single-source -->
### Rule: https-and-lua-surface — TLS 解禁与 Lua 全参数面（第三轮修订）

场景: https 请求经 rustls 成功返回（critical）
  标签: critical
  测试:
    过滤: test_https_request_round_trip
    层级: 单元
  假设 本地 TLS 回环 server（自签 CA 注入根 store）
  当 单源 `request("GET", "https://...")` 执行
  那么 握手成功、状态码与 body 正确返回（与明文路径同一解析与 16MB 封顶）

场景: https 无显式端口默认 443
  测试:
    过滤: test_parse_url_https_default_port
    层级: 单元
  当 `parse_url("https://host/x")` 解析
  那么 端口为 443；`https://host:80/x` 保持 80；`http://host/x` 仍为 80

场景: 非 http(s) scheme 被拒
  测试:
    过滤: test_parse_url_rejects_other_schemes
    层级: 单元
  当 `parse_url("ftp://host/x")` 等解析
  那么 报错命名仅支持的 scheme 族（only http:// and https://）

场景: 脚本可发 POST 带 body 与 headers
  测试:
    过滤: test_shadow_http_post_with_body_and_headers
    层级: 单元
  当 Lua 侧 `shadow.http.post(url, body, {["X-Tag"]="t"})` 与
    `shadow.http.request("PUT", url, body)` 调用
  那么 单源收到对应 method/body/header（对齐 PRD §8.2 全参数承诺）

场景: 脚本重名帧键被具名拒绝
  测试:
    过滤: test_shadow_http_forbidden_headers_rejected
    层级: 单元
  当 headers 表含 Host / Content-Length / Connection 任一键
  那么 调用即报错点名该键（不落到线上冲突）

场景: 调用方头控制字符具名拒绝而自管键静默派生（2026-09-22 评审修订）
  测试:
    过滤: test_request_header_control_chars_named_rejected
    层级: 单元
  假设 回环 server 与值含 CRLF 的调用方头
  当 单源 request 以该头发起
  那么 返回具名 Err 点名控制字符（不上线、不静默吞、不转义）
  并且 携带重复 Connection 头的请求正常完成（自管帧键静默派生契约不变）

<!-- 来源: shadow-081-m2-http-single-source -->
### Rule: sse-tls-dial — SSE 传输的 TLS 拨号（第四轮修订，第五轮修订收紧）

场景: SSE 对明文 listener 冒充的 https 端点在自身 TLS 栈内失败（critical）
  标签: critical
  测试:
    过滤: test_sse_transport_https_connect_tls
    层级: 单元
  假设 明文 TCP listener 冒充 https 端点
  当 `SseTransport::connect("https://127.0.0.1:<port>/sse")` 执行
  那么 连接在其自身 TLS 栈内失败且报错以 tls handshake / server name 名义命名
    （明文 GET 写入 443 的旧路径被关闭）

场景: SSE over TLS 全链路正向（critical）
  标签: critical
  测试:
    过滤: test_sse_transport_https_round_trip_tls
    层级: 单元
  假设 本地 TLS 回环 server（测试专用自签证书经 cfg(test) 根注入）提供 endpoint 事件
  当 `SseTransport::connect("https://127.0.0.1:<port>/sse")` 执行
  那么 TLS 握手先行、endpoint 事件经解密流读取、message_url 解析为 https
    （明文 GET 到 443 的路径被关闭）

场景: SSE reader 泛化承载明文与 TLS 双流
  测试:
    过滤: test_sse_reader_accepts_plain_and_tls_streams
    层级: 单元
  当 read_endpoint_event 以泛型 AsyncRead 面被编译
  那么 明文 TcpStream 与 tokio-rustls TlsStream 同样可用（签名不再锁死 TcpStream）

场景: https 会话遇绝对 http endpoint 拒绝明文降级（2026-09-27 新增）
  测试:
    过滤: test_sse_absolute_http_endpoint_downgrade_rejected
    层级: 集成
  假设 https SSE 会话（TLS fixture）的 endpoint 事件回绝对 `http://` 端点
  当 客户端连接
  那么 连接以 Transport 错误拒绝且错误文本点名明文降级
  并且 不向该端点发出任何 POST

场景: sse:// 与 sse+tls:// 方言改写不破坏端点
  测试:
    过滤: test_sse_scheme_rewrite_keeps_https_explicit
    层级: 单元
  当 wiring 对 SSE 方言做协议改写
  那么 `sse://host` → `http://host`（明文默认不变）；`sse+tls://host` →
    `https://host`（TLS 永不降级，SSE over TLS 的唯一配置入口）；
    `https://` 直连端点不经改写（声明 streamable HTTP）

<!-- 来源: shadow-082-m2-http-parse-hardening -->
### Rule: http-parse-never-panic — 恶意字节流下解析零 panic

场景: 溢出 chunk size 被错误家族拦截（critical）
  标签: critical
  测试:
    过滤: test_chunked_oversize_size_rejected
    层级: 单元
  假设 chunked 响应的 size 行为 `0xffffffffffffff9c`（`cursor + size` 在 64 位下回绕）
  当 `parse_http_response` 解析
  那么 返回 Err（落入 `malformed chunk size` 或 `chunked body ended mid-chunk` 错误家族）
  并且 进程不 panic（`checked_add` 饱和判定 + 超 16 位十六进制先行拒绝）

<!-- lint-ack: external-io-error-strength — 本场景是 parse_http_response 纯函数的字节注入表驱动测试，无外部 I/O 面 -->
场景: chunk size 边界家族零 panic（critical）
  标签: critical
  测试:
    过滤: test_chunked_size_boundary_family
    层级: 单元
  假设 size 行家族逐行注入:
    | size 行        | 期望     |
    | 0              | 正常终止 |
    | 5              | 正常重组 |
    | ffffffffffffffff | Err   |
    | 10000000000000000 | Err  |
    | 5;name=ext     | 正常重组 |
    | xyz            | Err     |
    | 9（体不足）    | Err     |
  当 `parse_http_response` 逐行解析
  那么 每行要么 body 正确要么 Err，家族级断言零 panic

<!-- 来源: shadow-082-m2-http-parse-hardening -->
### Rule: header-matching-case-insensitive — 头部匹配大小写不敏感单源

场景: 小写与混合大小写 transfer-encoding 仍按 chunked 重组（critical）
  标签: critical
  测试:
    过滤: test_transfer_encoding_case_insensitive
    层级: 单元
  假设 响应头分别为 `transfer-encoding: chunked` 与 `Transfer-Encoding: CHUNKED`（经发小写头名的代理）
  当 `parse_http_response` 经 `header_value_contains` 辅助解析
  那么 两者均按 chunked 重组 body（`eq_ignore_ascii_case` 头名匹配 + token 不敏感包含）
  并且 无 `Content-Length` 时不再把 chunk 尺寸行混入 body

场景: 头部字面前缀匹配封死（负例）
  测试:
    过滤: test_no_case_sensitive_header_prefix_match
    层级: 单元
  当 结构守卫扫描 http.rs 非测试源码
  那么 不含 `starts_with(` + 头名字面量的大小写敏感头匹配（头部判定一律走不敏感匹配）

<!-- 来源: shadow-082-m2-http-parse-hardening -->
### Rule: declared-framing-validated-on-both-close-forms — 声明帧在两种关流形态下都校验（2026-09-22 评审修订）

场景: 明文声明长度截断被拒（critical）
  标签: critical
  测试:
    过滤: test_plaintext_truncation_rejected_on_clean_close
    层级: 单元
  假设 明文 server 声明 Content-Length 1000 实发 5 字节后干净关流
  当 单源 request 读取
  那么 `validate_response_framing` 返回 Err 点名实读与声明的差额
    （截断 body 不再以 Ok 静默放行）

场景: 明文 chunked 无终止块被拒（critical）
  标签: critical
  测试:
    过滤: test_plaintext_truncated_chunked_rejected_on_clean_close
    层级: 单元
  假设 明文 server 发出 `5\r\nhello\r\n` 后无 `0\r\n\r\n` 终止块即关流
  当 单源 request 读取
  那么 `validate_response_framing` 返回 Err 点名 chunked 截断
  并且 read-to-close 家族（无 CL 无 chunked）与完整响应零回归（既有往返场景仍过）

场景: chunked 数据块内同形字节串不充当终止块（2026-09-22 收尾修订）
  测试:
    过滤: test_chunked_terminator_in_data_lookalike_rejected
    层级: 单元
  假设 明文 server 发出负载恰含 `0\r\n\r\n` 的数据块后无真终止块即关流
  当 单源 request 读取
  那么 `chunked_body_terminated` 逐帧游走判不完整并返回 Err 点名 chunked 截断
    （子串搜索的假通过面封死）

<!-- 来源: shadow-082-m2-http-parse-hardening -->
### Rule: host-header-authority — Host 头携带 authority 原样形式

场景: 非默认端口出现在 Host 头（critical）
  标签: critical
  测试:
    过滤: test_host_header_includes_port
    层级: 单元
  假设 回环 server 记录收到的请求头，请求 `http://127.0.0.1:{port}/mcp`
  当 单源 `request` 发出
  那么 server 收到 `Host: 127.0.0.1:{port}`（authority 原样，RFC 9110 §7.2）

场景: authority 家族表驱动断言 host_header 形式（负例）
  测试:
    过滤: test_parse_url_authority_family
    层级: 单元
  假设 authority 家族:
    | 输入 authority | host_header |
    | example.com    | example.com |
    | 127.0.0.1:9090 | 127.0.0.1:9090 |
    | [::1]:8080     | [::1]:8080  |
    | [::1]          | [::1]       |
    | host:80        | host:80     |
  当 `parse_url` 解析对应 URL
  那么 `host_header` 等于表中形式（无端口不补 `:80`，IPv6 方括号保留）

场景: 既有单源行为零回归（负例）
  测试:
    过滤: test_minimal_http_request_round_trip
    层级: 单元
  当 `test_minimal_http_parses_chunked_and_status` 与 `test_minimal_http_delimiting_precedence`
    与 `test_minimal_http_body_bounded` 与 `test_minimal_http_request_round_trip`
    与 `test_single_http_client_source` 与 `test_http_consumers_no_new_dependencies` 运行
  那么 全部通过（Host 变更不破坏既有往返）

<!-- 来源: shadow-137-m4-reasoning-persistence -->
### Rule: reasoning-persistence — 事件持久化与重建还原
场景: 工具轮思维链跨 resume 还原
  测试:
    过滤: test_reasoning_delta_round_trips_to_reconstructed_message
    层级: 单元
  假设 事件序列含 UserPrompt 后两条 ReasoningDelta 与 ToolCall/ToolResult
  当 reconstruct_messages 重建
  那么 assistant 工具消息的 reasoning_content 为按序拼接文本

场景: 纯文本轮重建不附加
  测试:
    过滤: test_reconstructed_plain_round_omits_reasoning
    层级: 单元
  假设 事件序列为 ReasoningDelta 后仅 TextDelta 无工具调用
  当 reconstruct_messages 重建
  那么 assistant 消息不带 reasoning_content 键

场景: core 同步发射事件
  测试:
    过滤: test_core_emits_reasoning_delta_events
    层级: 单元
  假设 provider 流含两个 Reasoning chunk 与工具调用
  当 core 跑完该 phase
  那么 事件流含两条 ReasoningDelta 且文本逐帧对应、先于 ToolCall 事件

<!-- 来源: shadow-137-m4-reasoning-persistence -->
### Rule: session-version-2 — 会话版本化
场景: v2 登记且 v1 会话照常加载
  测试:
    过滤: test_session_version_two_registered_and_v1_loads
    层级: 集成
  假设 CURRENT_SESSION_VERSION 为 2 且 versioning 登记 Session v2
  当 加载 v1 header 的会话文件
  那么 迁移归一为 v2 且事件保全

<!-- 来源: shadow-137-m4-reasoning-persistence -->
### Rule: tui-reasoning-render — 思考内容上屏（2026-08-21 决策变更）
场景: 思考内容以 Gray 斜体弱化块上屏（2026-09-21 修订，critical）
  标签: critical
  测试:
    过滤: test_tui_renders_reasoning_muted_block
    层级: 单元
  假设 渲染模型依次 apply TurnStarted 与一条 ReasoningDelta
  当 渲染一帧
  那么 时间线新增 `TimelineBlock::Reasoning` 块：首行 `✻ ` 前缀、`Color::Gray` 前景加斜体修饰且文本逐字对应，`ColorMode::None` 下前景与修饰齐落

场景: reasoning 先于正文且顺序保持
  测试:
    过滤: test_tui_reasoning_precedes_assistant_text
    层级: 单元
  假设 ReasoningDelta 先于 TextDelta 到达
  当 渲染一帧
  那么 reasoning 行位于 assistant 正文行之前且两者分属独立块

场景: wire 回放重建渲染
  测试:
    过滤: test_tui_reasoning_wire_roundtrip_renders
    层级: 单元
  假设 从 reasoning_delta 事件 JSON 反序列化出 Event
  当 apply 并渲染一帧
  那么 与直接构造同一事件的渲染结果逐字节一致

场景: 段间空行恰渲染一空行
  测试:
    过滤: test_reasoning_blank_line_renders_one_row
    层级: 单元
  假设 一条 ReasoningDelta 文本两段之间含 `\n\n` 空行
  当 渲染一帧
  那么 两段之间缓冲区中恰有一条全空白物理行（`reasoning_row_texts` 把空白续行产出为
      空行，whitespace-only 行不再进入 wrapped Paragraph——WordWrapper 对其双画）

<!-- 来源: shadow-137-m4-reasoning-persistence -->
### Rule: tui-reasoning-integrity — 分块防护与不变量
场景: 跨 ToolCall 的 reasoning 分块不合并
  测试:
    过滤: test_tui_reasoning_split_per_tool_round
    层级: 单元
  假设 事件序为 ReasoningDelta、ToolCall、ReasoningDelta
  当 全部 apply 后检查时间线
  那么 存在两个独立 Reasoning 块且互不拼接

场景: 空 delta 不产生空块
  测试:
    过滤: test_tui_empty_reasoning_delta_no_block
    层级: 单元
  假设 仅 apply 一条空文本 ReasoningDelta
  当 渲染一帧
  那么 时间线为空且输出与不含该事件的基线逐字节一致

场景: 长 reasoning 计入滚动界
  测试:
    过滤: test_tui_reasoning_counts_in_wrapped_height
    层级: 单元
  假设 apply 一条超出一屏宽度的长 reasoning 行
  当 读取 wrapped_height 与 max_scroll
  那么 高度按换行后行数增长且 max_scroll 大于 0

场景: 思维链不污染文本归档
  测试:
    过滤: test_tui_reasoning_never_enters_text_archive
    层级: 单元
  假设 apply 一条 ReasoningDelta 后再 apply TextDelta
  当 读取 `model.text` 归档与 `Assistant.source`
  那么 两者均不含 reasoning 文本（存活不变量保持）

<!-- 来源: shadow-155-m4-session-log-delta-consolidation -->
### Rule: consolidation-projection — 合并投影规则

场景: 思考流合并为单行（critical）
  标签: critical
  测试:
    过滤: test_consolidate_reasoning_deltas_single_line
    层级: 单元
  假设 待合并的三条思考增量文本为 "The"、" user"、" asks"
  当 consolidate_deltas 合并该批次
  那么 输出恰一条 ReasoningText 且 text 为三条增量按序直拼（The user asks，拼接保序）

场景: 助手文本按分支合并为单行（critical）
  标签: critical
  测试:
    过滤: test_consolidate_text_deltas_single_line
    层级: 单元
  假设 同一分支的三条文本增量依次为 "你好"、"，"、"世界" 且 index 均为 0
  当 consolidate_deltas 合并该批次
  那么 输出恰一条 AssistantText 且 index=0、text 为三段按序直拼（你好，世界，无分隔符）

场景: 工具调用切断合并段
  测试:
    过滤: test_consolidate_tool_call_breaks_run
    层级: 单元
  假设 批次按序含以下事件:
    | 顺序 | 事件种类   | index | 文本 |
    | 1    | TextDelta  | 0     | a    |
    | 2    | ToolCall   |       |      |
    | 3    | TextDelta  | 0     | b    |
  当 consolidate_deltas 合并该批次
  那么 输出三行且顺序为文本 a / 工具调用 / 文本 b，两段文本各自成行不跨工具拼接

场景: 分支 index 变化切断
  测试:
    过滤: test_consolidate_index_change_breaks_run
    层级: 单元
  假设 批次按序含 TextDelta(index=2,text=a) 与 TextDelta(index=1,text=b)，
  另批含 TextDelta(index=0,text=a) 与 TextDelta(index=5,text=b)
  当 consolidate_deltas 分别合并两批
  那么 回退批与跳跃批各输出两行且各自保留原 index 与原文本
  （index 回退或跳变切断；递增 0→1 为生产形状不切断）

场景: 生产形状递增 index 流合并为单行（critical）
  标签: critical
  测试:
    过滤: test_append_batch_consolidates_production_shaped_indices
    层级: 集成
  假设 live 回合驱动发出的五条文本碎片 index 严格递增（0..=4）、文本为
  「你」「好」「，」「世」「界」
  当 append_batch 落盘该批次
  那么 会话文件恰一条 assistant_text 数据行（index=0、text=你好，世界）——
  生产形状回归钉（实测 1252 条单字符碎片回归的复现与修复断言）

场景: 单条 delta 退化为单行
  测试:
    过滤: test_consolidate_single_delta_passthrough_shape
    层级: 单元
  假设 批次仅含一条文本为 x 的思考增量
  当 consolidate_deltas 合并该批次
  那么 输出恰一条等文思考行且无其它事件

场景: 纯工具回合透传不变
  测试:
    过滤: test_consolidate_non_delta_batch_untouched
    层级: 单元
  当 consolidate_deltas 处理不含任何 delta 的批次（如 [ToolCall]）
  那么 输出与原批次逐事件相等（不产生空合并行）

场景: turn_usage 行保真
  测试:
    过滤: test_consolidate_preserves_turn_usage_line
    层级: 单元
  当 consolidate_deltas 处理含 TurnUsage{7,3,5} 的混合批次
  那么 输出恰一条 turn_usage 行且三字段与原批次相等（150 真值不被合并吞掉）

<!-- 来源: shadow-155-m4-session-log-delta-consolidation -->
### Rule: persistence-single-point — 落盘单点与行数收敛

场景: append_batch 落盘合并形态（critical）
  标签: critical
  测试:
    过滤: test_append_batch_persists_consolidated_events
    层级: 集成
  当 向临时 store append_batch 六条 delta（三条 reasoning + 三条 text 同支）
  那么 读回恰两条事件（一条 reasoning_text、一条 assistant_text）且会话
  文件恰两数据行

场景: 合并后 seq 连续
  测试:
    过滤: test_consolidated_events_seq_continuous
    层级: 集成
  当 上例落盘后读回
  那么 两条事件 seq 按 append_batch 既有机制连续分配

场景: 落盘单点结构守卫
  测试:
    过滤: test_store_append_path_consolidates_structural
    层级: 守卫
  假设 crates/shadow-rollout/src/store.rs 生产段源码
  当 扫描 append_batch 函数体
  那么 存在对 consolidate_deltas 的调用（绕过投影的直接落盘形态不存在）

场景: 旧头文件续写不产生新种类行（critical）
  标签: critical
  测试:
    过滤: test_append_batch_to_old_header_keeps_old_vocabulary
    层级: 单元
  假设 头 version:5 的既有会话文件与一批相邻 delta 事件
  当 append_batch 追加该批
  那么 落盘行只含旧词汇（无 reasoning_text/assistant_text）且每合并段恰一条
  完整文本 delta 行（O(块) 收敛保持、read 侧重建载荷等价、头原样不重写）

场景: 词汇-版本门单源
  测试:
    过滤: test_min_session_version_pins_vocabulary_gates
    层级: 单元
  当 读取各事件种类的 min_session_version
  那么 whole-block 两种类为 6、delta 两种类为 1（投影降级判定的知识单源）

场景: 词汇-版本门穷尽臂结构守卫（2026-09-22 评审修订）
  测试:
    过滤: test_min_session_version_exhaustive_arms
    层级: 守卫
  当 扫描 min_session_version 函数源码
  那么 不含 `_ =>` 通配臂（新增变体缺臂即编译失败，词汇-版本门无法被静默降为 v1）

场景: live 流保持 delta 形态守卫
  测试:
    过滤: test_agent_live_stream_still_emits_deltas_structural
    层级: 守卫
  假设 crates/shadow-core/src/agent/mod.rs 生产段源码
  当 扫描回合驱动的事件构造
  那么 ReasoningDelta 与 TextDelta 的构造点仍在（live 流未改合并形态，
  禁止「删 live 发合并」的半完成实现）

<!-- 来源: shadow-155-m4-session-log-delta-consolidation -->
### Rule: dual-form-compat — 双形态读取兼容与回放

场景: 旧 delta 文件恢复不回归（critical）
  标签: critical
  测试:
    过滤: test_resume_old_header_delta_file_reconstructs_messages
    层级: 集成
  假设 手工构造 v4 头 + 逐 delta 事件的会话文件
  当 resume 读取并重建消息
  那么 助手文本与思考内容各恰一段、内容与 delta 拼接一致（旧形态直过）

场景: 混合形态文件重建不重复
  测试:
    过滤: test_reconstruct_mixed_delta_and_consolidated
    层级: 单元
  当 reconstruct_messages 处理 delta 形态与合并形态交错的历史
  那么 助手文本与思考各恰一次、无重复无丢失（双形态成对处理的回归钉）

场景: TUI 回放渲染等价
  测试:
    过滤: test_tui_replay_consolidated_equals_delta_stream
    层级: 单元
  当 Model 分别应用三条 ReasoningDelta 与一条等文 ReasoningText（text 分支
  同理对比 AssistantText）
  那么 两组渲染行完全相等（dim 块与 markdown 形态不变，仅事件形态不同）

场景: 落盘结果与目标形态资产一致
  测试:
    过滤: test_session_file_matches_record_sample_asset
    层级: 集成
  当 驱动含一轮完整交互的脚本化会话并读回文件
  那么 各行 kind 序列与 specs/assets/shadow-155-session-record-sample.jsonl
  的形态一一对应（思考单行、答复按支单行、工具对相邻、回合尾用量行）

场景: 万级 delta 流规模收敛
  测试:
    过滤: test_consolidate_scales_thousand_deltas_to_single_line
    层级: 单元
  当 单层一千条同源思考增量经合并投影
  那么 输出恰一条事件（行数从 O(delta) 收敛为 O(块)，复现用户万五行会话形态）

场景: 合并投影幂等
  测试:
    过滤: test_consolidate_idempotent
    层级: 单元
  当 对合并输出再次执行 consolidate_deltas
  那么 二次输出与一次输出逐事件相等（防双重合并回归）

场景: 落盘物理行形状
  测试:
    过滤: test_consolidated_jsonl_physical_line_shape
    层级: 单元
  当 读回一条合并事件并检查其 JSONL 原文
  那么 单行 JSON 依次含 seq、ts、turn_id 三字段与 kind 对象，种类名为
  reasoning_text 且文本字段为合并全文（snake_case 命名、整行无裸换行）

场景: 新种类 roundtrip 与版本登记（critical）
  标签: critical
  测试:
    过滤: test_session_version6_registration_and_roundtrip
    层级: 单元
  当 读取版本常量、migration 注册表与新种类 serde 形态
  那么 CURRENT_SESSION_VERSION 为 6、session_migrations 含 v6 additive 步、
  versioning 注册表钉字面量 6、两类事件以 snake_case 种类名 roundtrip，
  且合成 v7 头以 VersionTooNew 拒绝（保护语义非静默跳过）

<!-- 来源: shadow-155-m4-session-log-delta-consolidation -->
### Rule: midturn-flush — 回合内增量刷盘

场景: 挂起流窗口内磁盘已有闭合块（critical）
  标签: critical
  测试:
    过滤: test_midturn_flush_lands_during_parked_stream
    层级: 集成
  假设 provider 流在首个 delta 后挂起（with_hold_after_first）、live 总线
  已交付该 delta 且节流窗已过
  当 LiveTurnFlusher 执行回合中刷盘
  那么 已闭合块（prompt、turn 头）回合结束前已在盘；开放的 text 块不
  中途落盘为碎片行（155 修订：一次块一行，块内文件不增长）；
  释放挂起完成回合后尾部补齐，全部数据行 seq 唯一无缺口、投影文本与
  返回列表一致（streaming tail）

场景: 尾部补齐跳过已落盘前缀
  测试:
    过滤: test_flusher_tail_skips_already_landed_prefix
    层级: 单元
  假设 中途窗口已落 seq 1..=2、返回列表覆盖 seq 1..=4
  当 flush_tail 以游标过滤后落盘
  那么 仅 seq 3..=4 落盘（四碎片终态两行、无重复行）；对全落盘列表
  再次 flush_tail 为无操作（游标推进后幂等）

场景: Lagged 间隙驻留而非封死（critical）
  标签: critical
  测试:
    过滤: test_flusher_gap_parks_instead_of_sealing
    层级: 单元
  假设 seq 1..=5 已落盘（游标=5）、接收端 lag 跨过 6..=30 后 31..=35 到达
  当 后续事件 push 进 flusher 且完成臂以返回列表补尾
  那么 越隙事件驻留 skipped（pending 不并入、游标停在 5 不跳 35）；
  尾部谓词自返回列表整批落盘 6..=35（间隙自愈、投影合并为单行、
  全 30 碎片内容完整）

场景: 挂断臂排空残留而非终局视图
  测试:
    过滤: test_flusher_hangup_drains_residue_not_last_events
    层级: 单元
  假设 回合进行中挂断（drop(run)）、flusher 持 pending=[2,3] 与
  skipped=[31]（last_events 为空或陈旧）
  当 挂断臂执行残留排空
  那么 落盘源是 pending+skipped 按 seq 排序去重（[2,3,31]）且排空
  一次性完成（二次排空为空）；生产代码挂断臂内无 last_events() 调用

场景: 失败降级与重试退避
  测试:
    过滤: test_flusher_failed_attempt_degrades_with_backoff
    层级: 单元
  假设 一次中途刷盘尝试失败（如 ENOSPC 窗口）
  当 settle 提交失败结果
  那么 该回合中途刷盘整体降级（due() 恒假、无逐 tick 重试风暴）、
  失败批前插回 pending（在途期间新 push 的事件按 seq 序排其后）、
  完成臂尾部仍自返回列表全量补齐

场景: 跨窗口思考块落盘单行（critical）
  标签: critical
  测试:
    过滤: test_flusher_closed_batch_keeps_reasoning_block_whole_across_windows
    层级: 单元
  假设 一个 reasoning 块跨节流窗流式（窗口 1 内无闭合事件）
  当 窗口 1 取批（块驻留）且窗口 2 前闭合事件到达
  那么 窗口 1 取批为空（开放块驻留 pending）；闭合批携带整块与闭合事件、
  投影为单行 reasoning_text（块不按窗口切片）

场景: 开放块跨任意窗口驻留到闭合
  测试:
    过滤: test_flusher_open_run_holds_until_closing_event
    层级: 单元
  假设 一个 text 块持续流式
  当 连续多个窗口检查（块未闭合）
  那么 每次取批均为空（开放块无条件驻留、文件不增长）；闭合 usage 帧
  到达后整块单行落盘（块 + closer 同批、投影恰一行 assistant_text）

场景: 完成优先结构守卫（critical）
  标签: critical
  测试:
    过滤: test_turn_loop_struct_prefers_completion_over_shutdown
    层级: 守卫
  假设 crates/shadow-cli/src/interactive.rs 生产段回合循环源码
  当 扫描回合 select 与挂断臂
  那么 select 声明 biased; 且 run future 为首位分支（同轮就绪完成臂
  确定性胜出）；挂断臂经 drain_residue() 排空且无 last_events() 调用

场景: flush lane 单飞派发（在途未回报不派新批）
  测试:
    过滤: test_flush_lane_single_flight_skips_when_busy
    层级: 单元
  假设 FlushLane 单槽（oneshot 完成口）已有一条在途刷盘
  当 查询 busy 并在在途未回报时尝试派发
  那么 busy 为真、本窗跳过且在途批不被 detach；完成口报告 (批,成败)
  配对正确且观察后 busy 复假；发送端死亡（Closed）报告失败

场景: resync 重入副本在结算时清偿（critical）
  标签: critical
  测试:
    过滤: test_flusher_settle_purges_resync_overlapped_batch
    层级: 单元
  假设 批次 1..=5 已取走且写盘在途、接收端 Lagged 后 resync_from 以未
  结算 cursor 把 1..=6 灌回 pending
  当 settle 提交在途批成功且 cursor 推进至 5
  那么 pending 仅剩 6（1..=5 重入副本被清偿）；下一窗取批仅含 6..=7、
  不含任何不大于 cursor 的事件（已落盘行不二次追加）

场景: 取批落盘前缀过滤兜底
  测试:
    过滤: test_flusher_take_batch_drops_landed_prefix
    层级: 单元
  假设 pending 中混有不大于游标的事件（如 3..=4 已落盘、5..=6 未落盘）
  当 take_batch 取批
  那么 已落盘的 3..=4 被丢弃、出批仅含 5..=6（兜底保证任何重入路径都
  不能二次追加已落盘行）

场景: 收尾臂等待在途写回报再过滤（critical）
  标签: critical
  测试:
    过滤: test_settle_waiting_waits_out_inflight_before_tail
    层级: 单元
  假设 批次 1..=5 已取走并派发、完成口尚未回报（写盘在途）
  当 try-observe settle 观察不到回报（cursor 仍为 0）、随后 settle_waiting
  等待完成口回报成功
  那么 cursor 推进至 5 且 pending 无不大于 5 的 seq（尾谓词按真实盘面
  过滤，在途批不再被尾写二次追加）；lane 复归空闲

场景: 失败臂重入副本排序去重
  测试:
    过滤: test_settle_failure_dedups_resync_overlap_copies
    层级: 单元
  假设 批次 1..=5 已取走且写盘失败、resync 把 1..=6 灌回 pending（副本
  位于前插批之后、重复不相邻）
  当 settle 提交走失败臂排序去重
  那么 pending 恰含 1..=6 各一份且按 seq 升序、cursor 仍为 0、回合
  degraded（裸 dedup_by_key 留双副本的形态不再出现）

场景: 空批取批重窗节流
  测试:
    过滤: test_empty_take_rearms_throttle_window
    层级: 单元
  假设 pending 仅含一条未闭合 TextDelta（整块开放 run）、节流窗 500ms
  当 窗到取批为空并 rearm_after_empty_take 重置节流锚
  那么 同一时刻 due 为假、一个窗后 due 复真（开放块期 take_batch 全量
  扫描维持每窗一次，不随 ticker 每 tick 重扫）

场景: 写边界计数推进结构守卫
  测试:
    过滤: test_store_write_boundary_advances_count_before_sync_structural
    层级: 守卫
  假设 crates/shadow-rollout/src/store.rs 生产段 append_batch 函数体
  当 扫描 write_all / counts.insert / sync_all 的相对位置
  那么 计数插入位于 write_all 之后、sync_all 容忍检查之前（write 已落
  字节即推进，重试永不重复已写行）

场景: 半截回合尾部重建良构
  测试:
    过滤: test_reconstruct_unterminated_turn_tail_is_well_formed
    层级: 单元
  假设 会话文件以 UserPrompt + TurnStarted + ToolCall + 流式文本结尾、
  无终态事件（崩溃/挂断留下的半截回合形态）
  当 resume 后 reconstruct_messages 重建消息
  那么 重建为 [user, assistant(流式部分文本)] 两消息（角色交替合法）、
  未解析 ToolCall 被 064 过滤清除、部分文本作为 assistant 自身内容重放

<!-- 来源: shadow-187-subagent-attribution-observability -->
### Rule: origin-attribution — 字段级归因

场景: 交错流中按 origin 重建单子代理时间线（critical）
  标签: critical
  测试:
    过滤: test_origin_attribution_parallel_interleave
    层级: 单元
  假设 两个子代理并发运行且事件交错进入父流（[2026-09-27 复审 F-4] 并发前提
    由双到齐 rendezvous 门实测：两子都进 provider 才放行，串行扇出转红；
    两 origin 索引区间在父向量中交叉亦被断言）
  当 按 `origin.subagent_id` 过滤落盘 JSONL（[2026-09-27 复审 F-8] 归真：
    测试现真实经 `SessionStore.append_batch` 落盘并 resume 回读，此前仅内存
    向量断言，写路 origin 序列化回归不可测）
  那么 每个子代理可独立重建 start ts / 落盘事件序列 / stop ts / 时长，且互不串线
    （落盘面=每 origin 恰 start/usage/stop 三行摘要且 origin 归因完整）

场景: 子事件 turn_id 保留 subagent_id
  测试:
    过滤: test_subagent_events_keep_own_turn_id
    层级: 单元
  假设 子代理运行产出 TextDelta 与 ToolCall 事件
  当 父循环转发这些事件
  那么 事件 `turn_id` 等于该子代理 `subagent_id` 且 `origin.subagent_id` 同值

场景: 旧会话文件零迁移可读
  测试:
    过滤: test_v10_session_reads_unchanged
    层级: 集成
  假设 存在 v10 头会话 JSONL（无 origin 键）
  当 以 v11 读取器加载
  那么 全部事件 `origin` 为 None 且内容逐字节不变

场景: v11 写入旧头文件降级
  测试:
    过滤: test_v11_events_downgrade_to_v10_header
    层级: 单元
  假设 目标会话头版本为 v10
  当 写入携带 origin / SubagentUsage 的事件
  那么 `consolidate_deltas_for_version` 按 `min_session_version` 单源 omit，旧读取器不 Corrupt

场景: v12 写入 v11 头 omit usage 行
  测试:
    过滤: test_v12_usage_omitted_into_v11_header
    层级: 单元
  假设 目标会话头版本为 v11
  当 写入 v12 形态的 SubagentUsage 与 SubagentCacheGuard
  那么 usage 行被 omit（v11 读取器会对新形态 Corrupt）而 cache_guard 行保留

场景: v11 存量 usage 行 v12 读取器零损失可读
  测试:
    过滤: test_v11_usage_line_with_legacy_keys_reads_on_v12_reader
    层级: 单元
  假设 存在携带 kind 内 subagent_id/agent_name 的 v11 usage 行
  当 以 v12 读取器反序列化
  那么 未知键被忽略、计量字段完整、归因回退 origin 单源

场景: 归因覆写废除守卫
  测试:
    过滤: test_drain_no_longer_overwrites_turn_id
    层级: 单元
  假设 父循环在 task 完成后走兜底 drain
  当 drain 返回的事件被发射
  那么 任何事件的 turn_id 不被改写为父回合 id（守卫断言覆盖）

<!-- 来源: shadow-187-subagent-attribution-observability -->
### Rule: live-forward — live 转发与中断收割

场景: 子事件逐条实时转发
  测试:
    过滤: test_subagent_events_forwarded_live
    层级: 单元
  假设 子代理流式产出 3 个 TextDelta
  当 子循环尚未结束时父事件流已可观测
  那么 3 个事件在 SubagentStop 之前逐条到达（非批后一次性）

场景: 父中断收割子已产出事件
  测试:
    过滤: test_interrupt_harvests_partial_subagent_events
    层级: 单元
  假设 子代理运行中被父回合中断
  当 父循环收割
  那么 已产出子事件落盘且 SubagentStop{ok:false} 存在

场景: seq 全局序不因 live 通道破坏
  测试:
    过滤: test_drained_subagent_events_seq_contiguous
    层级: 集成
  假设 live 转发与父自身事件并发产生
  当 全回合事件落盘
  那么 seq 连续无重复（沿用 6169 既有断言形态）

场景: 子崩溃不阻断父回合
  测试:
    过滤: test_subagent_panic_isolated
    层级: 单元
  假设 子循环任务 panic
  当 父循环回收
  那么 父回合继续且该子结果为 Failed 文本

场景: relay 保真孙代身份（override 嵌套下）
  测试:
    过滤: test_relay_preserves_grandchild_origin
    层级: 单元
  假设 显式 override max_depth=2 且孙代理记录流经子代理 live relay
  当 父循环接收转发
  那么 孙代理记录保留自身 origin 与 turn_id，子身份不覆写（[2026-09-25 AG-2a]
    原无条件覆写把孙代 usage/stop 贴成子身份，父流出现假生命周期）

场景: 子记录跨三投递面恰一次
  测试:
    过滤: test_child_records_delivered_exactly_once
    层级: 单元
  假设 live relay、回合末 harvest re-offer 与兜底 drain 三面同持一份子记录
    （含 relay 窗口内外的记录混合）
  当 父 run_turn 事件向量收敛
  那么 每条子记录按 `subagent_record_key` 记录身份指纹恰投递一次，无重复行
    （[2026-09-25 AG-2b/AG-7] 原账本 remove-on-match 使 drain 重发已投递记录，
    且 ts 键同 ts 互吞；改插入即判+按 spawn 清理+身份指纹键；
    [2026-09-26 评审归真] 键表述原误写 `(subagent_id, seq)`，与 protocol 实现
    互斥，随指纹键归真）

<!-- 来源: shadow-187-subagent-attribution-observability -->
### Rule: usage — per-subagent 用量

场景: stop 时发射 SubagentUsage
  测试:
    过滤: test_subagent_usage_event_emitted
    层级: 单元
  假设 子代理运行 2 回合消耗 tokens
  当 SubagentStop 发射
  那么 同 turn_id 跟随 SubagentUsage 且四类 token 计数与 turns=2 一致

场景: usage 计入审计投影
  测试:
    过滤: test_subagent_usage_in_audit_projection
    层级: 集成
  假设 会话含 SubagentUsage 事件
  当 跑审计投影
  那么 usage 记录出现在审计面且 subagent_id 归因保留

场景: 摘要落盘与 delta 排除（file-output）
  测试:
    过滤: test_session_log_summary_only
    层级: 单元
  假设 一个产出 100 个子 TextDelta 的子代理完成
  当 检查落盘会话 JSONL
  那么 文件含该子的 SubagentStart/SubagentStop/SubagentUsage 各一行且不含任何子 TextDelta 行

<!-- 来源: shadow-187-subagent-attribution-observability -->
### Rule: tui-live-row — TUI live 进度行

场景: 运行中显示耗时与当前动作
  测试:
    过滤: test_tui_subagent_live_row
    层级: 单元
  假设 子代理运行 12 秒且最近动作为 grep
  当 TUI 渲染 task 工具块
  那么 行内容含 `grep` 与 elapsed 计时且随 live 事件刷新

场景: 完成折叠为 Done 行
  测试:
    过滤: test_tui_subagent_done_fold
    层级: 单元
  假设 子代理完成
  当 渲染收尾帧
  那么 行折叠为 Done 形态且含 duration 与 tokens

场景: live 刷新不回退 185 CPU 红线
  测试:
    过滤: test_long_session_streaming_cpu_bounded
    层级: 集成
  假设 400-turn 历史下子代理 live 事件高频到达（task 卡即普通 Tool 块，同一 185 视口路径）
  当 TUI 渲染 12 秒窗口
  那么 单核 CPU 口径不高于 5%（185 同口径复测）

场景: golden 逐字节不回退
  测试:
    过滤: test_tool_cards_render_inside_timeline
    层级: 单元
  假设 会话无 subagent 活动（subagent_rows 为空 -> 行族零变化）
  当 渲染全流程
  那么 现有 golden 基线逐字节不变

<!-- 来源: shadow-187-subagent-attribution-observability -->
### Rule: depth-guard — 深度守卫

场景: 默认上限 1 子代理 task 结构性过滤
  测试:
    过滤: test_depth_one_filters_task
    层级: 单元
  假设 默认配置 max_depth=1
  当 子代理（depth=1）注册表构建
  那么 `task` 工具不可见且子代理不可 spawn 孙代（[2026-09-25] 孙代理默认不可达）

场景: 显式 override 2 允许一层孙代（机制钉定）
  测试:
    过滤: test_depth_two_allows_grandchild
    层级: 单元
  假设 显式 override max_depth=2（[2026-09-25] 默认改 1，机制与 config 键保留）
  当 子代理（depth=1）spawn 孙代理
  那么 孙代理（depth=2）成功启动且 spawn 记录 depth=2

场景: 曾孙代被结构性过滤
  测试:
    过滤: test_depth_three_filtered
    层级: 单元
  假设 显式 override max_depth=2 下孙代理（depth=2）尝试 spawn
  当 子注册表构建
  那么 `task` 工具不可见且 spawn 返回 unknown agent 类错误

场景: depth 进审计链
  测试:
    过滤: test_spawn_records_depth_in_audit
    层级: 集成
  假设 显式 override max_depth=2 下三层 spawn 链（0→1→2）
  当 查审计投影
  那么 每层 SubagentStart 携带递增 depth 可完整重建树

<!-- 来源: shadow-187-subagent-attribution-observability -->
### Rule: fingerprint — 子代理前缀指纹

场景: 同名 agent 同会话指纹稳定
  测试:
    过滤: test_fingerprint_stable_same_session
    层级: 单元
  假设 同会话两次 spawn 同名 agent（spec 与工具表不变）
  当 比较两次 SubagentStart.fingerprint
  那么 两值相等（首回合前缀字节稳定的可验证形态）

场景: 组合前缀变化触发漂移告警
  测试:
    过滤: test_fingerprint_drift_warns
    层级: 单元
  假设 同名 agent 的组合前缀在两次 spawn 之间变化（spec.system_prompt 变体 / 会话中途注册 MCP 工具进同一 registry）
  当 第二次 spawn
  那么 发射 `subagent_cache_guard` kind 警告事件且 spawn 不阻断

场景: 指纹材料为子实际组合前缀
  测试:
    过滤: test_fingerprint_material_is_child_composed_prefix
    层级: 单元
  假设 spec 带 system_prompt 定义（baseline + 定义正文经 compose_system_prompt 单源组装）与 allow/deny 工具交集
  当 spawn 并核对指纹材料
  那么 指纹 = fnv1a(子实际组合前缀)——材料与子首回合前缀同源，覆盖 spec.allow 交集与定义正文，非父注册表全量

场景: 不同 agent 指纹不同
  测试:
    过滤: test_fingerprint_differs_across_agents
    层级: 单元
  假设 两个不同定义的 agent
  当 各 spawn 一次
  那么 fingerprint 互异

<!-- 来源: shadow-191-debug-surface -->
### Rule: debug-emission — 开关控制的轨迹发射
场景: --debug 下 provider 请求事件脱敏可见
  测试:
    过滤: test_debug_provider_request_emitted
    层级: 单元
  假设 适配器注入了 debug sink 且 --debug 已开
  当 一次 provider 请求发出
  那么 出现 provider_request 类 DebugTrace 且 message 含模型与消息计数

场景: 脱敏红线零泄漏
  测试:
    过滤: test_debug_provider_request_redacted
    层级: 单元
  假设 请求 body 含 API key 形字段
  当 DebugTrace 生成
  那么 message 中不出现任何敏感键清单中的键名与值

场景: 无 --debug 零发射
  测试:
    过滤: test_debug_disabled_zero_emission
    层级: 单元
  假设 --debug 未开启
  当 会话完整跑一回合含一次可重试错误
  那么 事件流 DebugTrace 计数为零

场景: 重试轨迹逐次可见
  测试:
    过滤: test_debug_retry_backoff_trace
    层级: 单元
  假设 --debug 已开且上游返回一次可重试错误
  当 退避重试决策发生
  那么 retry_backoff 类 DebugTrace 含 attempt 序号与延迟毫秒数

场景: 热加载 diff 摘要可见
  测试:
    过滤: test_debug_config_reload_summary
    层级: 单元
  假设 --debug 已开且 shadow.toml 发生键级变更
  当 热重载完成
  那么 config_reload 类 DebugTrace 含变更键列表且值已脱敏

<!-- 来源: shadow-191-debug-surface -->
### Rule: debug-rendering — 三模式呈现
场景: run 模式 stderr 直印
  测试:
    过滤: test_run_debug_stderr_output
    层级: 集成
  假设 shadow run --debug 执行一次性回合
  当 DebugTrace 产生
  那么 stderr 出现对应轨迹行而 stdout 输出不受污染

场景: TUI dim 渲染
  测试:
    过滤: test_tui_debug_dim_render
    层级: 单元
  假设 TUI 会话 --debug 已开
  当 DebugTrace 到达
  那么 时间线以 dim 样式渲染该行

场景: rpc 模式通知转发
  测试:
    过滤: test_rpc_debug_notification_forwarded
    层级: 单元
  假设 rpc 会话 --debug 已开
  当 DebugTrace 产生
  那么 stdout 出现 agent.debug 形通知帧

<!-- 来源: shadow-191-debug-surface -->
### Rule: debug-hygiene — 不落盘与单源
场景: DebugTrace 不落会话文件
  测试:
    过滤: test_debug_trace_not_persisted
    层级: 单元
  假设 --debug 会话产生多条 DebugTrace
  当 会话落盘
  那么 JSONL 中该 kind 计数为零

场景: 类别词表单源
  测试:
    过滤: test_debug_categories_single_source
    层级: 守卫
  当 遍历五类 category 常量
  那么 适配器、backoff、config、桥接层引用同一常量集而非字面量

场景: 旗标三模式解析
  测试:
    过滤: test_debug_flag_parses_all_modes
    层级: 单元
  当 interactive、run、rpc 三模式分别带 --debug 启动
  那么 三模式装配点均收到同一开关值且互不串扰

<!-- 来源: shadow-192-tui-resume -->
### Rule: shadow-192-tui-resume — 无归组场景收编（M3 全量搬定夺）


<!-- lint-ack: bdd-rule-grouping — 场景按入口面（picker/词法/标题/fork/预览/崩溃恢复/迁移健壮性）平铺，维度即规则，无需二次分组 -->

场景: 无参 /resume 打开 picker 列出会话
  测试:
    过滤: test_resume_picker_lists_sessions_mtime_desc
    层级: 单元
  假设 store 内存在两个不同 mtime 的会话文件
  当 交互循环提交无参 resume 命令
  那么 picker 打开且条目由 `SessionStore::session_summaries()` 单源装载并按 mtime 降序排列
  并且 每条目含标题回退首提示词与元数据行

场景: picker Enter 原地恢复选中会话
  测试:
    过滤: test_resume_picker_enter_resumes_same_id
    层级: 单元
  假设 store 内存在含 user prompt 与 assistant text 事件的会话
  当 picker 选中该会话并按 Enter
  那么 活动会话 id 不变且消息序列完整重建
  并且 timeline 折叠回放历史

场景: /resume UUID 精确命中直接恢复
  测试:
    过滤: test_resume_arg_uuid_resumes_directly
    层级: 单元
  假设 store 内存在会话 "01980b1a-0000-7000-8000-000000000001"
  当 交互循环提交带该 UUID 参数的 resume 命令
  那么 直接恢复该会话且不打开 picker

场景: /rename 写入 user 标题且列表显示
  测试:
    过滤: test_rename_writes_user_title_event
    层级: 单元
  假设 活动会话存在且无标题
  当 交互循环提交带新标题参数的 rename 命令
  那么 store 追加 SessionTitleSet 且 source 为 user
  并且 session_summaries 返回该标题

场景: auto 标题不覆盖 user 标题
  测试:
    过滤: test_user_title_beats_auto_title
    层级: 单元
    替身: 临时 store 真事件流
  假设 会话已有 source 为 user 的 SessionTitleSet
  当 auto-title 路径评估该会话
  那么 不追加 auto 标题事件

场景: 首回合后自动生成标题
  测试:
    过滤: test_auto_title_after_first_turn
    层级: 单元
  假设 新会话无任何标题事件且 provider 可用
  当 首个 TurnCompleted 到达
  那么 store 追加恰好一条 source 为 auto 的 SessionTitleSet
  并且 标题词数在 3 到 7 之间

场景: -c 恢复最近会话
  测试:
    过滤: test_continue_flag_resumes_most_recent
    层级: 单元
  假设 store 内存在多个会话且其中一个 mtime 最新
  当 以 continue 标志启动
  那么 恢复 mtime 最新的会话且 session id 与文件一致

场景: --resume 无值打开 picker
  测试:
    过滤: test_resume_flag_without_value_opens_picker
    层级: 单元
  假设 store 内存在至少一个会话
  当 以无值 resume 标志启动交互模式
  那么 启动期进入 picker 而非新会话

场景: --resume 标题唯一命中恢复
  测试:
    过滤: test_run_resume_title_unique_resumes
    层级: 集成
  假设 store 内存在带 user 标题 "my-title" 的会话
  当 以 `--resume my-title` 启动
  那么 恢复该会话且 session id 与标题所属文件一致

场景: --resume 标题多命中 run 列候选
  测试:
    过滤: test_run_resume_title_ambiguous_lists_candidates
    层级: 集成
  假设 store 内两个会话带同名标题 "shared"
  当 以 `--resume shared` 启动 run 模式
  那么 退出码为 2 且报错列出全部命中会话 id（不静默选一）

场景: --resume 标题多命中 interactive 预填 picker
  测试:
    过滤: test_interactive_resume_title_ambiguous_prefills_picker
    层级: 单元
  假设 store 内两个会话带同名标题
  当 以该标题解析启动面 resume 参数
  那么 解析为歧义命中且 picker 以该标题为过滤词预填打开

场景: --resume 未知标题分类报错
  测试:
    过滤: test_run_resume_title_unknown_reports
    层级: 集成
  假设 store 内无标题 "no-such" 的会话
  当 以 `--resume no-such` 启动 run `--json`
  那么 stdout 输出 `{"ok":false,...}` 且退出码非零

场景: --resume 不可读精确引用带 store 词汇拒绝
  测试:
    过滤: test_run_resume_unreadable_session_reports_store_refusal
    层级: 集成
  假设 store 内存在一个损坏会话文件
  当 以 `--resume <其uuid>` 启动 run `--json`
  那么 stdout 输出 `{"ok":false,...}` 携带 store 损坏词汇且不含 `no session matches`

场景: Ctrl+F 键 fork 式恢复派生新 id
  测试:
    过滤: test_picker_fork_keys_new_session_id
    层级: 单元
  假设 picker 选中存在事件的父会话
  当 按 Ctrl+F 键
  那么 store 出现 parent_id 指向父会话的新会话文件
  并且 父文件内容与事件数不变且新会话成为活动会话

场景: Ctrl+V 键预览尾部 transcript
  测试:
    过滤: test_picker_preview_renders_tail
    层级: 单元
  假设 picker 选中含多轮事件的会话
  当 按 Ctrl+V 键
  那么 渲染该会话尾部事件投影且不超过 400 行

场景: 中断轮恢复输出提示
  测试:
    过滤: test_resume_interrupted_turn_notice
    层级: 单元
  假设 会话文件末尾为 TurnStarted 事件且无 TurnCompleted
  当 恢复该会话
  那么 timeline 输出「上一轮在响应前中断」notice

场景: /resume 未知 id 输出错误 notice
  测试:
    过滤: test_resume_unknown_id_error_notice
    层级: 单元
  假设 store 内不存在目标 id
  当 交互循环提交带不存在 UUID 的 resume 命令
  那么 输出错误 notice 且活动会话不变

场景: /resume 标题多命中打开 picker 并预填
  测试:
    过滤: test_resume_ambiguous_title_prefills_picker
    层级: 单元
  假设 两个会话存在同名 user 标题
  当 交互循环提交带同名标题参数的 resume 命令
  那么 picker 打开且过滤词为该标题

场景: 回合运行中 /resume 被拒
  测试:
    过滤: test_resume_during_turn_is_refused
    层级: 单元
  假设 当前回合处于运行中
  当 回合运行中提交无参 resume 命令
  那么 输出 notice 且 picker 不打开

场景: 空 store 打开 picker 显示空态
  测试:
    过滤: test_resume_picker_empty_store
    层级: 单元
  假设 sessions 目录不存在或为空
  当 打开 picker
  那么 显示空态提示且不崩溃

场景: 启动检测未干净退出并提示
  测试:
    过滤: test_startup_detects_unclean_exit
    层级: 单元
  假设 最近会话文件不含 SessionClosed 事件
  当 以无 resume 类 flag 启动交互模式
  那么 输出一次性 notice 提示可用 /resume 恢复
  并且 正常退出后该会话被追加 SessionClosed

场景: 正常退出打印恢复命令
  测试:
    过滤: test_exit_prints_resume_hint
    层级: 集成
    替身: TestBackend 渲染缓冲
  假设 交互会话存在已落盘会话
  当 正常退出（quit 路径）
  那么 主缓冲出现 shadow --resume 恢复命令行

场景: 超大文件跳过不拖死 picker
  测试:
    过滤: test_picker_skips_oversized_files
    层级: 单元
  假设 store 内存在超过 SESSION_SIZE_LIMIT 的会话文件
  当 打开 picker
  那么 加载不读取该文件全量内容且该文件以降级行呈现（contract 194 修订：
  降级行语义取代本合约原「不出现于条目」语义）

场景: auto-title 失败静默回退
  测试:
    过滤: test_auto_title_failure_falls_back
    层级: 单元
    替身: 注入失败的假 provider
  假设 provider 生成标题失败
  当 auto-title 路径执行
  那么 不追加标题事件且 picker 显示首提示词回退

场景: 旧版本会话经迁移可恢复
  测试:
    过滤: test_resume_v13_session_migrates
    层级: 集成
    替身: 临时 store 内 v13 固件文件
  假设 会话文件 header version 为 13
  当 恢复该会话
  那么 迁移路径执行且恢复成功且 migrated 记录含 14

场景: 残行会话可恢复
  测试:
    过滤: test_resume_torn_tail_line_skipped
    层级: 单元
  假设 会话文件末行为无换行符的截断 JSON
  当 恢复该会话
  那么 残行被剔除且恢复成功且下次 append seq 续接完整事件

<!-- 来源: shadow-204-lsp-diagnostics-wiring -->
### Rule: shadow-204-lsp-diagnostics-wiring — 无归组场景收编（M3 全量搬定夺）

<!-- lint-ack: bdd-rule-grouping — 30 场景继承原规格扁平结构，注入族场景按时间线阅读即分组，不强拆 Rule -->

场景: 编辑落盘后新诊断在下一请求组装注入
  测试:
    过滤: test_lsp_diagnostics_injected_after_edit
    层级: 集成
  假设 已配置桩 server 且 diagnostics 为 true，编辑前的诊断已随 publishDiagnostics
    到达 pending 区
  当 文件编辑工具落盘触发挂钩（清除已投递记录 → didChange 全量文本 → didSave）
    且 server 推回新诊断
  那么 注入时机为下一次 provider 请求组装前：出现 LspDiagnosticsInjected
    事件且内容含行列与 severity 文案，注入位置为尾部附加

场景: 工具轮间新诊断在下一请求即时注入
  测试:
    过滤: test_lsp_diagnostics_injected_midturn_before_next_request
    层级: 单元
  假设 回合内第一工具轮执行期间 server 推回新诊断（编辑挂钩已同步）
  当 第一工具轮结束、第二次 provider 请求组装
  那么 诊断块随第二次请求注入（无需等待回合结束），注入位置为工具结果消息之后的
    尾部附加

场景: 新注入变体进单一访问器
  测试:
    过滤: test_lsp_diagnostics_injected_in_reminder_accessor
    层级: 单元
  假设 构造 LspDiagnosticsInjected 事件
  当 调用 injected_reminder_text
  那么 返回 Some 且内容为注入体（注入族重建守卫含新变体）

场景: 新注入变体进审计投影
  测试:
    过滤: test_lsp_diagnostics_injected_is_audit_event
    层级: 单元
  假设 构造 LspDiagnosticsInjected 事件
  当 调用 is_audit_event
  那么 返回 true（审计投影含该事件），且导出边按 172/174 同款对注入体 redaction

场景: wire v17 迁移后旧会话可 resume
  测试:
    过滤: test_lsp_wire_v17_resume_of_v16_session
    层级: 单元
  假设 一份 v16 会话 JSONL（含旧注入族事件）
  当 以新二进制 resume
  那么 会话重建成功且旧事件语义不变

场景: 注入事件携带摘要与预览（v18 additive）
  测试:
    过滤: test_lsp_diagnostics_injected_event_carries_summary_preview
    层级: 单元
  假设 一次 drain 产出含 Error/Warning 计数与 caps 丢弃的注入块
  当 LspDiagnosticsInjected 事件构造并序列化
  那么 summary 含 severity 计数与丢弃数文案且 preview 为前 6 条注入行，既有
    server/content 字段语义不变

场景: v17 旧事件反序列化回退
  测试:
    过滤: test_lsp_wire_v18_deserializes_v17_diagnostics_event
    层级: 单元
  假设 一条不含 summary/preview 字段的 v17 形 lsp_diagnostics_injected 事件行
  当 以 v18 读取器反序列化
  那么 两字段为空缺省且 server/content 语义不变（TUI 回退折叠单行）

场景: wire v18 迁移后旧会话可 resume
  测试:
    过滤: test_lsp_wire_v18_resume_of_v17_session
    层级: 单元
  假设 一份 v17 会话 JSONL（含 lsp_diagnostics_injected 事件）
  当 以新二进制 resume
  那么 会话重建成功且旧事件语义不变

场景: 每文件诊断限量十条
  测试:
    过滤: test_lsp_diagnostics_capped_per_file
    层级: 单元
  假设 单文件单轮到达 14 条诊断
  当 注入整形
  那么 注入内容仅含 severity 排序后的前 10 条

场景: 每轮诊断总量限量三十条
  测试:
    过滤: test_lsp_diagnostics_capped_per_round
    层级: 单元
  假设 两个 server 合计到达 40 条诊断
  当 注入整形
  那么 注入内容仅含 30 条且 Error 类优先保留

场景: 超四千字符截断
  测试:
    过滤: test_lsp_diagnostics_block_truncated_at_4000
    层级: 单元
  假设 诊断块文本超 4000 字符
  当 注入整形
  那么 块在 4000 字符内且带截断标注

场景: 条目行注入前受信清洗且包络完整（2026-09-26 修订）
  测试:
    过滤: test_lsp_diagnostics_entry_lines_sanitized_before_injection
    层级: 单元
  假设 单条诊断 message 含不可见字符、伪造 `</system-reminder>` 与尖括号标签
  当 drain 块条目行渲染
  那么 条目行不可见字符被剥离、伪造闭合与尖括号被中和且不打数据边界，
    `<new-diagnostics>` 包络完整保留（清洗切面在渲染缝，preview 同行同清洗）

场景: 单条超长消息钳制不吞整轮
  测试:
    过滤: test_lsp_diagnostics_oversized_message_does_not_swallow_the_round
    层级: 单元
  假设 一条 5000 字符 message 的诊断与另一文件两条正常诊断同时 pending
  当 注入整形
  那么 正常诊断行照常注入且超长行以钳制形式落地并带 `...[5000 chars total]` 长度标注

场景: 零交付时仍交付最小注入块
  测试:
    过滤: test_lsp_diagnostics_zero_delivery_still_delivers_the_wrapper
    层级: 单元
  假设 单条诊断的路径行超整块行预算无法容纳
  当 注入整形
  那么 产出仅含首尾包装与 `...[truncated]` 标注的最小块（有 pending 必有输出）且
    被跳过条目不记入已投递集合

场景: 已投递诊断去重不重复注入
  测试:
    过滤: test_lsp_diagnostics_deduplicated_across_rounds
    层级: 单元
  假设 同一批诊断已随上一轮注入
  当 server 原样重推同一批诊断
  那么 下一次请求组装无 LspDiagnosticsInjected 事件

场景: 编辑清已投递记录使修复后诊断可再注入
  测试:
    过滤: test_lsp_edit_clears_delivered_for_reinjection
    层级: 单元
  假设 文件 A 的诊断已注入过（去重集已收录）
  当 文件 A 再次编辑落盘且 server 推回内容不同的新诊断
  那么 新诊断正常注入（未被去重集吞掉）

场景: per-server 关闭不注入
  测试:
    过滤: test_lsp_diagnostics_disabled_per_server
    层级: 集成
  假设 server 配置 `diagnostics = false` 且该 server 推回诊断
  当 请求组装到达
  那么 无该 server 的 LspDiagnosticsInjected 事件（lsp 工具仍可用）

场景: 子代理回合不注入诊断
  测试:
    过滤: test_lsp_diagnostics_absent_in_subagent_turns
    层级: 单元
  假设 子代理回合内发生编辑并产生新诊断
  当 子代理回合的请求组装到达
  那么 无 LspDiagnosticsInjected 事件（主循环闸门生效，主循环回合照常注入）

场景: 注入不改动既有消息序列
  测试:
    过滤: test_lsp_diagnostics_injection_preserves_prefix
    层级: 单元
  假设 一段固定历史消息序列
  当 任意请求组装点注入诊断（回合起点或工具轮间）
  那么 既有消息数组逐条不变且注入体仅附加于增量位置（缓存前缀守卫）

场景: 导出边摘要与预览同样 redaction
  测试:
    过滤: test_lsp_diagnostics_export_redacts_summary_and_preview
    层级: 单元
  假设 注入事件 summary/preview 含凭证形态行
  当 导出边投影
  那么 summary 与 preview 逐条过 049 文本 redaction（与 content 同款）

场景: TUI notice 展示摘要与预览
  测试:
    过滤: test_lsp_diagnostics_notice_shows_details
    层级: 单元
  假设 渲染器收到带 summary/preview 的 LspDiagnosticsInjected 事件
  当 投影时间线
  那么 notice headline 含 server 与 summary 且预览行以明细形式可见

场景: TUI 对旧事件回退折叠单行
  测试:
    过滤: test_lsp_diagnostics_notice_folds_for_legacy_event
    层级: 单元
  假设 渲染器收到无 summary/preview 的 v17 形事件
  当 投影时间线
  那么 notice 为折叠单行（无明细区）

场景: 摘要与预览由 drain 同源剪裁
  测试:
    过滤: test_lsp_diagnostics_round_summary_and_preview
    层级: 单元
  假设 一轮含 Error/Warning/Hint 多 severity 条目的诊断推送
  当 drain 产出注入轮
  那么 summary 含按固定序的 severity 计数文案且 preview 每条均为注入块内对应行
    （块与预览无漂移）

场景: 预览限量六条
  测试:
    过滤: test_lsp_diagnostics_preview_capped_at_six
    层级: 单元
  假设 单文件单轮到达 9 条诊断
  当 drain 产出注入轮
  那么 preview 恰为前 6 条注入行（注入块仍保留全部已投递条目）

场景: 摘要携带 caps 丢弃尾注
  测试:
    过滤: test_lsp_diagnostics_summary_carries_caps_tail
    层级: 单元
  假设 单文件单轮到达 14 条诊断触发每文件限量
  当 drain 产出注入轮
  那么 summary 含发出条目计数与「N dropped by the caps」尾注（无需读块即可见丢弃）

场景: 摘要携带截断尾注
  测试:
    过滤: test_lsp_diagnostics_summary_carries_truncation_tail
    层级: 单元
  假设 一条超出整块字符预算的诊断使本轮零交付
  当 drain 产出最小注入块
  那么 summary 为「block truncated」且 preview 为空（零交付不退化为空摘要）

场景: severity 缺省条目计入兜底计数
  测试:
    过滤: test_lsp_diagnostics_summary_counts_severityless
    层级: 单元
  假设 server 推送 3 条无 severity 字段诊断（LSP 合法缺省）
  当 drain 产出注入轮
  那么 summary 含「N diagnostics」兜底计数而非空串（v18 事件不被误判为 v17
    旧事件）；混合轮次 severity 缺省条目与带标签条目并列计数

场景: 预览行单行化
  测试:
    过滤: test_lsp_diagnostics_preview_flattens_newlines
    层级: 单元
  假设 server 推送一条 message 含内嵌换行的诊断
  当 drain 产出注入轮
  那么 preview 行不含裸换行（内嵌换行折叠为空格），注入块体内 message 原文不变

场景: TUI 明细行测量与渲染逐格同源
  测试:
    过滤: test_lsp_diagnostics_notice_details_measured_with_indent
    层级: 单元
  假设 渲染器收到 preview 含恰为终端宽度显示格明细行的 LspDiagnosticsInjected 事件
  当 投影时间线并测量块高
  那么 测量行数与实绘行数一致（明细行 2 格缩进计入测量，滚动下界不藏尾部行）

场景: 诊断丢弃计数可查询
  测试:
    过滤: test_lsp_diagnostics_stale_drops_counted
    层级: 集成
  假设 某 server 收到一条陈旧版本诊断推送（另一 server 无丢弃）
  当 查询 server 状态面（可观测语义源为陈旧版本丢弃计数）
  那么 丢弃计数为 1 且可区分于其他 server

场景: 上限丢弃精确计数并标注进注入块
  测试:
    过滤: test_lsp_diagnostics_round_cap_counts_every_drop
    层级: 单元
  假设 四个文件各 14 条诊断（每文件限量 10、每轮限量 30）
  当 注入整形触发每轮上限
  那么 溢出计数为全部被丢弃条目数（每文件超限 16 + 每轮截断 10 = 26）且注入块尾
    带 `...[26 dropped by the caps]` 溢出标注

场景: 上限丢弃计数覆盖触发后未访问文件
  测试:
    过滤: test_lsp_diagnostics_round_cap_counts_drops_in_unvisited_files
    层级: 单元
  假设 六个文件各 14 条诊断（每文件限量 10、每轮限量 30）
  当 注入整形触发每轮上限
  那么 溢出计数含全部六个文件的每文件超限丢弃（24 + 每轮截断 30 = 54）且注入块尾
    带 `...[54 dropped by the caps]` 溢出标注

场景: 装配失败降级会话继续
  测试:
    过滤: test_lsp_wiring_failure_degrades_session_build
    层级: 单元
  假设 [lsp] 配置的 server 命令不存在
  当 会话装配
  那么 lsp 工具调用返回 is_error 且会话与其他工具照常构建（不中止）

场景: 会话退出回收全部 server 进程
  测试:
    过滤: test_lsp_session_exit_reaps_all_servers
    层级: 集成
  假设 两个 server 处于存活状态
  当 会话退出（终端挂断路径）
  那么 两 server 均按 shutdown→exit→kill 顺序回收且无残留子进程
  <!-- lint-ack: verification-metadata-suggestion — 替身：两个真实桩 server 进程（假设步已声明存活）；回收以进程表无残留断言 -->

场景: 会话清空重置诊断状态
  测试:
    过滤: test_lsp_clear_resets_diagnostics_state
    层级: 集成
  假设 文件 A 的诊断已投递（去重集收录）
  当 /clear 清空会话
  那么 诊断 pending 与已投递集全清，此后文件 A 编辑产生的新诊断可再次注入

场景: 非路由文件编辑零开销跳过挂钩
  测试:
    过滤: test_lsp_edit_unrouted_file_skips_hook
    层级: 集成
  假设 会话已配置仅 rs 扩展名路由
  当 编辑扩展名 md 的文件落盘
  那么 不发 didChange/didSave 且诊断状态不变

场景: 诊断内容不经 033 改写
  测试:
    过滤: test_lsp_diagnostics_bypass_data_boundary
    层级: 集成
  假设 server 推回的诊断 message 含 prompt 注入模式串
  当 诊断注入整形
  那么 内容原样成文进入注入块（不经 033 数据边界隔离改写，信任模型判定钉）

场景: 子代理工具面不含 lsp 工具
  测试:
    过滤: test_lsp_tool_absent_in_subagent_registry
    层级: 单元
  假设 已配置 LSP 的会话派生子代理
  当 构建子代理工具面
  那么 其中不含 lsp 工具

场景: retract 后重推照常注入
  测试:
    过滤: test_diagnostics_empty_push_clears_delivered
    层级: 单元
  假设 某 URI 诊断已投递后服务端推空 publishDiagnostics
  当 服务端随后重推同一诊断
  那么 该诊断作为新发生照常注入（不被 delivered 残留吞掉）

<!-- 来源: shadow-222-protocol-wire-vocabulary -->
### Rule: wire-vocabulary — 词汇 additive 注册

场景: wire v24 纯 additive 注册（2026-09-23 三次修订新增）
  测试:
    过滤: test_wire_v24_additive_kinds_roundtrip
    层级: 单元
  当 序列化/反序列化 memory_saved 与 memory_stale_reminder 事件并查迁移注册
  那么 v24 步注册为 header-identity、两变体 serde roundtrip、审计面含
  MemoryStaleReminder（模型实收内容可追）而 MemorySaved 不进审计

<!-- 来源: REQ-SHADOW-041-PROTOCOL（asyncrewake v2 事件契约面） -->
### Rule: hook-rewake-event — 完成事件与 wire v30

场景: 事件 wire 往返（critical）
  标签: critical
  测试:
    过滤: test_hook_rewake_event_wire_roundtrip
    层级: 单元
  假设 一条含全部字段与一条缺省 output 的 HookRewake 事件
  当 序列化后反序列化
  Then 字段逐值相等且 type 词汇为 hook_rewake

场景: 版本门钉 v30
  测试:
    过滤: test_hook_rewake_event_version_gate
    层级: 单元
  假设 HookRewake 事件与 min_session_version 词汇门
  当 查询其最低会话版本
  Then 恒为 30 且 CURRENT_SESSION_VERSION 为 30

<!-- 来源: REQ-SHADOW-043-PROTOCOL（${SHADOW_ARGUMENTS} 模板变量面） -->
### Rule: arguments-variable — 参数模板变量

场景: 有值整串替换
  测试:
    过滤: test_template_renders_shadow_arguments
    层级: 单元
  假设 正文含 `${SHADOW_ARGUMENTS}` 且变量槽带参数串
  当 渲染
  Then 该占位被参数串整串替换（输出：渲染后文本）

场景: 无值保留原文
  测试:
    过滤: test_template_arguments_absent_preserves_literal
    层级: 单元
  假设 正文含 `${SHADOW_ARGUMENTS}` 且变量槽为空
  当 渲染
  Then 占位保留原文（输出：渲染后文本）

场景: 单趟不复合
  测试:
    过滤: test_template_arguments_single_pass
    层级: 单元
  假设 参数串自身含另一变量形态
  当 渲染
  Then 替换值不再被二次扫描（输出：渲染后文本）

场景: 既有四变量消费面零扰动
  测试:
    过滤: test_template_four_variables_unchanged_by_arguments_slot
    层级: 单元
  假设 既有四变量渲染调用不传参数槽
  当 渲染
  Then 输出与既有行为逐字节一致（输出：四变量渲染回归面）

<!-- 来源: REQ-SHADOW-047-PROTOCOL -->
### Rule: metrics-log-schema — metrics 文件家族单源

场景: header roundtrip（critical）
  标签: critical
  测试:
    过滤: test_metrics_log_header_roundtrip
    层级: 单元
  假设 构造的 MetricsLogHeader
  当 serde 序列化再反序列化
  那么 逐字段相等且 format 为 shadow-metrics-log、版本为 1

场景: 样本记录 roundtrip
  测试:
    过滤: test_metrics_sample_record_roundtrip
    层级: 单元
  假设 构造的 MetricsSampleRecord（含 hot_threads 与 None 降级字段）
  当 serde 序列化再反序列化
  那么 逐字段相等且 Option 字段省略回填语义正确

<!-- 来源: REQ-SHADOW-047-PROTOCOL -->
### Rule: resource-alert-event — 资源告警事件

场景: wire 纪律（critical）
  标签: critical
  测试:
    过滤: test_resource_alert_wire_discipline
    层级: 单元
  假设 EventKind::ResourceAlert 实例
  当 序列化并查词汇表属性
  那么 type 为 resource_alert、min_session_version 为引入版本、persists_mid_turn 为 true、is_audit_event 为 false

场景: 低版本会话省略告警行
  测试:
    过滤: test_resource_alert_downgrade_omitted
    层级: 单元
  假设 目标会话版本低于 ResourceAlert 引入版本
  当 投影写盘
  那么 该事件行被省略且其余行不受影响
