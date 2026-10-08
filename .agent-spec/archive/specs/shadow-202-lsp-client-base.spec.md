spec: task
name: "LSP 客户端底座：帧层/传输/握手/协议面"
inherits: project
tags: [lsp, shadow-lsp, protocol, done]
depends: []
estimate: 2d
---

## 意图

shadow 新增 LSP（Language Server Protocol）客户端支持的第一层：新 crate `shadow-lsp`
的传输与协议底座。LSP server（rust-analyzer/gopls 等）是语言智能的进程外确定提供方，
shadow 以 stdio JSON-RPC 与之通信。设计取证见 doc/reference/lsp-mechanisms-comparison.md
（CC 2.1.212 双通道实证 + Codex 零 LSP 定谳；D1-D7 已定夺）。本约只做通信底座：
Content-Length 帧层、stdio 传输（含 server 主动推通知的读循环）、initialize 握手、
文档同步四通知、9 操作协议面与 publishDiagnostics 订阅。编排与模型面属 203，
诊断注入与装配属 204。

<!-- lint-ack: output-mode-coverage — 本约是库 crate 通信底座，无 CLI stdout/stderr 输出面；传输层「子进程 stderr 不读」由 spawn 参数与场景「子进程非零退出转 error 态」覆盖 -->

## 已定决策

- 新 crate `crates/shadow-lsp`（workspace 成员 +1）
  <!-- lint-ack: decision-coverage — 结构性决策：crate 存在性由 lifecycle 边界路径校验机械覆盖，无行为场景可验 -->
- 分帧：LSP 规范 `Content-Length: N\r\n\r\n{json}` 头帧；独立实现，不复用
  shadow-mcp 换行分帧 StdioTransport（两协议分帧不同）
- 传输：仅 stdio（子进程 stdin/stdout/stderr 三 pipe，stderr 不读不进上下文；子进程环境
  继承父进程并由配置 env 覆盖，对齐 shadow-mcp spawn_with_env 纪律；Windows 下
  windowsHide 防控制台闪窗）；不实现 socket/HTTP 传输（CC transport:"socket" 死配置
  教训，反面清单 2）
- 握手：`initialize` 请求 + `initialized` 通知；`clientInfo.name = "shadow"`；
  capabilities 精确声明真实使用面（workspace.configuration、textDocument
  synchronization didSave、publishDiagnostics、hover markdown、definition
  linkSupport、references、documentSymbol hierarchical、callHierarchy、
  positionEncodings ["utf-16"]——对齐 CC capabilities 集）
- 请求重试：server 返回 -32801（ContentModified）时最多重试 3 次、500ms 起指数退避；
  其余错误码不重试
- 请求级超时：每请求默认 30s（对齐 shadow-mcp per-request timeout 先例），超时错误
  分类 Transport；超时不终止通知读循环，server 推送面继续可用
- 坐标约定：工具入参行列为 1-based（对模型与人类直觉），发送 LSP 请求前转 0-based，
  结果格式化显示转回 1-based——转换单源一处实现，禁止散布
- 文档同步：didOpen / didChange（全量文本 contentChanges 单元素）/ didSave /
  didClose；文档版本号自增管理
- 诊断订阅：仅订阅 `textDocument/publishDiagnostics` 一个 server→client 通知；
  版本陈旧丢弃（通知 version < 本地当前文档 version 时丢弃并计数）
- 协议面 9 操作映射：goToDefinition→textDocument/definition、findReferences→
  textDocument/references(includeDeclaration:true)、hover→textDocument/hover、
  documentSymbol→textDocument/documentSymbol、workspaceSymbol→workspace/symbol、
  goToImplementation→textDocument/implementation、prepareCallHierarchy→
  textDocument/prepareCallHierarchy、incomingCalls/outgoingCalls→
  callHierarchy/incomingCalls|outgoingCalls（先 prepareCallHierarchy）；prepareCallHierarchy
  结果取首个 item（对齐 CC 怪点 5 现状并在本约明示该局限，不静默）
- 不发 completion、codeAction、rename、formatting、$/cancelRequest（CC 未实现面同判）
- 错误三分类 Transport / Protocol / Handshake（对齐 shadow-mcp error.rs 形状），
  映射 `shadow_protocol::EventKind::Error` 的 kind 词 `lsp_transport` / `lsp_protocol` /
  `lsp_handshake`
- 崩溃判据：子进程 exit 非零或 stdio EOF 即连接死亡——client 状态转 error、触发回调、
  在途请求以 Transport 错误收束（重启策略属 203）
- 优雅停止顺序：`shutdown` 请求 → `exit` 通知 → 连接释放 → 进程 kill；Windows 无
  信号语义，直接强杀（对齐 CC sendSignal 同判）
- 红线论证（写死，防后续误判）：LSP server 是确定性语言服务进程，非本地 LLM 推理
  （project.spec 禁本地模型不适用）；客户端零存储依赖（禁 SQLite 不触）；符号/引用/
  诊断为精确检索（禁向量/语义检索不触）

## 边界

