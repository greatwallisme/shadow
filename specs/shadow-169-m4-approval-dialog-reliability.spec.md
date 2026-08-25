spec: task
name: "shadow-169-m4-approval-dialog-reliability"
inherits: project
tags: [m4, review-fix, approval, cli, tui, protocol]
depends:
  - shadow-153-m4-permission-ask-approval-gate
estimate: 1d
---

## 意图

排查并修复用户实测 findings（2026-08-25 findings.md「TUI界面新问题」第二、三条）：
①ask 弹窗有时弹不出（不稳定）；②弹窗后按 y 无反应、连续多次按 y 后续
Permission ask 可能接收之前重复按的 y（要求确认）。排查证实四缺陷：
（a）ssh ask 完全无对话框——`emit_permission_events` 硬编码只处理 bash，
ssh 的 Ask 挂起在门上但 PermissionRequest 事件从不发出；
（b）事件不含命令文本——PermissionRequest 只有 kind/tool/decision，TUI 对话
框 `text` 恒空（违反 153 已定「呈现待审批命令文本」）；
（c）y 丢失竞态——键路由 `approval_decision(&event, model.approval.is_some())`
只看渲染态，ask 已挂起（gate.pending 非空）但模型未吃进事件时按 y，y 被当
普通字符打进输入框；
（d）重复 y 泄漏——首 y 弹出 pending 后对话框仍开（直到 PermissionGranted
到达），后续 y 在 `resolve_any` 见 pending 空全部入 `pre_decided` FIFO，
下一个 ask 直接到陈旧 Allow 自动放行（用户怀疑属实，代码可证）。

## 已定决策

- ssh ask 事件化：`emit_permission_events` 泛化 bash+ssh；ssh 的门评估文本
  单源于新 helper `tooling::ssh_evaluation_text`（`ssh exec <cmd>` /
  `ssh read <path>` / `ssh write <path>`，124 R7 形状），工具内部的评估串
  同一 helper 派生——事件面与执行面永不漂移；裁决回填事件（Granted/Denied）
  记录真实工具名（原硬编码 "bash"）
<!-- lint-ack: decision-coverage — 由 ssh ask 事件场景覆盖 -->
- 事件携带命令文本：PermissionRequest 增 `text` 字段（bash=命令、
  ssh=评估串），`#[serde(default)]` 兼容旧档（缺省空串）；session schema
  v4→v5 迁移登记（additive 字段、header identity）；TUI 对话框呈现该文本
<!-- lint-ack: observable-decision-coverage — 由对话框呈现命令文本场景覆盖 -->
- 键路由以门态为准：路由条件改 `model.approval.is_some() ||
  gate.has_inflight()`——pending 非空或已有排队决策即消费 y/n/Esc，
  弹窗渲染滞后不再吞键
<!-- lint-ack: decision-coverage — 由挂起即可裁决场景覆盖 -->
- 门幂等（重复 y 防泄漏）：`pre_decided` 由 FIFO 改**单槽 Option**（ask 串行，
  至多一个决策可先于挂起到达，第二个必为重复→丢）；新增 `just_resolved`
  闩锁——resolve_any 实际送达 pending 后置位、下一个 approve 挂起新请求时
  复位，窗口期（对话框滞留）到达的重复决策一律丢弃；reset/resolve_all_deny
  语义保持（清残留/取消收口 Deny）
<!-- lint-ack: decision-coverage — 由重复决策丢弃场景覆盖 -->

## 边界

### 允许修改
- crates/shadow-protocol/src/event.rs
- crates/shadow-protocol/src/lib.rs（CURRENT_SESSION_VERSION 4→5）
- crates/shadow-contract/src/versioning.rs
- crates/shadow-contract/src/migration.rs
- crates/shadow-contract/tests/contract.rs
- crates/shadow-core/src/tooling/mod.rs（ssh_evaluation_text + permission_event 签名）
- crates/shadow-core/src/agent/mod.rs（emit_permission_events 泛化）
- crates/shadow-tui/src/render/mod.rs（apply_permission_request 文本）
- crates/shadow-cli/src/interactive.rs（门重构 + 路由）

### 禁止做
- 不改 ApprovalGate trait 形状（core 面零变化，仅 CLI 实现重构）
- 不实现 "always allow"/会话许可记忆（153 排除项延续）
- 不改 execpolicy 判定面（007/038 不动）
- 不改 PermissionDenied/PermissionGranted 既有字段（只修 tool 名真值）
- 旧 v4 会话文件必须原样可读（serde default 兜底，禁止强制迁移 rewriting）

## 完成条件

### Rule: ssh-ask-visibility — ssh ask 可见

场景: ssh ask 发出请求事件（critical）
  标签: critical
  测试:
    过滤: test_ssh_ask_emits_permission_request_with_evaluation_text
    层级: 单元
  假设 ask 模式、provider 发出 ssh exec 危险命令调用
  当 回合执行
  那么 PermissionRequest 事件在流（tool=ssh、text=`ssh exec <cmd>` 评估串）
  且 deny 回填事件 tool 名为 ssh

### Rule: dialog-text — 对话框呈现命令文本

场景: 对话框携带评估文本（critical）
  标签: critical
  测试:
    过滤: test_approval_dialog_visible_during_turn
    层级: 单元
  假设 一个携带 text 的 ask PermissionRequest 事件
  当 模型折叠渲染
  那么 对话框状态含命令文本且渲染输出含该文本行

### Rule: gate-idempotent — 门裁决幂等

场景: resolve 后重复决策丢弃（critical）
  标签: critical
  测试:
    过滤: test_duplicate_decision_after_resolve_is_dropped
    层级: 单元
  假设 一个 ask 已挂起并被首 y 裁决、对话框滞留
  当 再次 y
  那么 该重复被丢弃（无排队决策残留）且下一个 ask 的 approve 挂起等待真人
  裁决而非吃陈旧 Allow

场景: 挂起前重复决策单槽去重
  测试:
    过滤: test_duplicate_decision_before_park_is_dropped
    层级: 单元
  假设 弹窗已渲染但工具尚未挂起（pre-park 窗口）
  当 连续两次 y
  那么 仅首个决策被排队、首个 ask 消费它、第二个 ask 挂起等待

### Rule: key-routing-on-gate-state — 键路由含门态

场景: 挂起即可裁决
  测试:
    过滤: test_decision_before_park_is_queued_not_lost
    层级: 单元
  假设 门 has_inflight 为真（pending 或排队决策存在）而模型对话框未渲染
  当 y/n/Esc 到达
  那么 键被消费为裁决（不落入普通字符路径）

场景: 取消与跨回合残留清理（失败路径）
  标签: critical
  测试:
    过滤: test_reset_clears_stale_pre_decisions
    层级: 单元
  假设 取消路径排队了一个 Deny、回合死亡
  当 新回合提交（reset）
  那么 残留决策被清空——新回合首个 ask 挂起等待真人裁决，不被陈旧
  Deny 自动拒绝

场景: 旧 v4 会话文件缺 text 字段可读（失败路径）
  测试:
    过滤: test_session_version_three_registered_and_v2_loads
    层级: 单元
  假设 一个 v4 头的会话文件（permission_request 事件无 text 字段）
  当 迁移加载
  那么 v4→v5 步骤应用、事件反序列化以空 text 兜底、文件可读不报错

## 排除范围

- 远程（serve/WebUI）审批呈现（另立合约）
- 对话框样式与多选键位（codex 式 a/p 会话/前缀许可是产品扩张，另行定夺）
