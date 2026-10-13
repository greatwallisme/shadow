spec: capability
name: "shadow-lsp"
tags: [capability]
satisfies: [REQ-SHADOW-027, REQ-SHADOW-042-LSP]
---

## 意图

内置 LSP 客户端的长寿命行为真相库（M2 建约；场景自 202/203/204 逐字搬运，M3 promote 后 task 侧归档）。

## 完成条件

### Rule: lsp-client-base — LSP 客户端基面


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

### Rule: lsp-manager-tool — LSP 管理器与工具面


场景: 同扩展名两 server 首注册者胜出
  测试:
    过滤: test_lsp_route_first_registration_wins
    层级: 集成
  假设 两个 server 均声明扩展名 rs
  当 构建路由表
  那么 rs 仅路由到先注册者且产出一条冲突警告

场景: 大写声明扩展名经归一化路由
  测试:
    过滤: test_lsp_uppercase_extension_config_routes
    层级: 集成
  假设 某 server 声明大写扩展名 TS
  当 对 component.TS 与 component.ts 分别路由并打开
  那么 两者命中同一路由且 didOpen 端到端送达

场景: 未命中扩展名返回无 server 错误
  测试:
    过滤: test_lsp_route_miss_returns_no_server_error
    层级: 集成
  假设 路由表仅含 rs
  当 请求扩展名 py 的文件
  那么 返回无可用 server 的 is_error 结果

场景: 惰性 spawn 建表不启动首访问才启动
  测试:
    过滤: test_lsp_lazy_spawn_on_first_file_access
    层级: 集成
  假设 已声明一个合法 server
  当 构建管理器
  那么 无子进程产生；首次 openFile 时才 spawn 并完成握手

场景: 文档 LRU 驱逐补发 didClose
  测试:
    过滤: test_lsp_lru_eviction_sends_did_close
    层级: 集成
  假设 max_open_documents 为 2 且已打开 2 个文档
  当 打开第 3 个文档
  那么 最旧文档被驱逐且补发 didClose，驱逐后对该文件的请求触发重新打开

场景: 崩溃重启达上限转永久错误
  测试:
    过滤: test_lsp_restart_exhaustion_permanent_error
    层级: 集成
  假设 max_restarts 为 2 且 server 持续以非零码退出
  当 连续崩溃 3 次
  那么 第 3 次后置永久错误且不再重启，后续请求返回该错误

场景: restart_on_crash 关闭时不重启
  测试:
    过滤: test_lsp_restart_disabled_fails_immediately
    层级: 集成
  假设 restart_on_crash 为 false 且 server 崩溃一次
  当 客户端感知退出
  那么 直接置错误态且无重启尝试

场景: lsp 工具 hover 全链路
  测试:
    过滤: test_lsp_tool_hover_round_trip
    层级: 集成
  假设 已配置桩 server 且文件已注册路由
  当 调用 lsp 工具 hover 操作
  那么 工具结果含 Hover info at 行:列 头与 server 返回内容

场景: workspace_symbol 无需 file_path
  测试:
    过滤: test_lsp_tool_workspace_symbol_without_file_path
    层级: 集成
  假设 已配置桩 server
  当 调用 lsp 工具 workspace_symbol 且不传 file_path
  那么 请求发出且返回符号列表（不触发文件打开）
  <!-- lint-ack: verification-metadata-suggestion — 替身：桩 server（假设步已声明）；file_path 缺省路径为纯参数装配逻辑 -->

场景: 无 server 时错误走 is_error 面
  测试:
    过滤: test_lsp_tool_unconfigured_returns_is_error
    层级: 集成
  假设 零 LSP 配置场景下构造的孤儿调用
  当 lsp 操作执行
  那么 ToolOutput.is_error 为 true 且文案说明未配置

场景: 超大文件拒绝
  测试:
    过滤: test_lsp_tool_rejects_oversized_file
    层级: 集成
  假设 目标文件大于 10000000 字节
  当 调用 lsp 工具任一需开文件的操作
  那么 返回 is_error 结果且未发出 didOpen（冷会话不 spawn server）

场景: 已打开文档越过尺寸限不再拒绝
  测试:
    过滤: test_lsp_size_gate_spares_already_open_documents
    层级: 集成
  假设 文档已在 server 打开后外部增长到大于 10000000 字节
  当 对该文档再次执行查询操作
  那么 查询照常路由成功（warm hit 不重复拒绝）

