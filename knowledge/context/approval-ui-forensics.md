# 审批 UI 实证记录（approval-ui-forensics）

kind: context（自由格式，不 lint）。日期：2026-08-30。
用途：ADR-00006 与 specs/shadow-169（二轮修订）、shadow-175 的证据底稿。
全部坐标经 2026-08-30 会话逐条验证；复用时先复核坐标是否漂移。

## 1. shadow 现状链路（修复前）

### 三条路径三个时钟（结构性根因）

```
弹窗打开:  PermissionRequest 事件 → turn_rx.recv() → model.apply() → 弹窗渲染（事件路径）
工具挂起:  orchestrator execute_asked → tool.run() → gate.approve() → park（gate 路径）
弹窗关闭:  决策 → park 解除 → 工具执行完毕 → backfill PermissionGranted 事件 → 清除（滞后于执行）
```

### 关键坐标

| 事实 | 坐标 |
| --- | --- |
| DialogApprovalGate：pending HashMap + pre_decided 单槽 + just_resolved 闩锁 | crates/shadow-cli/src/interactive.rs:45-63 |
| approve()：查 pre_decided → 清闩锁 → oneshot → insert pending → rx.await（Err→Deny） | interactive.rs:66-88 |
| resolve_any()：pending.keys().next() 任取送达；空且闩锁开→丢；否则入 pre_decided | interactive.rs:136-162 |
| 键路由两处决策点：model.approval.is_some() \|\| gate.has_inflight() | interactive.rs:1354-1360、1870-1876 |
| approval_decision：仅 Press 裸 y→Allow、n/Esc→Deny，其余 None 落普通路由 | interactive.rs:2054-2071 |
| mid-turn Ctrl-C → cancel.store + resolve_all_deny（含 pre_decided=Deny 注入） | interactive.rs:1879-1885、124-134 |
| reset() 调用点（新回合提交） | interactive.rs:1629 |
| emit_permission_events：仅 bash/ssh；工具执行前评估发 Request | crates/shadow-core/src/agent/mod.rs:2426-2473 |
| emit_event → event_bus.send（broadcast 容量 256） | agent/mod.rs:430-440、657 |
| backfill_ask_decision：outcome 后补 Granted/Denied | agent/mod.rs:1898-1930 |
| bash 工具内 Ask → approve_or_cancelled（cancel flag 50ms 轮询） | crates/shadow-core/src/tooling/mod.rs:1732-1743、2926-2953 |
| write/edit/apply_patch/todo 走 gate_permission：仅 Deny 拦截，Ask 直接放行（唯一 Ask 源 = bash/ssh） | tooling/mod.rs:103-120 |
| TUI 折叠：Request 设弹窗 / Granted/Denied 清弹窗 | crates/shadow-tui/src/render/mod.rs:1292-1306、1165-1170 |
| draw_approval_overlay：居中悬浮 + Clear 遮挡内容 | render/mod.rs:142、1956-1975 |
| mid-turn select 臂序（biased）：run → shutdown → ticker → turn_rx → rx | interactive.rs:1646-1893 |
| mid-turn 循环头每事件一次全量 terminal.draw | interactive.rs:1641-1645 |
| resume seed：restored 事件无过滤逐条 model.apply | interactive.rs:361-363 |
| subagent 继承父 approval gate（共享实例）；子 loop 自有 event bus | crates/shadow-core/src/subagent/mod.rs:222、324 |
| 交互 loop 只订阅父 bus | interactive.rs:1625 |
| bash/ssh/task 的 is_concurrency_safe 全 false（串行 barrier 依据） | tooling/mod.rs:1710、1386、1952 |
| orchestrator：state-changing 单独跑（barrier）；ask 免 per-call 超时 | crates/shadow-core/src/tools/orchestrator.rs:117-162、232-284 |
| 交互模式默认无整回合超时（仅 [agent] turn_timeout_secs 显式配置） | crates/shadow-cli/src/run.rs:910-913 |
| PolicyGate::approve（会话 allowlist）已实现、生产零调用 | crates/shadow-core/src/tools/mod.rs:135；shadow-execpolicy/src/model.rs:319 |
| 旧 gate 测试 7 处（v1 补丁行为的钉子） | interactive.rs:3991-4141、4145-4180；render/mod.rs:3293 起 |

