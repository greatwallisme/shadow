spec: task
name: "shadow-189-askuserquestion-tool"
inherits: project
tags: [tool, tui, rpc, server, webui, cc-parity, done]
estimate: 4d
---
## 意图

为 shadow 新增 `AskUserQuestion` 工具：模型在回合执行中向用户提出 1-4 个多选题（每题 2-4 个选项、可选 preview、multiSelect、自动追加 Other 自由输入），用户作答后答案以 CC 逐字同型的文本回填 tool_result，回合继续。设计逐条取证自 CC 泄漏源码（packages/tool-registry/src/tools/AskUserQuestionTool/ 与 packages/permission/src/components/AskUserQuestionPermissionRequest/），覆盖 interactive TUI 全屏对话框、rpc 编程作答、serve/WebUI 对话框三个面；键位在 CC 全集之上增加数字键直选。本修订轮（ea8c08c 评审 24 findings）将分发模型、排队语义、作答组装单源、call_id 直传定案并入。

## 已定决策

<!-- lint-ack: flag-combination-coverage — 本合约非 CLI 旗标面；启发式命中的 call_id/answers 为事件与载荷字段名非命令行旗标，组合语义由三面场景族（TUI 键位组合、rpc 通知加作答、serve 帧往返）实质承担 -->

- 工具名保持 CC 原名 `AskUserQuestion`（PascalCase；模型习惯迁移优先于 shadow 小写内建惯例），注册进 `builtin_registry` 固定插入序末位（任务工具族 TaskList 之后），由 `test_registry_registers_askuserquestion` 验证
- 输入 schema 对齐 CC strictObject 的 Rust 等价：questions 1..4 项，每项含 question（完整问句）/header（chip 标签，最长 12 字符）/options 2..4 项（label/description/preview 可选）/multiSelect（默认 false）；问题文本全局唯一、每题内 label 唯一；模型面输入仅 questions（拒绝未知字段）——answers/annotations/原始作答是宿主回填的 Rust 结构不走模型 JSON；wire 校验声明精确化：结构体层 deny_unknown_fields、内标签枚举（QuestionOutcome）serde 不支持该属性，模块头注释如实表述不超 claim（由 `test_answer_wire_unknown_fields_rejected` 验证）
- 协议零增量：不新增 `EventKind` 变体、不升 wire 版本；问题载荷即 ToolCall 事件的 arguments（单源，CC 同型），答案经 ToolResult 文本落会话 JSONL；共享类型 QuestionSpec/QuestionOption/QuestionOutcome 与原始作答类型定义在 shadow-protocol，供 rpc 通知参数、serve 作答帧、TUI 渲染共用
- 新增 `QuestionGate` trait（shadow-core/src/tools）：`ask(payload)` 返回 QuestionOutcome::{Answered{answers, annotations}, Declined, Clarify{feedback}}；不扩展 ApprovalGate——Allow/Deny 二值装不下结构化答案（CC 同型为 permission updatedInput 回填）
- `ToolContext` 新增 `question: Option<Arc<dyn QuestionGate>>` 注入点与 `with_question()` builder（与 with_approval/with_ssh 同型）；未装配 gate 时工具返回 is_error=true 的无交互面错误（CC headless 无 canUseTool 即拒绝的同型）
- park 关联 call_id 由编排器分发点直传：orchestrator 本持有 call.call_id，经 per-call 参数注入工具（outer_timeout_arg 同型先例），废除事件总线嗅探与 fallback 计数 token——通知与作答匹配恒为真实 ToolCall call_id，总线 Lagged 回退与同批多调用错配不可再发生（由 `test_park_call_id_matches_tool_call_dispatch` 验证）
- 结果文案逐字对齐 CC 常数：作答回填多问以逗号加空格联结、多选答案同样逗号加空格联结；Declined 与 Clarify 用 CC 通用拒绝常数与拒绝加反馈前缀常数（packages/agent/messagesConstants.ts:7 与 messages.ts:273-274 逐字）；Clarify 的 feedback 为 CC 反馈模板逐字（含逐问问答清单）；Declined/Clarify 走 `ToolOutput::error`（is_error=true）
- 作答组装单源在 shadow-core：领域函数 build_outcome（载荷加逐题原始选择 → QuestionOutcome）承载 CC submitAnswers 契约——单选选 Other 答案为输入文本；multiSelect 时 Other 文本并入逗号联结；非 Other 答案而 Other 框有残留文本则以 notes 注释附带；选中项带 preview 时追加 preview 注释；部分提交未答题不出现在回填文本；tui render 层只保留视图状态不承载该契约（tui CLAUDE.md render 无业务逻辑边界），TUI 复核屏提交与 serve 作答帧解析均经此单源（由 `test_serve_raw_answer_assembled_with_annotations` 验证三面同型）
- rpc 面为混合分发：状态方法（agent.run/agent.inject/agent.reset/agent.compact）经单一有序队列按行到达序串行处理——pipelining 写入序即生效序即响应写出序，排队请求的响应延迟至前序回合完成（串行时代 deferred 同语义，由 `test_rpc_pipeline_order_preserved` 验证）；agent.answer 与 agent.cancel 走无锁即时臂不排队——answer 只解析 gate 槽；cancel 经共享取消句柄（`AgentLoop::cancel_handle()`，flag+epoch 双 Arc）即时生效并解析在场 park 为 Declined，其「置位直至 reset、pre-cancelled run 返回中断标记」的既有协议语义与 SDK 传输面保持不变；到达序保障使 cancel 不再错落到后续回合，cancel 后 reset 可靠清位（由 `test_rpc_cancel_then_reset_recovers` 验证）；stdout 写经单一出口 helper 加写互斥；park 发生时向 stdout 写 JSON-RPC notification `agent.question`（无 id，与 agent.* 方法族同命名，params 含真实 call_id 与 questions）；新增方法 `agent.answer`（params 含 call_id 与结构化 outcome）只解析 gate 槽、不获取 AgentLoop 锁；docs/protocol/protocol.md 方法表、混合分发语义与「agent.question/agent.answer 仅 shadow rpc 传输面实现（SDK 进程内面为后续合约）」标注随本合约同步（由 `test_protocol_doc_marks_question_methods_rpc_only` 验证）；2026-09-28 修订注（SD-6 定夺）：SDK 新增 `serve` 混合分发面兑现同语义（`agent.cancel` 经 `AgentLoop::cancel_handle()` 读者侧即时臂、不排队不取互斥），`agent.answer` 在 serve 面仍按本标注报传输面不支持（gate 注入面为后续合约）
<!-- 2026-09-28 复审修订注（F-1 清偿，用户定夺=读者侧即时拒绝）：serve 面即时臂扩 `agent.answer`——park 中的回合在入队前即得 `-32000` 传输面不支持拒绝（拒绝文本与排队路径单源），不再是「须等队列排空」的静默挂起；gate 注入面仍为后续合约 -->
<!-- 2026-09-28 二轮复审修订注：即时臂类别随方法词表行（`RpcImmediateArm` Cancel/Answer）走，各传输面按类别执行而非方法名特判——新增即时方法=词表一行，执行方式由类别决定；两传输面即时臂行为语义不变 -->
- serve 面：ClientMessage 新增 `QuestionAnswer` 变体，载荷为原始作答（call_id 加逐题勾选 label 集加 Other 文本，与 UserInput 同型 additive），解析时经 core build_outcome 单源组装；文本与图片两条提交路径（user_input 与 user_input_image）共用同一并发读帧前向循环——park 期作答帧可达（由 `test_serve_image_turn_question_answer` 验证）；回合期间到达的 user_input 与 user_input_image 入会话队列、回合结束后按到达序照常提交开新回合，busy 错误帧仅保留给并发连接抢跑的单飞拒绝（由 `test_serve_inturn_input_queued_after_turn` 验证）；断连三路径（Close/None、协议错误、传输错误）在场问题 park 以 Declined 解析、回合自然收敛且单飞租约释放（由 `test_serve_disconnect_resolves_parked_question` 验证）；WebUI 从既有 ToolCall 帧识别 tool_name 为 AskUserQuestion 渲染对话框、提交发送原始作答帧，对话框随对应回合的 ToolResult 帧或作答错误帧关闭（多标签页不留陈旧对话框）；**2026-10-02 合约 231 修订（用户定夺）**：本句「回合期间到达的 user_input 入会话队列、回合结束后照常提交」对文本提交作废——运行中 `user_input` 改经 `QueuedPrompts` mid-turn 注入（224 既有管线，帽满回 busy 类错误帧），`user_input_image` 维持回合后排队语义（`QueuedPrompts` 文本载荷限界）；原选择器 `test_serve_inturn_input_queued_after_turn` 转绑图片排队路径，文本注入由 231 场景族（`test_serve_in_turn_text_injects_mid_turn`/`test_serve_steer_cap_full_rejects`）承担
- TUI 全屏替换式对话框：打开期间输入编辑器挂起、关闭后 prompt 字节还原（approval 同纪律，合约 169）；键位为 CC 全集（上下导航含 footer、Enter 确认、Space 多选切换、Tab/Shift+Tab 与左右方向键跨问导航、Esc 拒绝、Other 文本键入、footer 的 Chat about this 项）加数字键 1-4 直选（footer 项响应其显示编号）；光标位于 Other 行时可打印字符（含空格与数字）一律进入 Other 文本输入、不触发直选或空格切换，直选与切换仅在光标不在 Other 行时生效（CC Other 内联输入同型，由 `test_other_row_captures_space_and_digits` 验证）；**2026-09-23 修订（用户 findings：IME 整段提交无法进 Other）**：Other 行同捕获 `Paste` 事件——bracketed paste 下剪贴板粘贴与 IME 整段提交均以单个 Paste 到达（主输入行合约 181 同型），光标在 Other 行则整段入框（换行折叠为空格，答案单行），不在则该事件仍被对话卡吞掉、绝不泄漏进被挂起的输入编辑器（由 `test_other_row_captures_paste_text` 与 `test_route_question_paste_captured_by_other_row` 验证）；单问单选即选即交；多问末问按钮 Submit、非末问 Next，答完全部进复核屏（submit/cancel）；键路由为单源 handler 服务 idle 与回合中两站点（返回是否需重绘，行为一致）；渲染每帧答案快照只算一次复用、键处理不深克隆载荷（185/176 渲染效率纪律）
- preview 仅在非 multiSelect 且任一选项带 preview 时启用 side-by-side 布局（左选项列表、右 monospace markdown 预览框，聚焦即时切换）；multiSelect 问携带 preview 被忽略（CC 行为同型）
- 帮助行文案随问数切换：单问为 Enter to select 加上下导航加 Esc to cancel；多问为 Tab/Arrow keys to navigate
- 工具定义 is_concurrency_safe=false（偏离 CC 的 true：CC 由 permission 队列串行化多问，shadow 以编排器串行屏障代偿，防两个问题弹窗碰撞）；interrupt_behavior 为 Cancel；external_output=false；park 豁免 per-call 超时与仅主代理可用为 ToolDefinition 定义属性位——编排路由以工具定义为真源，turn 的超时豁免分支与 subagent 的排除过滤读定义属性、不按工具名字面量特判（由 `test_ask_definition_carries_park_attributes` 验证）
- 子代理受限工具面不装配 `AskUserQuestion`（CC main-agent-only 同型；经定义属性过滤）
- question gate 独立于 permission mode：ask/allow/never 三模式下问题照常弹出（CC auto-mode 白名单同型——提问本身无危险面）；never 的 would-ask deny 语义只作用于审批面
- park 豁免 per-call exec timeout：等待用户作答无自动超时，与 ask-gated 审批同型（orchestrator 既有豁免先例）
- 复核屏部分提交：未答完仅警示不禁提交；未答题不出现在作答回填文本（由 `test_review_allows_partial_submission` 验证）
<!-- lint-ack: decision-coverage — 场景 test_review_allows_partial_submission（tui-dialog 规则内）已双绑定该决策的测试名与行为断言（部分提交成立/警示行/未答题不回填）；匹配器对复合短句决策的词形提取未命中，覆盖实质成立 -->
- 多问导航栏：各问 header chip（缺失回退 Q 编号）加已答勾选加当前高亮，含 Submit 页签与左右箭头；宽度自适应以 Unicode 显示宽度计量（UnicodeWidthStr，与 markdown 渲染同纪律）、按显示宽度截断且当前页签优先（由 `test_nav_chips_cjk_display_width` 验证）
- 中断恢复：park 中进程中断留下的无结果 ToolCall 由请求组装面既有的悬空剪除机制处理，恢复后请求不携带悬空 tool call
- hooks 面沿用：PreToolUse/PostToolUse 通用工具钩子照常作用于本工具，不新增 hook 事件
- 工具描述（给模型）逐字对齐 CC 的 DESCRIPTION 与 ASK_USER_QUESTION_TOOL_PROMPT（四用途、Other 自动提供、multiSelect 说明、"(Recommended)" 首位约定、preview markdown 指引段），裁剪 plan mode note 与 channels 分支（shadow 无对应子系统）
- 泛型单槽 park 原语单源于 shadow-core：槽位加通知加 stale 替换发拒绝加 dropped-sender 兜底加 reset drain 纪律提取为一个原语，ParkQuestionGate 与 shadow-cli 的 DialogApprovalGate 均组合该原语——审批 gate 仅重构实现，对外语义与既有审批弹窗行为零变化

