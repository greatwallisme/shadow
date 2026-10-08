spec: task
name: "shadow-169-m4-approval-dialog-reliability"
inherits: project
tags: [m4, review-fix, approval, cli, tui, done]
depends:
  - shadow-153-m4-permission-ask-approval-gate
  - shadow-168-m4-approval-ask-no-timeout
estimate: 2d
---

## 意图

原地修订（2026-08-30 二轮，用户定夺）：根治审批弹窗全部可靠性缺陷并重做交互。一轮修复
（169 v1）在事件驱动框架内打补丁（pre_decided 单槽 + just_resolved 闩锁 + has_inflight
路由），实测仍复发且引入新窗口：弹窗开/关由事件流驱动、挂起由 gate 驱动、关闭还要等
工具执行完毕——三条路径三个时钟，时序窗口堵不完。本轮把弹窗真源改为 **gate park 驱动**
（park 即弹、决策即关，与挂起原子同步），同时按 codex / claude code 实证形态重做审批
视图（底部 pane 模式替换 + 自描述选项列表），删除全部补丁状态。

实测根因（全部在本轮根治或自愈，坐标见 knowledge/context/approval-ui-forensics.md）：
A）subagent 的 ask 事件发子 loop 自有 event bus，父 TUI 永不可见（"有时弹不出"）；
   [2026-09-25 评审修订 AG-1 附注] 生产装配曾把子上下文裁成 6 字段致 `approval` gate
   到不了子代理——共享门可见性当时只在直连构造的测试里成立；base 改父上下文整体副本后
   生产路径同享（守卫：124 `test_wire_assembly_child_context_carries_inherited_faces`）；
B1）弹窗渲染领先 park 时闩锁把首按键误判重复丢弃（"按 y 没反应/要按多次"）；
B3）弹窗滞留跨 ask 边界，补按键排进预决策被下一个 ask 消费（"吃到旧 y"）；
B5）弹窗开时输入行仍活，普通打字中的 y/n 字符被静默当作审批决策；
B7）resume 重放旧档 PermissionRequest 复活死弹窗并泄漏预决策；
B9）cancel 注入的预决策使 has_inflight 假阳，cancel 后空闲窗口吞 y/n。

## 已定决策

（用户 2026-08-30 定夺，整体替换 v1 三条补丁决策——半完成修复不得钉进合约）

- 弹窗真源 = gate park：`DialogApprovalGate` 持 `mpsc::UnboundedSender` 通知通道；
  `approve()` park 临界区内发出 `Opened{kind,tool,text}`（数据即 approve 三参数），
  `resolve()` 送达决策的同一临界区内关闭弹窗（CLI 循环侧清 `model.approval`），
  不等 PermissionGranted 事件。事件流（Request/Granted/Denied）保留纯审计职责
  （JSONL/hooks/serve），不再驱动弹窗。PermissionRequest/Granted/Denied 的 TUI 折叠
  退化为留痕 notice（见下条），不设不清 `model.approval`
<!-- lint-ack: decision-coverage — 由 park 即弹/决策即关/subagent 可见场景覆盖 -->
- 门状态机改单槽：`pending: HashMap` + `pre_decided` + `just_resolved` 三套补丁状态
  全部删除，改 `slot: Mutex<Option<ApprovalSlot>>`（oneshot sender + 弹窗数据）。
  合法性依据：bash/ssh/task 的 `is_concurrency_safe` 全为 false，orchestrator 对
  state-changing 调用串行 barrier（tools/orchestrator.rs:117-162）——任意时刻至多
  一个 Ask 挂起是结构保证，HashMap 的 key 从未被用于配对（只被 keys().next() 任取）
<!-- lint-ack: decision-coverage — 由跨 ask 无残留/一次按键必须生效场景覆盖 -->
- 键路由条件改单源：两处决策点（空闲 + mid-turn）条件从
  `model.approval.is_some() || gate.has_inflight()` 简化为 `model.approval.is_some()`
  （弹窗与 slot 原子同步后无第二真源）；`has_inflight()` 删除
<!-- lint-ack: decision-coverage — 由无弹窗即无裁决路由场景覆盖 -->
- 通知臂插入位置：mid-turn select 臂序 `run → shutdown → approval_notify → ticker →
  turn_rx → rx`（biased）——弹窗可见性优先于 delta 渲染；空闲循环同加一臂兜迟到通知