场景: workspaceSymbol 幻觉路径返回 usage 错误
  测试:
    过滤: test_lsp_tool_workspace_symbol_nonexistent_path_is_usage_error
    层级: 集成
  假设 workspaceSymbol 携带一个磁盘上不存在的 file_path 路由提示
  当 操作执行
  那么 返回 cannot stat 的 is_error 结果且未启动任何 server

场景: git ignore 结果过滤
  测试:
    过滤: test_lsp_references_filtered_by_git_ignore
    层级: 集成
  假设 桩 server 返回含 target/ 下被 ignore 路径的引用列表
  当 findReferences 结果整形
  那么 被 git check-ignore 命中的条目被过滤且 git 不可用时列表原样保留
  <!-- lint-ack: verification-metadata-suggestion — 替身：真实 git 仓库临时目录（假设步声明 target/ 被 ignore）；过滤批参数在断言中核对 -->

场景: git ignore 过滤经符号链接别名仍生效
  测试:
    过滤: test_lsp_git_ignore_filter_survives_symlinked_aliases
    层级: 集成
  假设 真实 git 仓库含被 ignore 的 target/ 目录且 workspace 经仓库内符号链接别名访问
  当 findReferences 结果携带别名形态 URI
  那么 被 ignore 条目仍被过滤（canonical 化对齐 rev-parse 根，不 fail-open）

场景: 超长结果截断
  测试:
    过滤: test_lsp_tool_output_truncated_at_limit
    层级: 集成
  假设 server 返回超 100000 字符的结果
  当 工具整形输出
  那么 输出在 100000 字符内且带截断标注

场景: 配置全字段解析与默认值
  测试:
    过滤: test_lsp_config_full_fields_and_defaults
    层级: 单元
  假设 shadow.toml 含 [lsp] 与 [lsp.servers.demo] 全字段样例及另一仅 command 的
    最小样例
  当 解析配置节
  那么 全字段按声明类型读取且最小样例获得全部默认值（diagnostics true、
    startup_timeout_secs 30、restart_on_crash true、max_restarts 3、LRU 50）

场景: 缺 extension_to_language 报分类错误
  测试:
    过滤: test_lsp_config_missing_extension_map_is_classified_error
    层级: 单元
  假设 [lsp.servers.bad] 仅有 command
  当 解析配置
  那么 返回指名 lsp.servers.bad 的分类错误且不产生该 server 条目

场景: 误声明降级会话继续
  测试:
    过滤: test_lsp_misdeclaration_degrades_session_build
    层级: 单元
  假设 配置含一个非法 [lsp.servers.*] 节
  当 会话装配
  那么 stderr 输出该错误行且会话继续构建、其余合法 server 照常可用

场景: 零配置不注册工具
  测试:
    过滤: test_lsp_zero_config_registers_no_tool
    层级: 单元
  假设 配置无 [lsp] 节
  当 会话装配完成
  那么 ToolRegistry 不含 lsp 工具且无 lsp 相关 stderr 输出

场景: settings 下发与 configuration 应答
  测试:
    过滤: test_lsp_settings_push_and_configuration_reply
    层级: 集成
  假设 server 配置含 settings 表且启动成功
  当 握手完成
  那么 发出 workspace/didChangeConfiguration 携带 settings，且对 server 的
    workspace/configuration 请求按 section 取值应答

场景: 空结果返回解释性文案
  测试:
    过滤: test_lsp_tool_empty_result_explanatory_text
    层级: 集成
  假设 桩 server 对 goToDefinition 返回空结果
  当 lsp 工具整形输出
  那么 结果含解释性文案（光标不在符号上或定义位于未索引外部库）且 is_error 为 false

场景: 主动 restart 独立于崩溃计数
  测试:
    过滤: test_lsp_manual_restart_independent_counter
    层级: 集成
  假设 server 已被主动 restart 2 次
  当 server 崩溃一次
  那么 崩溃重启按自身预算（max_restarts）判断，主动 restart 次数不计入

场景: 优雅停止超时强杀
  测试:
    过滤: test_lsp_shutdown_timeout_force_kill
    层级: 集成
  假设 桩 server 收到 shutdown 请求后不响应
  当 shutdown_timeout_secs 耗尽
  那么 子进程被强制回收且 stop 调用返回