## 边界

### Allowed Changes
- crates/shadow-protocol/src/**
- crates/shadow-protocol/CLAUDE.md
- crates/shadow-core/src/tools/**
- crates/shadow-core/src/tooling/**
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/subagent/**
- crates/shadow-tui/src/**
- crates/shadow-tui/CLAUDE.md
- crates/shadow-cli/src/**
- crates/shadow-server/src/**
- crates/shadow-server/tests/**
- crates/shadow-webui/**
- crates/shadow-sdk/src/conformance.rs
- docs/protocol/protocol.md
- specs/shadow-189-askuserquestion-tool.spec.md
- crates/shadow-mcp/tests/transports.rs（仅机械补 `question: None` 字面量字段——ToolContext 新增注入点后的编译修复，零行为变化；mcp 生产代码与行为不在本合约改动面）

### Forbidden
- 不修改 `ApprovalGate`/`Approval` 语义与既有审批弹窗行为（审批 gate 组合 core 单槽 park 原语的实现重构不在此列——前提是对外行为零变化）
- 不新增 EventKind 变体、不升 wire 版本号
- 不修改 provider 适配器（结果走既有 ToolResult 文本面）
- 不实现 timeout auto-continue、图片粘贴、ctrl+g 外部编辑器
- 不引入新的第三方依赖
- 不放松 workspace lints 配置

## 完成条件

<!-- lint-ack: output-mode-coverage — 文件输出面即作答落会话 JSONL 场景（test_answer_persists_in_session_jsonl，中文文案的文件输出）；stdout 面由 rpc 通知场景覆盖；本合约无人机可读输出模式切换 -->

### Rule: question-schema — 载荷校验单源
场景: 边界内载荷通过（1 问 2 项、4 问 4 项、header 恰 12 字符）
  测试:
    过滤: test_question_payload_bounds_valid
    层级: 单元
    替身: 纯内存载荷
  假设 shadow-protocol 提供 QuestionSpec 校验单源
  当 构造 1 问 2 项与 4 问 4 项、header 恰 12 字符的载荷
  那么 校验通过并且载荷重建值相等

场景: 越界载荷被拒绝（0 问、5 问、1 项、5 项、header 13 字符、未知字段）
  层级: 单元
  测试:
    过滤: test_question_payload_bounds_rejected
    层级: 单元
  当 构造上述六种非法载荷逐一校验
  那么 每种载荷均返回携带具体字段的校验错误

场景: 唯一性约束拒绝（问题文本重复、同题 label 重复）
  层级: 单元
  测试:
    过滤: test_question_payload_uniqueness_rejected
    层级: 单元
  当 两问同文本、或同题两选项同 label
  那么 校验返回唯一性错误信息

场景: 工具收到非法入参返回 InvalidArguments
  层级: 单元
  测试:
    过滤: test_askuserquestion_invalid_arguments
    层级: 单元
  假设 注册表含 AskUserQuestion 工具
  当 以 5 问载荷调用工具 run
  那么 返回 ToolError::InvalidArguments 且 detail 指明越界字段

场景: 作答上行结构拒绝未知字段
  层级: 单元
  测试:
    过滤: test_answer_wire_unknown_fields_rejected
    层级: 单元
  当 构造携带多余键的原始作答/答案条目/注释条目结构，与 kind 拼错及必填变体键缺失的 outcome 结构分别反序列化
  那么 结构体层均拒绝未知字段；outcome 报未知变体或缺失字段错误（变体内可选键遵循 serde 内标签限制，模块头如实记档）

### Rule: result-format — 结果回填逐字对齐
场景: 单选作答回填文本逐字对齐 CC
  层级: 单元
  测试:
    过滤: test_result_text_answered_verbatim
    层级: 单元
  假设 CC 首句常数为 "User has answered your questions: "、尾句常数为 "You can now continue with the user's answers in mind."
  当 gate 以单选答案解析
  那么 结果文本以首句常数开头、以尾句常数收尾、逐问呈现问与答的等值对

场景: 多选答案逗号联结
  层级: 单元
  测试:
    过滤: test_result_text_multiselect_join
    层级: 单元
  当 一问勾选三项后作答
  那么 该问答案为三个 label 按导航顺序以逗号加空格联结

场景: annotations 追加进结果文本
  层级: 单元
  测试:
    过滤: test_result_text_annotations
    层级: 单元
  假设 注释段前缀常数为 " selected preview:" 与 " user notes: "
  当 作答携带选中项 preview，且该问答案为常规选项而 Other 框内留有残留文本
  那么 对应问后追加 preview 注释段，残留文本以 notes 注释段附带

场景: 拒绝文案逐字对齐 CC 通用拒绝常数
  层级: 单元
  测试:
    过滤: test_result_text_declined_verbatim
    层级: 单元
  当 gate 返回 Declined
  那么 结果为 is_error=true 且文本逐字等于 CC messagesConstants.ts:7 的通用拒绝常数

场景: 澄清文案为拒绝前缀加逐字反馈模板
  层级: 单元
  测试:
    过滤: test_result_text_clarify_verbatim
    层级: 单元
  假设 未答题占位常数为 "(No answer provided)"
  当 gate 返回 Clarify 且已答一问未答一问
  那么 文本为 CC 拒绝加反馈前缀常数接逐字反馈模板，未答题呈现该占位常数

### Rule: gate-park — park 机制与默认行为
场景: 未装配 gate 返回无交互面错误
  层级: 单元
  测试:
    过滤: test_gate_absent_errors
    层级: 单元
  假设 ToolContext 未调用 with_question
  当 运行 AskUserQuestion
  那么 返回 is_error=true 的无交互面错误文本

场景: park 等待后作答解析并继续
  层级: 单元
  测试:
    过滤: test_gate_answer_resolves_park
    层级: 单元
  假设 gate 的 ask future 已 park
  当 以 Answered 解析 park
  那么 工具返回该答案的作答回填文本

场景: park 被丢弃视为 Declined
  层级: 单元
  测试:
    过滤: test_gate_dropped_park_declines
    层级: 单元
  假设 gate 的 ask future 已 park
  当 回合取消丢弃 park 的 sender
  那么 工具结果为 Declined 的拒绝常数文本

场景: 权限模式不抑制提问
  层级: 单元
  测试:
    过滤: test_question_gate_ignores_permission_modes
    层级: 单元
  假设 permission mode 处于 never 档
  当 模型调用 AskUserQuestion
  那么 问题照常 park 弹出（never 的 would-ask deny 只作用于审批面）

场景: park 豁免 per-call exec timeout
  测试:
    过滤: test_question_park_exempt_from_exec_timeout
    层级: 单元
  假设 exec timeout 配置为 50ms 且问题已 park
  当 等待远超该时限后作答
  那么 工具不报 TimedOut 且返回作答回填文本

场景: 并发两问不并行弹窗
  层级: 单元
  测试:
    过滤: test_gate_serializes_concurrent_asks
    层级: 单元
  假设 同回合出现两个 AskUserQuestion 调用
  当 编排器调度执行
  那么 第二个调用在第一个解析完成后才开始（is_concurrency_safe=false 串行屏障）

场景: park 关联 call_id 为分发点直传的真实调用 id
  层级: 单元
  测试:
    过滤: test_park_call_id_matches_tool_call_dispatch
    层级: 单元
  假设 同一模型消息携带两个 AskUserQuestion 调用
  当 编排器依序执行两调用
  那么 每次 park 的关联 id 恰为该次 ToolCall 的 call_id（不出现 fallback token、与事件总线状态无关）

场景: 工具定义承载 park 编排属性
  测试:
    过滤: test_ask_definition_carries_park_attributes
    层级: 单元
  当 读取注册表内 AskUserQuestion 的定义
  那么 park 豁免超时与仅主代理可用的属性位存在且为真值

### Rule: tui-dialog — 全屏对话框 reducer
场景: 对话框打开期间编辑器挂起且关闭后 prompt 字节还原
  层级: 单元
  测试:
    过滤: test_question_view_suspends_editor_restores_prompt
    层级: 单元
  假设 操作者已键入半截 prompt 且对话框打开
  当 按下普通字符键、随后提交关闭对话框
  那么 打开期间 prompt 不变、关闭后 prompt 与打开前逐字节相等

场景: 数字键直选即选即交
  层级: 单元
  测试:
    过滤: test_question_number_key_selects_and_submits
    层级: 单元
  假设 单问单选对话框打开且含 4 个选项
  当 按下数字键 3
  那么 第三项被选中、对话框解析提交、park 以该 label 作答

场景: Other 行捕获空格与数字键入
  层级: 单元
  测试:
    过滤: test_other_row_captures_space_and_digits
    层级: 单元
  假设 光标停在 Other 行
  当 逐字键入含空格与数字的文本（如 pg 版本号）
  那么 全部字符落入 Other 文本框且不触发选项直选或空格切换

场景: Other 行捕获粘贴与 IME 整段提交（2026-09-23 修订）
  层级: 单元
  测试:
    过滤: test_route_question_paste_captured_by_other_row
    层级: 单元
  假设 问题对话框打开且 bracketed paste 生效
  当 光标停在 Other 行时到达单个 Paste 事件（剪贴板或 IME 整段提交），
      以及光标不在 Other 行时到达同一事件
  那么 光标在 Other 行时整段文本入框（换行折叠空格）；不在时事件被吞掉，
      不进入被挂起的输入编辑器；对话框关闭时不捕获

场景: Other 自由文本成为答案
  层级: 单元
  测试:
    过滤: test_question_other_text_answer
    层级: 单元
  当 选中 Other 并提交自由文本
  那么 该问答案为该文本而非 Other 字面量

场景: multiSelect 空格切换多选项
  层级: 单元
  测试:
    过滤: test_question_multiselect_space_toggle
    层级: 单元
  假设 multiSelect 对话框打开且光标不在 Other 行
  当 空格切换两项后按 Enter 提交
  那么 两项按导航顺序逗号联结作答

场景: 多问导航与复核屏提交
  层级: 单元
  测试:
    过滤: test_question_multi_question_review_flow
    层级: 单元
  假设 三问对话框停在第 1 问
  当 Tab 前进至末问按 Submit 进入复核屏、再确认提交
  那么 三问答案一次解析、末问按钮文案为 Submit 且非末问为 Next、导航栏呈现各问 header 与已答勾选状态

场景: 复核屏部分提交（未答完仅警示）
  层级: 单元
  测试:
    过滤: test_review_allows_partial_submission
    层级: 单元
  假设 两问仅答一问进入复核屏
  当 确认提交
  那么 复核屏部分提交成立、警示行呈现、未答题不出现在作答回填文本

场景: CJK 题头按显示宽度截断
  层级: 单元
  测试:
    过滤: test_nav_chips_cjk_display_width
    层级: 单元
  当 分别以宽裕与受限宽度渲染中文题头导航栏
  那么 宽裕时全部 chip 完整呈现不塌缩；受限时按显示宽度截断且当前页签优先保留

场景: Esc 拒绝关闭对话框
  层级: 单元
  测试:
    过滤: test_question_escape_declines
    层级: 单元
  当 对话框打开时按下 Esc
  那么 对话框关闭、park 以 Declined 解析

场景: preview 布局仅单选启用
  层级: 单元
  测试:
    过滤: test_question_preview_gating
    层级: 单元
  当 分别构造带 preview 的单问与 multiSelect 问
  那么 单问渲染 side-by-side 预览列；multiSelect 问忽略 preview 仅渲染选项列表

场景: 澄清项触发 Clarify
  层级: 单元
  测试:
    过滤: test_question_chat_about_this_clarify
    层级: 单元
  假设 footer 停在澄清项（CC 原文标签见已定决策）且已答一问
  当 按下 Enter
  那么 park 以 Clarify 解析且 feedback 含已问清单与已答内容

场景: 帮助行文案随问数切换
  层级: 单元
  测试:
    过滤: test_question_help_line_variants
    层级: 单元
  当 分别渲染单问与多问对话框
  那么 单问帮助行含上下导航提示、多问含 Tab/Arrow keys to navigate

### Rule: rpc-face — rpc 混合分发作答
场景: 问题通知与 agent.answer 作答续跑
  层级: 集成
  测试:
    过滤: test_rpc_question_notification_and_answer
    层级: 单元
  假设 rpc 会话回合内模型调用 AskUserQuestion
  当 park 发生再收到 agent.answer 的 answered 结果
  那么 stdout 先写含 call_id 与 questions 的 agent.question 通知行、后写 agent.run 响应且事件含作答 ToolResult

场景: agent.answer declined 入结果
  层级: 集成
  测试:
    过滤: test_rpc_answer_declined
    层级: 单元
  当 agent.answer 携带 declined
  那么 回合 ToolResult 为拒绝常数文本

场景: 回合运行中并发应答不被阻塞
  层级: 集成
  测试:
    过滤: test_rpc_concurrent_answer_during_run
    层级: 单元
  假设 agent.run 已发出且回合 park 中
  当 agent.answer 行到达
  那么 该行经即时臂处理并在回合完成前解析 park（无逐行死锁）

场景: 回合运行中 agent.cancel 即时生效
  层级: 集成
  测试:
    过滤: test_rpc_cancel_during_parked_turn
    层级: 单元
  假设 agent.run park 中
  当 agent.cancel 经共享取消句柄到达
  那么 回合以 interrupted 语义结束、park 丢弃解析为 Declined

场景: cancel 后 reset 清位新回合正常
  层级: 集成
  测试:
    过滤: test_rpc_cancel_then_reset_recovers
    层级: 单元
  假设 无回合在飞
  当 客户端流水写入 agent.cancel、agent.reset、agent.run 三行
  那么 reset 在 run 开跑前可靠清位、新回合正常执行完毕且无中断（滞后 cancel 不再错落后续回合）

场景: pipelining 状态方法按到达序生效
  层级: 集成
  测试:
    过滤: test_rpc_pipeline_order_preserved
    层级: 单元
  假设 rpc 会话空闲
  当 客户端一次写入 agent.inject 与 agent.run 两行
  那么 inject 先于 run 生效（run 回合可见注入消息）且响应按到达序写出

场景: 未知 call_id 的 agent.answer 报错
  测试:
    过滤: test_rpc_answer_unknown_call_id_errors
    层级: 集成
    替身: 内存 rpc 管道
  当 agent.answer 携带不存在的 call_id
  那么 返回 JSON-RPC 错误响应且不影响在场 park

场景: agent.answer 缺字段被拒绝
  层级: 单元
  测试:
    过滤: test_rpc_answer_invalid_params_rejected
    层级: 单元
  当 agent.answer 缺 call_id 或 outcome
  那么 返回参数错误响应

### Rule: serve-face — serve/WebUI 问答
场景: ToolCall 帧呈现问题且原始作答帧作答续跑
  层级: 集成
  测试:
    过滤: test_serve_question_answer_roundtrip
    层级: 集成
  假设 serve 会话回合内模型调用 AskUserQuestion 且 ToolCall 帧已推送
  当 客户端回发原始作答帧
  那么 回合继续且事件流含作答 ToolResult，问题呈现由既有 ToolCall 帧承载

场景: 原始作答经 core 单源组装含注释
  层级: 集成
  测试:
    过滤: test_serve_raw_answer_assembled_with_annotations
    层级: 集成
  当 客户端发来原始作答（含勾选带 preview 的项与 Other 框残留文本）
  那么 组装出的回填文本与 TUI 提交同型（含 preview 注释段与 notes 注释段）

场景: 图片回合作答帧可达
  测试:
    过滤: test_serve_image_turn_question_answer
    层级: 集成
  假设 user_input_image 开启的回合 park 在问题上
  当 客户端回发作答帧
  那么 回合继续且含作答 ToolResult（与文本路径同一前向循环）

场景: 回合期间追问入队回合后执行
  层级: 集成
  测试:
    过滤: test_serve_inturn_input_queued_after_turn
    层级: 集成
  假设 回合 park 在问题上
  当 客户端发来 user_input 追问、随后作答帧结束当回合
  那么 追问不收 busy 错误帧、回合结束后按序开新回合、消息不丢失

场景: 断连解析在场问题
  层级: 集成
  测试:
    过滤: test_serve_disconnect_resolves_parked_question
    层级: 集成
  假设 回合 park 在问题上
  当 客户端断开连接
  那么 在场 park 以 Declined 解析、回合收敛落盘、单飞租约释放（后续连接可正常提交）

场景: 未知 call_id 的作答帧被拒
  层级: 集成
  测试:
    过滤: test_serve_question_answer_unknown_callid
    层级: 集成
  当 客户端发携带未知 call_id 的作答帧
  那么 serve 返回错误指示且在场 park 不受影响

场景: WebUI 资源含问题对话框逻辑
  层级: 守卫
  测试:
    过滤: test_webui_question_dialog_assets
    层级: 集成
  当 检查 shadow-webui 内嵌资源
  那么 存在 AskUserQuestion 工具名识别、选项渲染与原始作答帧组装的实现

### Rule: wiring-persistence — 装配与留痕
场景: 工具描述逐字对齐 CC 裁剪版
  层级: 守卫
  测试:
    过滤: test_tool_description_verbatim_cc
    层级: 单元
  当 读取注册表内 AskUserQuestion 的 description
  那么 逐字等于 CC DESCRIPTION 与 ASK_USER_QUESTION_TOOL_PROMPT 裁剪版（去掉 plan mode 与 channels 条款）的拼接常数

场景: 协议文档标注作答方法传输面
  测试:
    过滤: test_protocol_doc_marks_question_methods_rpc_only
    层级: 守卫
  当 读取 docs/protocol/protocol.md 方法表
  那么 agent.question 与 agent.answer 条目标注仅 shadow rpc 传输面实现（SDK 进程内面为后续合约）

场景: 注册表按序注册 AskUserQuestion
  层级: 单元
  测试:
    过滤: test_registry_registers_askuserquestion
    层级: 单元
  当 展开 builtin_registry 的工具名序列
  那么 AskUserQuestion 出现且位于任务工具族（TaskList）之后

场景: 子代理受限面不含 AskUserQuestion
  层级: 单元
  测试:
    过滤: test_subagent_restricted_excludes_askuserquestion
    层级: 单元
  当 构造子代理受限工具面
  那么 其工具名列表不含 AskUserQuestion

场景: 作答经 ToolResult 落会话 JSONL
  层级: 集成
  测试:
    过滤: test_answer_persists_in_session_jsonl
    层级: 单元
  假设 交互会话装配 question gate 且模型已发起提问
  当 用户提交作答且回合完成
  那么 会话 JSONL 文件输出含该 ToolResult 行且 ok=true、内容含答案文本

场景: interactive 模式装配 question gate
  层级: 单元
  测试:
    过滤: test_interactive_wires_question_gate
    层级: 单元
  当 interactive 模式组装 ToolContext
  那么 question 注入点为 park 型对话 gate

## 排除范围
- timeout auto-continue（60s/5m/10m/never 设置与倒计时）
- Other 输入的图片粘贴（crossterm 0.28 Paste 仅文本，合约 181 定案）与 ctrl+g 外部编辑器
- plan mode 集成（shadow 无 plan mode 子系统）
- SDK 进程内 AgentHarness 的 gate 注入面（后续合约；protocol.md 仅作传输面标注）
- 子代理内提问（明确不支持，main 专属）
