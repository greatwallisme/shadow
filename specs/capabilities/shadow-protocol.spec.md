spec: capability
name: "shadow-protocol"
tags: [capability]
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