<!-- lint-ack: decision-coverage — 由 park 即弹场景覆盖 -->
- 审批视图 = 模态卡片（2026-09-29 修订：按 010 卡片锚定纪律锚定运行状态行上方，
  推翻 v1「底部 pane=屏幕底缘锚定」——旧锚定压住输入带与 footer 状态栏，用户实测否决）：
  ask 时审批卡片为四边圆角闭合盒、底边贴运行状态行上沿，时间线照常可见不遮挡，
  footer 状态栏全程可见；编辑器挂起（模式
  互斥——审批视图开着时全部按键属于审批视图，其余键忽略，绝不漏进输入框）；
  决策后审批视图消失、输入行带原 prompt 原样恢复。视图内容：命令自动换行
  （2026-09-29b 评审修订：卡片内高为显示上限——命令超限时保留头部并以显式溢出
  标记行标注被截行数，tool/kind 元信息行最先让位（标题已携带二者））+
  自描述选项列表（每项带键位提示）+ 底部键位行（2026-09-29b：选项与键位行
  最后让位——按键绝不作用于操作者看不见的行）
<!-- lint-ack: decision-coverage — 由审批视图模式替换场景覆盖 -->
- 键位（模式互斥）：`y`=放行、`a`=会话内放行、`n`/`Esc`=拒绝、`Enter`=确认当前
  高亮项（默认第一项，规避 IME）、`↑↓`=移动高亮、`Ctrl-C`=只取消此请求（等同拒绝，
  回合继续，codex CancellationEvent::Handled 同款——不再打断回合/不触发退出确认）、
  其余任何键忽略。**一次按键必须生效**：弹窗开着时首次 y/a/n/Enter/Esc 即裁决关闭，
  不存在需要按多次的窗口（v1 的 pre-park 窗口在构造上消失）
<!-- lint-ack: decision-coverage — 由一次按键必须生效/普通输入不进审批场景覆盖 -->
- `a` 键接线会话 allowlist：决策为 session-allow 时调 `PolicyGate::approve(text)`
  （shadow-core/src/tools/mod.rs:135，execpolicy 会话 allowlist 既有实现，本轮接上
  首个生产调用者）；同前缀命令本会话内不再 Ask。留痕行区分 `approved (session)`
<!-- lint-ack: decision-coverage — 由会话放行场景覆盖 -->
- 决策留痕：决策瞬间在时间线插 notice 行（不等 PermissionGranted 回流——用户视角
  决策即事实）：放行 `✔ approved: <tool> <text>`、会话放行
  `✔ approved (session): <tool> <text>`、拒绝 `✘ denied: <tool> <text>`
<!-- lint-ack: decision-coverage — 由决策留痕场景覆盖 -->
- cancel 路径删注入：`resolve_all_deny` 改名 `cancel_all_deny`，只 drain slot 送达
  Deny，删除 `pre_decided=Some(Deny)` 注入；未 park 的 ask 由既有 cancel flag 的
  50ms 轮询（tooling/mod.rs approve_or_cancelled）结算，行为等价（至多多 50ms）
<!-- lint-ack: decision-coverage — 由 cancel 清理场景覆盖 -->
- 旧测试处置（删旧钉新）：`test_duplicate_decision_before_park_is_dropped`、
  `test_decision_before_park_is_queued_not_lost`、
  `test_duplicate_decision_after_resolve_is_dropped`、
  `test_reset_clears_stale_pre_decisions` 删除（前提窗口构造上消失）；
  `test_cancel_denies_next_unparked_ask` 改写为 cancel flag 轮询结算（≤1s 断言）；
  `test_ctrl_c_interrupts_not_resolves` 改写为 Ctrl-C=取消此请求语义；
  `test_approval_dialog_visible_during_turn`（shadow-tui）改写为通知链驱动 + 留痕
  notice 断言
<!-- lint-ack: decision-coverage — 由新场景族整体覆盖（本条为测试处置登记，无独立场景） -->

## 边界

### 允许修改
- crates/shadow-cli/src/interactive.rs（gate 重构 + 通知臂 + 路由条件 + 审批视图
  按键处理 + a 键 PolicyGate 接线 + 测试改写）
- crates/shadow-tui/src/render/mod.rs（底部审批视图渲染 + 事件折叠退化 + 留痕
  notice + 测试改写）