场景: 单 server 启动失败不拖垮其他 server
  测试:
    过滤: test_lsp_one_server_start_failure_isolated
    层级: 集成
  假设 两个已声明 server 其一握手失败
  当 另一 server 路由的文件请求到达
  那么 该请求正常执行且失败 server 的后续请求快速返回错误不挂起

场景: 工具入参非法被拒绝
  测试:
    过滤: test_lsp_tool_invalid_args_rejected
    层级: 集成
  假设 hover 操作入参缺 character 或 line 为负数
  当 lsp 工具执行
  那么 返回 is_error 参数校验错误且未发出任何 LSP 请求

场景: example 字节镜像守卫
  测试:
    过滤: test_shadow_toml_example_is_byte_mirror_of_sample
    层级: 单元
  假设 SAMPLE_CONFIG 已含 [lsp] 注释样例段
  当 对照 shadow.toml.example
  那么 两文件逐字节相同（既有守卫测试继续通过）

### Rule: lsp-diagnostics — LSP 诊断接线面

<!-- lint-ack: bdd-rule-grouping — 30 场景继承原规格扁平结构，注入族场景按时间线阅读即分组，不强拆 Rule -->

场景: 编辑落盘后新诊断在下一请求组装注入
  测试:
    过滤: test_lsp_diagnostics_injected_after_edit
    层级: 集成
  假设 已配置桩 server 且 diagnostics 为 true，编辑前的诊断已随 publishDiagnostics
    到达 pending 区
  当 文件编辑工具落盘触发挂钩（清除已投递记录 → didChange 全量文本 → didSave）
    且 server 推回新诊断
  那么 注入时机为下一次 provider 请求组装前：出现 LspDiagnosticsInjected
    事件且内容含行列与 severity 文案，注入位置为尾部附加

场景: 工具轮间新诊断在下一请求即时注入
  测试:
    过滤: test_lsp_diagnostics_injected_midturn_before_next_request
    层级: 单元
  假设 回合内第一工具轮执行期间 server 推回新诊断（编辑挂钩已同步）
  当 第一工具轮结束、第二次 provider 请求组装
  那么 诊断块随第二次请求注入（无需等待回合结束），注入位置为工具结果消息之后的
    尾部附加

场景: 新注入变体进单一访问器
  测试:
    过滤: test_lsp_diagnostics_injected_in_reminder_accessor
    层级: 单元
  假设 构造 LspDiagnosticsInjected 事件
  当 调用 injected_reminder_text
  那么 返回 Some 且内容为注入体（注入族重建守卫含新变体）

场景: 新注入变体进审计投影
  测试:
    过滤: test_lsp_diagnostics_injected_is_audit_event
    层级: 单元
  假设 构造 LspDiagnosticsInjected 事件
  当 调用 is_audit_event
  那么 返回 true（审计投影含该事件），且导出边按 172/174 同款对注入体 redaction

场景: wire v17 迁移后旧会话可 resume
  测试:
    过滤: test_lsp_wire_v17_resume_of_v16_session
    层级: 单元
  假设 一份 v16 会话 JSONL（含旧注入族事件）
  当 以新二进制 resume
  那么 会话重建成功且旧事件语义不变

场景: 注入事件携带摘要与预览（v18 additive）
  测试:
    过滤: test_lsp_diagnostics_injected_event_carries_summary_preview
    层级: 单元
  假设 一次 drain 产出含 Error/Warning 计数与 caps 丢弃的注入块
  当 LspDiagnosticsInjected 事件构造并序列化
  那么 summary 含 severity 计数与丢弃数文案且 preview 为前 6 条注入行，既有
    server/content 字段语义不变

场景: v17 旧事件反序列化回退
  测试:
    过滤: test_lsp_wire_v18_deserializes_v17_diagnostics_event
    层级: 单元
  假设 一条不含 summary/preview 字段的 v17 形 lsp_diagnostics_injected 事件行
  当 以 v18 读取器反序列化
  那么 两字段为空缺省且 server/content 语义不变（TUI 回退折叠单行）

场景: wire v18 迁移后旧会话可 resume
  测试:
    过滤: test_lsp_wire_v18_resume_of_v17_session
    层级: 单元
  假设 一份 v17 会话 JSONL（含 lsp_diagnostics_injected 事件）
  当 以新二进制 resume
  那么 会话重建成功且旧事件语义不变

