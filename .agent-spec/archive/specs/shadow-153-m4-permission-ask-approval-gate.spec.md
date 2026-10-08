spec: task
name: "shadow-153-m4-permission-ask-approval-gate"
inherits: project
tags: [m4, review-fix, execpolicy, core-loop, tui, cli, sdk, done]
depends:
  - shadow-149-m4-tui-live-event-bus
estimate: 1d
---

## 意图

处置用户实测 findings（2026-08-24 验证属实）：ask 模式下需要用户许可的操作
（Permission ask requested）在 TUI 中完全不可见，只看到最终失败结果。根因
是 Decision::Ask 在工具执行路径上同步返回 PermissionRequired 错误（tooling/
mod.rs:1266-1270、agent/mod.rs:1300 同形态）——判定即刻失败，没有任何挂起
等待用户裁决的机制；PermissionRequest 事件即使发出也只在回合结束后可见
（149 之前的回放形态）；全系统零人工审批 UI（2026-08-23 评审已标记为产品
级缺口未立项）。本合约建立 Ask 挂起-裁决门：工具调用挂起等待审批决定、
TUI 呈现审批框并接受 y/n/esc 裁决、SDK/run/headless 路径以策略化默认（deny）
收口，Ask 从「静默秒拒」变为「可裁决的门」。

## 已定决策

- Ask 语义翻转：`Decision::Ask` 不再同步返回错误——工具 future 挂起在
  审批门上，直到裁决（allow/deny）到达；deny 时工具以 PermissionRequired
  失败收场（错误形态与现行为一致），allow 时继续执行
<!-- lint-ack: observable-decision-coverage — 由 ask-suspension 规则场景覆盖 -->
- 裁决通道：core 经回调 trait 暴露审批接口 `ApprovalDecision =
  BoxFuture<Approval>`（枚举 Allow/Deny），AgentLoop 构造期注入；缺省实现
  立即 Deny——SDK `AgentHarness`、run 一次性模式、rpc/serve 等 headless
  装配点全部使用缺省 Deny（现状语义保持，无 UI 面零回归）
  ；**2026-10-02 合约 231 修订（用户定夺）**：serve 装配点自此移出本缺省
  清单——permission_mode=ask 时 serve 装挂起审批门（`ParkApprovalGate`，
  经 WS `approval` 帧应答 allow/deny，断连与 cancel 两回退臂均按 Deny
  释放），SDK/run/rpc 装配点缺省 Deny 语义原样
<!-- lint-ack: decision-coverage — 由 ask-headless-default 规则场景覆盖 -->
- TUI 审批框：PermissionRequest 事件（149 实时总线送达）驱动渲染居中审批框
  ——呈现 permission_kind、工具名、判定依据摘要与命令/路径文本；键位
  y=allow、n=deny、Esc=deny、Ctrl-C 维持中断语义不裁决；裁决经 approval
  sender 送回挂起 future
<!-- lint-ack: decision-coverage — 由 approval-dialog 规则场景覆盖 -->
- 事件面：PermissionRequest 事件先于挂起发出（decision 字段固定 "ask"
  形态沿用），裁决后补发 PermissionDenied（deny 时）或新 PermissionGranted
  （allow 时，schema 新增事件种类、versioning 首登记钉字面量）；JSONL 兼容
  （旧读取端跳过未知种类）
<!-- lint-ack: decision-coverage — 由 decision-events 规则场景覆盖 -->
- 超时与取消：审批门无自动超时（等待用户不限时）；回合取消（Ctrl-C/挂断/
  timeout）时挂起门以 deny 收场并照常发 PermissionDenied——取消不得泄漏
  挂起 future
<!-- lint-ack: decision-coverage — 由取消以 deny 收场场景覆盖 -->
- 安全边界：审批框呈现的命令文本经 sanitize 管道投影（033 面不动）；
  deny/allow 只对当次调用生效，不写会话级许可记忆（无 "always allow"——
  该扩张另行定夺）

## 边界