- crates/shadow-core/src/tools/mod.rs（仅当 PolicyGate::approve 需要暴露给 CLI 的
  访问面；PolicyGate 本体逻辑不动）
- specs/shadow-169-m4-approval-dialog-reliability.spec.md（本合约）

### 禁止做
- 不改 `ApprovalGate` trait 形状（core 面零变化，通知通道是 DialogApprovalGate
  自有字段——153/169 v1 边界延续）
- 不改 EventKind 字段、不改 CURRENT_SESSION_VERSION、不改 emit_permission_events /
  backfill_ask_decision 的事件语义（事件流纯审计保留）
- 不改 execpolicy 判定面（007/038 不动；a 键只调既有 PolicyGate::approve）
- 不实现前缀放行 `p` 键、反馈输入（CC Tab to amend）、审批视图内规则编辑
  （CC editablePrefix）——产品扩张另立合约
- 不改 orchestrator 串行语义与 ask 免超时（168 已定）
- 旧 v4/v5 会话文件必须原样可读（serde default 兜底不变）

## 完成条件

### Rule: park-driven-dialog — park 即弹决策即关

场景: park 即弹（critical）
  标签: critical
  测试:
    过滤: test_park_emits_opened_signal_with_dialog_data
    层级: 单元
  假设 ask 工具在回合内于 gate park
  当 park 临界区执行
  那么 通知通道收到 Opened 且弹窗数据 (kind, tool, text) 与 approve 三参数一致
  并且 弹窗在下一帧渲染（不依赖 PermissionRequest 事件到达）

场景: 决策即关（critical）
  标签: critical
  测试:
    过滤: test_decision_closes_dialog_same_frame
    层级: 单元
  假设 弹窗开（slot 挂起）
  当 y/n/a/Enter/Esc 决策送达
  那么 oneshot 收到决策且 model.approval 同帧为 None
  并且 不等待 PermissionGranted 事件

场景: 一次按键必须生效（critical）
  标签: critical
  测试:
    过滤: test_first_keypress_decides_immediately
    层级: 单元
  假设 审批视图开
  当 首次裁决键（y 或 n/Esc/Enter）按下
  那么 该键立即裁决并关闭视图
  并且 第二次按键落回普通路由（无吞键窗口）

场景: 无弹窗即无裁决路由
  测试:
    过滤: test_no_dialog_no_decision_routing
    层级: 单元
  假设 弹窗未开（slot 空）
  当 y/n/Esc 到达
  那么 approval_decision 返回 None 且键走普通路由（y/n 成为 prompt 编辑字符）

场景: 跨 ask 无残留
  测试:
    过滤: test_second_ask_gets_fresh_dialog
    层级: 单元
  假设 ask1 已决策关闭
  当 ask2 park
  那么 弹窗以 ask2 数据重开且无 ask1 决策残留（无预决策队列）

场景: subagent 的 ask 可见（critical）
  标签: critical
  测试:
    过滤: test_shared_gate_park_emits_signal
    层级: 单元
  假设 task 子代理内的 bash 判 Ask 且子 loop event bus 无人订阅
  当 其 park 到共享 DialogApprovalGate
  那么 Opened 通知照发（弹窗出现，不依赖子 loop 事件）

场景: resume 不复活死弹窗（失败路径）
  测试:
    过滤: test_resume_replay_does_not_open_dialog
    层级: 单元
  假设 旧会话尾部有 PermissionRequest 事件
  当 resume 重放
  那么 model.approval 不被事件设置（仅留痕 notice 折叠）

场景: 迟到通知被 reset 清理（失败路径）
  测试:
    过滤: test_reset_drains_stale_signals
    层级: 单元
  假设 park 通知已入队但回合先死
  当 新回合提交（reset）
  那么 通知通道被 drain 且弹窗不开

### Rule: approval-view-replace — 底部模式替换与模式互斥

场景: 审批视图替换输入区（critical）
  标签: critical
  测试:
    过滤: test_approval_view_replaces_input_mode_exclusive
    层级: 单元
  假设 审批视图开
  那么 prompt 编辑器挂起（文本冻结）且视图含命令（自动换行；超卡片内高时
    保头+溢出标记，2026-09-29b）与三选项列表
  当 决策后
  那么 编辑器恢复且 prompt 文本与挂起前逐字节一致