## 2. 实测根因清单（A/B1-B9）

- **A 弹不出（subagent）**：子的 PermissionRequest 发子 bus 无人订阅；子工具 park 共享
  gate；父 TUI 无弹窗但 has_inflight 真——按键裁决看不见的请求。解释「有时弹不出」
  的随机感（取决模型把 bash 放哪层）。
- **B1 闩锁丢首键**：闩锁只在下一次 park 复位（interactive.rs:78-79）；下一个 ask 的
  Request 事件先到（弹窗已渲染）而工具未 park——此刻按 y 被 resolve_any 判重复丢弃，
  连按全丢。用户实测「要按多次 y 才生效」的成因之一。
- **B2 Lagged 吞事件**：`if let Ok(event)` 静默吞 Err(Lagged)（interactive.rs:1821-1842）；
  Granted 丢失→弹窗滞留；live_seq 跳变→completion 重放错位。→ shadow-175 独立修。
- **B3 滞留泄漏**：弹窗等工具跑完才关；滞留跨到下一个 ask 已 park（闩锁已复位、单槽
  空）时补按 y 入 pre_decided → 新 ask 自动放行。
- **B4 IME**：approval_decision 只匹配 ASCII y/n + NONE 修饰；IME 开时 y 被输入法吞或
  全角。Enter=确认选中项规避（不走 IME 文字路径）。
- **B5 吞字**：弹窗开时输入行仍可编辑，路由只拦 y/n/Esc——普通打字中的 y/n 字符被
  静默当作审批决策（打 "yes please" → 首字母 y 触发放行，"es please…" 进输入框）。
  根子：同一时刻两个活的键消费者。
- **B6 每事件全量重绘**：事件积压时弹窗事件排在队列尾逐帧赶工（0.1-0.5s 量级）；
  biased 臂序下流式突发期间键盘臂靠后。亦是 CPU 12% 嫌疑（另立合约，不在本轮）。
- **B7 resume 死弹窗**：resume 无过滤重放旧档 Request → model.approval=Some 而 gate
  无挂起；首按键入 pre_decided 泄漏给下一个真实 ask。
- **B9 cancel 假 inflight**：resolve_all_deny 注入 pre_decided=Deny → has_inflight 真
  → run future 等 cancel flag 50ms 轮询结算期间的按键被审批路由吞掉。

## 3. 三家审批 UI 实证（2026-08-30 逐行）

### codex（/root/project/reference/codex/codex-rs/tui/src/bottom_pane/）

- **bottom_pane/mod.rs:3-8**：pane 持有 ChatComposer（可编辑输入）+ BottomPaneView 栈，
  「popups/modals that temporarily **replace the composer** for focused keyboard
  interaction」——审批视图激活 = 输入区被替换（模式互斥的结构表达）。
- **approval_overlay.rs（2446 行全读）**：
  - ApprovalRequest 按 id 配对（matches_resolved_request）；服务端先解决则 overlay
    自动 dismiss 且不发多余决策（dismiss_resolved_request）；
  - 队列显式化：enqueue_request / advance_queue 逐个呈现；
  - 选项自描述 + 各带键位：Exec 类 "Yes, proceed"(y) / "Yes, and don't ask again
    for this command in this session"(a) / "No, and continue without running it"(d/Esc)；
    patch 类 "Yes, and don't ask again for these files"；elicitation 的 Esc 恒为
    Cancel（自定义键位也不许把 dismissal 变成 continue）；
  - 标题自然语言问句（"Would you like to run the following command?"）；命令 `$` 前缀
    + highlight_bash_to_lines 语法高亮 + Paragraph wrap；
  - Ctrl-C = on_ctrl_c → cancel_current_request → CancellationEvent::Handled（只取消
    请求，清队列，不打断会话）；
  - Enter = 确认列表选中项；footer hint "enter to confirm · esc to cancel"；
  - 决策留痕：InsertHistoryCell「✔ You approved codex to run … this time」/
    「… every time this session」。