### Allowed Changes
- crates/shadow-lsp/**
- Cargo.toml（workspace members 增一行）
- specs/shadow-202-lsp-client-base.spec.md

### 禁止做
- 不改 shadow-mcp 任何文件
- 不实现 socket/HTTP 传输
- 不发 9 操作与生命周期之外的任何 LSP 请求/通知
- [2026-10-05 批3修订 lsp NL-2/NL-3] 派发积压双重界定：读循环在途帧字节账本
  （4×MAX_FRAME_BYTES）超限即断连（帧数帽的量化补全，OOM 声明恢复成立）；
  server→client 请求的 permit 获取前移到派发任务 spawn 之前——应答任务数==信号量帽，
  参数携带任务的堆积被帧队列（字节账本兜底）取代
- 不接模型上下文与 ToolRegistry（203/204 职责）
- 不引入 lsp-types / tower-lsp / async-lsp 外部依赖（serde_json 手写协议面，对齐
  shadow-mcp 自持纪律）

## 排除范围

- 多 server 管理器、路由、文档 LRU、崩溃重启策略（203）
- 模型工具面、shadow.toml [lsp] 配置解析（203）
- 诊断被动注入、Edit/Write 挂钩、全系统装配、wire 版本（204）

## 完成条件

场景: 帧编码与解码往返
  测试:
    过滤: test_lsp_frame_encode_decode_round_trip
    层级: 单元
  假设 一条合法 JSON-RPC 消息按 `Content-Length: N\r\n\r\n{json}` 头帧封装
  当 帧编码后再解码
  那么 还原出逐字节相同的消息体
  <!-- lint-ack: verification-metadata-suggestion — 纯内存帧编解码函数，无外部 I/O；替身不适用 -->

场景: 多帧粘包一次解析
  测试:
    过滤: test_lsp_frame_parses_batched_frames
    层级: 单元
  假设 读缓冲中连续到达两帧完整数据
  当 帧解码器消费该缓冲
  那么 产出两条消息且不残留半帧

场景: 畸形帧被拒绝
  测试:
    过滤: test_lsp_frame_rejects_malformed_input
    层级: 单元
  假设 缺 Content-Length 头或声明长度与实际不符的输入
  当 帧解码器解析
  那么 返回帧错误且不产出消息

场景: spawn 失败报 Transport 错误
  测试:
    过滤: test_lsp_spawn_failure_is_transport_error
    层级: 集成
  假设 命令指向不存在的二进制
  当 建立连接
  那么 错误分类为 Transport 且映射 kind 词 lsp_transport

场景: initialize 握手成功并携带精确 capabilities
  测试:
    过滤: test_lsp_initialize_handshake_declares_capabilities
    层级: 集成
  假设 一台回显 initialize 参数的桩 server
  当 执行握手
  那么 请求含 clientInfo.name "shadow"、processId、rootUri（cwd 推导）、
    configuration 传入的 initializationOptions 透传与 positionEncodings ["utf-16"]，
    且随后发出 initialized 通知

场景: 握手超时报 Handshake 错误
  测试:
    过滤: test_lsp_handshake_timeout_is_handshake_error
    层级: 集成
  假设 桩 server 不应答 initialize
  当 启动超时耗尽
  那么 错误分类为 Handshake 且子进程被回收
  <!-- lint-ack: verification-metadata-suggestion — 替身：不应答的桩 server（假设步已声明）；超时由注入时钟控制 -->

场景: 九操作请求映射正确
  测试:
    过滤: test_lsp_nine_operations_map_to_methods
    层级: 集成
  假设 桩 server 回显收到的 method 字符串
  当 依次发起 9 个操作
  那么 method 逐一对齐映射表（goToDefinition→`textDocument/definition`、hover→`textDocument/hover`、
    workspaceSymbol→`workspace/symbol`、incomingCalls→`callHierarchy/incomingCalls` 等 9 条）

场景: ContentModified 重试后成功
  测试:
    过滤: test_lsp_content_modified_retry_succeeds
    层级: 集成
  假设 桩 server 前两次对同一请求回 -32801、第三次回正常结果
  当 发起该请求
  那么 收到正常结果且共发出 3 次请求

场景: ContentModified 重试耗尽报 Protocol
  测试:
    过滤: test_lsp_content_modified_retry_exhausted_is_protocol_error
    层级: 集成
  假设 桩 server 持续回 -32801
  当 发起该请求
  那么 第 4 次响应后错误分类为 Protocol 且不再重试
  <!-- lint-ack: verification-metadata-suggestion — 替身：持续回 -32801 的桩 server（假设步已声明）；退避时长在测试内断言次数而非真实等待 -->

场景: 服务器推送诊断被读循环接收
  测试:
    过滤: test_lsp_server_pushed_diagnostics_are_received
    层级: 集成
  假设 桩 server 在应答间隙主动推 `textDocument/publishDiagnostics` 通知
  当 客户端读循环运行
  那么 诊断通知进入订阅回调且不阻塞并发请求的应答路由

场景: 版本陈旧诊断被丢弃
  测试:
    过滤: test_lsp_stale_diagnostics_are_dropped
    层级: 集成
  假设 本地文档版本为 3 且收到 version 2 的 publishDiagnostics
  当 读循环分发
  那么 该通知被丢弃并计入陈旧丢弃计数

场景: 子进程非零退出转 error 态
  测试:
    过滤: test_lsp_child_crash_sets_error_state
    层级: 集成
  假设 桩 server 以非零码退出
  当 客户端感知到 exit
  那么 client 状态转 error 且崩溃回调被调用一次

场景: 优雅停止按 shutdown-exit-kill 顺序
  测试:
    过滤: test_lsp_stop_follows_shutdown_exit_kill_order
    层级: 集成
  假设 已完成握手的桩 server
  当 执行 stop
  那么 先发 shutdown 请求、再发 exit 通知、最后回收子进程

场景: 文档同步通知与版本自增
  测试:
    过滤: test_lsp_document_sync_versions_increment
    层级: 集成
  假设 已打开文档版本 1
  当 didChange 提交全量文本后再提交一次
  那么 两次请求版本号依次为 2 与 3 且 contentChanges 为全量单元素

场景: 协议面之外无请求发出
  测试:
    过滤: test_lsp_no_requests_beyond_surface
    层级: 集成
  假设 桩 server 记录全部收到的 method
  当 完成握手、一次 hover、一次 findReferences 与 stop 全流程
  那么 method 全集仅含 initialize/initialized/shutdown/exit 与 9 操作映射，
    不含 completion、codeAction、rename、formatting、$/cancelRequest

场景: 请求级超时归 Transport 且读循环存活
  测试:
    过滤: test_lsp_request_timeout_is_transport_error
    层级: 集成
  假设 桩 server 收到请求后持久不应答
  当 请求级超时（timeout）耗尽
  那么 该请求错误分类为 Transport 且随后到达的 server 通知仍被读循环接收

场景: 调用行列坐标 1-based 双向转换
  测试:
    过滤: test_lsp_position_one_based_conversion
    层级: 集成
  假设 工具入参 line 10 character 5（1-based）
  当 hover 请求发出并返回结果
  那么 LSP 请求 position 为 line 9 character 4（0-based）且结果文案按 1-based 显示

场景: callHierarchy 二段式取首个 item
  测试:
    过滤: test_lsp_call_hierarchy_two_phase_first_item
    层级: 集成
  假设 桩 server 对 prepareCallHierarchy 返回两个 item
  当 incomingCalls 操作执行
  那么 先发 prepareCallHierarchy、取首个 item 再发 callHierarchy/incomingCalls，
    两段请求顺序正确

场景: 并发请求按 id 乱序应答正确路由
  测试:
    过滤: test_lsp_concurrent_responses_routed_by_id
    层级: 集成
  假设 两个请求在途且桩 server 乱序应答（先答第二个）
  当 响应陆续到达
  那么 各请求拿到自己的结果且互不串扰

场景: 非 ContentModified 错误码不重试
  测试:
    过滤: test_lsp_jsonrpc_error_not_retried
    层级: 集成
  假设 桩 server 对请求回 -32600（非 -32801）
  当 请求执行
  那么 立即以 Protocol 错误收束且仅发出 1 次请求

场景: 未知通知与客户端请求被忽略不炸
  测试:
    过滤: test_lsp_unknown_notifications_ignored
    层级: 集成
  假设 桩 server 推送 window/logMessage、$/progress 与一个未知 method 的客户端请求
  当 读循环分发
  那么 未知通知被忽略、未知客户端请求按协议回错或忽略，在途请求路由不受影响

场景: stdio EOF 连接死亡在途请求收束
  测试:
    过滤: test_lsp_stdin_eof_fails_pending_requests
    层级: 集成
  假设 一个请求在途且 server 输出流关闭（无 exit 信号）
  当 读循环感知 EOF
  那么 在途请求以 Transport 错误收束且 client 置 error 态

场景: 超大帧拒绝不按声明长度缓冲
  测试:
    过滤: test_lsp_oversized_frame_rejected
    层级: 单元
  假设 帧头声明超过 16MiB 的 body 长度
  当 帧解码器消费
  那么 报 Transport 错误且不按声明长度分配缓冲

场景: 半帧流终止报错不产出
  测试:
    过滤: test_lsp_partial_frame_at_eof_errors
    层级: 单元
  假设 帧头声明 100 字节但流在 50 字节处 EOF
  当 帧解码器消费
  那么 报帧错误且不产出消息

场景: 无 version 的诊断视为最新不丢弃
  测试:
    过滤: test_lsp_diagnostics_without_version_kept
    层级: 集成
  假设 本地文档版本为 3 且收到不带 version 字段的 publishDiagnostics
  当 读循环分发
  那么 该通知不因版本陈旧被丢弃而正常进入订阅回调

场景: 错误三分类映射会话错误事件
  测试:
    过滤: test_lsp_error_kinds_map_to_session_events
    层级: 单元
  假设 分别构造 Transport/Protocol/Handshake 三类错误
  当 调用事件映射
  那么 kind 词分别为 lsp_transport / lsp_protocol / lsp_handshake
  <!-- lint-ack: verification-metadata-suggestion — 纯枚举映射函数，无外部 I/O；替身不适用 -->
