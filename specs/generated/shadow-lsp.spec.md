spec: capability
name: "shadow-lsp"
tags: [capability]
satisfies: [REQ-SHADOW-027, REQ-SHADOW-042-LSP]
---

## 意图

LSP 客户端（合约 202/203/204）。它保证的是「编辑器智能」这条链上的一件具体事：**把 9 个语义查询
可靠地送到语言服务器并拿回结果，同时保证这条链既不能把会话卡死，也不能把宿主资源耗尽。**

分层是 frame（编解码）→ connection（读循环 / 按 id 路由 / 死亡检测）→ client（握手、9 操作、
文档四通知）→ manager（懒启动、LRU、重启预算、路径路由）→ tool（模型可见的 lsp 工具）。
**这条链上任何一层没有期限，都会变成整个会话的挂起**——所以超时不是锦上添花：请求有
`DEFAULT_REQUEST_TIMEOUT`、握手有 `DEFAULT_STARTUP_TIMEOUT`、停机有 `DEFAULT_SHUTDOWN_TIMEOUT`、
写入有写期限，超时后连接必须能继续收通知而不是一起死（`test_lsp_request_timeout_is_transport_error`
断言超时之后通知仍在流动）。

四条硬不变量：

1. **坐标转换只有一个点。** 工具边界对外是 1-based（人写代码看行号），wire 是 0-based。`protocol::Position`
   是唯一转换处；散落到别处就会出现「差一行」这类只能靠肉眼发现的错误，且会同时污染 9 个操作。
2. **协议面只发 9 操作 + 生命周期 + 文档四通知。** 不发 completion / codeAction / rename / formatting /
   `$/cancelRequest`（与 CC 未实现面同判）。多发的每一个 method 都是一条需要在 server 侧被验证的
   契约面，没被验证过的调用会在某个 server 实现上崩。
3. **诊断注入是「新信息才注入」。** 只订阅 `textDocument/publishDiagnostics`；版本陈旧（通知 version <
   本地文档 version）**丢弃并计数**；同一指纹跨轮去重；编辑后重新允许注入。没有去重就会每轮把同一批
   诊断灌进提示词，直接切碎 provider 缓存前缀。
4. **一切输入都有界且在任何分配之前判定。** 帧上限 16 MiB（超帽在分配缓冲前拒绝）、单文件 10 条 /
   单轮 30 条 / 单块 4000 字符、投递 URI 表 500、忘录 watermark 4096、工具输出 10 万字符、
   工具参数回显有界、连接帧积压 4×16 MiB 超限即断开。**无界的诊断块或错误回显会把一次工具调用变成
   一次内存事故**，而且它发生在「只读」路径上，最容易没人守。