场景: 每文件诊断限量十条
  测试:
    过滤: test_lsp_diagnostics_capped_per_file
    层级: 单元
  假设 单文件单轮到达 14 条诊断
  当 注入整形
  那么 注入内容仅含 severity 排序后的前 10 条

场景: 每轮诊断总量限量三十条
  测试:
    过滤: test_lsp_diagnostics_capped_per_round
    层级: 单元
  假设 两个 server 合计到达 40 条诊断
  当 注入整形
  那么 注入内容仅含 30 条且 Error 类优先保留

场景: 超四千字符截断
  测试:
    过滤: test_lsp_diagnostics_block_truncated_at_4000
    层级: 单元
  假设 诊断块文本超 4000 字符
  当 注入整形
  那么 块在 4000 字符内且带截断标注

场景: 条目行注入前受信清洗且包络完整（2026-09-26 修订）
  测试:
    过滤: test_lsp_diagnostics_entry_lines_sanitized_before_injection
    层级: 单元
  假设 单条诊断 message 含不可见字符、伪造 `</system-reminder>` 与尖括号标签
  当 drain 块条目行渲染
  那么 条目行不可见字符被剥离、伪造闭合与尖括号被中和且不打数据边界，
    `<new-diagnostics>` 包络完整保留（清洗切面在渲染缝，preview 同行同清洗）

场景: 单条超长消息钳制不吞整轮
  测试:
    过滤: test_lsp_diagnostics_oversized_message_does_not_swallow_the_round
    层级: 单元
  假设 一条 5000 字符 message 的诊断与另一文件两条正常诊断同时 pending
  当 注入整形
  那么 正常诊断行照常注入且超长行以钳制形式落地并带 `...[5000 chars total]` 长度标注

场景: 零交付时仍交付最小注入块
  测试:
    过滤: test_lsp_diagnostics_zero_delivery_still_delivers_the_wrapper
    层级: 单元
  假设 单条诊断的路径行超整块行预算无法容纳
  当 注入整形
  那么 产出仅含首尾包装与 `...[truncated]` 标注的最小块（有 pending 必有输出）且
    被跳过条目不记入已投递集合

场景: 已投递诊断去重不重复注入
  测试:
    过滤: test_lsp_diagnostics_deduplicated_across_rounds
    层级: 单元
  假设 同一批诊断已随上一轮注入
  当 server 原样重推同一批诊断
  那么 下一次请求组装无 LspDiagnosticsInjected 事件

场景: 编辑清已投递记录使修复后诊断可再注入
  测试:
    过滤: test_lsp_edit_clears_delivered_for_reinjection
    层级: 单元
  假设 文件 A 的诊断已注入过（去重集已收录）
  当 文件 A 再次编辑落盘且 server 推回内容不同的新诊断
  那么 新诊断正常注入（未被去重集吞掉）

场景: per-server 关闭不注入
  测试:
    过滤: test_lsp_diagnostics_disabled_per_server
    层级: 集成
  假设 server 配置 `diagnostics = false` 且该 server 推回诊断
  当 请求组装到达
  那么 无该 server 的 LspDiagnosticsInjected 事件（lsp 工具仍可用）

场景: 子代理回合不注入诊断
  测试:
    过滤: test_lsp_diagnostics_absent_in_subagent_turns
    层级: 单元
  假设 子代理回合内发生编辑并产生新诊断
  当 子代理回合的请求组装到达
  那么 无 LspDiagnosticsInjected 事件（主循环闸门生效，主循环回合照常注入）

场景: 注入不改动既有消息序列
  测试:
    过滤: test_lsp_diagnostics_injection_preserves_prefix
    层级: 单元
  假设 一段固定历史消息序列
  当 任意请求组装点注入诊断（回合起点或工具轮间）
  那么 既有消息数组逐条不变且注入体仅附加于增量位置（缓存前缀守卫）

场景: 导出边摘要与预览同样 redaction
  测试:
    过滤: test_lsp_diagnostics_export_redacts_summary_and_preview
    层级: 单元
  假设 注入事件 summary/preview 含凭证形态行
  当 导出边投影
  那么 summary 与 preview 逐条过 049 文本 redaction（与 content 同款）

