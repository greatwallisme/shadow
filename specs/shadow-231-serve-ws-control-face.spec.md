spec: task
name: "shadow-231-serve-ws-control-face"
inherits: project
tags: [server, webui, control-plane, review-fix]
depends:
  - shadow-162-m4-serve-real-execution-chain
  - shadow-153-m4-permission-ask-approval-gate
  - shadow-189-askuserquestion-tool
estimate: 3d
---

## 意图

清偿 2026-10-02 核实属实的 serve/WebUI 控制面缺口：无 cancel、无 steer、审批全拒、
断流不取消。WebUI 获得与 CLI/rpc 对齐的四项控制能力——停止按钮、最后一条连接断开
取消在飞回合、运行中文本输入 mid-turn 注入、ask 审批经 WS 交互往返。同时本合约是
合约 162 两条实现侧写入、未经用户定夺语义（断开不打断回合、审批即时 Deny）的
**用户定夺载体**（2026-10-02 定夺：C + 断开取消），修订注落 162/153/189 三约。

## 已定决策

- 取消帧：`ClientMessage::Cancel`（wire type `cancel`），幂等——无在飞回合时为
  无害空操作（对齐 rpc `agent.cancel` 恒成功既有语义）；取消经构造期预取的
  `CancelHandle`（rpc serve 同法：不取 harness 锁）即时生效；回合在 checkpoint
  中止，以既有 `interrupted` 分类 error 事件 + `turn_completed` 边界收尾
- 取消释放挂起：回合因取消中止时，在场提问挂起按 `QuestionOutcome::Declined`
  释放（对齐 rpc cancel「解析在场 park 为 Declined」与 serve 断连三路径既有
  语义），在场审批挂起按 `Approval::Deny` 释放——绝不悬空、绝不放行
- 断开取消：最后一条连接断开时取消在飞回合（由 `test_serve_last_disconnect_cancels_inflight_turn` 验证；修订 162「断开不打断回合」）——`ServeState` 持连接计数，断开出口四类同责（clean close / 协议错误 / 传输错误 / idle 超时）；多连接共存时任一连接断开不取消（仅最后一条触发）；停机臂不算断开——serve 关停前置 `shutting_down` 标记，停机关闭连接不触发取消，D-2=a drain 语义（等在飞回合收尾）原样保持
- steer（修订 189 时代 serve 文本排队语义）：运行中到达的 `user_input` 文本经
  `QueuedPrompts`（224 既有管线，无锁 FIFO，帽 `QueuedPrompts::CAP`=32）mid-turn
  注入——回合下一次 provider 请求前 drain（`queued_prompts_before_request` 既有
  出口），注入行以既有 `UserPrompt` 事件落当前回合流（零新 wire）；帽满 `push`
  返回 false 时以既有 busy 类错误帧回客户端（对齐 TUI 帽语义，不静默丢）
- 图片提交不 steer：`user_input_image` 运行中到达维持「回合后排队」既有语义
  （`QueuedPrompts` 载荷为文本行，TUI 同限界）——修订注记档，非静默缺口
- 审批交互（修订 162「即时 Deny」与 153 缺省 Deny 清单）：新 `ParkApprovalGate`
  （shadow-core，`ApprovalGate` trait 实现 + `ParkSlot` 挂起原语，与
  `ParkQuestionGate` 同族）；serve 装配在 permission_mode=ask 时把它装入
  `context.approval`（TUI 对话框门同接口）。ask 调用挂起后回合等待，客户端经新
  `ClientMessage::Approval { allow }`（wire type `approval`）应答：allow=true
  放行工具执行，false 走既有 `PermissionDenied` 拒绝面——153「绝不静默放行」
  红线原样。请求方向零新 wire（core 既有 `permission_event` decision=ask 事件
  照常下发）；应答不设超时（对齐 CLI ask 无超时）；mode 非 ask 时不装门，153
  headless 即时 Deny 语义原样
- 审批挂起的回退臂：挂起中最后连接断开 → 门按 `Deny` 释放（随后断开取消语义
  接管回合）；挂起中收到 cancel → 门按 `Deny` 释放 + 回合中止
- WebUI 行为语义（视觉形态另行呈报用户批准，不锁进本合约）：发送按钮两态——
  空闲 `Send`（既有提交逻辑）、收到 `turn_started` 转停止态（点击发 `cancel`
  帧）、收到 `turn_completed` 归位发送态（interrupted 以 error 事件落、
  `turn_completed` 恒发，状态必然归位）、断线禁用；`permission_request`
  decision=ask 帧触发审批对话框（工具名 + 被审文本），Allow/Deny 两键分别发
  `approval` 帧 allow true/false，回合结束或断线时对话框关闭
