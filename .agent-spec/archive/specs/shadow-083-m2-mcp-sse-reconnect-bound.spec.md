spec: task
name: "shadow-083-m2-mcp-sse-reconnect-bound"
inherits: project
tags: [m2, review-fix, mcp, class-level, done]
depends: [shadow-078-m2-mcp-transport-lifecycle, shadow-082-m2-http-parse-hardening]
estimate: 0.5d
---

## 意图

处置 M2 二轮评审发现的**SSE 断流重连无界缺陷**（078 修复自身引入）：`shadow-mcp/src/transport.rs`
`request_once` 在事件流 `recv()` 返回 None 后经 `reconnect_and_retry` 重新 `request_once`，
递归链**无重连次数计数**——服务器「接受连接 + 发 endpoint 事件 + 立即断流」循环下形成
connect→POST→GET→断→reconnect→再 POST 的热循环（无退避），且每轮对 `message_url` 重新 POST
同一 JSON-RPC 请求（原 POST 可能已被服务端执行，非幂等工具副作用重复放大）。代码注释自称
「re-sends exactly once / no reconnect storm」，但没有任何计数/上限机制支撑该承诺。本合约把
「单请求重连预算 + POST 已发出不重发」固化为 SSE 传输不变量，同类「重试无预算」复发由重连预算
单源守卫封死。

## 已定决策

- **每请求重连预算 = 1（078 决策的真实落地）**：`request_once` 增重连预算参数（初始 1），
  `reconnect_and_retry` 递归时预算减尽即返回 Err（错误信息含 `event stream dropped` 与
  `reconnect budget exhausted` 家族措辞）；**重连成功后的后续断流**由下一请求的新预算承接
  （每请求独立预算，非连接级全局计数）。
- **`post_json` 已发出不重发（副作用纪律）**：预算耗尽路径的错误从**重发后的失败**改为
  **重发前拦截**：事件流断开时，若该请求的 POST 已成功发出（`post_json` 返回 Ok），重连后仅
  重建 GET 流并**等待响应重投**（服务器可能已排队），等待窗口内仍无匹配 id 响应才报错——
  **不再对 `message_url` 二次 POST 同一请求**。预算为 0 时的首途 POST 失败（网络错）照常
  Err，无重试。
- **结构守卫（`test_sse_reconnect_budget_single_source`）**：transport.rs 测试内新增守卫——
  断言 `reconnect_and_retry` 家族函数签名携带预算参数（枚举 `SseTransport` 方法中「无预算参数
  的 request/reconnect 递归对」不存在；对齐 072 工作区守卫写法，扫描方法签名而非函数体）。
- **既有测试适配**：`test_sse_reconnects_after_stream_drop`（078 语义：一次断流一次重连成功）
  在新语义下**必须原样通过**（预算 1 恰好覆盖单次断流）；`test_sse_reconnect_failure_bounded`
  的断言措辞按新错误家族对齐（`event stream dropped` 语义不变）。
- 既有行为零变化：`test_sse_connect` / `test_streamable_http_multiline_sse_frame` /
  `test_sse_head_bounded` / `test_streamable_http_body_bounded` 不回归。

## 边界

### 允许修改
- crates/shadow-mcp/src/transport.rs（request_once/reconnect_and_retry 预算化 + 守卫测试）
- crates/shadow-mcp/src/tests.rs、crates/shadow-mcp/tests/transports.rs（新场景 + 既有断言措辞对齐）

### 禁止做
- 不改 `JsonRpcTransport` trait 对外形状（`request`/`notify` 签名不变，预算是实现内部状态）
- 不改 stdio / streamable HTTP 传输路径（重连预算仅 SSE 传输语义；HTTP 传输无长流断开语义）
- 不引入重连退避/定时器（预算拦截是**停止**机制，不是节奏机制；退避属未来合约）
- 不改 `shadow-protocol`（本合约不动单源；083 与 082 在 protocol 侧无交集）

## 完成条件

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