取舍要说清：进程死亡与结果到达是竞态的，所以「答完立刻退出」必须仍能取回结果
（`test_lsp_answer_then_quick_exit_delivers_the_result`）；而崩溃回调必须恰好一次，
否则重启预算会被同一次崩溃重复扣减。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-lsp/**：src/{frame,connection,client,protocol,diagnostics,manager,tool,error,lib}.rs、

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁把 1-based ↔ 0-based 的转换散落到 `protocol::Position` 之外——工具边界 1-based、wire 0-based， 唯一转换点在 protocol.rs
- 禁发 9 操作与生命周期、文档四通知之外的 method（completion / codeAction / rename / formatting / `$/cancelRequest` 均不发）
- 禁把 `-32801`（ContentModified）之外的重试化——其他错误码立即以 Protocol 收束；重试上限 3 次、 500ms 起指数退避
- 禁把陈旧诊断（通知 version 低于本地文档 version）当新信息注入——必须丢弃并计入计数
- 禁在分配缓冲之前不检查帧上限（16 MiB）；禁让无终止符的洪泛把解码缓冲撑大
- 禁让诊断块无界——单文件 10 / 单轮 30 / 单块 4000 字符 / 投递表 500 是硬帽
- 禁让工具错误回显或输出无界（参数回显与工具输出各有一万/十万字符级上限，按字节而非字符截断）
- 禁让崩溃回调触发多于一次（会重复扣减重启预算）；禁让未知 server 请求不被应答 （回 `-32601`，不得静默丢弃）
- 禁让请求超时连带杀掉连接——超时后连接必须仍能接收服务端通知
- 禁让停止路径跳过 shutdown → exit → kill 的顺序，或让非零退出走「等收割窗口」的慢路径
- 禁在命令/环境变量展开上自建实现——`${VAR}` / `${VAR:-default}` 走 `shadow-protocol::env_expand` 单源；缺失且无默认时必须连接失败并列出全部缺失名，不得静默置空
- 禁让 git-ignore 过滤只认字面路径——符号链接别名指向被忽略目录时同样要过滤
- 禁把 mock server 当作生产代码路径的一部分（它只是测试夹具）

## 完成条件

### Rule: lsp-frame — 帧编解码

场景: 编解码往返 等 6 项见证
  测试:
    过滤: test_lsp_frame_encode_decode_round_trip
    过滤: test_lsp_frame_parses_batched_frames
    过滤: test_lsp_frame_rejects_malformed_input
    过滤: test_lsp_oversized_frame_rejected
    过滤: test_lsp_frame_max_body_round_trip
    过滤: test_terminator_spanning_the_scan_mark_is_found
    层级: 单元
  假设 编解码往返：一条任意 LSP 消息；批量帧逐条解析：两个连续帧粘在一个缓冲区里；畸形输入分类拒绝：缺 Content-Length 的帧头与该怎么等都不完整的短帧；超帽帧在分配前拒绝：声明的 body 长度超过 16 MiB 上限；恰好上限的帧可往返：一个 body 恰为 16 MiB 的帧；扫描标记跨越的终止符仍被发现：帧终止符 `\r\n\r\n` 正好落在解码器增量扫描的边界上
  当 编解码往返：编码为 `Content-Length` 帧后解码；批量帧逐条解析：反复取帧；畸形输入分类拒绝：解码；超帽帧在分配前拒绝：解码；恰好上限的帧可往返：解码；扫描标记跨越的终止符仍被发现：继续喂入剩余字节
  那么 以下各条同时成立：
    - 编解码往返：帧头为 `Content-Length: <n>\r\n\r\n`，解码结果与原消息逐字节相同，解码器无残留且 EOF 时 `finish()` 不报错
    - 批量帧逐条解析：两条按序取出且内容与各自原文一致，取尽后无残余
    - 畸形输入分类拒绝：前者报 `MissingContentLength`，后者返回空（`Ok(None)`）且 `has_pending()` 为真（继续等）
    - 超帽帧在分配前拒绝：报错且待处理字节数不超过帧头长度——缓冲没有被按声明长度分配
    - 恰好上限的帧可往返：成功取出且长度等于上限，无残留
    - 扫描标记跨越的终止符仍被发现：终止符被正确识别（不得因分段扫描而漏判）

场景: EOF 时半帧报错 等 3 项见证
  测试:
    过滤: test_lsp_partial_frame_at_eof_errors
    过滤: test_lsp_frame_terminatorless_flood_is_capped
    过滤: test_lsp_frame_batch_past_compaction_threshold
    层级: 单元
  假设 EOF 时半帧报错：只收到帧头与部分 body 后流结束；无终止符洪泛被截断：持续喂入不含终止符的字节；消费后压缩使积压有界：一次性喂入远超单帧大小的批量数据
  当 EOF 时半帧报错：调用 `finish()`；无终止符洪泛被截断：累积超过上限；消费后压缩使积压有界：逐帧取完并追加尾帧
  那么 以下各条同时成立：
    - EOF 时半帧报错：报错（半帧不得被当作完整帧或静默丢弃）
    - 无终止符洪泛被截断：解码器拒绝并停止增长（不得让洪泛把缓冲撑大）
    - 消费后压缩使积压有界：全部按序取出，压缩后待处理长度为尾帧长度（已消费字节被释放）

### Rule: lsp-connection — 读循环、id 路由与死亡判定

场景: 并发响应按 id 路由 等 6 项见证
  测试:
    过滤: test_lsp_concurrent_responses_routed_by_id
    过滤: test_lsp_string_normalized_response_id_routes
    过滤: test_lsp_unknown_notifications_ignored
    过滤: test_lsp_server_request_flood_does_not_wedge_the_client
    过滤: test_lsp_slow_server_request_handler_never_stalls_routing
    过滤: test_lsp_cancelled_request_releases_pending_slot
    层级: 集成
  假设 并发响应按 id 路由：同时发出 hover 与 definition 两个请求；字符串化 id 仍可路由：请求用数字 id，服务端回的不是数字 id 而是等价字符串；未知通知忽略、未知 server 请求回 -32601：服务端发来客户端未订阅的通知与一个未知的 server→client 请求；服务端请求洪泛不卡死客户端：服务端在客户端请求进行中倾泻大量请求；慢速 server 请求处理不阻塞路由：服务端请求处理函数故意慢于全部断言；待处理槽在取消时释放：一个请求 future 被丢弃（select / timeout / abort）
  当 并发响应按 id 路由：服务端乱序应答；字符串化 id 仍可路由：收到应答；未知通知忽略、未知 server 请求回 -32601：处理；服务端请求洪泛不卡死客户端：客户端自己的请求等待应答；慢速 server 请求处理不阻塞路由：多个请求在途；待处理槽在取消时释放：连接继续存活
  那么 以下各条同时成立：
    - 并发响应按 id 路由：两个结果各自落到自己的调用方，互不串台
    - 字符串化 id 仍可路由：仍路由到原请求且连接保持 Active（id 归一化，不是严格类型比较）
    - 未知通知忽略、未知 server 请求回 -32601：通知被忽略且不影响后续请求；未知请求收到 `-32601` 应答
    - 服务端请求洪泛不卡死客户端：该请求仍能完成（处理面不得阻塞路由面）
    - 慢速 server 请求处理不阻塞路由：所有应答在处理函数仍睡眠时已完成路由
    - 待处理槽在取消时释放：该 pending 槽被释放且连接仍为 Active——否则长连接会按取消次数泄漏表项

场景: 帧积压字节账本触发断开 等 6 项见证
  测试:
    过滤: test_frame_backlog_byte_ledger_disconnects_flood
    过滤: test_lsp_stdin_eof_fails_pending_requests
    过滤: test_lsp_write_deadline_fails_a_hung_stream
    过滤: test_lsp_child_crash_sets_error_state
    过滤: test_lsp_nonzero_exit_dies_without_waiting_for_the_harvest_window
    过滤: test_lsp_answer_then_quick_exit_delivers_the_result
    层级: 集成
  假设 帧积压字节账本触发断开：对端持续写而不读，积压超过 4×16 MiB；stdin EOF 使在途请求失败：有一个在途请求，随后对端 stdin 关闭；写期限让卡住的流失败：对端不读，写缓冲填满；子进程崩溃置错误态：服务端进程退出；非零退出不等收割窗口：子进程以非零码立即退出；应答后立即退出仍能取回结果：服务端给出应答后马上退出
  当 帧积压字节账本触发断开：超过账本上限；stdin EOF 使在途请求失败：读到 EOF；写期限让卡住的流失败：写入超过写期限；子进程崩溃置错误态：检测到死亡；非零退出不等收割窗口：检测到；应答后立即退出仍能取回结果：读取该请求结果
  那么 以下各条同时成立：
    - 帧积压字节账本触发断开：连接被判死亡并给出原因（不得无限缓冲）
    - stdin EOF 使在途请求失败：该请求以错误结束（不得永久挂起）
    - 写期限让卡住的流失败：写入以错误结束而非无限等待
    - 子进程崩溃置错误态：客户端置为 Error 态且给出原因，崩溃回调只触发一次
    - 非零退出不等收割窗口：立刻判死并带原因（不得先等满收割窗口）
    - 应答后立即退出仍能取回结果：结果正常返回（应答与死亡是竞态，已到达的结果不得因死亡被丢弃）

场景: 停机序列 shutdown → exit → kill 等 4 项见证
  测试:
    过滤: test_lsp_stop_follows_shutdown_exit_kill_order
    过滤: test_lsp_stop_lets_natural_exit_land_within_grace
    过滤: test_lsp_stop_kills_after_the_grace_exhausts
    过滤: test_lsp_requests_refused_while_shutting_down
    层级: 集成
  假设 停机序列 shutdown → exit → kill：一个已握手成功的客户端；自然退出在宽限内落地：服务端在收到 exit 后自行退出；宽限耗尽后强杀：服务端无视 exit 继续存活；停机中拒绝新请求：客户端已发出 shutdown 请求
  当 停机序列 shutdown → exit → kill：调用 stop；自然退出在宽限内落地：调用 stop；宽限耗尽后强杀：宽限期耗尽；停机中拒绝新请求：在这期间发起协议操作
  那么 以下各条同时成立：
    - 停机序列 shutdown → exit → kill：先发 shutdown、再发 exit，最后必要时 kill；子进程被回收，状态转 Error（已停止）
    - 自然退出在宽限内落地：子进程被回收且未触发强杀
    - 宽限耗尽后强杀：子进程被强杀并回收
    - 停机中拒绝新请求：请求被拒绝（不得在停机序列中途插入业务请求）

### Rule: lsp-client-surface — 握手、9 操作与超时

场景: 握手声明能力并保留结果 等 6 项见证
  测试:
    过滤: test_lsp_initialize_handshake_declares_capabilities
    过滤: test_lsp_nine_operations_map_to_methods
    过滤: test_lsp_no_requests_beyond_surface
    过滤: test_lsp_handshake_timeout_is_handshake_error
    过滤: test_lsp_request_timeout_is_transport_error
    过滤: test_lsp_spawn_failure_is_transport_error
    层级: 集成
  假设 握手声明能力并保留结果：配置中带工作目录与 clientInfo；9 操作映射到方法：一个已握手的客户端；协议面不越界：一个已握手的客户端；握手超时为握手错误并回收子进程：服务端对 initialize 不作应答；请求超时为传输错误且连接继续服务：一个请求永远得不到应答；spawn 失败为传输错误：配置的命令不存在
  当 握手声明能力并保留结果：`initialize` 完成；9 操作映射到方法：依次调用 9 个操作；协议面不越界：执行若干操作；握手超时为握手错误并回收子进程：超过 `DEFAULT_STARTUP_TIMEOUT`；请求超时为传输错误且连接继续服务：超过请求期限；spawn 失败为传输错误：尝试连接
  那么 以下各条同时成立：
    - 握手声明能力并保留结果：initialize 参数里 `clientInfo.name` 为 `shadow`、`rootUri` 为工作目录的 file URI， 且 initialize 结果被保留供后续查询
    - 9 操作映射到方法：每个操作发出对应的规范 method（definition / references / hover / documentSymbol / workspaceSymbol 等），且都拿到结果
    - 协议面不越界：服务端收到的 method 集合完全落在 9 操作 + 生命周期 + 文档四通知内，无越界方法
    - 握手超时为握手错误并回收子进程：返回握手类错误且文案含 timed out，未响应的子进程被回收
    - 请求超时为传输错误且连接继续服务：该请求以传输错误结束，而随后到达的通知仍被正常接收（超时不得连带杀死连接）
    - spawn 失败为传输错误：返回传输类错误而非 panic 或静默成功

场景: -32801 重试成功 等 6 项见证
  测试:
    过滤: test_lsp_content_modified_retry_succeeds
    过滤: test_lsp_content_modified_retry_exhausted_is_protocol_error
    过滤: test_lsp_jsonrpc_error_not_retried
    过滤: test_lsp_position_one_based_conversion
    过滤: test_lsp_call_hierarchy_two_phase_first_item
    过滤: test_lsp_config_command_env_expand
    过滤: test_lsp_config_expand_default_syntax
    过滤: test_lsp_config_missing_variable_reported
    层级: 集成
  假设 -32801 重试成功：服务端前两次回 `-32801`、第三次成功；重试耗尽收束为协议错误：服务端持续回 `-32801`；非 -32801 错误不重试：服务端回一个非 -32801 的 JSON-RPC 错误；位置 1-based 转换：以 1-based 行列构造 Position；两级调用层次：一个能准备出调用层次的符号；配置命令与环境变量展开：server 配置里 command 与 env 值分别写 `${VAR}` 与 `${VAR:-default}`
  当 -32801 重试成功：发出请求；重试耗尽收束为协议错误：达到重试上限；非 -32801 错误不重试：发出请求；位置 1-based 转换：发出 hover 与 definition；两级调用层次：调用 incoming calls；配置命令与环境变量展开：在 spawn 之前展开
  那么 以下各条同时成立：
    - -32801 重试成功：自动重试并成功，且返回载荷按字段逐一核对（id 与原请求对应）
    - 重试耗尽收束为协议错误：以协议错误结束（不得无限重试）
    - 非 -32801 错误不重试：尝试次数恰为 1，错误立即上浮
    - 位置 1-based 转换：wire 上行列各减一（0-based），结果按原请求 id 返回
    - 两级调用层次：先发 prepareCallHierarchy、取首项、再发 callHierarchy/incomingCalls（两阶段契约）
    - 配置命令与环境变量展开：有值的变量替换为其值、缺省语法取默认值；变量缺失且无默认时连接失败并在消息里列出缺失名 （绝不静默置空）

### Rule: lsp-document-sync — 文档四通知与版本水位

场景: 版本号递增且通知成形 等 6 项见证
  测试:
    过滤: test_lsp_document_sync_versions_increment
    过滤: test_did_open_consumes_watermark_after_send
    过滤: test_lsp_forgotten_watermarks_stay_bounded
    过滤: test_lsp_stale_diagnostics_are_dropped
    过滤: test_lsp_diagnostics_without_version_kept
    过滤: test_lsp_server_pushed_diagnostics_are_received
    层级: 集成
  假设 版本号递增且通知成形：一个文档先打开再连续修改；didOpen 成功后消费水位：源码中记录 didOpen 发送点与水位消费点；遗忘水位表有界：持续遗忘超过 4096 个 URI 的水位；陈旧诊断被丢弃并计数：本地文档已到 version 3，服务端推来 version 2 的诊断；无版本诊断视为当前：服务端推来的诊断不带 version 字段；服务端主动推送诊断可收到：服务端在 didOpen 后主动推诊断
  当 版本号递增且通知成形：发出通知；didOpen 成功后消费水位：检查顺序；遗忘水位表有界：超过上限；陈旧诊断被丢弃并计数：收到；无版本诊断视为当前：收到；服务端主动推送诊断可收到：等待通知
  那么 以下各条同时成立：
    - 版本号递增且通知成形：didOpen 携带 version 1 与 languageId，didChange 版本递增为 2、3…，方法名与参数形状正确
    - didOpen 成功后消费水位：消费发生在发送之后（先发成功再推进水位，反之会丢掉重发机会）
    - 遗忘水位表有界：版本表与顺序表都停在 4096，最旧的被淘汰，取走一项后两表同步减一（不得一表有一表无）
    - 陈旧诊断被丢弃并计数：丢弃该批且计入陈旧计数；随后 version 3 的通知正常送达
    - 无版本诊断视为当前：视为当前版本正常接收（absence 不等于 stale）
    - 服务端主动推送诊断可收到：诊断在期限内到达客户端

### Rule: lsp-diagnostics — 诊断缓冲与注入

场景: 块结构与严重度排序 等 6 项见证
  测试:
    过滤: test_lsp_diagnostics_severity_sorted_in_block
    过滤: test_lsp_diagnostics_round_summary_and_preview
    过滤: test_lsp_diagnostics_preview_capped_at_six
    过滤: test_lsp_diagnostics_summary_counts_severityless
    过滤: test_lsp_diagnostics_preview_flattens_newlines
    过滤: test_lsp_diagnostics_capped_per_file
    过滤: test_lsp_diagnostics_capped_per_round
    过滤: test_lsp_diagnostics_round_cap_counts_every_drop
    过滤: test_lsp_diagnostics_round_cap_counts_drops_in_unvisited_files
    过滤: test_lsp_diagnostics_block_truncated_at_4000
    过滤: test_lsp_diagnostics_budget_truncated_entries_stay_revivable
    过滤: test_lsp_diagnostics_summary_carries_caps_tail
    过滤: test_lsp_diagnostics_summary_carries_truncation_tail
    层级: 单元
  假设 块结构与严重度排序：同一文件同时有 error / warning / hint 三条诊断；轮摘要与预览：一轮里有多条不同严重度（含无严重度）的诊断；预览压平换行：诊断消息含换行符；每文件与每轮上限：单文件超过 10 条、单轮超过 30 条、以及被截断文件之后仍有未遍历文件的极端批量；块字符预算与截断标记：一批超长消息使块超过 4000 字符；摘要携带上限与截断尾巴：因上限被截断 / 因预算整块被截断
  当 块结构与严重度排序：排出注入块；轮摘要与预览：排出块；预览压平换行：渲染预览；每文件与每轮上限：排出块；块字符预算与截断标记：排出块；摘要携带上限与截断尾巴：读摘要
  那么 以下各条同时成立：
    - 块结构与严重度排序：块以 `<new-diagnostics>` 开头，error 在 warning 之前、warning 在 hint 之前，行号按 `L<line>:<col>` 渲染，并带诊断码与来源
    - 轮摘要与预览：摘要按严重度计数（无严重度计入「diagnostics」），预览最多 6 行，纯无严重度时摘要形如 `3 diagnostics`
    - 预览压平换行：每条消息被压成单行（多行消息不得在注入块里伪造出额外的行结构）
    - 每文件与每轮上限：单文件最多 10 条、单轮最多 30 条，且**每一条被丢弃的都计入溢出计数** （含从未被遍历到的文件里的丢弃——不能只数走到的那部分）
    - 块字符预算与截断标记：块以 `...[truncated]` 结尾且字符数不超过上限；被截掉的条目仍可再次投递 （预算截断不等于丢弃）
    - 摘要携带上限与截断尾巴：摘要如实带上「已达上限」或 `block truncated` 的尾巴，且后者预览为空（不假装有内容）

场景: 跨轮去重与指纹判定 等 6 项见证
  测试:
    过滤: test_lsp_diagnostics_deduplicated_across_rounds
    过滤: test_lsp_mixed_push_judges_each_diagnostic_by_own_fingerprint
    过滤: test_lsp_edit_clears_delivered_for_reinjection
    过滤: test_lsp_delivered_lru_refreshes_on_repush
    过滤: test_diagnostics_empty_push_clears_delivered
    过滤: test_lsp_clear_resets_diagnostics_state
    过滤: test_lsp_diagnostics_oversized_message_does_not_swallow_the_round
    层级: 单元
  假设 跨轮去重与指纹判定：同一批诊断连续两轮推送；以及一轮里既有旧指纹又有新指纹；编辑后重新允许注入：某文件已注入过诊断，随后被编辑；投递 URI 表为 LRU：已投递表接近容量上限，其中一个 URI 被重复推送；空推送清空已投递：某文件先有诊断，随后服务端推来空批；清空重置全部诊断状态：缓冲里已有待注入条目与溢出计数；超长消息不吞掉整轮：一批里有一条超大消息
  当 跨轮去重与指纹判定：排出块；编辑后重新允许注入：再次推送；投递 URI 表为 LRU：再推入新 URI；空推送清空已投递：处理空批；清空重置全部诊断状态：清空；超长消息不吞掉整轮：排出块
  那么 以下各条同时成立：
    - 跨轮去重与指纹判定：第一轮注入、第二轮什么都不注入；混合轮里旧条目不注入而新条目注入（逐条按自身指纹判定， 不是按批次）
    - 编辑后重新允许注入：编辑清空该文件的已投递状态，新诊断重新注入（修复后仍复发必须再说一次）
    - 投递 URI 表为 LRU：重复推送刷新其 LRU 位置，被淘汰的是真正最久未用的那个（不得淘汰刚刷新的）
    - 空推送清空已投递：该文件的已投递状态被清空，且仍产出块（清空本身是一次需要告知的变化）
    - 清空重置全部诊断状态：无待注入、溢出计数归零、已投递表与摘要状态一并重置
    - 超长消息不吞掉整轮：其余条目照常注入（单条超限不得把整轮变空）

场景: 零投递仍交付包装 等 6 项见证
  测试:
    过滤: test_lsp_diagnostics_zero_delivery_still_delivers_the_wrapper
    过滤: test_lsp_diagnostics_merged_across_servers
    过滤: test_lsp_diagnostics_entry_lines_sanitized_before_injection
    过滤: test_lsp_diagnostics_entry_lines_sanitized_before_injection_204
    过滤: test_lsp_json_object_serialization_is_key_order_canonical
    过滤: test_lsp_diagnostics_injected_after_edit
    过滤: test_lsp_diagnostics_disabled_per_server
    过滤: test_lsp_diagnostics_stale_drops_counted
    过滤: test_lsp_edit_unrouted_file_skips_hook
    过滤: test_lsp_diagnostics_bypass_data_boundary
    层级: 单元
  假设 零投递仍交付包装：有待处理条目但本轮一条也没能投递；跨服务器合并：rust 与 toml 两个服务器各推诊断；条目行注入前清洗：诊断消息里含伪造的框架闭合标签与控制字符；JSON 键序规范：两个键插入顺序不同但内容相同的 JSON 对象；生产接线面：真实 mock 服务器：编辑后再推诊断 / 该服务器关闭诊断 / 推陈旧批 / 编辑未被路由的文件；诊断面绕过数据边界：诊断正文里出现外部数据标记样式的文本
  当 零投递仍交付包装：排出块；跨服务器合并：排出块；条目行注入前清洗：排出块；JSON 键序规范：序列化；生产接线面：走管理器的注入面；诊断面绕过数据边界：排出注入块
  那么 以下各条同时成立：
    - 零投递仍交付包装：仍交付带 `<new-diagnostics>` 头的包装并说明情况（待处理项不得被静默吞掉）
    - 跨服务器合并：一轮里合并两边的条目，摘要里的服务器列表为 `rust, toml`
    - 条目行注入前清洗：伪造闭合被转义、控制字符被剥除，正文其余内容保留，真实闭合恰剩一处
    - JSON 键序规范：输出逐字节相同（指纹依赖键序规范，否则同一诊断会被当成新条目反复注入）
    - 生产接线面：编辑后新诊断被注入、关闭诊断的服务器不产块（lsp 工具本身仍可用）、陈旧批丢弃且计数、 未被路由的文件不触发钩子
    - 诊断面绕过数据边界：该块不被外部数据边界包裹，且原始正文内容照常在场（诊断是可信框架内容，包一层会改变 消费者语义）

场景: 会话退出回收全部服务器
  测试:
    过滤: test_lsp_session_exit_reaps_all_servers
    层级: 集成
  假设 两个服务器各打开一个文档
  当 会话退出
  那么 两个子进程都收到 shutdown 与 exit 并被回收（不得残留孤儿）

### Rule: lsp-manager — 懒启动、路由与重启预算

场景: 首次注册获胜 等 6 项见证
  测试:
    过滤: test_lsp_route_first_registration_wins
    过滤: test_duplicate_server_name_registers_once_with_diagnostic
    过滤: test_direct_constructor_strips_leading_dot
    过滤: test_lsp_uppercase_extension_config_routes
    过滤: test_lsp_lazy_spawn_on_first_file_access
    过滤: test_lsp_lru_eviction_sends_did_close
    过滤: test_lsp_restart_exhaustion_permanent_error
    层级: 集成
  假设 首次注册获胜：两个服务器声明同一个扩展名；重复服务器名只注册一次：两个配置项用同一个 name；扩展名归一：配置里扩展名写作 `.rs` 与大写 `RS`；首次访问才启动：配置了服务器但还没有文件访问；LRU 淘汰发送 didClose：打开文档数达到上限后打开新文档；重启预算耗尽为永久失败：一个反复崩溃的服务器且允许重启
  当 首次注册获胜：打开该扩展名的文件；重复服务器名只注册一次：构建管理器；扩展名归一：构建与路由；首次访问才启动：检查状态；LRU 淘汰发送 didClose：触发淘汰；重启预算耗尽为永久失败：崩溃次数超过 `max_restarts`
  那么 以下各条同时成立：
    - 首次注册获胜：路由到先注册者，并产出一条冲突告警
    - 重复服务器名只注册一次：该名字只出现一次且给出一条诊断（不得静默覆盖或重复启动）
    - 扩展名归一：前导点被剥除、大小写归一，大写配置仍能路由到对应文件
    - 首次访问才启动：尚未启动；首次访问对应文件时才启动并完成 initialize
    - LRU 淘汰发送 didClose：最久未用的文档收到 didClose，didOpen 次数为 3，被淘汰文档再次访问时可重新打开
    - 重启预算耗尽为永久失败：报「永久失败」，状态为 Failed，崩溃重启计数等于预算值

场景: 关闭重启立即失败 等 6 项见证
  测试:
    过滤: test_lsp_restart_disabled_fails_immediately
    过滤: test_lsp_manual_restart_independent_counter
    过滤: test_lsp_settings_push_and_configuration_reply
    过滤: test_lsp_shutdown_timeout_force_kill
    过滤: test_lsp_one_server_start_failure_isolated
    过滤: test_reset_clears_open_locks
    层级: 集成
  假设 关闭重启立即失败：配置 `restart_on_crash = false`；手工重启独立计数：崩溃重启已用满两次；设置推送与配置应答：服务器带 settings 启动，随后发来 `workspace/configuration` 请求；停机超时后强杀：服务器无视 shutdown；单个服务器启动失败被隔离：两个服务器，其中一个启动超时；重置清空打开锁：管理器里有两条持有的打开锁
  当 关闭重启立即失败：服务器崩溃后再次访问；手工重启独立计数：连续手工重启两次；设置推送与配置应答：处理；停机超时后强杀：超过停机期限；单个服务器启动失败被隔离：分别访问；重置清空打开锁：重置
  那么 以下各条同时成立：
    - 关闭重启立即失败：立即失败并说明是该配置项导致的（不消耗重启预算）
    - 手工重启独立计数：手工重启不受崩溃预算限制（两个计数器独立），重启后仍可服务
    - 设置推送与配置应答：启动时推送设置，且配置请求收到与 settings 对应的应答
    - 停机超时后强杀：强杀并回收
    - 单个服务器启动失败被隔离：失败者报 timeout、再次访问仍失败；健康者不受影响且状态正常
    - 重置清空打开锁：打开锁表被清空（不得跨重置泄漏）

### Rule: lsp-tool — 模型可见的 lsp 工具

场景: hover 往返 等 6 项见证
  测试:
    过滤: test_lsp_tool_hover_round_trip
    过滤: test_lsp_tool_workspace_symbol_without_file_path
    过滤: test_lsp_tool_workspace_symbol_with_file_path_never_opens
    过滤: test_lsp_tool_unconfigured_returns_is_error
    过滤: test_lsp_route_miss_returns_no_server_error
    过滤: test_lsp_tool_empty_result_explanatory_text
    过滤: test_lsp_tool_invalid_args_rejected
    过滤: test_lsp_tool_rejects_oversized_file
    过滤: test_lsp_size_gate_spares_already_open_documents
    过滤: test_lsp_tool_oversized_arg_error_is_bounded
    过滤: test_lsp_parse_args_error_echo_bounded
    层级: 集成
  假设 hover 往返：一个已路由到服务器的文件与合法位置；workspace symbol 两种形态：一次不带文件路径、一次带文件路径的 workspace symbol 查询；未配置与路由未命中都是错误面：完全没有配置 / 扩展名没有服务器；空结果有解释文本：服务器返回空结果；非法参数分类拒绝：位置越界、行列为 0、未知操作名；超大文件与参数：超过 10 MB 的文件、已打开后又长大的文件、超大参数值、未知操作名
  当 hover 往返：调用 lsp 工具的 hover；workspace symbol 两种形态：调用；未配置与路由未命中都是错误面：调用工具；空结果有解释文本：渲染工具输出；非法参数分类拒绝：调用；超大文件与参数：调用
  那么 以下各条同时成立：
    - hover 往返：输出非错误且携带 hover 内容
    - workspace symbol 两种形态：两者都发出 `workspace/symbol`；带路径那次**不打开**该文件（查询面不得产生文档副作用）
    - 未配置与路由未命中都是错误面：两者都以 `is_error` 返回并说明原因（不得静默成功给空结果）
    - 空结果有解释文本：输出带有解释性文本而非空白（空白会被读成「没有这个符号」）
    - 非法参数分类拒绝：各自报错并点名原因（character 越界 / 要求 1-based / unknown operation）
    - 超大文件与参数：未打开的超大文件被拒；**已经打开的文档不再走大小门**（否则编辑到一半就失去服务）； 超大参数值的错误回显有界；未知操作名的错误回显同样有界

场景: 输出截断 等 4 项见证
  测试:
    过滤: test_lsp_tool_output_truncated_at_limit
    过滤: test_bounded_str_caps_bytes_not_chars
    过滤: test_lsp_tool_workspace_symbol_nonexistent_path_is_usage_error
    过滤: test_lsp_references_filtered_by_git_ignore
    过滤: test_lsp_git_ignore_filter_survives_symlinked_aliases
    层级: 集成
  假设 输出截断：服务器返回超过 10 万字符的结果；截断按字节且不劈开字符：一个 60 字符但 180 字节的 CJK 串，与一个短串；workspace symbol 路径不存在为用法错误：查询带一个不存在的文件路径；git-ignore 过滤：references 结果里含被 `.gitignore` 排除的目录下的文件；以及经符号链接别名指向被忽略目录
  当 输出截断：渲染输出；截断按字节且不劈开字符：按上限截断；workspace symbol 路径不存在为用法错误：调用；git-ignore 过滤：渲染结果
  那么 以下各条同时成立：
    - 输出截断：输出被截断并带标记
    - 截断按字节且不劈开字符：截断按**字节**计，截断点不落在多字节字符中间（不产生 U+FFFD），短串原样返回
    - workspace symbol 路径不存在为用法错误：归为用法错误（不是传输或协议错误）
    - git-ignore 过滤：被忽略路径被过滤掉，而源码文件仍出现在结果里；**符号链接别名同样被过滤** （否则 `ln -s` 就能把忽略区当成可见区）

### Rule: lsp-error — 错误分类

场景: 错误种类映射会话事件
  测试:
    过滤: test_lsp_error_kinds_map_to_session_events
    层级: 单元
  假设 传输 / 协议 / 握手 / 用法四类错误
  当 取种类
  那么 各自映射到对应 `LspErrorKind`，且用法类错误携带服务器名（会话事件据此归因到具体服务器）

### Rule: lsp-test-harness — mock 服务器夹具约束

场景: mock 拒绝永不可触发的脚本
  测试:
    过滤: test_lsp_mock_refuses_never_triggerable_after
    层级: 单元
  假设 mock 脚本里写了在给定序列下永远到达不了的条目
  当 启动 mock
  那么 它拒绝启动并报错（夹具自身的错误不得被静默跳过——否则测试会「通过」却什么都没验证）

### Rule: lsp-protocol-codec — 报文值与位置的编解码单源

LSP 的位置是 0 基的行/字符、区间是 [start, end)、`null` 是「无」而不是「零」。
这三条在 JSON 上都能被静默写错一格：位置差一行就是诊断挂到隔壁行，`null` 写成 0
就是「有一条从第一行开始的诊断」。所以编解码只能有一份实现。

场景: 位置与区间编解码 等 3 项见证
  标签: critical
  测试:
    过滤: position_conversion_is_the_single_source
    过滤: range_parses_wire_to_one_based
    过滤: diagnostic_code_null_is_absence_not_a_value
    层级: 单元
  假设 线上一段 0 基位置；一段 [start, end) 区间；一条 code 为 null 的诊断
  当 编解码
  那么 以下各条同时成立：
    - 位置转换只有一处实现（不存在第二份换算）
    - 区间从 wire 形态解析成 1 基表示
    - `code: null` 读作「无 code」，不读作 0 或空串

场景: hover 字符串保留语言围栏 等 1 项见证
  标签: critical
  测试:
    过滤: hover_marked_string_keeps_language_fence_and_markup_stays_plain
    层级: 单元
  假设 一个带语言标记的 hover MarkedString 与一段纯标记文本
  当 渲染
  那么 语言围栏被保留，纯文本里的标记不被当成富文本解释
