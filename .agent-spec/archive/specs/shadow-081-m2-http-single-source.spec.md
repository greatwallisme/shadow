spec: task
name: "shadow-081-m2-http-single-source"
inherits: project
tags: [m2, review-fix, reuse, http, class-level, done]
depends: [shadow-012-mcp-client, shadow-013-hooks-system, shadow-016-lua-stdlib,
  shadow-078-m2-mcp-transport-lifecycle]
estimate: 1.5d
---

## 意图

处置 M2 max 评审发现的**跨 crate 重复实现类缺陷**：最小 HTTP/1.1 客户端（connect + 请求
头拼接 + `read_to_end` + `split_once("\r\n\r\n")` 取 body）在三个 crate 各自手写一份——
`shadow-mcp/src/transport.rs:522-560 post_json`、`shadow-hooks/src/http.rs:36-92`、
`shadow-lua/stdlib/http.rs:39-68`。三份拷贝**共享同一组缺陷**（不解析状态码、不解码
`Transfer-Encoding: chunked`、`read_to_end` 无字节上限），一处修复不达另两处（078 修
mcp 一份后，hooks 与 lua 的同型缺陷仍在）。这正是合约 041（fnv1a 单源）与 077（工具注册
守卫单源）一再复发的「清单/机制在兄弟面各自为战」类：**同一机制必须单源**。本合约把
最小 HTTP 客户端收敛为单一 crate 内单源，三消费方全部改走单源，并以**结构守卫**封死
未来第四份手写。
<!-- lint-ack: output-mode-coverage — 本合约无文件输出运行时面，file-output 触发来自意图中源码文件路径（transport.rs / hooks http.rs / lua stdlib http.rs）的行文指称，非输出行为承诺 -->

## 已定决策

- **单源落位 `shadow-protocol`**：新增 `shadow-protocol/src/http.rs`（或 `minihttp.rs`）
  模块——`shadow-protocol` 是最底层共享真源（workspace 依赖方向定案），三消费方
  （mcp/hooks/lua）都已（或将）依赖它，不新增 crate。模块提供
  `MinimalHttpResponse`（status + body）、`request`（connect → 写请求 → 有界读 →
  状态行 + 两种定界解析 → 封顶 16MB）、`parse_http_response` 纯函数（078 已要求 mcp
  内抽出同形函数；本合约把它**上提**到 protocol 单源）。
- **依赖面零新增（`reqwest` 不引入）**：workspace 已有 reqwest（workspace root
  Cargo.toml:71，仅 shadow-provider 使用）。决策：mcp/hooks/lua 三处保持零重依赖
  （轻量红线），收敛的是**手写副本**，不是换库——单源后若未来需要 TLS，再在单源处
  一次性决策。mcp/hooks/lua 三 crate 的 Cargo.toml 不新增任何依赖项。
- [081 第三轮修订] TLS 解禁（原 v1 plaintext-only 排除作废）：单源 https 分支用
  **rustls + ring + webpki-roots**——纯 Rust 实现，**零系统 OpenSSL 依赖**，三平台
  同源构建；该组合与 workspace 既有 reqwest(rustls-tls) 已拉入的 rustls 栈同源，
  不引入新加密组件。证书校验走内嵌 webpki-roots CA 集（不读系统证书库）；
  rustls `StreamOwned` 作连接适配，握手后复用与明文路径同一 `read_bounded` 有界读。
  https 无显式端口默认 443（显式 `:80` 保持 80）。TLS 仅落单源一处；mcp/hooks/lua
  三消费方仍然零 TLS 代码。
- [081 第三轮修订] Lua `shadow.http` 面扩展（对齐 PRD §8.2 的 get/post/request/
  headers/body 承诺，此前仅兑现 get）：`get(url, headers?)`、
  `post(url, body?, headers?)`、`request(method, url, body?, headers?)` 三函数；
  headers 为 string→string 表，Host/Content-Length/Connection 三帧键由单源自管、
  脚本重名即具名拒绝；非 2xx 状态仍以错误上浮（既有 lua 桥接契约不变）。特权面
  不变：仅 Global tier 可见。