### 允许修改
- crates/shadow-core/src/tooling/**
- crates/shadow-core/src/agent/**
- crates/shadow-protocol/src/event.rs
- crates/shadow-tui/src/render/mod.rs
- crates/shadow-tui/src/lib.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-sdk/src/**
- crates/shadow-rollout/src/versioning.rs
- specs/shadow-007-m1-permission-model.spec.md

### 禁止做
- 不改三层权限模型的判定语义（显式规则→启发式→审批策略的 Decision 判定
  面不动——本合约只改 Ask 决策的执行期处置）
- 不改 Decision::Allow/Deny 的既有路径（这两类判定零行为变化）
- 不实现 "always allow"/会话级许可记忆（明确排除，防 scope 蔓延）
- 不改 execpolicy 规则语法与 SAFE_PATTERNS 家族（038 面不动）
- headless 装配点不得引入等待（缺省 Deny 是同步立即返回，SDK/run 现有
  测试断言不破）
- 不改 PermissionDenied 事件既有字段（新增 PermissionGranted 不触碰旧形状）
- 不在审批框期间丢弃键盘输入（149/146 的读取器与键路由语义保持）

## 完成条件

### Rule: ask-suspension — Ask 挂起与裁决

场景: Ask 判定挂起工具调用（critical）
  标签: critical
  测试:
    过滤: test_ask_suspends_tool_until_decision
    层级: 单元
  假设 bash 调用被 execpolicy 判为 Ask 且审批回调未决
  当 工具执行启动
  那么 工具 future 未完成、PermissionRequest 事件已发出且目标命令未运行

场景: allow 放行执行
  测试:
    过滤: test_allow_resumes_execution
    层级: 单元
  当 挂起中的审批回调返回 Allow
  那么 命令执行继续且 PermissionGranted 事件发出

场景: deny 以权限错误收场
  测试:
    过滤: test_deny_fails_with_permission_required
    层级: 单元
  当 挂起中的审批回调返回 Deny
  那么 工具以 PermissionRequired 失败（错误形态与现 Ask 行为一致）且
  PermissionDenied 事件发出

场景: 取消以 deny 收场不泄漏
  测试:
    过滤: test_cancel_settles_gate_as_deny
    层级: 单元
  假设 审批门挂起中
  当 回合取消信号到达
  那么 门以 deny 收场、无挂起 future 泄漏且 PermissionDenied 事件照常发出

### Rule: approval-dialog — TUI 审批框

（169 二轮将弹窗真源改为 gate park 驱动：审批视图由 park 临界区发出的
Opened 信号驱动，事件流降级纯审计；本规则三场景的选择器随该重构对齐
169 落地测试族，被测行为承诺不变。）

场景: 审批框实时可见（critical）
  标签: critical
  测试:
    过滤: test_approval_view_renders_from_park_signal_injection
    层级: 集成
  假设 回合进行中一个 Ask 判定触发（169 gate park 发出 Opened 信号）
  当 读取渲染模型
  那么 审批框呈现工具名与待审批命令文本且回合未终局

场景: 裁决键位驱动门裁决
  测试:
    过滤: test_approval_view_selection_highlight
    层级: 集成
  假设 审批框呈现中
  当 分别以 y 与 n 与 Esc 触发
  那么 三者分别裁决 allow 与 deny 与 deny 且框消失

场景: Ctrl-C 只取消此请求不裁决回合
  测试:
    过滤: test_ctrl_c_cancels_request_not_turn
    层级: 集成
  当 审批框呈现中用户以 Ctrl-C 中断
  那么 该审批请求以 deny 收场且回合继续（非整体中断退出）

### Rule: ask-headless-default — headless 缺省 Deny

场景: SDK 缺省 Deny 立即失败
  测试:
    过滤: test_sdk_default_approval_denies_immediately
    层级: 单元
  假设 AgentHarness 未注入审批回调
  当 Ask 判定的工具调用执行
  那么 立即以 PermissionRequired 失败（无等待）且 PermissionDenied 事件发出

场景: run 一次性模式缺省 Deny
  测试:
    过滤: test_run_mode_default_approval_denies
    层级: 单元
  假设 shadow run（非交互）装配
  当 Ask 判定的工具调用执行
  那么 行为与现状一致（立即失败，run 输出含权限拒绝错误）

场景: 自定义审批回调生效
  测试:
    过滤: test_custom_approval_callback_drives_gate
    层级: 单元
  假设 SDK 注入程序化审批回调（首问 Allow）
  当 Ask 判定的工具调用执行
  那么 门以回调裁决收场（allow 路径走通）

### Rule: decision-events — 裁决事件链

场景: 事件顺序与字段
  测试:
    过滤: test_permission_event_chain_order
    层级: 单元
  当 一次 Ask→deny 全程
  那么 事件序为 PermissionRequest 在前、PermissionDenied 在后且字段值
  与判定/工具一致

场景: PermissionGranted schema 登记
  测试:
    过滤: test_versioning_registers_permission_granted
    层级: 单元
  当 读取会话 schema versioning 登记
  那么 PermissionGranted 以新增事件种类字面量登记且旧读取端跳过不报错

场景: 审批框文本按数据呈现
  测试:
    过滤: test_approval_dialog_renders_text_as_data
    层级: 单元
  假设 待审批命令文本注入审批框
  当 审批框渲染
  那么 命令文本逐字呈现为数据且无重复运行行（033 数据边界语义保持）
    （[153 修订 2026-10-06 批4c1，第三方复审 tui TU-9] 原场景「经 sanitize 投影」与
    原测试名 test_dialog_text_sanitized 均名不副实：TUI 层从不清洗——单行/数据边界
    保证在事件源（core 发射前展平控制字符）强制，测试钉的是逐字呈现+无重复）

## 排除范围

- "always allow" 与会话级许可记忆（产品扩张另行定夺）
- execpolicy 规则语法与判定启发式（007/038 判定面不动）
- WebUI/server 远程审批（另立合约）
- hooks 系统对审批事件的联动（013 面不动）
- 审批 UI 的样式打磨（本合约钉行为与键位，视觉细节沿用 131 风格基线）
