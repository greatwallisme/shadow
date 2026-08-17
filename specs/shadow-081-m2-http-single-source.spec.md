spec: task
name: "shadow-081-m2-http-single-source"
inherits: project
tags: [m2, review-fix, reuse, http, class-level]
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
- **三消费方全部改走单源**：`post_json`（mcp）、`http::request`（hooks）、stdlib `http`
  模块（lua）删除各自的手写 connect/read/parse，改为调用单源 API；lua stdlib 的超时
  语义（沙箱超时约束）经参数传入。行为对齐 078 的解析语义（状态码上浮、chunked 解码、
  有界读）。
- **结构守卫（`test_single_http_client_source`）**：`shadow-protocol/src/http.rs`
  测试内新增守卫测试 `test_single_http_client_source`——扫描三消费方源文件，
  断言不含 `read_to_end` + `split_once("\r\n\r\n")` 的手写 HTTP 解析组合（对齐 041
  fnv1a 守卫与 077 注册守卫的写法；守卫扫描源文件、不扫字面量注释）。
- 既有行为零变化（`test_hook_http_kind_label` / `test_streamable_http_connect` /
  `test_all_stdlib_modules_available`）：hooks、mcp、lua stdlib 三面既有测试不回归。

### 单源模块 API 形状（意图落点，实现按此对齐）

模块 `shadow_protocol::http` 对外提供 `MinimalHttpResponse`（status + body）、
`request`（有界读 + 封顶 `MAX_BODY_BYTES` 16MB）与纯函数 `parse_http_response`；
定界优先序：响应头含 `Transfer-Encoding: chunked` 时按 chunked 重组，否则按
`Content-Length` 截取，两者皆缺时读到流关闭（该优先序由
`test_minimal_http_delimiting_precedence` 场景验证）。

## 边界

### 允许修改
- crates/shadow-protocol/src/http.rs（新模块：MinimalHttpResponse + request + 解析 + 守卫测试）
- crates/shadow-protocol/src/lib.rs（mod 声明）
- crates/shadow-protocol/Cargo.toml（tokio 依赖按需——protocol 目前零 tokio，若引入须
  仅限该模块且说明理由；否则解析纯函数保持同步、IO 由消费方自持）
- crates/shadow-mcp/src/transport.rs（post_json 改走单源）
- crates/shadow-hooks/src/http.rs（request 改走单源）
- crates/shadow-lua/stdlib/http.rs（改走单源，超时参数化）
- 三 crate 对应测试文件

### 禁止做
- 不向 mcp/hooks/lua 引入 reqwest 或任何新第三方依赖（轻量红线）
- 不改三消费方的对外 API 形状（hooks `HttpResponse`、lua `shadow.http` 面不变）
- 不在单源中做 TLS/HTTPS（v1 明确 plaintext-only；hooks http.rs 既有注释定案）
- 不改 `shadow-protocol` 的事件契约/JSONL schema/敏感键清单（本合约只增 http 模块）
- 不把守卫写成扫描注释字面量（守卫只扫代码结构，注释中提 `\r\n\r\n` 不违规）

## 完成条件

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

场景: lua stdlib http 行为不回归（负例）
  测试:
    过滤: test_all_stdlib_modules_available
    层级: 单元
  当 lua stdlib 模块面用例运行（http 模块改走单源后）
  那么 `test_all_stdlib_modules_available` 通过
  并且 `shadow.http` 对外面（`get_text` 超时参数化）与沙箱超时约束不变