- **三消费方全部改走单源**：`post_json`（mcp）、`http::request`（hooks）、stdlib `http`
  模块（lua）删除各自的手写 connect/read/parse，改为调用单源 API；lua stdlib 的超时
  语义（沙箱超时约束）经参数传入。行为对齐 078 的解析语义（状态码上浮、chunked 解码、
  有界读）。
- **结构守卫（`test_single_http_client_source`）**：`shadow-protocol/src/http.rs`
  测试内新增守卫测试 `test_single_http_client_source`——扫描三消费方源文件，
  断言不含 `read_to_end` + `split_once("\r\n\r\n")` 的手写 HTTP 解析组合（对齐 041
  fnv1a 守卫与 077 注册守卫的写法；守卫扫描源文件、不扫字面量注释）。
- [081 第五轮修订] 评审 11 findings 处置（五项决策，均有场景绑定）：
  **信任面单源**——第四轮的 `sse_tls_face` 每次连接自建 `RootCertStore`+
  `ClientConfig`（每连接重付 ~200 CA 解码 CPU 税，且与 protocol 的 OnceLock 摊销
  单源漂移成两条信任面）→ `tls_client_config()` 升 pub 共享 `Arc<ClientConfig>`
  （场景 `test_tls_trust_face_single_source` 守卫 + `test_sse_transport_https_round_trip_tls`）；
  **scheme 判定单源**——第四轮在 mcp 侧两处本地 `starts_with("https://")` 嗅探
  （违 087 单源纪律）→ protocol 新导出 `is_https_url`（场景
  `test_transport_url_parsing_single_source` 家族延伸）；**配置可达性**——第四轮
  TLS 分支在生产配置面不可达（`sse://` 一律改写 `http://`，wiring 注释还向运维
  承诺不存在的 `sse://host:<tls-port>` TLS 语义）→ 新增 `sse+tls://` 方言
  （`sse://host:<tls-port>` 的误导注释废除），config 白名单同步（场景
  `test_sse_scheme_rewrite_keeps_https_explicit`）；**正向验收**——第四轮 spec
  场景按字面不可实现（自签 CA 注入所需能力不存在，实际只有负向测试）→ 测试专用
  自签证书 fixture + cfg(test) 根注入 seam + 全链路正向单测（场景
  `test_sse_transport_https_round_trip_tls`）；**面收敛**——`Box<dyn SseIo>`
  trait 型擦除（公共 API 扩面 + 每读虚分发）→ crate 私有 `SseFace` 枚举 +
  framing 泛型化，`read_endpoint_event_for_test` 泛型签名回归 cfg-test-别名家族
  纪律（场景 `test_sse_reader_accepts_plain_and_tls_streams`）。
- 既有行为零变化（`test_hook_http_kind_label` / `test_streamable_http_connect` /
  `test_all_stdlib_modules_available`）：hooks、mcp、lua stdlib 三面既有测试不回归。
- [2026-09-27 审核修订 MC-6] SSE 绝对 endpoint 明文降级拒绝：「永不降级」纪律从
  配置重写（`sse+tls://` 方言）与相对 endpoint 解析（跟随 base scheme）扩展到
  绝对 endpoint——https 会话（base scheme 为 https）的 endpoint 事件回绝对
  `http://` 端点时以 Transport 错误拒绝（服务器或其控制者回
  `data: http://evil/message` 不得把 initialize / tools/call 完整参数明文
  POST 出去）；相对 endpoint 跟随 base scheme 的既有语义不变，绝对 https
  endpoint 原样采用的既有语义不变
- [2026-09-22 评审修订] 请求头静默面收窄（PT-6）：自管帧键（Host/Content-Length/
  Connection）维持**静默派生**并在单源文档钉死为契约——帧面属本模块；头名或值含
  控制字符由静默丢弃改**具名 Err**（调用方 bug 不静默吞，对齐 lua 面具名拒绝精神；
  控制符永不上线的红线语义不变，仅拒绝方式从无声变点名）

### 单源模块 API 形状（意图落点，实现按此对齐）

模块 `shadow_protocol::http` 对外提供 `MinimalHttpResponse`（status + body）、
`request`（有界读 + 封顶 `MAX_BODY_BYTES` 16MB）与纯函数 `parse_http_response`；
定界优先序：响应头含 `Transfer-Encoding: chunked` 时按 chunked 重组，否则按
`Content-Length` 截取，两者皆缺时读到流关闭（该优先序由
`test_minimal_http_delimiting_precedence` 场景验证）。

