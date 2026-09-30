spec: task
name: "MCP 客户端能力扩展：resources / prompts / roots（CC 对齐）"
inherits: project
tags: [mcp, transport, cc-parity]
depends: [shadow-012-mcp-client, shadow-006-tool-system, shadow-183-tui-mcp-completion]
estimate: 4d
satisfies: [REQ-SHADOW-013]
---
## 意图

shadow-mcp 客户端现仅 `tools/list` + `tools/call`（012 定约范围，crates/shadow-mcp/src/protocol.rs:15-17）。
CC 对齐面已取证（参考仓 tool-registry/src/tools/ListMcpResourcesTool|ReadMcpResourceTool、
mcp-runtime/src/clientRuntime.ts:1739-1860、mcp-runtime/src/roots.ts）：resources 以模型可调用双工具
暴露、server prompts 以斜杠命令暴露、客户端应答 server 的 `roots/list` 反向请求。roots 的前提是
三传输支持 server→client 反向请求——现读循环把带 `method` 的帧一律跳过（transport.rs:185/:341/:1042），
stdio 为 lock-step 读，HTTP 无 GET 流。本合约完成三传输读架构重构（后台读循环 + pending 表 +
反向请求分发 + 写通道）并落地三能力。sampling（server 反向调用客户端 LLM）与 elicitation
明确排除另立。roots 的前提是三传输具备 server→client 反向请求的分发能力，这是 012 定约时
不存在的新地基。

## 已定决策

- 反向请求分发架构：三传输读面重构为后台读循环 + 响应 pending 表 + 写通道（镜像 shadow-lsp
  `Connection` 形状，crates/shadow-lsp/src/connection.rs:194-206）；server→client 请求（带
  `method` 帧）分发到已注册反向处理器，不再静默跳过；未知反向方法应答 JSON-RPC `-32601`；
  既有 089「帧永不误读为响应」语义保真——012 的三个 skip 测试语义演进为分发语义
  （test_stdio_server_request_frame_skipped / test_http_server_request_frame_skipped /
  test_sse_server_request_frame_skipped 同步改钉，089 合约出修订注）
- roots 能力：`initialize` params 的 capabilities 广告 `roots`（transport.rs:1147 现为空对象）；
  广告带 `listChanged=false`（v1 不发 roots 变更通知）；`roots/list` 应答进程 cwd 的 `file://`
  URI 列表
- resources 客户端面：客户端方法 `resources/list` + `resources/read`；server 能力门——server
  未在 initialize 结果广告 `resources` 能力时客户端拒绝调用（capabilities 由客户端存储，
  现今 initialize 结果被丢弃，改为留存）
- 资源双工具：模型面工具逐字 CC 命名 `ListMcpResourcesTool`（入参 server 可选过滤，缺省跨全部
  已连 server）与 `ReadMcpResourceTool`（入参 server + uri 必填）；两者只读面（与 read/grep
  同类审批），实现 shadow_core::Tool 走既有注册管线；未知 server 名报错并列可用 server；
  双工具在 wiring 注册面挂接（≥1 已连 server 时可用）
- blob 落盘：`ReadMcpResourceTool` 结果的 base64 `blob` 内容解码写临时文件（mime 推导扩展名）
  返回路径（CC persistBinaryContent 同形）；`text` 内容直通；双工具输出受编排器既有单结果
  预算约束（超限 spill 既有面）
- prompts 客户端面：客户端方法 `prompts/list` + `prompts/get`；wiring 注册时对广告 `prompts`
  能力的 server 逐 prompt 注册斜杠命令，命名逐字 CC buildMcpPromptCommandName 同形
  `mcp__<server>__<prompt>`；命令参数空格切分按位 zip 进 prompt arguments；会话内固定不自动
  刷新（与 012 工具注册 / 186 目录纪律同形）；无 `prompts` 能力的 server 零注册
- prompt 注入面：`prompts/get` 返回消息经 033 `sanitize_for_model_context` 清洗后作为该回合
  用户输入提交（用户真实提交动作，hook 面随真实提交武装；不走 tail-injection 族，不新增
  wire 事件词汇，会话 JSONL schema v26 不 bump）
- 清洗纪律：resources 与 prompts 内容一律过 033 清洗（012 信任分级延续：trusted 只免 MCP
  本地清洗，编排器数据边界咽喉点幂等包裹不豁免）
- 传输重构不回退六份既有传输合约的钉死行为——id 匹配、SSE 重连预算、有界读、子进程
  kill_on_drop、HTTP 单源五面，由各合约自身 lifecycle 在重构后复验仍绿（本次实现不改其
  场景选择器）
