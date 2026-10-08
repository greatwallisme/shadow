spec: task
name: "shadow-082-m2-http-parse-hardening"
inherits: project
tags: [m2, review-fix, http, class-level, done]
depends: [shadow-081-m2-http-single-source]
estimate: 0.5d
---

## 意图

处置 M2 二轮评审发现的**HTTP 单源解析健壮性家族缺陷**（081 修复自身引入）：`shadow-protocol/src/http.rs`
三处解析缺陷——`decode_chunked` 的 `cursor + size` 算术在超大十六进制 chunk size 下回绕绕过
`bytes.len()` 检查后切片 panic（恶意服务器 `0xffffffffffffff9c` 一行即打穿）；
`Transfer-Encoding` 头检测 `starts_with("Transfer-Encoding:")` 大小写敏感（同文件
`content_length` 用 `eq_ignore_ascii_case`，内部不一致直证疏漏，小写头代理下 chunked 帧混入
body）；`Host` 头丢弃非默认端口（`http://127.0.0.1:8080` 发出 `Host: 127.0.0.1`，违反 RFC 9110
§7.2，严格虚拟主机路由 404）。该单源被 mcp/hooks/lua 三面消费，其中 lua 面可被半可信 Project-tier
插件脚本驱动访问任意 HTTP 端点，故解析 panic 等价于沙箱逃逸面。本合约把「头部大小写不敏感匹配、
算术饱和、Host 规范」固化为单源不变量，并以边界家族测试封死同型回归。

## 已定决策

- **chunk 算术全 checked（类级）**：`decode_chunked` 内一切 `cursor + size` 类推进改
  `checked_add`，回绕/越界一律落入既有 `chunked body ended mid-chunk` 错误家族，任何输入下
  **不 panic**；同时在十六进制解析处先行拒绝超长 size 行（`size_text` 有效位 > 16 即
  `malformed chunk size`），`usize::from_str_radix` 不再是首道防线。
- **头部匹配单源大小写不敏感**：新增私有辅助函数 `header_value_contains`（头名
  `eq_ignore_ascii_case` + 值 trim 后 token 大小写不敏感包含，RFC 9110 §5.1/§10.1.4），
  `Transfer-Encoding: chunked` 判定与 `content_length` 提取共用同一不敏感匹配纪律；**禁止**
  `starts_with("Header-Name:")` 字面前缀匹配再出现（结构守卫）。
- **Host 头携带 authority 原样形式**：`parse_url` 增返第 4 元素 `host_header`（原始 authority，
  含显式端口、IPv6 保留方括号；无端口 authority 不补 `:80`），请求行 `Host: {host_header}`；
  connect 仍用 host+port 不变。
- **边界家族测试（类级）**：chunk size 家族（0 / 正常 / `usize::MAX` / 超 16 位十六进制 / 带
  chunk-ext `/;name=v` / 非十六进制字符 / 截断尾块）表驱动全覆盖，每行要么正确重组要么 Err，
  断言**家族级零 panic**；authority 家族（`example.com` / `127.0.0.1:9090` / `[::1]:8080` /
  `[::1]` / 带显式 `:80`）表驱动断言 `host_header` 形式。
- 既有行为零变化：`test_minimal_http_parses_chunked_and_status` /
  `test_minimal_http_delimiting_precedence` / `test_minimal_http_body_bounded` /
  `test_minimal_http_request_round_trip` / `test_single_http_client_source` /
  `test_http_consumers_no_new_dependencies` 全部不回归。
- [2026-09-22 评审修订] 定界校验上提双退出路径（PT-2）：`validate_response_framing`
  从「仅 UnexpectedEof 容错关流时运行」改为 `read_bounded` 两条退出路径（干净 EOF
  与 UnexpectedEof）共用——明文路径的声明 Content-Length 不足与 chunked 无终止块
  不再静默返回 Ok（截断 body 被当完整响应交给消费方；mcp/hooks/lua 三面走明文）；
  「无 CL 无 chunked 读到关」家族不声明帧，判 Ok 不误伤。`decode_chunked` 纯函数
  对部分缓冲的宽容定位不变——网络路径已知流已结束，必须在交付前校验。
- 2026-09-22 收尾修订：chunked 终止块校验从子串搜索升级为逐帧游走
  （`chunked_body_terminated`）——数据块负载恰含 `0\r\n\r\n` 字节序列时旧判把它
  当终止块（截断 body 被当完整交付）；游走按尺寸行跳过负载、再要求 trailer 节
  以 CRLF 收尾，数据块同形字节串不再能假充终止块。既有两截断场景与完整往返
  零回归。

## 边界

### 允许修改
- crates/shadow-protocol/src/http.rs（decode_chunked 算术 + 头匹配 + parse_url/host_header + 测试）
- crates/shadow-protocol/src/lib.rs（仅当公开面需 re-export 时）

### 禁止做
- 不改 `MinimalHttpResponse` 对外形状与 `request`/`parse_http_response` 签名语义（status/body
  含义、错误返回方式不变；`parse_url` 为私有函数可自由改签名）
- 不引入任何新依赖、不做 TLS（081 红线延续）
- 不在 mcp/hooks/lua 三消费方做任何「本地再防御」（修复只落在单源，消费方零改动）
- 不把守卫写成扫描注释字面量（守卫只扫代码结构）

## 完成条件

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
