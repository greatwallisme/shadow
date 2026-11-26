spec: capability
name: "shadow-protocol"
tags: [capability]
satisfies: [REQ-SHADOW-017-PROTO, REQ-SHADOW-041-PROTOCOL, REQ-SHADOW-043-PROTOCOL, REQ-SHADOW-047-PROTOCOL, REQ-SHADOW-DEBUG]
---
## 意图

事件契约与会话 wire schema 的唯一真源（合约 001/017/022/041/043/047/081/186/189/234）。

另承载调试词汇的**数据面**（`debug.rs`：通道 / 档位 / 字段 / 行上限 / 截断）。发射机制
（sink trait、report trait、文件与广播实现）在 `shadow-debug`——本 crate 只说什么词存在，
不说谁去发，否则协议层会长出行为和 I/O。

这个 crate 保证的是**跨 crate 说的必须是同一件事**：`core` / `tui` / `cli` / `sdk` / `server` 共享
的 `Event` 模型、JSONL 会话格式、JSON-RPC wire、敏感键清单、家目录解析、代理拨号、HTTP 客户端，
全部只在这里定义一次，其余 crate 只能消费。判据很简单——**如果两个 crate 各自有一份，那它们迟早
在某个字段上分叉，而分叉只有等到线上数据对不上才会被发现。**

五个面各有一条不能破的单源：

1. **事件与会话 schema**（`event.rs` / `session.rs`）。`EventKind` 加一个变体 = 全系统词汇表扩展，
   必须同时评审 TUI 渲染 / SDK RPC / server 转发 / rollout 持久化四个消费面；漏一个就是「事件写
   得进去、某个面读不出来」的静默丢数据。`CURRENT_SESSION_VERSION` 单独 bump 而不配对
   `shadow-contract` 的迁移步骤，会让旧会话在读取时**没有迁移路径**——所以两者必须同批。
2. **敏感键脱敏**（`redact.rs`）。audit / config 显示 / rollout 导出 / ssh 日志全部 re-export 同一份
   匹配。任何一面自建清单，就等于给自己开了一个泄漏口，而泄漏口在其它面上看起来完全正常。
3. **JSON-RPC wire 与应答策略**（`rpc.rs`）。信封分类、批帧（批元素 trim 防行劈裂）、方法词表、
   错误码、钉定错误文本、六个出站构造器，以及**应答策略单源 `respond`**（通知不应答 / 批元素级 /
   空 method = -32700 / 空批单个 -32700）。传输面按**类别**执行而非按方法名特判，否则每加一个方法
   就要改一次传输层。
4. **跨 crate HTTP 与代理**（`http.rs` / `proxy.rs`）。mcp / hooks / lua 三个消费方共用一份最小
   HTTP；https 走 rustls + ring + webpki-roots（纯 Rust、零系统 OpenSSL），同步 TLS 实现只此一处，
   `tls_client_config()` 是唯一信任面来源——mcp SSE 的异步拨号是唯一获授权的例外，且仍从本单源
   取根证书。代理面同理：CONNECT / SOCKS5 字节与 `no_proxy` 匹配只在这里。
5. **平台家目录**（`platform.rs`）。unix `$HOME` / windows `%USERPROFILE%`，**空值视为未设置**
   （空串拼出来的相对路径会被仓库当作全局层利用）。四个消费方共用，跨 crate 结构守卫
   `no_local_home_reads_outside_the_single_source` 封口；唯一记档例外是 shadow-ssh 的 `~/.ssh`
   基座（合约 120 钉定 `HOME`→`USERPROFILE` 回退链且已补空值过滤）。