场景: 审批卡片闭合盒锚定运行状态行上方（2026-09-29 修订）
  测试:
    过滤: test_approval_pane_closed_box_above_activity_row
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 审批视图开
  当 TestBackend 渲染
  那么 审批卡片为四边闭合圆角盒、底边框行恰为运行状态行的上一行、
    footer 状态栏全程可见（挂起的编辑器带仅剩上下分隔线为预期形态）

场景: 长命令截断时决策块恒可见（2026-09-29b 评审修订）
  测试:
    过滤: test_approval_long_command_truncates_with_marker_options_visible
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 换行行数超过卡片内高的长命令触发审批视图
  当 TestBackend 渲染
  那么 选项列表与键位行完整可见、命令保留头部、
    被截行数以显式溢出标记行呈现（不可见的行绝不静默持有按键）

场景: 普通字符不进审批
  测试:
    过滤: test_plain_chars_ignored_while_approval_open
    层级: 单元
  假设 审批视图开
  当 普通字符键（非 y/a/n/Enter/Esc/方向键/Ctrl-C）连发
  那么 字符不落入 prompt 编辑器、不触发裁决、视图状态不变

场景: 方向键与 Enter 确认
  测试:
    过滤: test_arrow_selection_and_enter_confirm
    层级: 单元
  假设 审批视图开且默认高亮第一项
  当 ↓ 两次后 Enter
  那么 高亮移到第三项且 Enter 裁决该项（n 拒绝）
  并且 169 评审修复（2026-08-30 用户实测 finding）：高亮行唯一真源 =
  Model.approval_selected（渲染源本身），两处决策点（空闲 + mid-turn）的
  Navigate/Confirm 臂直接读写该字段，循环不得持有独立的 selection 副本
  （副本会让内部行移动而窗格标记纹丝不动——用户实测 ↓↑ 无反应、Enter
  裁决不可见行被识别为拒绝）；结构守卫
  test_approval_highlight_lives_on_the_render_source 钉死无副本形态；
  弹窗打开（Opened 通知臂）重置行号为 0（Yes）

场景: 会话放行 a 键
  测试:
    过滤: test_session_allow_wires_policy_gate_approve
    层级: 单元
  假设 弹窗开且命令为 X
  当 a 按下
  那么 PolicyGate::approve(X) 被调用（allowlist 收录 X）且同前缀命令再评估为 Allow
  并且 留痕行含 approved (session)

场景: 决策留痕
  测试:
    过滤: test_decision_notice_inserted_immediately
    层级: 单元
  假设 弹窗开
  当 y 决策
  那么 时间线立即出现 approved notice（含 tool 与命令文本）
  并且 notice 不等待 PermissionGranted 事件

场景: Ctrl-C 只取消此请求（critical）
  标签: critical
  测试:
    过滤: test_ctrl_c_cancels_request_not_turn
    层级: 单元
  假设 审批视图开
  当 Ctrl-C 按下
  那么 挂起者收 Deny、视图关闭、cancel flag 不置位（回合不被打断）

### Rule: gate-cleanup — 门收口与兜底

场景: cancel 结算与弹窗清理
  测试:
    过滤: test_cancel_settles_and_closes_without_pre_decision
    层级: 单元
  假设 弹窗开且回合被外部取消
  当 cancel_all_deny 执行
  那么 挂起者收 Deny、弹窗关、无预决策注入

场景: 未 park 的 ask 由 cancel flag 结算（失败路径）
  测试:
    过滤: test_cancel_flag_settles_unparked_ask
    层级: 单元
  假设 cancel 后存在已发事件未 park 的 ask
  当 该 ask park
  那么 approve_or_cancelled 轮询在 1 秒内结算 Deny

场景: 回合完成兜底清弹窗（失败路径）
  测试:
    过滤: test_turn_completion_clears_stale_dialog
    层级: 单元
  假设 极端时序下弹窗在回合完成时仍开
  当 run future 完成
  那么 model.approval 被清（既有兜底保留）

## 排除范围

- broadcast Lagged 静默吞事件修复（独立小合约 shadow-175，波及 149/155 live 消费面）
- 前缀放行 `p` 键、CC 式反馈输入（Tab to amend）、规则编辑、审批视图 bash 语法高亮
- 远程（serve/WebUI）审批呈现
- 渲染纪律重做（批量消费 + tick 量化重绘，CPU 12% 治理——另立合约）