## 边界

### 允许修改
- crates/shadow-protocol/src/http.rs（新模块：MinimalHttpResponse + request + 解析 + 守卫测试；
  [第三轮修订] + rustls https 分支）
- crates/shadow-protocol/src/lib.rs（mod 声明）
- crates/shadow-protocol/Cargo.toml（tokio 依赖按需——protocol 目前零 tokio，若引入须
  仅限该模块且说明理由；否则解析纯函数保持同步、IO 由消费方自持；
  [第三轮修订] + rustls/webpki-roots 依赖，workspace root 增对应 workspace.dependencies 条目）
- crates/shadow-mcp/src/transport.rs（post_json 改走单源）
- crates/shadow-hooks/src/http.rs（request 改走单源）
- crates/shadow-lua/stdlib/http.rs（改走单源，超时参数化；[第三轮修订] + get/post/request
  Lua 绑定与 headers 归一）
- crates/shadow-mcp/src/tests.rs（[第三轮修订] parse_url 断言面随 scheme 族更新；
  [第五轮修订] + SSE over TLS 全链路正向单测）
- crates/shadow-mcp/Cargo.toml（[第四轮修订] + tokio-rustls 依赖——SSE 异步传输的
  TLS 拨号必需，与 protocol 单源同 rustls 栈，非新加密组件）
- crates/shadow-mcp/tests/fixtures/（[第五轮修订] + 测试专用自签证书 DER 一对——
  SAN=127.0.0.1 的纯叶子证书，仅测试信任面，生产仍走 webpki-roots 单源）
- crates/shadow-config/src/lib.rs（[第五轮修订] mcp.servers url scheme 白名单 +
  `sse+tls://` 方言）
- crates/shadow-protocol/CLAUDE.md / crates/shadow-mcp/CLAUDE.md（[第五轮修订]
  TLS 单源条款与传输描述随实现同步）
- 三 crate 对应测试文件

### 禁止做
- 不向 mcp/hooks/lua 引入 reqwest 或任何新第三方依赖（轻量红线；
  [第四轮修订] 例外：tokio-rustls 经 workspace 声明进 shadow-mcp——SSE 异步流的
  TLS 通道与 protocol 同栈，评审 finding F5 修复所需）
- 不改三消费方的对外 API 形状（hooks `HttpResponse` 面；lua `shadow.http` 面只增不改）
- [第三轮修订作废原排除] TLS 实现约束：**禁止依赖系统 OpenSSL**——只允许纯 Rust 的
  rustls（ring 或 rustcrypto 后端）；同步 TLS 实现只落 shadow-protocol 单源一处，
  mcp/hooks/lua 三消费方不得自带 TLS
- [第四轮修订细化] SSE 异步流例外：shadow-mcp 的 SSE 传输可经 tokio-rustls 对
  `https://` 端点做异步 TLS 拨号——异步 IO 无法复用 protocol 的同步
  TlsStream，属传输形态差异而非第二套 TLS 实现（同一 rustls 栈）
- [第五轮修订收紧] **信任面单源**：SSE TLS 拨号的 `ClientConfig`（根证书库+校验
  策略）必须取自 `shadow_protocol::http::tls_client_config()`（[第五轮修订] 升为
  pub）；mcp 侧**禁止**自建 `RootCertStore`/`ClientConfig`——config 里第二次出现
  即为违规；scheme 判定走 `shadow_protocol::http::is_https_url` 单源，消费方
  **禁止**本地 `starts_with("https://")` 嗅探
- 不改 `shadow-protocol` 的事件契约/JSONL schema/敏感键清单（本合约只增 http 模块）
- 不把守卫写成扫描注释字面量（守卫只扫代码结构，注释中提 `\r\n\r\n` 不违规）

## 完成条件

<!-- lint-ack: decision-coverage — 第五轮修订决策段为评审处置记录，每项决策的验证场景已用反引号内联标注（test_tls_trust_face_single_source / test_sse_transport_https_round_trip_tls / test_sse_scheme_rewrite_keeps_https_explicit / test_sse_reader_accepts_plain_and_tls_streams），启发词未跨段连接属误报 -->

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