场景: TUI notice 展示摘要与预览
  测试:
    过滤: test_lsp_diagnostics_notice_shows_details
    层级: 单元
  假设 渲染器收到带 summary/preview 的 LspDiagnosticsInjected 事件
  当 投影时间线
  那么 notice headline 含 server 与 summary 且预览行以明细形式可见

场景: TUI 对旧事件回退折叠单行
  测试:
    过滤: test_lsp_diagnostics_notice_folds_for_legacy_event
    层级: 单元
  假设 渲染器收到无 summary/preview 的 v17 形事件
  当 投影时间线
  那么 notice 为折叠单行（无明细区）

场景: 摘要与预览由 drain 同源剪裁
  测试:
    过滤: test_lsp_diagnostics_round_summary_and_preview
    层级: 单元
  假设 一轮含 Error/Warning/Hint 多 severity 条目的诊断推送
  当 drain 产出注入轮
  那么 summary 含按固定序的 severity 计数文案且 preview 每条均为注入块内对应行
    （块与预览无漂移）

场景: 预览限量六条
  测试:
    过滤: test_lsp_diagnostics_preview_capped_at_six
    层级: 单元
  假设 单文件单轮到达 9 条诊断
  当 drain 产出注入轮
  那么 preview 恰为前 6 条注入行（注入块仍保留全部已投递条目）

场景: 摘要携带 caps 丢弃尾注
  测试:
    过滤: test_lsp_diagnostics_summary_carries_caps_tail
    层级: 单元
  假设 单文件单轮到达 14 条诊断触发每文件限量
  当 drain 产出注入轮
  那么 summary 含发出条目计数与「N dropped by the caps」尾注（无需读块即可见丢弃）

场景: 摘要携带截断尾注
  测试:
    过滤: test_lsp_diagnostics_summary_carries_truncation_tail
    层级: 单元
  假设 一条超出整块字符预算的诊断使本轮零交付
  当 drain 产出最小注入块
  那么 summary 为「block truncated」且 preview 为空（零交付不退化为空摘要）

场景: severity 缺省条目计入兜底计数
  测试:
    过滤: test_lsp_diagnostics_summary_counts_severityless
    层级: 单元
  假设 server 推送 3 条无 severity 字段诊断（LSP 合法缺省）
  当 drain 产出注入轮
  那么 summary 含「N diagnostics」兜底计数而非空串（v18 事件不被误判为 v17
    旧事件）；混合轮次 severity 缺省条目与带标签条目并列计数

场景: 预览行单行化
  测试:
    过滤: test_lsp_diagnostics_preview_flattens_newlines
    层级: 单元
  假设 server 推送一条 message 含内嵌换行的诊断
  当 drain 产出注入轮
  那么 preview 行不含裸换行（内嵌换行折叠为空格），注入块体内 message 原文不变

场景: TUI 明细行测量与渲染逐格同源
  测试:
    过滤: test_lsp_diagnostics_notice_details_measured_with_indent
    层级: 单元
  假设 渲染器收到 preview 含恰为终端宽度显示格明细行的 LspDiagnosticsInjected 事件
  当 投影时间线并测量块高
  那么 测量行数与实绘行数一致（明细行 2 格缩进计入测量，滚动下界不藏尾部行）

场景: 诊断丢弃计数可查询
  测试:
    过滤: test_lsp_diagnostics_stale_drops_counted
    层级: 集成
  假设 某 server 收到一条陈旧版本诊断推送（另一 server 无丢弃）
  当 查询 server 状态面（可观测语义源为陈旧版本丢弃计数）
  那么 丢弃计数为 1 且可区分于其他 server

场景: 上限丢弃精确计数并标注进注入块
  测试:
    过滤: test_lsp_diagnostics_round_cap_counts_every_drop
    层级: 单元
  假设 四个文件各 14 条诊断（每文件限量 10、每轮限量 30）
  当 注入整形触发每轮上限
  那么 溢出计数为全部被丢弃条目数（每文件超限 16 + 每轮截断 10 = 26）且注入块尾
    带 `...[26 dropped by the caps]` 溢出标注

场景: 上限丢弃计数覆盖触发后未访问文件
  测试:
    过滤: test_lsp_diagnostics_round_cap_counts_drops_in_unvisited_files
    层级: 单元
  假设 六个文件各 14 条诊断（每文件限量 10、每轮限量 30）
  当 注入整形触发每轮上限
  那么 溢出计数含全部六个文件的每文件超限丢弃（24 + 每轮截断 30 = 54）且注入块尾
    带 `...[54 dropped by the caps]` 溢出标注