- HTTP 反向通道（2026-09-30 实证修订）：streamable HTTP 的 server→client 请求经 **POST 响应
  体帧**到达并分发（流式 HTTP 框架允许 server 在 POST 响应流上回推请求/通知，响应帧同体
  交错按 id 各归其位）；GET 事件流面**推迟**——常驻 GET 连接对串行连接的 server（与既有
  传输测试 mock 家族同构）是结构性挂死，等真流式 HTTP 客户端原语再落；POST 体无匹配 id
  即刻报 `no matching response for id`（087 错误族原样，无等待臂）
  <!-- lint-ack: precedence-fallback-coverage — 本条是对其它合约钉死行为的回归承诺，验证面即那些合约各自的 lifecycle；本合约内不存在优先级或回退链，人为构造一个链式场景是假覆盖 -->

## 边界

### 允许修改
- crates/shadow-mcp/**
- crates/shadow-commands/src/**
- crates/shadow-tui/src/**
- crates/shadow-cli/src/**
- crates/shadow-core/src/tools/mod.rs（只读工具分类面如有需要）
- specs/shadow-089-m2-mcp-frame-classification.spec.md（分发语义修订注）
- doc/prd.md 与 knowledge/requirements/（REQ-SHADOW-013 能力扩展条款）

### 禁止做
- 不实现 sampling/createMessage 与 elicitation
- 不把 resources / prompts 内容未经 033 清洗注入模型上下文
- 不给 `ListMcpResourcesTool` / `ReadMcpResourceTool` 旁路审批管线
- 不回退六约钉死行为（087 id 匹配 / 083 SSE 重连预算 / 086 有界读 / 078 子进程生命周期 / 081 HTTP 单源）
- 不新增 wire 事件词汇（会话 JSONL schema 不 bump）

## 排除范围

- sampling（server 反向调用客户端 LLM）与 elicitation——另立后续合约
- `notifications/roots/list_changed` 发送与 resources 变更订阅（`notifications/resources/updated`）
- server prompts 会话内热刷新（list_changed 后重取）
- MCP resources LRU 缓存（CC fetchResourcesForClient 有 LRU；shadow v1 每次调用现取）

## 完成条件

### Rule: reverse-dispatch — 三传输反向请求分发

场景: stdio 反向请求获应答（critical）
  标签: critical
  测试:
    包: shadow-mcp
    过滤: test_stdio_roots_list_answered
    层级: 集成
  假设 一个 stdio MCP server 在客户端发起 tools/list 期间发送 roots/list 反向请求
  当 客户端后台读循环收到该反向请求
  那么 server 收到携带 roots 结果的响应帧
  并且 客户端仍正确收到自己的 tools/list 响应

场景: streamable HTTP 反向请求获应答
  测试:
    包: shadow-mcp
    过滤: test_http_roots_list_answered
    层级: 集成
  假设 一个 streamable HTTP MCP server 在 POST 响应体内嵌 roots/list 反向请求帧后回送在途响应帧
  当 客户端路由该响应体各帧
  那么 server 收到携带 roots 结果的响应帧（POST 写回）
  并且 在途请求照常收到自己的响应

场景: SSE 反向请求获应答
  测试:
    包: shadow-mcp
    过滤: test_sse_roots_list_answered
    层级: 集成
  假设 一个 SSE MCP server 在事件流上发送 roots/list 反向请求
  当 客户端后台读循环收到该反向请求
  那么 server 在 message endpoint 收到携带 roots 结果的响应帧

场景: 未知反向方法应答 -32601
  测试:
    包: shadow-mcp
    过滤: test_unknown_server_request_method_not_found
  假设 一个 MCP server 发送客户端未注册方法的反向请求
  当 客户端后台读循环收到该反向请求
  那么 server 收到错误码 -32601 的错误响应

场景: 反向请求与 pending 响应交错不串线
  测试:
    包: shadow-mcp
    过滤: test_server_request_interleave_keeps_id_matching
  假设 客户端有一个等待响应的在途请求且 server 先发送反向请求再发送在途响应
  当 后台读循环依次处理两帧
  那么 在途请求按 id 匹配收到自己的响应
  并且 反向请求独立获得应答

### Rule: roots — 能力广告与应答内容

场景: initialize 广告 roots 能力
  测试:
    包: shadow-mcp
    过滤: test_initialize_advertises_roots_capability
  当 客户端发起 initialize
  那么 请求 params 的 capabilities 含 roots
  并且 roots 广告带 listChanged=false

场景: roots/list 应答 cwd 的 file:// URI
  测试:
    包: shadow-mcp
    过滤: test_roots_list_answers_cwd_file_uri
  当 server 发送 roots/list 反向请求
  那么 响应结果含且仅含进程 cwd 的 file:// URI

### Rule: resources — 模型面双工具

场景: ListMcpResourcesTool 跨 server 列举（critical）
  标签: critical
  测试:
    包: shadow-mcp
    过滤: test_list_mcp_resources_lists_all_servers
  假设 两个已连 server 各自广告 resources 能力并经客户端方法 resources/list 返回资源
  当 调用 ListMcpResourcesTool 且不带 server 入参
  那么 输出含两个 server 的资源条目且每条标注来源 server

场景: ListMcpResourcesTool 按 server 过滤
  测试:
    包: shadow-mcp
    过滤: test_list_mcp_resources_filters_by_server
  当 调用 ListMcpResourcesTool 且 server 入参指向其中一个 server
  那么 输出仅含该 server 的资源条目

场景: ReadMcpResourceTool 读文本资源（critical）
  标签: critical
  测试:
    包: shadow-mcp
    过滤: test_read_mcp_resource_returns_text
  假设 一个 server 经客户端方法 resources/read 返回 text 内容
  当 调用 ReadMcpResourceTool 传入该 server 与 uri
  那么 输出含该文本内容

场景: ReadMcpResourceTool 的 blob 落盘返路径
  测试:
    包: shadow-mcp
    过滤: test_read_mcp_resource_blob_persisted
    层级: 集成
  假设 一个 server 经 resources/read 返回 base64 blob 内容
  当 调用 ReadMcpResourceTool
  那么 blob 解码写入临时文件且输出为该文件路径
  并且 文件字节与解码后内容一致

场景: server 无 resources 能力时调用被拒
  测试:
    包: shadow-mcp
    过滤: test_read_mcp_resource_capability_gated
  假设 一个已连 server 未广告 resources 能力
  当 调用 ReadMcpResourceTool 指向该 server
  那么 返回能力缺失错误且不发 resources/read 请求

场景: ReadMcpResourceTool 未知 server 报错
  测试:
    包: shadow-mcp
    过滤: test_read_mcp_resource_unknown_server_errors
  当 调用 ReadMcpResourceTool 传入未配置的 server 名
  那么 返回错误且消息列出可用 server 名

场景: 资源内容过清洗
  测试:
    包: shadow-mcp
    过滤: test_resource_content_sanitized
  假设 一个 server 返回含不可见字符的文本资源内容
  当 ReadMcpResourceTool 结果注入模型上下文
  那么 内容经 sanitize_for_model_context 清洗并以数据边界包裹

### Rule: prompts — 斜杠命令

场景: prompts 注册为 mcp 斜杠命令（critical）
  标签: critical
  测试:
    包: shadow-commands
    过滤: test_prompts_register_as_mcp_commands
  假设 一个已连 server 广告 prompts 能力且 prompts/list 返回两个 prompt
  当 wiring 注册阶段完成
  那么 dispatcher 含 `mcp__<server>__<prompt>` 命名形态的两条命令且可被补全列举

场景: server 无 prompts 能力零注册
  测试:
    包: shadow-mcp
    过滤: test_prompts_capability_gated_no_commands
  假设 一个已连 server 未广告 prompts 能力
  当 wiring 注册阶段完成
  那么 该 server 零 prompt 命令注册

场景: 命令参数空格切分按位 zip
  测试:
    包: shadow-commands
    过滤: test_prompt_args_zipped_positionally
  假设 一个 prompt 声明两个 arguments
  当 用户以两个空格分隔参数调用该命令
  那么 prompts/get 请求的 arguments 按声明位次逐位对应

场景: 命令展开消息注入会话
  测试:
    包: shadow-cli
    过滤: test_prompt_command_injects_into_session
  假设 一个已注册 prompt 命令且其 prompts/get 返回用户角色消息
  当 用户在 TUI 调用该命令
  那么 展开消息作为该回合用户输入进入请求与会话 JSONL

场景: prompt 内容过清洗
  测试:
    包: shadow-cli
    过滤: test_prompt_content_sanitized
  假设 一个 prompt 的消息内容含不可见字符
  当 命令展开注入会话
  那么 内容经 sanitize_for_model_context 清洗