- 会话状态摘要帧 `session_state`：连接建立（upgrade 完成）后、事件流开始前，服务端先发一帧会话状态摘要（WU-9 同族脱同步修复，用户 2026-10-02 定夺扩范围；由 `test_serve_session_state_reports_inflight_and_pending_approval` 验证），形状为
  `{"type":"session_state","turn_in_flight":bool,"pending_approval":{...}|null,
  "pending_question":{...}|null}`；前端据此恢复按钮态（turn_in_flight→Stop）、
  重建 pending 审批卡、重开提问对话框（189 对话框数据同源 call_id+questions）；
  `ParkApprovalGate`/`ParkQuestionGate` 增只读 pending 快照访问器供组帧；帧定义
  在 shadow-server（非 Event 系控制帧，`deny_unknown_fields` 同纪律）
- 协议面收敛：WS 客户端帧词汇 3→5（+`cancel`/`approval`，`deny_unknown_fields`
  纪律随 `ClientMessage` 既有 derive），服务端→客户端 Event 零新增（控制帧
  `session_state` 一帧除外）；rpc 冻结方法表（`RPC_METHODS`）与
  docs/protocol/protocol.md 方法表不动

## 边界

### Allowed Changes
- crates/shadow-server/src/**
- crates/shadow-server/tests/**
- crates/shadow-core/src/tools/**（`ParkApprovalGate`、取消释放挂起的共享面）
- crates/shadow-core/src/agent/**（如取消释放挂起需 loop 侧出口）
- crates/shadow-cli/src/serve.rs（装配：审批门构造安装、连接计数、停机标记）
- crates/shadow-webui/assets/** 与 src/**、tests
- specs/**（162/153/189 修订注随本合约落地）
- specs/shadow-189-askuserquestion-tool.spec.md 的 serve 排队选择器转绑图片路径

### Forbidden
- 不修改 rpc 冻结方法表（`RPC_METHODS`）与 docs/protocol/protocol.md 方法表
- 不改 153 无门面（headless）即时 Deny 语义——门只在 serve 显式安装
- 不改 D-2=a 停机 drain 语义（停机等在飞回合收尾，不因停机取消回合）
- 审批回退只走 Deny——不得出现超时自动放行或任何静默放行臂
- WebUI 不引入 innerHTML / 外部 CDN / 构建工具（零构建纪律）

## 排除范围

- rpc/SDK 传输面的 agent.answer gate 注入（189 既记「后续合约」）
- 审批「本会话总是允许」（`approve_for_session`）的 WS 面
- serve WS 面的 reset/compact/ping 帧（rpc 词汇其余不对等项，另行立项）
- TUI 面任何改动

## 完成条件

场景: cancel 帧中止在飞回合
  测试: test_serve_cancel_frame_interrupts_turn
  假设 会话有一回合在飞且无挂起
  当 客户端发送 {"type":"cancel"}
  那么 回合在 checkpoint 中止且客户端收到 interrupted 分类 error 帧与 turn_completed 帧
  并且 会话文件含该回合完整事件可 resume

场景: cancel 幂等
  测试: test_serve_cancel_when_idle_is_noop
  假设 无回合在飞
  当 客户端发送 {"type":"cancel"}
  那么 无错误帧、连接保持、会话状态零变化

场景: cancel 释放在场提问挂起
  测试: test_serve_cancel_resolves_parked_question_declined
  假设 回合停在 AskUserQuestion 提问挂起
  当 客户端发送 {"type":"cancel"}
  那么 提问按 QuestionOutcome::Declined 释放且回合中止且 turn_completed 落盘

场景: 最后一条连接断开取消在飞回合
  测试: test_serve_last_disconnect_cancels_inflight_turn
  假设 唯一连接有一回合在飞
  当 该连接断开
  那么 回合被取消、已产出事件与 turn_completed 落盘、会话文件完整

场景: 多连接时任一断开不误杀
  测试: test_serve_remaining_connection_keeps_turn
  假设 两个连接共存且回合在飞
  当 其中一条连接断开
  那么 回合继续跑完且存活连接照常收帧

场景: 停机关闭连接不触发断开取消
  测试: test_serve_shutdown_close_does_not_cancel_turn
  假设 shutting_down 标记已置且回合在飞
  当 服务停机关闭全部连接
  那么 不发取消、drain 等在飞回合收尾后退出（D-2=a 语义原样）

场景: 运行中文本输入 mid-turn 注入
  测试: test_serve_in_turn_text_injects_mid_turn
  假设 回合在飞
  当 客户端发送 {"type":"user_input","text":"转向提示"}
  那么 该文本经 QueuedPrompts 在回合下一次 provider 请求前注入且以 UserPrompt 事件落当前回合流
  并且 回合结束后不重复执行该文本

场景: steer 帽满拒绝而非静默丢
  测试: test_serve_steer_cap_full_rejects
  假设 QueuedPrompts 已满 32 行且回合在飞
  当 客户端发送 {"type":"user_input","text":"溢出行"}
  那么 客户端收到 busy 类错误帧且原行不入队

场景: 运行中图片提交维持回合后排队
  测试: test_serve_in_turn_image_submission_queues
  假设 回合在飞
  当 客户端发送 {"type":"user_input_image","text":"带图","images":[]}
  那么 该提交在回合结束后按到达序执行（既有语义）

场景: 审批挂起
  测试: test_serve_approval_parks_turn
  假设 serve 以 permission_mode=ask 装配且 ParkApprovalGate 在位且工具调用判定为 ask
  当 工具到达审批点
  那么 客户端收到 permission_request decision=ask 帧且回合挂起不执行工具

场景: 审批放行
  测试: test_serve_approval_allow_executes_tool
  假设 有一审批挂起
  当 客户端发送 {"type":"approval","allow":true}
  那么 工具执行且回合继续到 turn_completed

场景: 审批拒绝
  测试: test_serve_approval_deny_denies_tool
  假设 有一审批挂起
  当 客户端发送 {"type":"approval","allow":false}
  那么 工具不执行且 PermissionDenied 帧下发且回合以拒绝原因继续

场景: 审批挂起中断连回退拒绝
  测试: test_serve_approval_disconnect_falls_back_deny
  假设 有一审批挂起
  当 最后一条连接断开
  那么 门按 Approval::Deny 释放（绝不放行）且回合按断开取消语义收尾

场景: 审批挂起中 cancel 回退拒绝
  测试: test_serve_approval_cancel_falls_back_deny
  假设 有一审批挂起
  当 客户端发送 {"type":"cancel"}
  那么 门按 Approval::Deny 释放且回合中止

场景: 非 ask 模式不装门即时拒绝
  测试: test_serve_non_ask_mode_denies_immediately
  假设 serve 装配 permission_mode 非 ask
  当 ask 类调用到达
  那么 走 153 headless 即时 Deny、无挂起、无需 approval 帧

<!-- lint-ack: bdd-implementation-detail-step — 两场景为资产字符串守卫（shadow-webui 既有测试形态），断言对象就是资产内的 UI 机制本身 -->
场景: WebUI 停止态资产守卫
  测试: test_app_js_stop_state_sends_cancel_frame
  假设 加载 app.js 资产
  当 检查发送按钮两态实现
  那么 turn_started 后按钮呈停止态且点击发送 cancel 帧、turn_completed 后归位发送态

场景: WebUI 审批对话框资产守卫
  测试: test_app_js_permission_dialog_sends_approval_frame
  假设 加载 app.js 资产
  当 检查审批对话框实现
  那么 permission_request 帧触发对话框且两键分别发送 approval 帧 allow true 与 false

场景: 连接建立下发会话状态摘要（在飞+挂起审批）
  测试: test_serve_session_state_reports_inflight_and_pending_approval
  假设 既有连接的会话回合在飞且 ParkApprovalGate 挂起
  当 新连接建立
  那么 首帧为 session_state 且 turn_in_flight=true 且 pending_approval 携工具名与被审文本

场景: 空闲会话的状态摘要为空挂起
  测试: test_serve_session_state_idle_reports_no_pending
  假设 无回合在飞且无挂起
  当 新连接建立
  那么 首帧为 session_state 且 turn_in_flight=false 且 pending_approval 与 pending_question 均为 null

场景: WebUI 会话状态恢复资产守卫
  测试: test_app_js_session_state_restores_controls
  假设 加载 app.js 资产
  当 检查 session_state 消费实现
  那么 前端据 turn_in_flight 置停止态、据 pending_approval 重建审批卡、据 pending_question 重开提问对话框
