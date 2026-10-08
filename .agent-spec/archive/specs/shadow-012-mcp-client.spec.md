spec: task
name: "shadow-012-mcp-client"
inherits: project
tags: [m2, mcp, transport, done]
depends: [shadow-006-tool-system, shadow-007-permission-model]
estimate: 5d
satisfies: [REQ-SHADOW-013]
---
## 意图

实现 MCP 客户端，支持 stdio + streamable HTTP + SSE 三种传输；MCP 工具与内建工具同 schema、同审批管线，
并按来源可信度分级处理。

## 已定决策

- 三种传输：`stdio` / `streamable HTTP` / `SSE`
- MCP 工具经 ToolRegistry 注册，与内建工具同 schema、同审批管线
- MCP server 来源可信度分级，不可信 server 返回内容强制清洗
- 会话内工具表包含 MCP 工具，注册序固定（内建 → 扩展 → MCP）
- 工具注册名形态校验 [2026-09-26 评审修订 PR-2/D2③]：MCP server 广告的工具名
  经 `[A-Za-z0-9_-]{1,64}` 形态校验，非法名拒绝注册并出诊断——工具名直透 wire
  工具表与提示词清单（无 server 前缀，取证 N-3），改写会使调用名与 server 期望
  断裂，拒绝是唯一自洽臂；合法名注册不变，重名仲裁自 2026-09-27 起为层序裁决
  （164 第四修订/TS-2/V-3：MCP 顶替低层脚本名并上报接线警告/具名诊断，内建拒名
  不变）。
  [2026-09-26 复审修订] 谓词单源化为
  `shadow_core::tools::is_valid_extension_tool_name`（lua 桥接面接同一门，
  双 MCP 注册入口共一拒绝诊断）；接线告警按真实原因分流——形态拒绝与
  contract 077 撞名跳过不再折叠进同一句「name collision」假话
- 传输层错误（断连/`timeout`）进入会话事件流。
  [2026-09-27 审核修订 MC-4] 生产者落地：接线失败（`McpWiringWarning`）在装配
  落地面同步写入会话事件流 `EventKind::Error`（kind 取 `mcp_transport` /
  `mcp_protocol` / `mcp_handshake`）；warning 的 kind 标签与事件 kind 由
  `McpErrorKind` 单源派生，三入口（run/serve/rpc 与 interactive）共用同一
  helper，不得各写一套映射；工具调用失败维持既有 Failed tool result 面，
  不重复发事件（`event_kind()` 由此获得真实生产消费者）
  [2026-09-28 评审修订] 注册诊断不入事件流：contract 077 撞名跳过与
  contract 164 低层接管走 `McpWiringWarning` 的 `registration` 诊断类
  （`REGISTRATION_WARNING_LABEL`，刻意在 `McpErrorKind` 三失败类之外——
  原两处手写 `"protocol"` 既是单源旁路又使降级诊断被记成会话协议错误），
  `event_kind()` 映射 None；诊断保留 stderr/timeline 面。`label` /
  `event_name` / `from_label` 三表归 `faces()` 单表（from_label 同表反查，
  新变体不再静默腐烂）；事件落盘条件与空批守卫收敛
  `append_wiring_error_events` 单面（run + interactive 共同消费）。
  [2026-10-06 批4a MF-6 退役] `McpError::event_kind` 公有方法退役：生产
  消费者自 MC-4 起始终是 `McpWiringWarning::event_kind`（warning 面），
  error 面同名副本零调用，属单源改道后的遗留第二入口。
  [2026-09-30 镜像授权注（随 226）] 本 crate 能力面由 shadow-226 扩展：三传输读架构补
  server→client 反向请求分发（roots 前提）、resources/prompts 客户端方法与模型面双工具、
  initialize capabilities 广告 roots；本合约三传输与工具场景不受扰动，lifecycle 随 226
  批次复验

## 边界

### 允许修改
- crates/shadow-mcp/**
- crates/shadow-cli/src/run.rs（[2026-09-27 修订 MC-4] 接线警告→会话事件发射点）
- crates/shadow-cli/src/interactive.rs（[2026-09-27 修订 MC-4] 同上，timeline 之外的会话事件面）
- crates/shadow-cli/tests/**（[2026-09-27 修订 MC-4] 接线失败事件流场景测试）

### 禁止做
- 不绕过审批管线直接放行 MCP 工具
- 不把不可信 server 内容未经清洗注入模型上下文
- 不把 MCP 传输细节写入 core
- [2026-10-05 批3修订 MF-4] FrameHub insert 的 closed 检查与 pending 插入在同一锁序内
  完成（closed → pending，与 close 同序）：查-插不再与 close 竞态，死亡竞窗内
  落入的请求立即获 latched 错误而非等满超时（竞窗为 µs 级黑盒不可入，判别面=
  结构守卫：insert 与 close 双方 closed→pending 锁序 include_str 钉定）

## 完成条件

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