场景: 装配失败降级会话继续
  测试:
    过滤: test_lsp_wiring_failure_degrades_session_build
    层级: 单元
  假设 [lsp] 配置的 server 命令不存在
  当 会话装配
  那么 lsp 工具调用返回 is_error 且会话与其他工具照常构建（不中止）

场景: 会话退出回收全部 server 进程
  测试:
    过滤: test_lsp_session_exit_reaps_all_servers
    层级: 集成
  假设 两个 server 处于存活状态
  当 会话退出（终端挂断路径）
  那么 两 server 均按 shutdown→exit→kill 顺序回收且无残留子进程
  <!-- lint-ack: verification-metadata-suggestion — 替身：两个真实桩 server 进程（假设步已声明存活）；回收以进程表无残留断言 -->

场景: 会话清空重置诊断状态
  测试:
    过滤: test_lsp_clear_resets_diagnostics_state
    层级: 集成
  假设 文件 A 的诊断已投递（去重集收录）
  当 /clear 清空会话
  那么 诊断 pending 与已投递集全清，此后文件 A 编辑产生的新诊断可再次注入

场景: 非路由文件编辑零开销跳过挂钩
  测试:
    过滤: test_lsp_edit_unrouted_file_skips_hook
    层级: 集成
  假设 会话已配置仅 rs 扩展名路由
  当 编辑扩展名 md 的文件落盘
  那么 不发 didChange/didSave 且诊断状态不变

场景: 诊断内容不经 033 改写
  测试:
    过滤: test_lsp_diagnostics_bypass_data_boundary
    层级: 集成
  假设 server 推回的诊断 message 含 prompt 注入模式串
  当 诊断注入整形
  那么 内容原样成文进入注入块（不经 033 数据边界隔离改写，信任模型判定钉）

场景: 子代理工具面不含 lsp 工具
  测试:
    过滤: test_lsp_tool_absent_in_subagent_registry
    层级: 单元
  假设 已配置 LSP 的会话派生子代理
  当 构建子代理工具面
  那么 其中不含 lsp 工具

场景: retract 后重推照常注入
  测试:
    过滤: test_diagnostics_empty_push_clears_delivered
    层级: 单元
  假设 某 URI 诊断已投递后服务端推空 publishDiagnostics
  当 服务端随后重推同一诊断
  那么 该诊断作为新发生照常注入（不被 delivered 残留吞掉）

<!-- 来源: shadow-202-lsp-client-base -->
### Rule: shadow-202-lsp-client-base — 无归组场景收编（M3 全量搬定夺）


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

<!-- 来源: shadow-203-lsp-manager-tool-config -->
### Rule: shadow-203-lsp-manager-tool-config — 无归组场景收编（M3 全量搬定夺）


场景: 同扩展名两 server 首注册者胜出
  测试:
    过滤: test_lsp_route_first_registration_wins
    层级: 集成
  假设 两个 server 均声明扩展名 rs
  当 构建路由表
  那么 rs 仅路由到先注册者且产出一条冲突警告

场景: 大写声明扩展名经归一化路由
  测试:
    过滤: test_lsp_uppercase_extension_config_routes
    层级: 集成
  假设 某 server 声明大写扩展名 TS
  当 对 component.TS 与 component.ts 分别路由并打开
  那么 两者命中同一路由且 didOpen 端到端送达

场景: 未命中扩展名返回无 server 错误
  测试:
    过滤: test_lsp_route_miss_returns_no_server_error
    层级: 集成
  假设 路由表仅含 rs
  当 请求扩展名 py 的文件
  那么 返回无可用 server 的 is_error 结果

场景: 惰性 spawn 建表不启动首访问才启动
  测试:
    过滤: test_lsp_lazy_spawn_on_first_file_access
    层级: 集成
  假设 已声明一个合法 server
  当 构建管理器
  那么 无子进程产生；首次 openFile 时才 spawn 并完成握手

场景: 文档 LRU 驱逐补发 didClose
  测试:
    过滤: test_lsp_lru_eviction_sends_did_close
    层级: 集成
  假设 max_open_documents 为 2 且已打开 2 个文档
  当 打开第 3 个文档
  那么 最旧文档被驱逐且补发 didClose，驱逐后对该文件的请求触发重新打开