### claude code（/root/project/reference/claude-code/packages/permission/）

- **PermissionDialog.tsx**：全宽 Box，borderStyle round 但 borderLeft/Right/Bottom=
  false——**只有顶部圆角边框**，出现在会话流底部（输入行上方），不打断时间线、
  不居中悬浮。
- **BashPermissionRequest.tsx（613 行全读）**：标题 "Bash command"；命令全文
  （renderToolUseMessage verbose: true）+ description dim 行；问句
  "Do you want to proceed?"；Select 选项列表（inlineDescriptions）；
  Esc=cancel（记 escapeCount 归因）；Tab to amend（yes/no 项可展开反馈输入，
  placeholder "and tell Claude what to do differently"）；Ctrl-D 调试信息；
  可编辑前缀规则（editablePrefix，如 "npm run:*"，存 localSettings）。
- **bashToolUseOptions.tsx**：选项 "Yes"(y) / "Yes, and don't ask again for
  {prefix}"（可编辑 input 形态）/ "No"(n)。
- **PermissionPrompt.tsx**：共享组件——question + Select + useKeybindings
  （context 'Confirmation'，每选项可绑键）+ Esc to cancel · Tab to amend 提示行。

### pi（memory: reference-approval-mechanisms，08-25 取证）

- 内置工具无审批门（bash 直跑）；唯一确认通道是扩展 API ui.confirm，超时是调用方
  可选参数。三家均无「审批等待 N 秒自动失败」。

### 三家共同点（shadow 重做的对照基线）

1. 审批面在**底部**（替换或紧邻输入区），不居中悬浮、不遮挡时间线；
2. **单焦点/模式互斥**：审批视图开着时不存在并行的编辑目标；
3. **自描述选项列表**（不是 y/n 图例），每项带键位提示；
4. Enter=确认选中项；Esc=拒绝/取消；Ctrl-C=只取消此请求；
5. 决策后**时间线留痕一行**；
6. 无等待超时（shadow 168 已对齐）。

## 4. 修复设计要点（ADR-00006 / specs/shadow-169 二轮）

- gate park 驱动：park 临界区发 Opened{kind,tool,text}（mpsc::UnboundedSender，
  同步 send 不依赖接收端活着）；决策送达同帧关弹窗；
- 单槽合法依据：可 Ask 工具全串行（§1 坐标表末三行）；
- 通知臂插 shutdown 之后、ticker/turn_rx 之前（弹窗可见性优先于 delta 渲染）；
- 空闲循环同加通知臂兜迟到 park（turn 死亡竞态：oneshot sender drop → rx.await
  Err→Deny 既有语义；迟到 Opened 由 reset drain）；
- a 键接 PolicyGate::approve(text)——text 用事件同款评估串（bash=command 原文，
  ssh=ssh_evaluation_text）；
- 留痕 notice 决策瞬间插入（不等 Granted 回流）；
- 旧测试删四改三（详见 specs/shadow-169 已定决策末条）。

## 5. 复核提醒

- 本文档坐标以 2026-08-30 HEAD（0083845 之后工作树）为准；169 实现落地后 §1 表中
  interactive.rs 坐标必然漂移，届时以合约与代码为准更新本表；
- B6（每事件全量重绘/CPU）已立项 specs/shadow-176-m4-tui-render-discipline.spec.md
  （脏标记 + 唤醒类别调度 + 批量排空；tokio 1.53.1 broadcast 无 recv_many 已核实，
  用 recv().await + try_recv() 排空、DRAIN_BOUND=64）。**实现先决条件（用户定夺）**：
  归因探针基线先行——pty 灌合成流式回合量三态（空闲/回合静默/流式突发）CPU 与 draw
  次数，现状基线落 findings.md 后方可实现；若探针显示空闲态也高 CPU 则 B6 无罪、
  176 暂停转向真凶调查（未审计嫌疑：166 看门狗 300ms fstat 循环、reader 200ms poll、
  flusher serde）；
- pi/CC 的Tab to amend、codex 前缀放行 p、CC editablePrefix 明确排除在 169 二轮
  之外（合约「禁止做」）。