必须钉死的限制：本 crate **零内部依赖、无业务逻辑**——网络 I/O 只有 `http.rs` 与 `proxy.rs`
两处（分别由 081 与 234 授权），不得向其他模块扩散；`http.rs` 禁引入 reqwest，也禁第四份手写
客户端。schema 受 034 冻结：v1 之后只能走版本化迁移。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-protocol/**：src/ 下 event / session / rpc / redact / http / proxy / question / debug /

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁在 `shadow-protocol` 之外自建事件词汇表或会话 wire schema——`Event` / `EventKind` / `SessionHeader` 是唯一定义点
- 禁让 `CURRENT_SESSION_VERSION` 单独 bump——必须同批配对 `shadow-contract` 的迁移步骤（HLD §2.5）， 否则旧会话读取时没有迁移路径
- 禁在协议面自建敏感键清单——`redact.rs` 是唯一来源，audit / config 显示 / rollout 导出 / ssh 日志 全部 re-export 同一份
- 禁引入第四份手写 HTTP 客户端，禁引入 reqwest——`http.rs` 是跨 crate 最小 HTTP 单源（081）
- 禁任何消费方自建根证书库或 `ClientConfig`——`tls_client_config()` 是唯一信任面来源 （mcp SSE 异步拨号是 081 第五轮授权的唯一例外，且仍从本单源取信任面）
- 禁在 `http.rs` / `proxy.rs` 之外新增网络 I/O——其余模块只做数据契约
- 禁自建代理解析或 `no_proxy` 匹配——`proxy.rs` 是全局代理单源（234）
- 禁在别处重定义家目录解析——`platform.rs` 是单源（186），跨 crate 结构守 `no_local_home_reads_outside_the_single_source` 封口
- 禁自建 JSON-RPC wire 或应答策略——`rpc.rs` 是单源（含 `respond` 与 `classify_reply`）， 任何传输面（shadow rpc / SDK handle_rpc+serve / client）不得写第二份
- 禁在本 crate 放调试发射机制——`debug.rs` 只有数据词汇与上限；sink trait、report trait、 文件/广播实现属于 `shadow-debug`（协议层不引行为与 I/O）
- 禁把 `AskUserQuestion` 的 wire 类型再定义一份（189 单源）
- 禁 schema 静默变更——v1 后只能走版本化迁移（034）

## 完成条件

### Rule: result-display-projection — 结果显示投影

场景: 模型侧信封不出现在操作者显示面 等 4 项见证
  标签: critical
  测试:
    过滤: test_display_result_body_strips_envelope
    过滤: test_display_result_body_keeps_findings_prefix
    过滤: test_display_result_body_keeps_content_borne_marker_line
    过滤: test_display_result_body_passes_through_unwrapped_text
    过滤: test_display_result_body_strips_envelope_with_trailing_notice
    层级: 单元
  假设 模型侧信封不出现在操作者显示面：一段以 `<external-data>` 首尾包裹的工具结果正文；归因前缀与内容自带标记保留：包裹块带 `[suspicious content stripped: …]` 前缀行，或正文含被中和的 标记行（带 `[content-embedded boundary marker neutralized]` 后缀）；非法定 envelope 的文本不被改动：一条非外部输出工具的结果正文中间含标记行，或纯文本、空文本；信封之后的可信尾部行保留：信封闭合标记之后跟着 harness 通知行（bash cwd 重置孪生）
  当 模型侧信封不出现在操作者显示面：经 `display_result_body` 投影为操作者视图；归因前缀与内容自带标记保留：投影；非法定 envelope 的文本不被改动：投影；信封之后的可信尾部行保留：投影
  那么 以下各条同时成立：
    - 模型侧信封不出现在操作者显示面：首尾两行标记被移除且正文逐字保留
    - 归因前缀与内容自带标记保留：前缀行与被中和行原样保留（它们是真实事件与真实输出），只有信封对消失
    - 非法定 envelope 的文本不被改动：文本逐字返回（不以形状猜测去改动无头信封的内容）
    - 信封之后的可信尾部行保留：信封对被移除且通知行作为正文保留在尾部

场景: 提醒信封按来源形态解包并保留归因
  标签: critical
  测试:
    过滤: test_display_reminder_body_strips_envelope_and_keeps_label
    过滤: test_display_reminder_body_handles_context_and_lazy_stems
    过滤: test_display_reminder_body_passes_through_unwrapped_text
    层级: 单元
  假设 四种注入面各自的正文（`hook feedback from <标签> hook:`、`hook context from <标签> hook:`、`hook context from <标签>:<正文>`（无空格冒号，user_prompt_submit 追加上下文面）、懒加载指令的 `<路径>:\n\n`），以及一段仅提及该标签但未被包裹的普通文本
  当 经 `display_reminder_body` 投影为操作者视图
  那么 以下各条同时成立：
    - 四种 stem 都解析出各自的归因标签，正文去掉 stem 与首尾空白后逐字保留
    - 无空格冒号的追加上下文面在第一个冒号处切分：标签保留完整（含 `#`），正文自身的冒号不被误当分隔符而截断
    - 信封两端（`<system-reminder>` 与 `</system-reminder>`）不残留在正文里
    - 未被包裹的文本原样返回且归因为 `None`——只提及标签不等于被包裹，不以形状猜测去改动

### Rule: wire-single-source — wire 单源

场景: 中断标记构造器单源
  测试:
    过滤: test_interrupt_marker_event_shape
    层级: 单元
  假设 取消中断标记为协议级合成事件
  当 shadow-protocol 单源构造器产出事件
  那么 事件为真 `Event` 形状（`type:"error"` + `interrupted`）且合成 `seq`/`turn_id` 语义成文于构造器 doc

### Rule: single-http-source — 手写 HTTP 客户端有且仅有一份

场景: 三消费方均无手写 HTTP 解析 等 6 项见证
  标签: critical
  测试:
    过滤: test_single_http_client_source
    过滤: test_minimal_http_parses_chunked_and_status
    过滤: test_minimal_http_delimiting_precedence
    过滤: test_minimal_http_body_bounded
    过滤: test_http_consumers_no_new_dependencies
    层级: 单元
  假设 单源解析 chunked 与状态码：字节流为 chunked 404 响应与 chunked 200 JSON 响应；定界优先序 chunked > Content-Length > 读到关闭：同一响应同时携带 `Transfer-Encoding: chunked` 与误导性 `Content-Length`；单源读取封顶：server 无限涓流 body
  当 三消费方均无手写 HTTP 解析：守卫扫描 mcp transport.rs、hooks http.rs、lua stdlib http.rs；单源解析 chunked 与状态码：`parse_http_response` 解析；定界优先序 chunked > Content-Length > 读到关闭：`parse_http_response` 解析；单源读取封顶：读取超过 `MAX_BODY_BYTES`；三 crate 依赖面零新增：检查 mcp/hooks/lua 三 crate 的 Cargo.toml 依赖表；结构守卫封死第四份手写：`test_single_http_client_source` 守卫在三消费方任一文件重新引入手写解析时运行
  那么 以下各条同时成立：
    - 三消费方均无手写 HTTP 解析：三者均不含 connect+read_to_end+按 `\r\n\r\n` 切分的自建解析（全部经由单源模块）
    - 单源解析 chunked 与状态码：状态码正确上浮（404 可判错）、chunked body 正确重组（200 可解析 JSON）
    - 定界优先序 chunked > Content-Length > 读到关闭：按 chunked 重组（优先序生效，不按 Content-Length 截断出损坏 body）；无两者时读到流关闭（fallback 链完整）
    - 单源读取封顶：返回封顶错误（有界缓冲，三消费方同享此界）
    - 三 crate 依赖面零新增：均无 reqwest 或任何新增第三方依赖（零重依赖红线，收敛手写副本而非换库）
    - 结构守卫封死第四份手写：守卫失败（read_to_end + split_once("\r\n\r\n") 组合被拒绝，含未来新代码）

场景: TLS 信任面单源守卫封死第二套信任面（负例，第五轮修订）
  测试:
    过滤: test_tls_trust_face_single_source
    层级: 单元
  当 `test_tls_trust_face_single_source` 守卫在三消费方任一文件重新自建 RootCertStore 或 ClientConfig 时运行
  那么 守卫失败（信任面必须取 shadow_protocol::http::tls_client_config 单源）

### Rule: https-and-lua-surface — TLS 解禁与 Lua 全参数面（第三轮修订）

场景: https 请求经 rustls 成功返回 等 4 项见证
  标签: critical
  测试:
    过滤: test_https_request_round_trip
    过滤: test_parse_url_https_default_port
    过滤: test_parse_url_rejects_other_schemes
    过滤: test_request_header_control_chars_named_rejected
    层级: 单元
  假设 https 请求经 rustls 成功返回：本地 TLS 回环 server（自签 CA 注入根 store）；调用方头控制字符具名拒绝而自管键静默派生：回环 server 与值含 CRLF 的调用方头
  当 https 请求经 rustls 成功返回：单源 `request("GET", "https://...")` 执行；https 无显式端口默认 443：`parse_url("https://host/x")` 解析；非 http(s) scheme 被拒：`parse_url("ftp://host/x")` 等解析；调用方头控制字符具名拒绝而自管键静默派生：单源 request 以该头发起
  那么 以下各条同时成立：
    - https 请求经 rustls 成功返回：握手成功、状态码与 body 正确返回（与明文路径同一解析与 16MB 封顶）
    - https 无显式端口默认 443：端口为 443；`https://host:80/x` 保持 80；`http://host/x` 仍为 80
    - 非 http(s) scheme 被拒：报错命名仅支持的 scheme 族（only http:// and https://）
    - 调用方头控制字符具名拒绝而自管键静默派生：返回具名 Err 点名控制字符（不上线、不静默吞、不转义）；携带重复 Connection 头的请求正常完成（自管帧键静默派生契约不变）

### Rule: http-parse-never-panic — 恶意字节流下解析零 panic

场景: 溢出 chunk size 被错误家族拦截 等 2 项见证
  标签: critical
  测试:
    过滤: test_chunked_oversize_size_rejected
    过滤: test_chunked_size_boundary_family
    层级: 单元
  假设 溢出 chunk size 被错误家族拦截：chunked 响应的 size 行为 `0xffffffffffffff9c`（`cursor + size` 在 64 位下回绕）；chunk size 边界家族零 panic：size 行家族逐行注入: | size 行        | 期望     | | 0              | 正常终止 | | 5              | 正常重组 | | ffffffffffffffff | Err   | | 10000000000000000 | Err  | | 5;name=ext     | 正常重组 | | xyz            | Err     | | 9（体不足）    | Err     |
  当 溢出 chunk size 被错误家族拦截：`parse_http_response` 解析；chunk size 边界家族零 panic：`parse_http_response` 逐行解析
  那么 以下各条同时成立：
    - 溢出 chunk size 被错误家族拦截：返回 Err（落入 `malformed chunk size` 或 `chunked body ended mid-chunk` 错误家族）；进程不 panic（`checked_add` 饱和判定 + 超 16 位十六进制先行拒绝）
    - chunk size 边界家族零 panic：每行要么 body 正确要么 Err，家族级断言零 panic

### Rule: header-matching-case-insensitive — 头部匹配大小写不敏感单源

场景: 小写与混合大小写 transfer-encoding 仍按 chunked 重组 等 2 项见证
  标签: critical
  测试:
    过滤: test_transfer_encoding_case_insensitive
    过滤: test_no_case_sensitive_header_prefix_match
    层级: 单元
  假设 小写与混合大小写 transfer-encoding 仍按 chunked 重组：响应头分别为 `transfer-encoding: chunked` 与 `Transfer-Encoding: CHUNKED`（经发小写头名的代理）
  当 小写与混合大小写 transfer-encoding 仍按 chunked 重组：`parse_http_response` 经 `header_value_contains` 辅助解析；头部字面前缀匹配封死：结构守卫扫描 http.rs 非测试源码
  那么 以下各条同时成立：
    - 小写与混合大小写 transfer-encoding 仍按 chunked 重组：两者均按 chunked 重组 body（`eq_ignore_ascii_case` 头名匹配 + token 不敏感包含）；无 `Content-Length` 时不再把 chunk 尺寸行混入 body
    - 头部字面前缀匹配封死：不含 `starts_with(` + 头名字面量的大小写敏感头匹配（头部判定一律走不敏感匹配）

### Rule: declared-framing-validated-on-both-close-forms — 声明帧在两种关流形态下都校验（2026-09-22 评审修订）

场景: 明文声明长度截断被拒 等 3 项见证
  标签: critical
  测试:
    过滤: test_plaintext_truncation_rejected_on_clean_close
    过滤: test_plaintext_truncated_chunked_rejected_on_clean_close
    过滤: test_chunked_terminator_in_data_lookalike_rejected
    层级: 单元
  假设 明文声明长度截断被拒：明文 server 声明 Content-Length 1000 实发 5 字节后干净关流；明文 chunked 无终止块被拒：明文 server 发出 `5\r\nhello\r\n` 后无 `0\r\n\r\n` 终止块即关流；chunked 数据块内同形字节串不充当终止块：明文 server 发出负载恰含 `0\r\n\r\n` 的数据块后无真终止块即关流
  当 明文声明长度截断被拒：单源 request 读取；明文 chunked 无终止块被拒：单源 request 读取；chunked 数据块内同形字节串不充当终止块：单源 request 读取
  那么 以下各条同时成立：
    - 明文声明长度截断被拒：`validate_response_framing` 返回 Err 点名实读与声明的差额 （截断 body 不再以 Ok 静默放行）
    - 明文 chunked 无终止块被拒：`validate_response_framing` 返回 Err 点名 chunked 截断；read-to-close 家族（无 CL 无 chunked）与完整响应零回归（既有往返场景仍过）
    - chunked 数据块内同形字节串不充当终止块：`chunked_body_terminated` 逐帧游走判不完整并返回 Err 点名 chunked 截断 （子串搜索的假通过面封死）

### Rule: host-header-authority — Host 头携带 authority 原样形式

场景: 非默认端口出现在 Host 头 等 3 项见证
  标签: critical
  测试:
    过滤: test_host_header_includes_port
    过滤: test_parse_url_authority_family
    过滤: test_minimal_http_request_round_trip
    层级: 单元
  假设 非默认端口出现在 Host 头：回环 server 记录收到的请求头，请求 `http://127.0.0.1:{port}/mcp`；authority 家族表驱动断言 host_header 形式：authority 家族: | 输入 authority | host_header | | example.com    | example.com | | 127.0.0.1:9090 | 127.0.0.1:9090 | | [::1]:8080     | [::1]:8080  | | [::1]          | [::1]       | | host:80        | host:80     |
  当 非默认端口出现在 Host 头：单源 `request` 发出；authority 家族表驱动断言 host_header 形式：`parse_url` 解析对应 URL；既有单源行为零回归：`test_minimal_http_parses_chunked_and_status` 与 `test_minimal_http_delimiting_precedence` 与 `test_minimal_http_body_bounded` 与 `test_minimal_http_request_round_trip` 与 `test_single_http_client_source` 与 `test_http_consumers_no_new_dependencies` 运行
  那么 以下各条同时成立：
    - 非默认端口出现在 Host 头：server 收到 `Host: 127.0.0.1:{port}`（authority 原样，RFC 9110 §7.2）
    - authority 家族表驱动断言 host_header 形式：`host_header` 等于表中形式（无端口不补 `:80`，IPv6 方括号保留）
    - 既有单源行为零回归：全部通过（Host 变更不破坏既有往返）

### Rule: consolidation-projection — 合并投影规则

场景: 思考流合并为单行 等 6 项见证
  标签: critical
  测试:
    过滤: test_consolidate_reasoning_deltas_single_line
    过滤: test_consolidate_text_deltas_single_line
    过滤: test_consolidate_tool_call_breaks_run
    过滤: test_consolidate_index_change_breaks_run
    过滤: test_consolidate_single_delta_passthrough_shape
    过滤: test_consolidate_non_delta_batch_untouched
    层级: 单元
  假设 思考流合并为单行：待合并的三条思考增量文本为 "The"、" user"、" asks"；助手文本按分支合并为单行：同一分支的三条文本增量依次为 "你好"、"，"、"世界" 且 index 均为 0；工具调用切断合并段：批次按序含以下事件: | 顺序 | 事件种类   | index | 文本 | | 1    | TextDelta  | 0     | a    | | 2    | ToolCall   |       |      | | 3    | TextDelta  | 0     | b    |；分支 index 变化切断：批次按序含 TextDelta(index=2,text=a) 与 TextDelta(index=1,text=b)， 另批含 TextDelta(index=0,text=a) 与 TextDelta(index=5,text=b)；单条 delta 退化为单行：批次仅含一条文本为 x 的思考增量
  当 思考流合并为单行：consolidate_deltas 合并该批次；助手文本按分支合并为单行：consolidate_deltas 合并该批次；工具调用切断合并段：consolidate_deltas 合并该批次；分支 index 变化切断：consolidate_deltas 分别合并两批；单条 delta 退化为单行：consolidate_deltas 合并该批次；纯工具回合透传不变：consolidate_deltas 处理不含任何 delta 的批次（如 [ToolCall]）
  那么 以下各条同时成立：
    - 思考流合并为单行：输出恰一条 ReasoningText 且 text 为三条增量按序直拼（The user asks，拼接保序）
    - 助手文本按分支合并为单行：输出恰一条 AssistantText 且 index=0、text 为三段按序直拼（你好，世界，无分隔符）
    - 工具调用切断合并段：输出三行且顺序为文本 a / 工具调用 / 文本 b，两段文本各自成行不跨工具拼接
    - 分支 index 变化切断：回退批与跳跃批各输出两行且各自保留原 index 与原文本 （index 回退或跳变切断；递增 0→1 为生产形状不切断）
    - 单条 delta 退化为单行：输出恰一条等文思考行且无其它事件
    - 纯工具回合透传不变：输出与原批次逐事件相等（不产生空合并行）

场景: turn_usage 行保真
  测试:
    过滤: test_consolidate_preserves_turn_usage_line
    层级: 单元
  当 consolidate_deltas 处理含 TurnUsage{7,3,5} 的混合批次
  那么 输出恰一条 turn_usage 行且三字段与原批次相等（150 真值不被合并吞掉）

### Rule: persistence-single-point — 落盘单点与行数收敛

场景: 词汇-版本门单源 等 2 项见证
  测试:
    过滤: test_min_session_version_pins_vocabulary_gates
    过滤: test_min_session_version_exhaustive_arms
    层级: 单元
  假设 事件种类全表；`min_session_version` 函数源码
  当 词汇-版本门单源：读取各事件种类的 min_session_version；词汇-版本门穷尽臂结构守卫：扫描 min_session_version 函数源码
  那么 以下各条同时成立：
    - 词汇-版本门单源：whole-block 两种类为 6、delta 两种类为 1（投影降级判定的知识单源）
    - 词汇-版本门穷尽臂结构守卫：不含 `_ =>` 通配臂（新增变体缺臂即编译失败，词汇-版本门无法被静默降为 v1）

### Rule: dual-form-compat — 双形态读取兼容与回放

场景: 万级 delta 流规模收敛 等 4 项见证
  标签: critical
  测试:
    过滤: test_consolidate_scales_thousand_deltas_to_single_line
    过滤: test_consolidate_idempotent
    过滤: test_consolidated_jsonl_physical_line_shape
    过滤: test_session_version6_registration_and_roundtrip
    层级: 单元
  假设 单层一千条同源思考增量；一条已合并事件；版本常量、migration 注册表与新种类的 serde 形态
  当 万级 delta 流规模收敛：单层一千条同源思考增量经合并投影；合并投影幂等：对合并输出再次执行 consolidate_deltas；落盘物理行形状：读回一条合并事件并检查其 JSONL 原文；新种类 roundtrip 与版本登记：读取版本常量、migration 注册表与新种类 serde 形态
  那么 以下各条同时成立：
    - 万级 delta 流规模收敛：输出恰一条事件（行数从 O(delta) 收敛为 O(块)，复现用户万五行会话形态）
    - 合并投影幂等：二次输出与一次输出逐事件相等（防双重合并回归）
    - 落盘物理行形状：单行 JSON 依次含 seq、ts、turn_id 三字段与 kind 对象，种类名为 reasoning_text 且文本字段为合并全文（snake_case 命名、整行无裸换行）
    - 新种类 roundtrip 与版本登记：CURRENT_SESSION_VERSION 为 6、session_migrations 含 v6 additive 步、 versioning 注册表钉字面量 6、两类事件以 snake_case 种类名 roundtrip， 且合成 v7 头以 VersionTooNew 拒绝（保护语义非静默跳过）

### Rule: origin-attribution — 字段级归因

场景: v11 写入旧头文件降级 等 3 项见证
  测试:
    过滤: test_v11_events_downgrade_to_v10_header
    过滤: test_v12_usage_omitted_into_v11_header
    过滤: test_v11_usage_line_with_legacy_keys_reads_on_v12_reader
    层级: 单元
  假设 v11 写入旧头文件降级：目标会话头版本为 v10；v12 写入 v11 头 omit usage 行：目标会话头版本为 v11；v11 存量 usage 行 v12 读取器零损失可读：存在携带 kind 内 subagent_id/agent_name 的 v11 usage 行
  当 v11 写入旧头文件降级：写入携带 origin / SubagentUsage 的事件；v12 写入 v11 头 omit usage 行：写入 v12 形态的 SubagentUsage 与 SubagentCacheGuard；v11 存量 usage 行 v12 读取器零损失可读：以 v12 读取器反序列化
  那么 以下各条同时成立：
    - v11 写入旧头文件降级：`consolidate_deltas_for_version` 按 `min_session_version` 单源 omit，旧读取器不 Corrupt
    - v12 写入 v11 头 omit usage 行：usage 行被 omit（v11 读取器会对新形态 Corrupt）而 cache_guard 行保留
    - v11 存量 usage 行 v12 读取器零损失可读：未知键被忽略、计量字段完整、归因回退 origin 单源

### Rule: debug-hygiene — 不落盘与单源

场景: 类别词表单源
  测试:
    过滤: test_debug_categories_single_source
    层级: 守卫
  当 遍历五类 category 常量
  那么 适配器、backoff、config、桥接层引用同一常量集而非字面量

### Rule: debug-wire — 调试词汇与行上限

调试发射面的**数据**在协议层，机制在 `shadow-debug`，两者必须分得清：本 crate 只定义有什么词，
不定义谁来发。通道是封闭枚举而非字符串——开放词表会把面板变成一组没人承诺渲染的列。

场景: 通道封闭与未知名拒绝 等 4 项见证
  测试:
    过滤: test_channels_catalogue_matches_enum
    过滤: test_unknown_channel_name_is_rejected
    过滤: test_levels_catalogue_matches_enum
    过滤: test_only_trace_and_verbose_emit
    过滤: test_unknown_level_name_is_rejected
    层级: 守卫
  假设 通道目录与枚举变体；第三方传入的自定字符串；档位目录与枚举变体；退役的六值词汇 `debug`
  当 逐项比对；解析；逐项比对；解析
  那么 以下各条同时成立：
    - 通道目录项与枚举变体一一对应且顺序一致，九个通道名精确相等
    - 未知通道返回错误并点名合法集合，绝不接受第三方自定义名
    - 档位只有一个四值词表（off/silent/trace/verbose），逐项对应
    - 只有 trace / verbose 发射行：silent 是默认档，机制装配但一行不产

场景: 行上限在 UTF-8 边界上截断 等 2 项见证
  标签: critical
  测试:
    过滤: test_truncate_leaves_short_messages_alone
    过滤: test_truncate_cuts_on_a_char_boundary
    过滤: test_field_roundtrips_on_the_wire
    层级: 单元
  假设 恰在上限内的消息；远超上限的多字节消息（历史形态：单条请求体 80,936 字节）；一条字段
  当 截断；截断；序列化再反序列化
  那么 以下各条同时成立：
    - 上限内的消息逐字未改
    - 截断按 `char` 计数并带 `…[truncated]` 标记，不切开多字节字符
    - 字段以 `key` / `value` 两键往返逐值相等

### Rule: lsp-diagnostics-injection — LSP 诊断注入面（contract 204 收编）

场景: 新注入变体进单一访问器 等 4 项见证
  测试:
    过滤: test_lsp_diagnostics_injected_in_reminder_accessor
    过滤: test_lsp_diagnostics_injected_is_audit_event
    过滤: test_lsp_diagnostics_injected_event_carries_summary_preview
    过滤: test_lsp_wire_v18_deserializes_v17_diagnostics_event
    层级: 单元
  假设 新注入变体进单一访问器：构造 LspDiagnosticsInjected 事件；新注入变体进审计投影：构造 LspDiagnosticsInjected 事件；注入事件携带摘要与预览：一次 drain 产出含 Error/Warning 计数与 caps 丢弃的注入块；v17 旧事件反序列化回退：一条不含 summary/preview 字段的 v17 形 lsp_diagnostics_injected 事件行
  当 新注入变体进单一访问器：调用 injected_reminder_text；新注入变体进审计投影：调用 is_audit_event；注入事件携带摘要与预览：LspDiagnosticsInjected 事件构造并序列化；v17 旧事件反序列化回退：以 v18 读取器反序列化
  那么 以下各条同时成立：
    - 新注入变体进单一访问器：返回 Some 且内容为注入体（注入族重建守卫含新变体）
    - 新注入变体进审计投影：返回 true（审计投影含该事件），且导出边按 172/174 同款对注入体 redaction
    - 注入事件携带摘要与预览：summary 含 severity 计数与丢弃数文案且 preview 为前 6 条注入行，既有 server/content 字段语义不变
    - v17 旧事件反序列化回退：两字段为空缺省且 server/content 语义不变（TUI 回退折叠单行）

### Rule: wire-vocabulary — 词汇 additive 注册

场景: wire v24 纯 additive 注册（2026-09-23 三次修订新增）
  测试:
    过滤: test_wire_v24_additive_kinds_roundtrip
    层级: 单元
  当 序列化/反序列化 memory_saved 与 memory_stale_reminder 事件并查迁移注册
  那么 v24 步注册为 header-identity、两变体 serde roundtrip、审计面含 MemoryStaleReminder（模型实收内容可追）而 MemorySaved 不进审计

### Rule: hook-rewake-event — 完成事件与 wire v30

场景: 事件 wire 往返 等 2 项见证
  标签: critical
  测试:
    过滤: test_hook_rewake_event_wire_roundtrip
    过滤: test_hook_rewake_event_version_gate
    层级: 单元
  假设 事件 wire 往返：一条含全部字段与一条缺省 output 的 HookRewake 事件；版本门钉 v30：HookRewake 事件与 min_session_version 词汇门
  当 事件 wire 往返：序列化后反序列化；版本门钉 v30：查询其最低会话版本
  那么 以下各条同时成立：
    - 事件 wire 往返：字段逐值相等且 type 词汇为 hook_rewake
    - 版本门钉 v30：恒为 30 且 CURRENT_SESSION_VERSION 为 30

### Rule: arguments-variable — 参数模板变量

场景: 有值整串替换 等 4 项见证
  测试:
    过滤: test_template_renders_shadow_arguments
    过滤: test_template_arguments_absent_preserves_literal
    过滤: test_template_arguments_single_pass
    过滤: test_template_four_variables_unchanged_by_arguments_slot
    层级: 单元
  假设 有值整串替换：正文含 `${SHADOW_ARGUMENTS}` 且变量槽带参数串；无值保留原文：正文含 `${SHADOW_ARGUMENTS}` 且变量槽为空；单趟不复合：参数串自身含另一变量形态；既有四变量消费面零扰动：既有四变量渲染调用不传参数槽
  当 有值整串替换：渲染；无值保留原文：渲染；单趟不复合：渲染；既有四变量消费面零扰动：渲染
  那么 以下各条同时成立：
    - 有值整串替换：该占位被参数串整串替换（输出：渲染后文本）
    - 无值保留原文：占位保留原文（输出：渲染后文本）
    - 单趟不复合：替换值不再被二次扫描（输出：渲染后文本）
    - 既有四变量消费面零扰动：输出与既有行为逐字节一致（输出：四变量渲染回归面）

### Rule: metrics-log-schema — metrics 文件家族单源

场景: header roundtrip 等 2 项见证
  标签: critical
  测试:
    过滤: test_metrics_log_header_roundtrip
    过滤: test_metrics_sample_record_roundtrip
    层级: 单元
  假设 header roundtrip：构造的 MetricsLogHeader；样本记录 roundtrip：构造的 MetricsSampleRecord（含 hot_threads 与 None 降级字段）
  当 header roundtrip：serde 序列化再反序列化；样本记录 roundtrip：serde 序列化再反序列化
  那么 以下各条同时成立：
    - header roundtrip：逐字段相等且 format 为 shadow-metrics-log、版本为 1
    - 样本记录 roundtrip：逐字段相等且 Option 字段省略回填语义正确

### Rule: resource-alert-event — 资源告警事件

场景: wire 纪律 等 2 项见证
  标签: critical
  测试:
    过滤: test_resource_alert_wire_discipline
    过滤: test_resource_alert_downgrade_omitted
    层级: 单元
  假设 wire 纪律：EventKind::ResourceAlert 实例；低版本会话省略告警行：目标会话版本低于 ResourceAlert 引入版本
  当 wire 纪律：序列化并查词汇表属性；低版本会话省略告警行：投影写盘
  那么 以下各条同时成立：
    - wire 纪律：type 为 resource_alert、min_session_version 为引入版本、persists_mid_turn 为 true、is_audit_event 为 false
    - 低版本会话省略告警行：该事件行被省略且其余行不受影响

### Rule: proxy-endpoint-parse — 代理端点解析（critical）

场景: 默认端口按 scheme 推导 等 6 项见证
  标签: critical
  测试:
    过滤: test_proxy_default_ports
    过滤: test_proxy_rejects_unsupported_scheme
    过滤: test_proxy_userinfo_percent_decoded
    过滤: test_proxy_without_credentials
    过滤: test_proxy_username_without_password_rejected
    过滤: test_proxy_socks5_empty_password_rejected
    层级: 单元
  假设 默认端口按 scheme 推导：http/https/socks5/socks5h/裸 host:port/IPv6 literal 各形态；不支持的 scheme 与畸形端口被拒：ftp/socks4/空 host/非数字端口；userinfo 百分号解码与脱敏形态：含百分号编码的 user:pass；无凭据端点的 greeting 与 redacted 原样：无 userinfo 的 http/socks5h 端点；有用户名无口令被拒：http://user@proxy（缺口令）；socks5 空口令被拒：socks5://user:@p
  当 默认端口按 scheme 推导：解析 ProxyEndpoint；不支持的 scheme 与畸形端口被拒：解析；userinfo 百分号解码与脱敏形态：解析并取凭据/redacted/Debug 形态；无凭据端点的 greeting 与 redacted 原样：解析；有用户名无口令被拒：解析；socks5 空口令被拒：解析
  那么 以下各条同时成立：
    - 默认端口按 scheme 推导：端口缺省时按 scheme 取 80/443/1080，显式端口与裸端口、IPv6 端口优先
    - 不支持的 scheme 与畸形端口被拒：一律拒绝
    - userinfo 百分号解码与脱敏形态：解码正确、redacted 与 Debug 永不回显明文口令
    - 无凭据端点的 greeting 与 redacted 原样：credentials 为 None、redacted 等于原串、greeting 为 no-auth
    - 有用户名无口令被拒：拒绝且文案含 "without a password"
    - socks5 空口令被拒：拒绝且文案含 "non-empty password"

场景: 凭据超 RFC 1929 长度被拒不截断 等 4 项见证
  测试:
    过滤: test_socks5_credential_length_is_refused_not_truncated
    过滤: test_proxy_rejects_empty_host
    过滤: test_userinfo_round_trips_non_ascii
    过滤: test_host_rejects_what_reqwest_rejects
    层级: 单元
  假设 凭据超 RFC 1929 长度被拒不截断：256 字节口令；空 host 形态被拒：http://@ / http://u:p@ / http://[]:80 / 非 IPv6 literal；非 ASCII 凭据往返不损坏：UTF-8 百分号编码的 user:pass；reqwest 拒绝的 host 在解析期拒绝：%zz / a:b / ho]st 等 reqwest 拒形
  当 凭据超 RFC 1929 长度被拒不截断：解析；空 host 形态被拒：解析；非 ASCII 凭据往返不损坏：解析并重建 url_with_credentials；reqwest 拒绝的 host 在解析期拒绝：解析
  那么 以下各条同时成立：
    - 凭据超 RFC 1929 长度被拒不截断：拒绝且文案含 "255 bytes"
    - 空 host 形态被拒：全部拒绝（reqwest 投影不再 panic）
    - 非 ASCII 凭据往返不损坏：口令字节逐字一致（不再被 Latin-1 污染）
    - reqwest 拒绝的 host 在解析期拒绝：解析期拒绝；裸 IPv6 ::1 仍接受且 authority 自动加括号

### Rule: proxy-credentials-redaction — 代理凭据脱敏（critical）

场景: 解析错误永不回显口令 等 3 项见证
  标签: critical
  测试:
    过滤: test_proxy_errors_redact_userinfo
    过滤: test_bare_url_userinfo_is_redacted_in_errors
    过滤: test_report_line_redacts
    层级: 单元
  假设 解析错误永不回显口令：畸形端口/scheme/host 的含口令 URL；裸 user:pass@host:port 形态错误也脱敏：无 scheme 的 *_PROXY 形态含口令；report_line 脱敏：含口令的 plan
  当 解析错误永不回显口令：解析失败取错误串；裸 user:pass@host:port 形态错误也脱敏：解析失败；report_line 脱敏：生成 report_line
  那么 以下各条同时成立：
    - 解析错误永不回显口令：错误串零次出现明文口令、含 <redacted>
    - 裸 user:pass@host:port 形态错误也脱敏：错误串回显 <redacted> 而非口令；合法裸形态仍解析出口令
    - report_line 脱敏：含 source 标签、零次口令、含 <redacted>

### Rule: proxy-plan-source — 代理计划来源与回退

场景: 环境变量展开与缺失具名 等 3 项见证
  测试:
    过滤: test_proxy_env_expansion_and_missing_var
    过滤: test_proxy_env_fallback_and_precedence
    过滤: test_proxy_absent_means_direct
    层级: 单元
  假设 环境变量展开与缺失具名：URL 内含 ${VAR} 凭据；env 回退与优先级 config > env：HTTPS_PROXY/HTTP_PROXY/ALL_PROXY 与显式 config；无代理即直连：config 与 env 均无代理
  当 环境变量展开与缺失具名：build 并查缺失变量；env 回退与优先级 config > env：build 并取 endpoint；无代理即直连：build
  那么 以下各条同时成立：
    - 环境变量展开与缺失具名：展开成功取到值；缺失变量报错含变量名
    - env 回退与优先级 config > env：https 优先 HTTPS_PROXY、http 优先 HTTP_PROXY、ALL_PROXY 兜 scheme；显式 config 覆盖一切且 source 标 Config
    - 无代理即直连：返回 None（直连）

### Rule: no-proxy-matching — no_proxy 匹配规则

场景: 绝对 FQDN 尾点归一化匹配 等 5 项见证
  标签: critical
  测试:
    过滤: test_no_proxy_matches_absolute_fqdn_with_trailing_dot
    过滤: test_no_proxy_and_loopback_bypass
    过滤: test_no_proxy_empty_still_excludes_loopback
    过滤: test_no_proxy_rejects_unhonorable_entries
    过滤: test_loopback_covers_ipv4_mapped_ipv6
    层级: 单元
  假设 绝对 FQDN 尾点归一化匹配：no_proxy 含 corp.example，目标为 corp.example.（带根点绝对形）；复合条目全覆盖：localhost、CIDR 10/8、域后缀 .corp、::1、单 IP 192.168.1.7；空 no_proxy 仍排 loopback：无 no_proxy 配置；不可解析条目被丢弃不降级：含 /33 非法 CIDR 与 host:port 条目混排；IPv4 映射 IPv6 loopback 覆盖：::ffff:127.x 形
  当 绝对 FQDN 尾点归一化匹配：匹配；复合条目全覆盖：匹配一组目标；空 no_proxy 仍排 loopback：匹配 loopback 与非 loopback；不可解析条目被丢弃不降级：parse 并 render_entries；IPv4 映射 IPv6 loopback 覆盖：匹配
  那么 以下各条同时成立：
    - 绝对 FQDN 尾点归一化匹配：尾点归一化后命中；不同域不命中
    - 复合条目全覆盖：localhost/127.x/::1/子域.corp/corp/10.x/该 IP 全命中；无关域与邻近 IP 不命中
    - 空 no_proxy 仍排 loopback：localhost/127/::1 恒命中，10.x 不命中
    - 不可解析条目被丢弃不降级：合法 CIDR 仍生效，畸形条目被剔除（不变成永不匹配的字面量）
    - IPv4 映射 IPv6 loopback 覆盖：视为 loopback 命中

### Rule: socks5-wire — SOCKS5 协议字节（critical）

场景: CONNECT 请求 ATYP 与认证包 等 6 项见证
  标签: critical
  测试:
    过滤: test_socks5_packets
    过滤: test_socks5_reply_validation
    过滤: test_socks5_connect_reply_version_checked
    过滤: test_socks5_offers_only_the_configured_method
    过滤: test_socks5_no_auth_reply_rejected_when_credentials_configured
    过滤: test_socks5_local_resolution_failure_is_named
    层级: 单元
  假设 CONNECT 请求 ATYP 与认证包：socks5h 域名目标、socks5 已解析 IPv4 目标、带凭据端点；回复长度与状态校验：IPv4/IPv6/域名三种 ATYP 回复与 method 回复；版本字节校验：错误版本的 connect/auth 回复；只提供已配置 method：有凭据与无凭据端点；有凭据时拒 no-auth 选择：已配置凭据端点收到 0x00 method 选择；socks5 本地解析失败具名：socks5:// 端点对不可解析名
  当 CONNECT 请求 ATYP 与认证包：构造 CONNECT 请求与认证请求；回复长度与状态校验：查回复长度并校验 connect/method；版本字节校验：校验；只提供已配置 method：取 greeting；有凭据时拒 no-auth 选择：校验；socks5 本地解析失败具名：构造 CONNECT
  那么 以下各条同时成立：
    - CONNECT 请求 ATYP 与认证包：ATYP=3 域名长+名、ATYP=1 IPv4 四字节；认证包头 [0x01,ulen,u,plen,p]
    - 回复长度与状态校验：长度正确、成功/失败/无可接受 method/需认证各态分辨
    - 版本字节校验：具名拒绝（unexpected SOCKS5 version / auth version）
    - 只提供已配置 method：有凭据仅 [0x05,0x01,0x02]，无凭据仅 [0x05,0x01,0x00]
    - 有凭据时拒 no-auth 选择：拒绝（防静默丢凭据）；无凭据端点 0x00 是期望路径
    - socks5 本地解析失败具名：报错提示改用 socks5h（不静默代发域名）

### Rule: http-connect-tunnel — HTTP CONNECT 隧道

场景: CONNECT 头与 407 处理
  测试:
    过滤: test_connect_request_and_response
    层级: 单元
  假设 含凭据 http 端点
  当 构造 CONNECT 头并校验 200/407 响应
  那么 头含 Host 与 Proxy-Authorization: Basic；407 报错含 407 且不回显凭据

### Rule: proxy-transport-integration — 代理传输集成（critical）

场景: 明文目标走绝对形请求行 等 6 项见证
  标签: critical
  测试:
    过滤: test_http_proxy_absolute_form
    过滤: test_https_proxy_connect_tunnel_and_auth
    过滤: test_proxy_connect_auth_refusal
    过滤: test_socks5_handshake_direct
    过滤: test_socks5_and_socks5h_target_encoding
    过滤: test_socks5_domain_shaped_reply_is_accepted
    层级: 集成
  假设 明文目标走绝对形请求行：loopback 记录代理 + 非 loopback 明文目标；HTTPS CONNECT 隧道与认证头：loopback CONNECT 代理 + 含凭据端点；407 拒绝对端具名：返回 407 的代理；socks5h 域名直发：loopback SOCKS5 服务器 + socks5h 端点；socks5 与 socks5h 两种目标编码：同一 localhost 目标分别走 socks5 与 socks5h；域名形 BND.ADDR 回复被接受：服务器回 ATYP=3 域名 BND.ADDR
  当 明文目标走绝对形请求行：安装 plan 并发 http::request；HTTPS CONNECT 隧道与认证头：negotiate_tunnel；407 拒绝对端具名：negotiate_tunnel；socks5h 域名直发：negotiate_tunnel；socks5 与 socks5h 两种目标编码：negotiate_tunnel；域名形 BND.ADDR 回复被接受：negotiate_tunnel
  那么 以下各条同时成立：
    - 明文目标走绝对形请求行：请求行为 GET http://host/path HTTP/1.1 绝对形
    - HTTPS CONNECT 隧道与认证头：头含 CONNECT/Host/Basic 认证，且密码不以明文出现在任何代理头
    - 407 拒绝对端具名：报错含 407 且含代理地址
    - socks5h 域名直发：服务器记录 ATYP=3 域名与端口（域名交给代理解析）
    - socks5 与 socks5h 两种目标编码：socks5h 发域名(ATYP=3)，socks5 本地解析发地址(ATYP=1/4)
    - 域名形 BND.ADDR 回复被接受：隧道建立成功（不再误判 short reply）

场景: 有凭据 greeting 只发 userpass 等 6 项见证
  标签: critical
  测试:
    过滤: test_socks5_authenticated_greeting_offers_only_userpass
    过滤: test_socks5_userpass_auth
    过滤: test_socks5_auth_failure
    过滤: test_proxy_unreachable_does_not_fall_back
    过滤: test_loopback_bypasses_configured_proxy
    过滤: test_no_proxy_env_is_honored
    层级: 集成
  假设 有凭据 greeting 只发 userpass：需认证服务器 + 含凭据端点；userpass 认证正向：需认证服务器 + user:pass 端点 + 本地可解析目标；认证失败具名：错误口令；代理不可达不回落直连：死代理 + 目标服务器；loopback 目标绕过已配置代理：死代理已安装 + loopback 目标；NO_PROXY 环境变量生效：NO_PROXY 含 192.0.2.0/24 + 死代理
  当 有凭据 greeting 只发 userpass：取 greeting；userpass 认证正向：negotiate_tunnel；认证失败具名：negotiate_tunnel；代理不可达不回落直连：发请求；loopback 目标绕过已配置代理：发请求；NO_PROXY 环境变量生效：对匹配 host 发请求
  那么 以下各条同时成立：
    - 有凭据 greeting 只发 userpass：仅 [0x05,0x01,0x02]
    - userpass 认证正向：隧道建立且发 IPv4 ATYP=1
    - 认证失败具名：报错含 "authentication failed" 且服务器记录 auth-failed
    - 代理不可达不回落直连：报错含 proxy 与代理地址，目标服务器零命中（绝不直连）
    - loopback 目标绕过已配置代理：直连成功，目标命中一次（内置 loopback 排除优先于 plan）
    - NO_PROXY 环境变量生效：直连失败为 DIRECT connect 错误（不含 proxy 字样），目标零命中

### Rule: redact-tree — 递归键匹配遍历单源（critical）

场景: 敏感叶子被替换而非污染兄弟 等 6 项见证
  标签: critical
  测试:
    过滤: test_redact_tree_replaces_sensitive_leaves
    过滤: test_redact_tree_dotted_path_predicate
    过滤: test_redaction_traversal_single_source
    过滤: test_provider_credential_leaves_single_source
    过滤: test_redact_sensitive_leaves_leaf_vocabulary
    过滤: test_redact_tree_mapped_applies_the_string_hook
    层级: 单元
  假设 敏感叶子被替换而非污染兄弟：嵌套 JSON 含 provider.deepseek.api_key、tool_call.args.token、list[0].password；点分路径谓词判定：谓词依赖完整点分路径（provider.* 前缀族）；遍历单源结构守卫：shadow-config 与 shadow-audit 的递归键匹配；provider 凭据叶子词表单源：execpolicy 安全键分类与 config reload 重启门；redact_sensitive_leaves 叶子词表：含大小写混合 API_KEY、Authorization: Bearer、数组元素；mapped 形态把每个字符串叶子过 hook：字符串 hook 包 [..]，值含敏感与非敏感
  当 敏感叶子被替换而非污染兄弟：redact_tree 走 sensitive_leaf 谓词；点分路径谓词判定：同名片段出现在 provider 与非 provider 分支；遍历单源结构守卫：扫描两 crate 生产段源码；provider 凭据叶子词表单源：扫描两 crate 生产段源码；redact_sensitive_leaves 叶子词表：redact_sensitive_leaves；mapped 形态把每个字符串叶子过 hook：redact_tree_mapped
  那么 以下各条同时成立：
    - 敏感叶子被替换而非污染兄弟：三个敏感叶子变 <redacted>，model/keep 等非敏感值逐字保留
    - 点分路径谓词判定：仅 provider 分支命中，其余路径 KEEP
    - 遍历单源结构守卫：均委托 shadow_protocol::redact_tree，无自建递归实现
    - provider 凭据叶子词表单源：均调 protocol 的 is_provider_credential_key，且不带私有凭据叶子字面量
    - redact_sensitive_leaves 叶子词表：叶子大小写不敏感命中、数组按围键递归、非敏感叶子逐字保留
    - mapped 形态把每个字符串叶子过 hook：每个字符串叶子（含 <redacted> 标记）都过 hook，非字符串原样；恒等形态等于 redact_tree

场景: 谓词收到精确点分路径 等 5 项见证
  测试:
    过滤: test_redact_walk_paths_reach_deep_leaves_dotted
    过滤: test_redact_walk_paths_match_join_byte_for_byte
    过滤: test_strip_sensitive_leaves_removes_fields
    过滤: test_is_sensitive_key_covers_prefixed_credential_names
    过滤: test_is_sensitive_key_redacts_prefixed_leaves_in_trees
    层级: 单元
  假设 谓词收到精确点分路径：嵌套 a.b.c 与顶层 top；路径缓冲与 join(".") 逐字节一致：空组件键（""、中间空段）；strip 形态整字段移除：请求体含 api_key/Authorization/token 字段；前缀+类词凭据名命中：api_token/github_token/db_password/aws_secret_access_key/my_service_api_key/x-api-key；前缀凭据叶在树中被替换：mcp env 含 API_TOKEN/GITHUB_TOKEN 与 region
  当 谓词收到精确点分路径：redact_tree 用记录谓词；路径缓冲与 join(".") 逐字节一致：redact_tree 用记录谓词；strip 形态整字段移除：strip_sensitive_leaves；前缀+类词凭据名命中：is_sensitive_key；前缀凭据叶在树中被替换：redact_sensitive_leaves
  那么 以下各条同时成立：
    - 谓词收到精确点分路径：谓词依次收到 "a"/"a.b"/"a.b.c"/"top"
    - 路径缓冲与 join(".") 逐字节一致：谓词路径与 join(".") 逐字节相等（".x"、"a..b"），缓冲是分配细节不改语义
    - strip 形态整字段移除：字段名与值一并消失（非 redact），兄弟结构原样
    - 前缀+类词凭据名命中：全部命中；keyboard/tokenize/keynote 等形似词不命中；历史精确词表仍命中
    - 前缀凭据叶在树中被替换：凭据叶变 <redacted>，region 保留

### Rule: sanitize-url-userinfo — URL userinfo 脱敏专支（critical）

场景: scheme://user:pass@host 的口令被脱敏 等 4 项见证
  标签: critical
  测试:
    过滤: test_sanitize_text_redacts_url_userinfo
    过滤: test_sanitize_text_redacts_userinfo_anywhere_in_the_text
    过滤: test_userinfo_probe_rejects_a_non_scheme_letter_run
    过滤: test_sanitize_text_covers_refresh_and_id_token_names
    过滤: test_sanitize_text_userinfo_non_ascii_does_not_smuggle
    层级: 单元
  假设 scheme://user:pass@host 的口令被脱敏：https://alice:s3cret@api.corp/v1?q=1: unexpected status 401；句中与包裹形态的 URL：句中、双引号内、单引号内、括号内、冒号之后，以及 http / 大写 HTTPS / `svn+ssh` 三种 scheme；scheme 前提判定：`a1://b:c@d` 与 `x_y://b:c@d` 两段非 scheme 的字母串，与 `x y://b:c@d` 这段真 URL；refresh_token/id_token 复合名命中：{"refresh_token": "r3fresh", "id_token": "1d"}；userinfo 非 ASCII 不半脱敏：userinfo 含非 ASCII 字节 s3crét
  当 scheme://user:pass@host 的口令被脱敏：sanitize_text；句中与包裹形态的 URL：sanitize_text；scheme 前提判定：userinfo_secret_end；refresh_token/id_token 复合名命中：sanitize_text；userinfo 非 ASCII 不半脱敏：sanitize_text
  那么 以下各条同时成立：
    - scheme://user:pass@host 的口令被脱敏：s3cret 被脱敏、@ 之后逐字保留；裸 user（://user@）是登录提示不脱敏
    - 句中与包裹形态的 URL：八种形态全部脱敏且 `@` 之后逐字保留——旧判定要求 scheme 之前的**全部**字节都是字母，只在 URL 位于串首时成立，句中/引号内/括号内的凭据因此原样流进错误消息与日志
    - scheme 前提判定：真 scheme 才脱敏；`a1://` 与 `x_y://` 不是 scheme（字母串紧邻标识符字节），`x://` 前是分隔符则仍是 URL
    - refresh_token/id_token 复合名命中：两个复合名都脱敏（整词叶子匹配不再漏 token 子串）
    - userinfo 非 ASCII 不半脱敏：整段 userinfo 原样保留（拒半脱敏，切断凭据是谎言）

### Rule: uri-file-url — file:// URI 编解码

场景: POSIX 反斜杠文件名逐字保留 等 6 项见证
  测试:
    过滤: test_uri_file_url_keeps_posix_backslash_filename_verbatim
    过滤: test_uri_file_url_encodes_ctl_and_always_unsafe
    过滤: test_uri_file_url_encodes_url_significant_characters
    过滤: test_uri_file_path_decodes_and_restores
    过滤: test_uri_round_trip
    过滤: test_uri_drive_form_is_produced_and_consumed
    层级: 单元
  假设 POSIX 反斜杠文件名逐字保留：POSIX 路径 /tmp/a\b.txt；控制字符与恒危字符百分号编码：路径含 |、"、TAB；URL 语义字符编码与非 ASCII 直通：空格/#/%/? 与 UTF-8 中文路径；file_path 解码与畸形输入：%20 解码、C:/ 形态、尾单 %/坏 hex、非 file 输入；往返一致：空格/中文/%/? 混合路径；盘符形态产生与消费跨平台中立：file:///C:/... 与 POSIX /C:/... 路径
  当 POSIX 反斜杠文件名逐字保留：file_url 再 file_path 往返；控制字符与恒危字符百分号编码：file_url；URL 语义字符编码与非 ASCII 直通：file_url；file_path 解码与畸形输入：file_path；往返一致：file_path(file_url(p)) 往返；盘符形态产生与消费跨平台中立：file_path / file_url
  那么 以下各条同时成立：
    - POSIX 反斜杠文件名逐字保留：反斜杠逐字保留（不改写成 /，否则指向不存在文件）
    - 控制字符与恒危字符百分号编码：编码为 %7C/%22/%09 且 file_path 还原
    - URL 语义字符编码与非 ASCII 直通：%20/%23/%25/%3F 编码，非 ASCII 以 UTF-8 直通
    - file_path 解码与畸形输入：正常解码、盘符形态还原、畸形 % 逐字保留不 panic、非 file 输入借用直通
    - 往返一致：与原路径逐字节相等
    - 盘符形态产生与消费跨平台中立：解码侧任何平台都折叠为可用路径；编码侧盘符形 wire 形态逐字保留

### Rule: question-payload — AskUserQuestion 载荷边界（critical）

场景: 合法载荷边界内校验且往返值相等 等 4 项见证
  标签: critical
  测试:
    过滤: test_question_payload_bounds_valid
    过滤: test_question_payload_bounds_rejected
    过滤: test_question_payload_uniqueness_rejected
    过滤: test_answer_wire_unknown_fields_rejected
    层级: 单元
  假设 合法载荷边界内校验且往返值相等：1 问 2 选、4 问 4 选、header 恰为上限字符；出界载荷逐项具名拒绝：0/5 问、1/5 选、13 字符 header、未知字段；重复问题与重复选项标签拒绝：跨问题重复问题文本、单问题内重复 label；answer 侧未知字段拒绝：answer 各结构带额外键、kind 拼写错、缺必需变体键
  当 合法载荷边界内校验且往返值相等：QuestionPayload::parse 再序列化重解析；出界载荷逐项具名拒绝：parse；重复问题与重复选项标签拒绝：parse；answer 侧未知字段拒绝：parse
  那么 以下各条同时成立：
    - 合法载荷边界内校验且往返值相等：全部校验通过且重建值相等；工具名恒为 AskUserQuestion
    - 出界载荷逐项具名拒绝：每例拒绝且错误文案点名出界字段（questions/options/header/unknown field）
    - 重复问题与重复选项标签拒绝：拒绝且文案点名重复的问题文本/标签
    - answer 侧未知字段拒绝：分别得 unknown-field / unknown-variant / missing-field 错误

### Rule: lock-poison — 锁 poison 单策略（critical）

场景: poison 处理全仓唯一归口 等 5 项见证
  标签: critical
  测试:
    过滤: test_poison_handling_has_one_home
    过滤: test_lock_recovers_from_poison
    过滤: test_rwlock_read_and_write_recover_from_poison
    过滤: test_lock_verified_panics_on_poison
    过滤: test_lock_verified_passes_a_healthy_lock
    层级: 单元
  假设 poison 处理全仓唯一归口：扫描全 workspace 生产段源码；recover 形态从 poison 读出值：Mutex 被 panic poison；RwLock 读写双 recover：RwLock 被写 panic poison；verified 形态遇 poison 拒绝：Mutex 被 poison；verified 形态健康锁放行：健康 Mutex
  当 poison 处理全仓唯一归口：查 PoisonError::into_inner / 具名 poison 文案；recover 形态从 poison 读出值：lock(&mutex)；RwLock 读写双 recover：read / write；verified 形态遇 poison 拒绝：lock_verified；verified 形态健康锁放行：lock_verified
  那么 以下各条同时成立：
    - poison 处理全仓唯一归口：仅 lock.rs 实现面出现，其余全部走 lock/read/write/*_verified
    - recover 形态从 poison 读出值：值仍可读（7）
    - RwLock 读写双 recover：读 recover、写 recover 且串接生效
    - verified 形态遇 poison 拒绝：panic（verified 立场拒绝 poison 态）
    - verified 形态健康锁放行：读出 41

### Rule: git-probe — git 仓库根探测

场景: 自深层向上找到仓库根 等 4 项见证
  测试:
    过滤: test_walk_up_finds_root_from_depth
    过滤: test_worktree_pointer_file_counts_as_repo
    过滤: test_no_repo_outside_checkout
    过滤: test_relative_path_normalized_against_process_cwd
    层级: 单元
  假设 自深层向上找到仓库根：从 manifest 目录任深探测；worktree 指针文件视同仓库：.git 是 FILE（gitdir: 指针）；无仓库返回 None：无 .git 的嵌套临时链；相对路径先归一化再探测：相对路径 src
  当 自深层向上找到仓库根：git_repository_root；worktree 指针文件视同仓库：git_repository_root；无仓库返回 None：git_repository_root；相对路径先归一化再探测：与进程 cwd join 后的绝对路径对比探测
  那么 以下各条同时成立：
    - 自深层向上找到仓库根：返回含 .git 的根
    - worktree 指针文件视同仓库：该目录即被认作仓库根
    - 无仓库返回 None：None（或仅宿主 / 根的异常 .git）
    - 相对路径先归一化再探测：归一化后二者一致（不把 cwd 的仓库错记到相对路径）

### Rule: env-expand — 环境变量展开（critical）

场景: 存在变量解析 等 6 项见证
  标签: critical
  测试:
    过滤: test_expand_env_vars_resolves_present_variable
    过滤: test_expand_env_vars_default_syntax_falls_back
    过滤: test_expand_env_vars_missing_collected_and_verbatim
    过滤: test_expand_env_vars_values_are_not_rescanned
    过滤: test_expand_env_vars_malformed_form_kept_verbatim
    过滤: test_expand_env_vars_empty_default_resolves_empty
    层级: 单元
  假设 存在变量解析：Bearer ${PROBE_TOKEN} 且变量存在；默认语法回退：${MISSING_VAR:-fallback}；缺失变量收集且原样保留：${A_X} 与 ${B_Y} 均缺失；值不二次扫描：变量值自身含 ${...}；畸形形态逐字保留：未闭合 ${ 与非法前导数字 ${1BAD}；空默认解析为空：[${VAR:-}]
  当 存在变量解析：expand_env_vars；默认语法回退：expand_env_vars；缺失变量收集且原样保留：expand_env_vars；值不二次扫描：expand_env_vars；畸形形态逐字保留：expand_env_vars；空默认解析为空：expand_env_vars
  那么 以下各条同时成立：
    - 存在变量解析：替换为值且 missing 空
    - 默认语法回退：取 fallback 且不计 missing
    - 缺失变量收集且原样保留：原文保留、missing 收集 A_X 与 B_Y
    - 值不二次扫描：值按字面量落位（env 值不能走私二次查找）
    - 畸形形态逐字保留：畸形段逐字保留、合法 ${OK} 正常替换、不计 missing
    - 空默认解析为空：解析为 []

场景: 合法变量名规则
  测试:
    过滤: test_valid_var_name_rejects_bad_leading_chars
    层级: 单元
  假设 A_1/_ok 合法；空/1bad/has-dash/has.dot 非法
  当 valid_var_name
  那么 判定一致

### Rule: template-render-vars — 模板变量渲染（critical）

场景: SHADOW_ARGUMENTS 有值整串替换 等 6 项见证
  标签: critical
  测试:
    过滤: test_render_template_variables_all_present
    过滤: test_render_template_variables_absent_sources_kept_verbatim
    层级: 单元
  假设 SHADOW_ARGUMENTS 有值整串替换：arguments=Some("fix the flaky test")；SHADOW_ARGUMENTS 无值保留原文：arguments=None；SHADOW_ARGUMENTS 单趟不复合：参数串自身含另一变量形态；既有四变量零扰动：arguments=None 且四变量齐全；四变量齐全渲染：SKILL_DIR/PROJECT_DIR/SESSION_ID/EFFORT 全有值；缺源变量逐字保留：SKILL_DIR/SESSION_ID/EFFORT 缺源
  当 SHADOW_ARGUMENTS 有值整串替换：render_template_variables；SHADOW_ARGUMENTS 无值保留原文：render；SHADOW_ARGUMENTS 单趟不复合：render；既有四变量零扰动：render；四变量齐全渲染：render；缺源变量逐字保留：render
  那么 以下各条同时成立：
    - SHADOW_ARGUMENTS 有值整串替换：${SHADOW_ARGUMENTS} 被参数串整串替换
    - SHADOW_ARGUMENTS 无值保留原文：占位保留原文
    - SHADOW_ARGUMENTS 单趟不复合：替换值不再被二次扫描
    - 既有四变量零扰动：输出与既有行为逐字节一致；散文里无关 arguments 字样逐字保留
    - 四变量齐全渲染：四变量各自替换
    - 缺源变量逐字保留：缺源占位逐字保留、有源 PROJECT_DIR 替换

场景: 未知形态不动 等 2 项见证
  测试:
    过滤: test_render_template_variables_unknown_forms_untouched
    过滤: test_render_template_variables_values_not_rescanned
    层级: 单元
  假设 未知形态不动：${NOT_A_SHADOW_VAR} 等非 SHADOW_ 变量；值不二次扫描：SKILL_DIR 值含 ${SHADOW_PROJECT_DIR}
  当 未知形态不动：render；值不二次扫描：render
  那么 以下各条同时成立：
    - 未知形态不动：全部逐字保留
    - 值不二次扫描：值按字面量落位不二次展开

### Rule: text-display-supplement — 文本投影补充面（critical）

场景: count_phrase 单复数与异根复数 等 5 项见证
  标签: critical
  测试:
    过滤: test_count_phrase_singular_plural_forms
    过滤: test_display_result_body_drops_trailing_blank_lines
    过滤: test_display_result_body_handles_empty_envelope
    过滤: test_display_result_body_preserves_crlf_free_body_bytes
    过滤: test_hook_attribution_names_the_plugin_not_the_machine
    层级: 单元
  假设 count_phrase 单复数与异根复数：0/1/2 与异根复数（definition/results）；尾部空行随信封闭合一并移除：信封闭合标记后带空行；空信封产出空正文：命令无输出仅信封对；正文缩进字节逐字保留：正文含前导空格与 TAB；hook 归因投影点名插件不点名机器：config 钩子、Lua 模块（含 #hook 与历史绝对路径）、代码内标签、operator 命名
  当 count_phrase 单复数与异根复数：count_phrase；尾部空行随信封闭合一并移除：display_result_body；空信封产出空正文：display_result_body；正文缩进字节逐字保留：display_result_body；hook 归因投影点名插件不点名机器：hook_attribution
  那么 以下各条同时成立：
    - count_phrase 单复数与异根复数：1 用单数、其余用复数、异根换词正确
    - 尾部空行随信封闭合一并移除：空行随信封闭合移除（闭合标记是最后标记）
    - 空信封产出空正文：产出空正文（不出现标记行）
    - 正文缩进字节逐字保留：缩进字节逐字保留（不 trim，diff/表格按原样渲染）
    - hook 归因投影点名插件不点名机器：config 归 config、Lua 归模块名（历史绝对路径也折叠为模块名）、代码标签逐字、operator 命名逐字不归 config

### Rule: fnv1a-single-source — FNV-1a 哈希单源（critical）

场景: 输出字节稳定契约 等 2 项见证
  标签: critical
  测试:
    过滤: test_fnv1a_output_unchanged
    过滤: test_fnv1a_single_source
    层级: 单元
  假设 输出字节稳定契约：shadow-prefix / 空串 / 同异串；算法常量单源结构守卫：全 workspace 扫描 FNV-1a 算法常量
  当 输出字节稳定契约：fnv1a；算法常量单源结构守卫：查 0xcbf29ce484222325 / 0x00000100000001b3
  那么 以下各条同时成立：
    - 输出字节稳定契约：输出钉死（持久指纹与 Lua 脚本依赖这些精确值）
    - 算法常量单源结构守卫：仅 hashing.rs 生产段可携带，其余 crate 一律调 shadow_protocol::fnv1a

### Rule: hex-lower-single-source — 十六进制编码单源（critical）

小写十六进制编码在本仓不是一个显示细节，而是**身份**：file-history 的 blob 键、守护进程的
公钥与中继签名、vault 临时文件随机后缀、`shadow.hashing.sha256` 的 attestation，全部以这个
字符串寻址或被逐字节比对。编码若在大小写、宽度、分隔符上分叉，产出的是「看起来对、指错对象」
的字符串，而错误只在很久之后以「文件历史丢了内容」的形式浮现。

场景: 编码形状钉死 等 2 项见证
  标签: critical
  测试:
    过滤: test_hex_lower_shape_is_pinned
    过滤: test_hex_encoding_is_single_source
    层级: 单元
  假设 编码形状：空串、`00 ff 1a`、单位节；单源结构守卫：全 workspace 生产源码
  当 编码；扫描 `{byte:02x}` 格式化指令
  那么 以下各条同时成立：
    - 编码形状：小写、每字节恰两个字符、无分隔符、无前缀；带空格形态为 `00 ff 1a`
    - 单源结构守卫：`{byte:02x}` 只出现在 `hashing.rs`；其余五个曾自拼编码的 crate 一律调 `hex_lower` / `hex_lower_spaced`

### Rule: log-headers — 会话/子代理日志头（critical）

场景: 会话头 startup_profile wire 词与 is_minimal 等 3 项见证
  标签: critical
  测试:
    过滤: test_startup_profile_wire_words_roundtrip
    过滤: test_subagent_log_header_roundtrip
    过滤: test_subagent_log_header_v19_null_call_id
    层级: 单元
  假设 会话头 startup_profile wire 词与 is_minimal：Full/Minimal 两 profile；子代理日志头 roundtrip 与构造器盖章：构造的 SubagentLogHeader；子代理日志头 null call_id 显式 wire null：None parent_call_id
  当 会话头 startup_profile wire 词与 is_minimal：序列化取 wire 词并对照 as_str；子代理日志头 roundtrip 与构造器盖章：序列化再反序列化；子代理日志头 null call_id 显式 wire null：序列化
  那么 以下各条同时成立：
    - 会话头 startup_profile wire 词与 is_minimal：as_str 恒等于 serde wire 词；is_minimal 判定正确；FORMAT_ID 为 shadow-session
    - 子代理日志头 roundtrip 与构造器盖章：逐字段相等、format/version 由构造器盖章（非调用方传入）、parent_call_id 保留
    - 子代理日志头 null call_id 显式 wire null：行内保留显式 "parent_call_id":null（不 skip，可读侧区分 pre-v20 与更老 schema）

### Rule: tool-result-wire — ToolResult notice 与引用（critical）

场景: notice 结构化往返与 skip-None 等 3 项见证
  标签: critical
  测试:
    过滤: test_tool_result_notice_roundtrip_and_skip_none
    过滤: test_tool_result_notice_display_text_is_the_shared_wording
    过滤: test_tool_result_ref_image_roundtrip_and_summary
    层级: 单元
  假设 notice 结构化往返与 skip-None：notice=Some(CwdReset)、notice=None、v28 旧行；notice 显示文案单源：ToolResultNotice::CwdReset{dir}；ToolResultRef 三形态 roundtrip 与摘要：Inline 串、Spilled path 对象、Image type 对象
  当 notice 结构化往返与 skip-None：序列化/反序列化；notice 显示文案单源：display_text；ToolResultRef 三形态 roundtrip 与摘要：序列化/反序列化
  那么 以下各条同时成立：
    - notice 结构化往返与 skip-None：Some 序列化结构化 notice、None 完全不出现、v28 旧行缺省填 None
    - notice 显示文案单源：产出 "Shell cwd was reset to <dir>"（core/TUI/WebUI 共享此文案）
    - ToolResultRef 三形态 roundtrip 与摘要：未 tagged 枚举按形态区分；摘要 Image 带字节长永不带 base64、Spilled 带路径、Inline 原样；as_image/as_inline/is_spilled 判定正确

### Rule: abandoned-stream — 重试流片段遗弃（critical）

场景: 跨 turn 重试不遗弃外 turn 活文本 等 5 项见证
  标签: critical
  测试:
    过滤: test_abandoned_stream_indices_cross_turn_retry_keeps_foreign_run
    过滤: test_abandoned_stream_indices_retry_supersedes_same_turn_run
    过滤: test_abandoned_stream_indices_phase_boundary_anchors_retention
    过滤: test_abandoned_stream_indices_whole_block_forms_and_chain
    过滤: test_retained_streamed_text_joins_without_abandoned_fragments
    层级: 单元
  假设 跨 turn 重试不遗弃外 turn 活文本：本 turn 部分片段 + 外 turn 活片段 + 本 turn StreamRetried；同 turn 重试取代本 turn 开口 run：turn-2 片段先于其 StreamRetried；阶段边界锚定保留：非流事件（tool call 公告）夹在文本片段间；整块形态与链式重试：AssistantText/ReasoningDelta 整块形态与连续重试；retained_streamed_text 拼接剔除遗弃片段：含重试与不含重试两段
  当 跨 turn 重试不遗弃外 turn 活文本：abandoned_stream_indices / retained_streamed_text；同 turn 重试取代本 turn 开口 run：abandoned_stream_indices；阶段边界锚定保留：abandoned_stream_indices；整块形态与链式重试：abandoned_stream_indices；retained_streamed_text 拼接剔除遗弃片段：retained_streamed_text
  那么 以下各条同时成立：
    - 跨 turn 重试不遗弃外 turn 活文本：遗弃集为空、外 turn 活文本保留（不丢外 turn 活文、不保留本 turn 被取代片段）
    - 同 turn 重试取代本 turn 开口 run：仅遗弃本 turn 失败尝试片段，前 turn 与再生 run 保留
    - 阶段边界锚定保留：已完成阶段文本锚定保留，仅失败阶段片段折入遗弃
    - 整块形态与链式重试：整块形态判定一致；无开口 run 的重试不遗弃；连续重试链式
    - retained_streamed_text 拼接剔除遗弃片段：重试片段从拼接剔除；无重试段全部折入（pre-216 形态）

### Rule: closed-run-prefix — closed run 前缀切割（critical）

场景: 跨 turn 边界切割正文 等 5 项见证
  标签: critical
  测试:
    过滤: test_closed_run_prefix_cuts_across_turn_boundary
    过滤: test_closed_run_prefix_cuts_reasoning_across_turn_boundary
    过滤: test_closed_run_prefix_same_index_different_turn_cuts
    过滤: test_closed_run_prefix_within_turn_ascending_run_stays_open
    过滤: test_closed_run_prefix_non_delta_closes_and_joins
    层级: 单元
  假设 跨 turn 边界切割正文：closed run 前缀跨 turn 边界；跨 turn 边界切割 reasoning：reasoning 前缀跨 turn；同 index 不同 turn 切割：同 index 但不同 turn；turn 内升序 run 保持开口：turn 内升序 run；非 delta 事件闭合并拼接：非 delta 事件夹在 run 中
  当 跨 turn 边界切割正文：前缀切割；跨 turn 边界切割 reasoning：切割；同 index 不同 turn 切割：切割；turn 内升序 run 保持开口：切割；非 delta 事件闭合并拼接：切割
  那么 以下各条同时成立：
    - 跨 turn 边界切割正文：跨 turn 正确切割
    - 跨 turn 边界切割 reasoning：reasoning 跨 turn 正确切割
    - 同 index 不同 turn 切割：按 turn 切割
    - turn 内升序 run 保持开口：升序 run 不切（保持开口）
    - 非 delta 事件闭合并拼接：非 delta 闭合 run 且正确拼接

### Rule: consolidate-supplement — consolidate 补充面（critical）

场景: for_version 保留旧词汇 等 4 项见证
  测试:
    过滤: test_consolidate_for_version_keeps_old_vocabulary
    过滤: test_consolidate_for_version_omits_newer_vocabulary
    过滤: test_consolidate_for_version_omits_newer_vocabulary_pre_v6
    过滤: test_consolidate_deltas_cut_at_spawn_boundary
    层级: 单元
  假设 for_version 保留旧词汇：目标版本低于某些事件引入版本；for_version 省略更新词汇：含更高版本才引入的事件；pre-v6 省略更新词汇：pre-v6 目标；spawn 边界切割 deltas：spawn 边界两侧 deltas
  当 for_version 保留旧词汇：consolidate_for_version；for_version 省略更新词汇：consolidate_for_version 到更低版本；pre-v6 省略更新词汇：consolidate_for_version；spawn 边界切割 deltas：consolidate
  那么 以下各条同时成立：
    - for_version 保留旧词汇：旧词汇事件保留且按目标形态投影
    - for_version 省略更新词汇：更新词汇事件省略
    - pre-v6 省略更新词汇：pre-v6 省略规则正确
    - spawn 边界切割 deltas：spawn 边界切断合并段

### Rule: event-wire-supplement — 事件 wire 补充面（critical）

场景: tool_call_started wire 形态 等 6 项见证
  标签: critical
  测试:
    过滤: test_tool_call_started_wire_shape
    过滤: test_partial_mode_field_version_gate_and_backcompat
    过滤: test_compaction_summary_field_version_gate_and_backcompat
    过滤: test_hook_failed_min_session_version
    过滤: test_dream_events_are_audit_events
    过滤: test_debug_trace_wire_shape_and_live_only_gates
    层级: 单元
  假设 tool_call_started wire 形态：ToolCallStarted 事件；partial_mode 字段版本门与向后兼容：带/不带 partial_mode 字段的 AssistantText；compaction_summary 字段版本门与向后兼容：带/不带 compaction_summary 字段；hook_failed min_session_version：HookFailed 事件；dream 事件进审计投影：DreamStart/DreamStop 事件；debug_trace wire 形态与 live-only 门：DebugTrace 事件
  当 tool_call_started wire 形态：序列化/反序列化并查属性；partial_mode 字段版本门与向后兼容：序列化与版本门；compaction_summary 字段版本门与向后兼容：序列化与版本门；hook_failed min_session_version：查 min_session_version；dream 事件进审计投影：查 is_audit_event；debug_trace wire 形态与 live-only 门：序列化并查属性
  那么 以下各条同时成立：
    - tool_call_started wire 形态：type 词汇、min_session_version、persist/audit 面正确
    - partial_mode 字段版本门与向后兼容：字段 additive、版本门正确、旧行缺省兼容
    - compaction_summary 字段版本门与向后兼容：字段 additive、版本门正确、旧行缺省兼容
    - hook_failed min_session_version：门为引入版本
    - dream 事件进审计投影：dream 族按审计投影谓词判定
    - debug_trace wire 形态与 live-only 门：type 词汇正确、live-only 门（persist_mid_turn=false、不进审计、不落盘）

场景: cache_break_alert wire 形态与词汇门 等 6 项见证
  标签: critical
  测试:
    过滤: test_cache_break_alert_wire_shape_and_vocabulary_gates
    过滤: test_subagent_start_depth_fingerprint_roundtrip_and_default
    过滤: test_subagent_observability_kinds_v11
    过滤: test_turn_usage_additive_fields_roundtrip_and_v12_default
    过滤: test_wire_v25_todo_updated_roundtrip
    过滤: test_frozen_wire_sample_archives_are_pinned
    层级: 单元
  假设 cache_break_alert wire 形态与词汇门：CacheBreakAlert 事件；subagent_start depth 指纹 roundtrip 与缺省：带/不带 depth 与 fingerprint 的 SubagentStart；subagent 可观测性 kinds v11：v11 引入的 subagent 可观测性事件族；turn_usage additive 字段 roundtrip 与 v12 缺省：带/不带 additive 字段的 TurnUsage；wire v25 todo_updated roundtrip：TodoUpdated 事件；frozen wire sample 归档钉死：frozen wire sample 归档
  当 cache_break_alert wire 形态与词汇门：序列化并查词汇门；subagent_start depth 指纹 roundtrip 与缺省：序列化/反序列化；subagent 可观测性 kinds v11：序列化/反序列化并查词汇门；turn_usage additive 字段 roundtrip 与 v12 缺省：序列化/反序列化；wire v25 todo_updated roundtrip：序列化/反序列化并查迁移注册；frozen wire sample 归档钉死：校验归档钉死
  那么 以下各条同时成立：
    - cache_break_alert wire 形态与词汇门：type 词汇与 min_session_version 门正确
    - subagent_start depth 指纹 roundtrip 与缺省：字段 roundtrip、缺省正确
    - subagent 可观测性 kinds v11：kinds roundtrip、版本门正确
    - turn_usage additive 字段 roundtrip 与 v12 缺省：字段 roundtrip、v12 缺省正确
    - wire v25 todo_updated roundtrip：roundtrip 正确、词汇门为 v25
    - frozen wire sample 归档钉死：归档字节钉死不被静默改动

### Rule: persist-midturn-supplement — 回合内持久化补充面（critical）

场景: 父事件无条件持久化 等 5 项见证
  标签: critical
  测试:
    过滤: test_persists_mid_turn_parent_events_unconditional
    过滤: test_persists_mid_turn_child_records_persist
    过滤: test_persists_mid_turn_child_payload_live_only
    过滤: test_file_change_notice_persists_for_subagent_origin
    过滤: test_lua_run_report_persists_from_child_origin
    层级: 单元
  假设 父事件无条件持久化：父 turn 各 persist_mid_turn 事件；子事件记录持久化：子 origin 的持久化记录事件；子事件载荷 live-only：子 origin 的 live-only 载荷事件；file_change_notice 子 origin 持久化：子 origin 的 FileChangeNotice；lua_run_report 子 origin 持久化：子 origin 的 LuaRunReport
  当 父事件无条件持久化：查持久化谓词；子事件记录持久化：查持久化谓词；子事件载荷 live-only：查持久化谓词；file_change_notice 子 origin 持久化：查持久化谓词；lua_run_report 子 origin 持久化：查持久化谓词
  那么 以下各条同时成立：
    - 父事件无条件持久化：父事件无条件持久化
    - 子事件记录持久化：子记录持久化
    - 子事件载荷 live-only：子载荷 live-only 不落盘
    - file_change_notice 子 origin 持久化：持久化
    - lua_run_report 子 origin 持久化：持久化

### Rule: origin-wire-supplement — origin 归因 wire 补充面（critical）

场景: origin v20 反序列化 v19 行 等 3 项见证
  标签: critical
  测试:
    过滤: test_origin_wire_v20_deserializes_v19_line
    过滤: test_origin_additive_serialization
    过滤: test_origin_absent_key_deserializes_none
    层级: 单元
  假设 origin v20 反序列化 v19 行：v19-era 无 origin 行；origin additive 序列化：带 origin 的事件；origin 缺键反序列化 None：无 origin 键的行
  当 origin v20 反序列化 v19 行：反序列化；origin additive 序列化：序列化/反序列化；origin 缺键反序列化 None：反序列化
  那么 以下各条同时成立：
    - origin v20 反序列化 v19 行：兼容读出（additive origin）
    - origin additive 序列化：origin 字段 additive roundtrip
    - origin 缺键反序列化 None：origin=None

### Rule: rpc-wire-supplement — rpc 线补充面（critical）

场景: 分类请求/通知/批/畸形 等 6 项见证
  标签: critical
  测试:
    过滤: test_classify_request_notification_batch_malformed
    过滤: test_batch_envelope_accepts_slice
    过滤: test_envelopes_match_protocol_shape
    过滤: test_respond_policy_single_source
    过滤: test_vocabulary_faces_and_immediate_arms
    过滤: test_classify_reply_frames_the_response_side
    层级: 单元
  假设 分类请求/通知/批/畸形：请求、通知、批、畸形帧；批信封接受切片：批帧切片；信封匹配协议形态：请求/响应/通知/错误信封；respond 策略单源：响应策略；词汇面与即时臂：词汇表各面标注与即时臂；classify_reply 框响应侧：响应帧
  当 分类请求/通知/批/畸形：classify；批信封接受切片：批信封解析；信封匹配协议形态：解析；respond 策略单源：查 respond 单源；词汇面与即时臂：查词汇面；classify_reply 框响应侧：classify_reply
  那么 以下各条同时成立：
    - 分类请求/通知/批/畸形：各帧分类正确
    - 批信封接受切片：接受切片形态
    - 信封匹配协议形态：与协议形态匹配
    - respond 策略单源：响应策略单源收敛
    - 词汇面与即时臂：各面（method/Shared/RpcOnly）与即时臂正确
    - classify_reply 框响应侧：框住响应侧

### Rule: http-framing-read-supplement — http 帧/read/userinfo 补充面（critical）

场景: Transfer-Encoding 是 managed 键 等 6 项见证
  标签: critical
  测试:
    过滤: test_transfer_encoding_is_managed
    过滤: test_head_response_declared_length_is_not_truncation
    过滤: test_no_body_statuses_skip_framing_validation
    过滤: test_chunked_truncation_is_an_error_not_a_short_body
    过滤: test_parse_url_strips_userinfo_and_redacts_errors
    过滤: test_request_never_sends_userinfo_on_the_wire
    层级: 单元
  假设 Transfer-Encoding 是 managed 键：调用方注入 Transfer-Encoding 头；HEAD 响应声明长度不算截断：HEAD 响应带 GET 双生的 Content-Length 但无 body；204/304 跳过帧校验但 200 不豁免：204/304 带声明长度、GET 200 短 body；chunked 截断是错误不是短 body：chunked body 未达零长终止块；parse_url 剥离 userinfo 且错误脱敏：http://alice:s3cret@example.com:8080/p 与畸形端口；请求线上绝不发送 userinfo：含凭据 URL 经真实 loopback 服务器记录请求
  当 Transfer-Encoding 是 managed 键：is_managed_header 判定；HEAD 响应声明长度不算截断：parse_http_response；204/304 跳过帧校验但 200 不豁免：parse_http_response；chunked 截断是错误不是短 body：parse_http_response；parse_url 剥离 userinfo 且错误脱敏：parse_url；请求线上绝不发送 userinfo：request
  那么 以下各条同时成立：
    - Transfer-Encoding 是 managed 键：大小写不敏感拒绝（单源自有帧定，防 RFC 9112 §6.3 请求走私）
    - HEAD 响应声明长度不算截断：解析成功、status 200、body 空（不读作截断）
    - 204/304 跳过帧校验但 200 不豁免：204/304 body 空；GET 200 仍按定界语义读其短 body
    - chunked 截断是错误不是短 body：报错且文案含 mid-size-line（不返回 Ok 带静默截断 payload）
    - parse_url 剥离 userinfo 且错误脱敏：connect host 与 Host 头均不含 userinfo；畸形端口错误含 <redacted> 不回显口令
    - 请求线上绝不发送 userinfo：记录请求行与 Host 头均不含 s3cret，目标为 origin 形

场景: Proxy-Authorization 是 managed 键 等 3 项见证
  测试:
    过滤: test_proxy_authorization_is_managed
    过滤: test_read_deadline_surfaces_as_timed_out_not_read_failed
    过滤: test_read_bounded_retries_interrupted_reads
    层级: 单元
  假设 Proxy-Authorization 是 managed 键：调用方注入 Proxy-Authorization；read deadline 表现为 timed out 而非 read failed：服务器 HOLD 连接不答触发 set_read_timeout；read 有界重试被打断读：读过程被中断
  当 Proxy-Authorization 是 managed 键：is_managed_header 判定；read deadline 表现为 timed out 而非 read failed：request；read 有界重试被打断读：read 有界重试
  那么 以下各条同时成立：
    - Proxy-Authorization 是 managed 键：拒绝（代理认证由单源自有）
    - read deadline 表现为 timed out 而非 read failed：错误归类为 timed out（Linux EAGAIN 即超时，不归类 read failed 竞争外层异步 deadline）
    - read 有界重试被打断读：有界重试被打断读正确收敛

### Rule: pathing-and-child-env — 路径规范化与子进程环境单源

路径判定与子进程环境都是「别人拿来当安全边界」的工具面：`path_within` 判错一格就等于
放行一次越界写，`seed_child_env` 多拷一个变量就等于把一个密钥交给子进程。两条都必须
单源、且边界本身要有牙。

第三面是**会话秘密的剥离**：`env_clear` 面（hooks/mcp/lsp/lua.process）天然拿不到口令，
但**不清环境**的面（模型驱动的 bash 工具、沙箱执行器、`vault run`）会原样继承父进程的
`SHADOW_VAULT_PASSPHRASE`——那是库的主口令，拿到它就等于拿到库里全部条目。名单与剥离
函数都在这份单源里，任何 spawn 面都不得自建第二份名单。

场景: path_within 覆盖根自身与前缀碰撞 等 2 项见证
  标签: critical
  测试:
    过滤: path_within_covers_root_itself_and_rejects_prefix_collisions
    过滤: lexically_normalize_collapses_dots_and_clamps_parent_escape
    层级: 单元
  假设 前缀碰撞：`/a/bc` 对根 `/a/b`；越界归一：含 `..` 与冗余分隔符的路径
  当 判 `path_within`；词法归一
  那么 以下各条同时成立：
    - 根自身算在根内；`/a/bc` 不算 `/a/b` 之内（前缀相同但不同目录）
    - 词法归一折叠 `.` 与重复分隔符，并把越过根的父亲逃逸钳回根

场景: 子进程环境种子只拷运维名单 等 3 项见证
  标签: critical
  测试:
    过滤: is_operational_seed_recognizes_only_the_list
    过滤: seed_copies_only_operational_names_and_skips_empty
    过滤: seed_list_contains_the_platform_home_variable
    过滤: cleared_child_faces_stay_on_the_single_source
    层级: 单元
  假设 一个只含少数运维变量的父环境；一份被清空的环境
  当 生成子进程环境种子
  那么 以下各条同时成立：
    - 只有名单内的运维变量被识别并拷贝，空值被跳过
    - 名单包含本平台的家目录变量（HOME / USERPROFILE）
    - 清空面走同一份单源（不存在第二份清单）

场景: 家目录读取只走单源 等 2 项见证
  标签: critical
  测试:
    过滤: home_dir_reads_platform_variable_and_filters_empty
    过滤: no_local_home_reads_outside_the_single_source
    层级: 单元
  假设 本平台家目录变量已设 / 未设 / 为空串
  当 读家目录
  那么 以下各条同时成立：
    - 设了就读它，空串按未设处理
    - 除该单源外没有第二处直接读家目录环境变量（结构守卫）

### Rule: process-group-kill — 进程组终止单源

四个面都会结束一棵派生出来的进程树：bash 工具（`shadow-core`）、生命周期钩子
（`shadow-hooks`）、沙箱的 RAII 守卫（`shadow-sandbox`）、Lua 的 `process` stdlib。
它们过去各自拼一遍杀法，于是同一个操作有了两种语义：hooks 用 `i32::try_from` 并在失败时
返回（fail-closed），另外三处写 `-(pgid as i32)`——一个超过 `i32::MAX` 的组 id 取负后变成
**正数**，`kill` 打中的是一个无关进程而不是这个组（fail-open）。

fail-open 形态在 Linux 默认 `pid_max`（4194304）下不可达，所以它活了下来：没有任何测试走过
那条路。`pid_max` 被调到 2^31 以上时它就不再不可达，而 Windows 的 `taskkill /PID` 吃的是同一
个 `u32`。一次静默打错目标的组杀，只会以「一个无关进程死了」的形式出现，因此转换集中到本
crate 一处，按 fail-closed 读法，并由工作区守卫挡住第五份拷贝。

场景: 进程组杀单源且越界 id 失败关闭 等 2 项见证
  标签: critical
  测试:
    过滤: test_group_id_above_i32_max_is_refused_not_flipped
    过滤: test_group_kill_is_single_source
    过滤: test_group_kill_needle_set_covers_killpg
    层级: 单元
  假设 越界组 id：`u32::MAX` 与 `i32::MAX` 两个边界值；四个消费方的生产源码；组杀的拼写集合：`libc::kill(-`、`libc::killpg(`、取负组 id 的两种形态
  当 做 `u32 -> i32` 转换判定；扫描 `crates/` 下全部生产代码；核对守卫自身的针脚集合
  那么 以下各条同时成立：
    - 越界 id 转换失败即什么都不杀（不得取负成正值去打无关进程）；边界值仍可转换且取负不溢出
    - 组杀的每一种拼写都只出现在 `shadow-protocol/src/process.rs`；任何第四处自拼组杀都会让它变红——只匹配一种拼写会把另一边当作干净，而 `killpg` 正是同一操作的另一个名字（本仓实测三处这样绕过守卫）
    - 守卫的针脚集合必须同时含 `libc::kill(` 的取负形态与 `libc::killpg(`：把针脚收窄回单一拼写必须让 `test_group_kill_needle_set_covers_killpg` 变红

场景: 会话秘密只从不清环境的面剥离 等 3 项见证
  标签: critical
  测试:
    过滤: strip_session_secrets_removes_only_session_secrets
    过滤: session_secret_stripping_faces_stay_on_the_single_source
    过滤: session_secret_names_are_recognized_only_by_the_list
  层级: 单元
  假设 父进程设置了 `SHADOW_VAULT_PASSPHRASE` 与一个无关变量；两个不清环境的面（bash 工具经
    `strip_session_env`、`vault run` 经自身的 std `Command`）
  当 构造子进程命令并剥离会话秘密；扫描两个面的源码
  那么 以下各条同时成立：
    - 口令名被剥离、无关变量仍在（剥离是定向的，不是又一次清空）
    - 秘密名单只有一份，两个面都经它的剥离函数（结构守卫：自建 `env_remove` 会让它变红）；名单字面量同样只有一份——`shadow-cli` 读口令用的常量 re-export 它，两处各写一份会让剥离与读取静默错位
    - 名单识别只认名单内的名字（判定函数与名单同源，不靠前缀猜测）；大小写折叠随平台：Windows 环境名本就不分大小写（`Command` 经 `CompareStringOrdinal` 忽略大小写），故大小写变体在 Windows 上必须同样被认出，unix 下则是另一个合法变量、不得拒绝