场景: 崩溃重启达上限转永久错误
  测试:
    过滤: test_lsp_restart_exhaustion_permanent_error
    层级: 集成
  假设 max_restarts 为 2 且 server 持续以非零码退出
  当 连续崩溃 3 次
  那么 第 3 次后置永久错误且不再重启，后续请求返回该错误

场景: restart_on_crash 关闭时不重启
  测试:
    过滤: test_lsp_restart_disabled_fails_immediately
    层级: 集成
  假设 restart_on_crash 为 false 且 server 崩溃一次
  当 客户端感知退出
  那么 直接置错误态且无重启尝试

场景: lsp 工具 hover 全链路
  测试:
    过滤: test_lsp_tool_hover_round_trip
    层级: 集成
  假设 已配置桩 server 且文件已注册路由
  当 调用 lsp 工具 hover 操作
  那么 工具结果含 Hover info at 行:列 头与 server 返回内容

场景: workspace_symbol 无需 file_path
  测试:
    过滤: test_lsp_tool_workspace_symbol_without_file_path
    层级: 集成
  假设 已配置桩 server
  当 调用 lsp 工具 workspace_symbol 且不传 file_path
  那么 请求发出且返回符号列表（不触发文件打开）
  <!-- lint-ack: verification-metadata-suggestion — 替身：桩 server（假设步已声明）；file_path 缺省路径为纯参数装配逻辑 -->

场景: 无 server 时错误走 is_error 面
  测试:
    过滤: test_lsp_tool_unconfigured_returns_is_error
    层级: 集成
  假设 零 LSP 配置场景下构造的孤儿调用
  当 lsp 操作执行
  那么 ToolOutput.is_error 为 true 且文案说明未配置

场景: 超大文件拒绝
  测试:
    过滤: test_lsp_tool_rejects_oversized_file
    层级: 集成
  假设 目标文件大于 10000000 字节
  当 调用 lsp 工具任一需开文件的操作
  那么 返回 is_error 结果且未发出 didOpen（冷会话不 spawn server）

场景: 已打开文档越过尺寸限不再拒绝
  测试:
    过滤: test_lsp_size_gate_spares_already_open_documents
    层级: 集成
  假设 文档已在 server 打开后外部增长到大于 10000000 字节
  当 对该文档再次执行查询操作
  那么 查询照常路由成功（warm hit 不重复拒绝）

场景: workspaceSymbol 幻觉路径返回 usage 错误
  测试:
    过滤: test_lsp_tool_workspace_symbol_nonexistent_path_is_usage_error
    层级: 集成
  假设 workspaceSymbol 携带一个磁盘上不存在的 file_path 路由提示
  当 操作执行
  那么 返回 cannot stat 的 is_error 结果且未启动任何 server

场景: git ignore 结果过滤
  测试:
    过滤: test_lsp_references_filtered_by_git_ignore
    层级: 集成
  假设 桩 server 返回含 target/ 下被 ignore 路径的引用列表
  当 findReferences 结果整形
  那么 被 git check-ignore 命中的条目被过滤且 git 不可用时列表原样保留
  <!-- lint-ack: verification-metadata-suggestion — 替身：真实 git 仓库临时目录（假设步声明 target/ 被 ignore）；过滤批参数在断言中核对 -->

场景: git ignore 过滤经符号链接别名仍生效
  测试:
    过滤: test_lsp_git_ignore_filter_survives_symlinked_aliases
    层级: 集成
  假设 真实 git 仓库含被 ignore 的 target/ 目录且 workspace 经仓库内符号链接别名访问
  当 findReferences 结果携带别名形态 URI
  那么 被 ignore 条目仍被过滤（canonical 化对齐 rev-parse 根，不 fail-open）

场景: 超长结果截断
  测试:
    过滤: test_lsp_tool_output_truncated_at_limit
    层级: 集成
  假设 server 返回超 100000 字符的结果
  当 工具整形输出
  那么 输出在 100000 字符内且带截断标注

