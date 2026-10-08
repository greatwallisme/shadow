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