场景: 配置全字段解析与默认值
  测试:
    过滤: test_lsp_config_full_fields_and_defaults
    层级: 单元
  假设 shadow.toml 含 [lsp] 与 [lsp.servers.demo] 全字段样例及另一仅 command 的
    最小样例
  当 解析配置节
  那么 全字段按声明类型读取且最小样例获得全部默认值（diagnostics true、
    startup_timeout_secs 30、restart_on_crash true、max_restarts 3、LRU 50）

场景: 缺 extension_to_language 报分类错误
  测试:
    过滤: test_lsp_config_missing_extension_map_is_classified_error
    层级: 单元
  假设 [lsp.servers.bad] 仅有 command
  当 解析配置
  那么 返回指名 lsp.servers.bad 的分类错误且不产生该 server 条目

场景: 误声明降级会话继续
  测试:
    过滤: test_lsp_misdeclaration_degrades_session_build
    层级: 单元
  假设 配置含一个非法 [lsp.servers.*] 节
  当 会话装配
  那么 stderr 输出该错误行且会话继续构建、其余合法 server 照常可用

场景: 零配置不注册工具
  测试:
    过滤: test_lsp_zero_config_registers_no_tool
    层级: 单元
  假设 配置无 [lsp] 节
  当 会话装配完成
  那么 ToolRegistry 不含 lsp 工具且无 lsp 相关 stderr 输出

场景: settings 下发与 configuration 应答
  测试:
    过滤: test_lsp_settings_push_and_configuration_reply
    层级: 集成
  假设 server 配置含 settings 表且启动成功
  当 握手完成
  那么 发出 workspace/didChangeConfiguration 携带 settings，且对 server 的
    workspace/configuration 请求按 section 取值应答

场景: 空结果返回解释性文案
  测试:
    过滤: test_lsp_tool_empty_result_explanatory_text
    层级: 集成
  假设 桩 server 对 goToDefinition 返回空结果
  当 lsp 工具整形输出
  那么 结果含解释性文案（光标不在符号上或定义位于未索引外部库）且 is_error 为 false

场景: 主动 restart 独立于崩溃计数
  测试:
    过滤: test_lsp_manual_restart_independent_counter
    层级: 集成
  假设 server 已被主动 restart 2 次
  当 server 崩溃一次
  那么 崩溃重启按自身预算（max_restarts）判断，主动 restart 次数不计入

场景: 优雅停止超时强杀
  测试:
    过滤: test_lsp_shutdown_timeout_force_kill
    层级: 集成
  假设 桩 server 收到 shutdown 请求后不响应
  当 shutdown_timeout_secs 耗尽
  那么 子进程被强制回收且 stop 调用返回

场景: 单 server 启动失败不拖垮其他 server
  测试:
    过滤: test_lsp_one_server_start_failure_isolated
    层级: 集成
  假设 两个已声明 server 其一握手失败
  当 另一 server 路由的文件请求到达
  那么 该请求正常执行且失败 server 的后续请求快速返回错误不挂起

场景: 工具入参非法被拒绝
  测试:
    过滤: test_lsp_tool_invalid_args_rejected
    层级: 集成
  假设 hover 操作入参缺 character 或 line 为负数
  当 lsp 工具执行
  那么 返回 is_error 参数校验错误且未发出任何 LSP 请求

场景: example 字节镜像守卫
  测试:
    过滤: test_shadow_toml_example_is_byte_mirror_of_sample
    层级: 单元
  假设 SAMPLE_CONFIG 已含 [lsp] 注释样例段
  当 对照 shadow.toml.example
  那么 两文件逐字节相同（既有守卫测试继续通过）

<!-- 来源: REQ-SHADOW-042-LSP -->
### Rule: config-var-expansion — 配置变量展开

场景: command 与 env 展开（critical）
  标签: critical
  测试:
    过滤: test_lsp_config_command_env_expand
    层级: 单元
  假设 进程 env 有 PROBE_HOME 且 LSP 配置 command 含 `${PROBE_HOME}/bin/ls`、env 含 `RUST_LOG=${PROBE_LOGLEVEL:-info}`
  当 配置解析展开
  那么 command 元素替换为实路径，env 值取 PROBE_LOGLEVEL 实值或默认 info

场景: 缺失变量收集报错
  测试:
    过滤: test_lsp_config_missing_variable_reported
    层级: 单元
  假设 LSP 配置 env 含 `${ABSENT_LSP_VAR}` 且无默认值
  当 展开执行
  那么 返回错误且信息含该变量名
