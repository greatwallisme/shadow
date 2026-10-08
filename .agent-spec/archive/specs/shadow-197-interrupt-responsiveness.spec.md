spec: task
name: "中断及时性与 Esc 中断"
inherits: project
tags: [core, tui, interrupt, cancel, done]
depends: [shadow-052-m1r5-permission-security, shadow-153-m4-permission-ask-approval-gate, shadow-131-m4-tui-visual-overhaul]
estimate: 1d
---

## 意图

用户实测两处中断迟滞：模型思考期（provider 流停顿）与工具执行期按 Ctrl+C 无法及时终止，
且由此体感「没有提示、按了没反应」。取证实锤：运行中 Ctrl+C 只置位 cancel 标志
（interactive.rs:4593），core 仅在 `run_turn` 入口、`drive_turn` 循环头、provider chunk 循环头
三处观察标志——`execute_tool_calls` 的 select 无 cancel 臂（工具跑完前取消永不生效），
流停在 `stream.next().await` 时要等下一个 chunk。本合约把两处检查点响应化（用户定夺 D4：
核心检查点响应化，非 CLI 丢弃 Future——`TurnCompleted` 由 `run_turn` 自身落盘，155/065
持久化形状不变），并把 Esc 增为运行中中断键（CC `escape: chat:cancel` 对齐）。

## 已定决策

- provider 流响应化：`run_provider_phase` 的 chunk 等待改为 `select!` 竞争 cancel 标志——
  置位即返回 `LoopError::Cancelled`，不等下一个 chunk
- 工具段响应化：`execute_tool_calls` 的 select 增加 cancel 臂——置位即丢弃 `tool_future`
  （bash 子进程随既有 kill-on-drop 超时机制终止），本轮全部未完成调用逐个回填
- 回填形状零 wire 变更：复用现有 `ToolResult` 事件形状（`ok=false`），assistant_tool_calls
  消息与 tool_result 消息保持逐调用配对（防 contract 044 悬空面）；tool_result 文本为
  "interrupted by user"
- 中断解束宽限（fix round）：cancel 臂命中后先给批 future 一个有界解束宽限（120ms）——
  审批 park 解束（153/189 的 gate 路径）与刚 join 完的调用以真实 outcome 收束；
  超窗才丢弃 future，kill_on_drop 子进程终止不变
- 中断保留已完成调用的真实结果（fix round）：completion witness 在每个调用 resolve 时克隆
  其 outcome；中断收束时已完成调用保留真实 ToolResult 与消息，仅未完成调用回填
  "interrupted by user"
  <!-- lint-ack: decision-coverage — 场景「中断保留已完成调用的真实结果」已绑 test_cancel_salvages_completed_tool_outcomes，启发式未识别同名词面 -->

- 救援回填受聚合预算（[197 修订 2026-09-27 TS-1]）：`interrupted_outcomes` 组装的注入向量
  经编排层同一 `apply_aggregate_budget` 施加点（同一帽、同一降级形态）。「保留真实结果」
  定案不变——witness 仍克隆降级前 outcome，预算施加在组装点：超帽尾部降级、头部已完成
  调用保持真实。006 的聚合帽与「绝对上限」禁止条对救援面同等生效；原救援路径零预算
  （实证 20×45K 批中断注入 900K 字符 = 4.5× 聚合帽）是「保留真实」越过预算纪律的缺口，
  非豁免依据

- 终止路径不变：回填后 `drive_turn` 循环头观察到取消、经既有 `LoopError::Cancelled` 路径
  收束，`TurnCompleted{failure:"interrupted"}` 由 `run_turn` 既有代码发出——CLI 不合成尾事件
- Esc 中断：`key_router` 在 running 分支把 `Esc`（Press）映射为 `Interrupt`；idle 分支 Esc 为
  no-op（不 arm 退出、不清输入、不进历史）
- 模态独占序不变：审批框 / question 框 / 补全菜单 / `!` 直执行取消（合约 141 的
  `is_bang_cancel_key`）全部先于路由器，Esc 的现有模态语义零改动
- footer 运行中提示改为 `esc to interrupt`（CC 措辞；`Ctrl+C` 仍为并行中断键），宽度退化
  阶梯保持（182 review fix 的 floor 让位纪律）；idle 双击 Ctrl+C 退出与提示语义不变
- 审批/问询 park 解除沿用现状（合约 153/189 的 cancel 路径已覆盖）；subagent 取消传播
  沿用 188 管道，本合约不改子回合面

## 边界

### Allowed Changes
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/tools/**
- crates/shadow-cli/src/interactive.rs
- crates/shadow-tui/src/render/**
- specs/shadow-197-interrupt-responsiveness.spec.md

### 禁止做
- 不改 CLI 中途丢弃回合 Future 的形态（D4 定夺：核心响应化，非 drop Future）
- 不改 wire 事件词汇、`CURRENT_SESSION_VERSION` 与 `TurnCompleted` 形状（回填复用现有
  `ToolResult` 形状）
- 不改审批框 / question 框的 Esc 语义与 153/189 的 park 解除纪律
- 不改 idle 双击 Ctrl+C 退出语义（合约 131 现状）
- 不允许回填后出现无配对 tool_result 的 assistant_tool_calls 消息

## 排除范围

- mid-turn 输入排队与运行中编辑（现状忽略保持）
- Ctrl+D 双击退出（CC 有，shadow 未要求）
- subagent 内部粒度的中断进度呈现

## 完成条件

场景: 流停顿期取消即时生效
  测试:
    过滤: test_cancel_interrupts_pending_stream
    层级: 单元
  假设 provider 流已建立但下一 chunk 永不到达
  当 置位取消标志
  那么 回合在短时限内返回 Cancelled 且不等待 chunk

场景: 工具执行期取消即时生效
  测试:
    过滤: test_cancel_aborts_running_tool
    层级: 单元
  假设 回合正在执行一个长运行工具
  当 置位取消标志
  那么 工具 future 被丢弃且回合在短时限内返回 Cancelled

场景: 被丢弃调用回填失败结果
  测试:
    过滤: test_cancelled_tool_backfills_failed_result
    层级: 单元
  假设 本轮存在未完成调用
  当 取消触发工具段收束
  那么 每个未完成调用产出一条 ToolResult 事件且 ok 为 false

场景: 中断保留已完成调用的真实结果
  测试:
    过滤: test_cancel_salvages_completed_tool_outcomes
    层级: 单元
  假设 并行段中一个调用已完成、另一个挂住
  当 取消触发工具段收束
  那么 已完成调用保留 ok=true 的真实 ToolResult，仅挂住调用回填 ok=false
    （[2026-09-27 复审修订 V-2/V-4] 预算只施加 witness 真实结果——挂住
    调用的「interrupted by user」标签不计帽、不降级；并行段 panic 回填
    同样入 witness，不因中断被误标）

场景: 救援回填不越过聚合预算
  测试:
    过滤: test_interrupt_salvage_respects_aggregate_budget
    层级: 单元
  假设 一批各返回近单结果帽内容的调用被中断且 witness 持有全部真实结果
  当 救援回填组装注入向量
  那么 头部已完成调用保留真实结果、超帽尾部降级，注入总量不越过 006 聚合帽；
    未起跑调用保持「interrupted by user」标签不被降级改写（V-2 修订）

场景: panic 回填与拒绝同样入 witness（2026-09-27 复审新增 V-4）
  测试:
    过滤: test_parallel_panic_witnessed
    层级: 单元
  假设 并行段一个调用 panic
  当 段收束回填 panicked outcome
  那么 该调用入完成 witness（中断救援据此不把它误标为 interrupted by user）

场景: 宽限窗内完成的调用不被误标
  测试:
    过滤: test_cancel_within_grace_keeps_real_outcome
    层级: 单元
  假设 取消置位时短运行调用仍在执行且能在宽限窗内完成
  当 工具段收束
  那么 该调用产出真实 ToolResult 且回合仍以 Cancelled 收束

场景: 回填保持调用结果配对
  测试:
    过滤: test_cancelled_round_keeps_call_result_paired
    层级: 单元
  假设 本轮 assistant_tool_calls 声明了 N 个调用
  当 取消触发回填
  那么 消息存储中每个调用 id 恰有一条配对 tool_result 消息

场景: 中断回合的完成标记照常落盘
  测试:
    过滤: test_interrupted_turn_emits_completed_failure_marker
    层级: 单元
  假设 回合经 Cancelled 路径收束（drive_turn 循环头观察到取消）
  当 事件流终结
  那么 末尾存在 TurnCompleted 事件且 failure 为 "interrupted"
  <!-- lint-ack: verification-metadata-suggestion — 绑定测试为内存事件 vec 断言（单元），无真实外部 I/O；「落盘」字样触发启发式误报（004/021/027 同例） -->

场景: bash 子进程随取消终止
  测试:
    过滤: test_cancel_kills_bash_child_process
    层级: 单元
  假设 bash 工具已派生长睡眠子进程
  当 置位取消标志并等待短时限
  那么 子进程退出且工具调用收束

场景: Esc 运行中产出中断
  测试:
    过滤: test_key_router_esc_interrupts_running
    层级: 单元
  假设 回合运行中
  当 按 Esc（Press）
  那么 产出 Interrupt 动作且不 arm 退出

场景: Esc 空闲为 no-op
  测试:
    过滤: test_key_router_esc_idle_noop
    层级: 单元
  假设 无回合运行且输入非空
  当 按 Esc
  那么 产出 None、输入缓冲不变、退出确认不 arm

场景: footer 运行中提示点名 Esc
  测试:
    过滤: test_footer_interrupt_hint_names_esc
    层级: 单元
  假设 回合运行中且终端宽度充足
  当 渲染 footer
  那么 提示含 "esc to interrupt" 且不含 "ctrl+c to interrupt"

场景: 窄宽度下提示让位 floor
  测试:
    过滤: test_footer_lines_never_exceed_width
    层级: 单元
  假设 回合运行中且终端宽度收窄至多档（15/20/30/45/80/120）
  当 渲染 footer
  那么 esc 提示随其余 segment 按 212 硬打包规则换行：无行越过终端宽度
    （孤立超宽 segment 单独成行由终端裁剪），model 与 ctx 硬 floor 完整
    （原「提示退化或消失」为 212 换行方案之前的旧行为，[2026-09-27 selector 重绑]）

场景: 审批框 Esc 仍为拒绝
  测试:
    过滤: test_approval_esc_still_denies
    层级: 单元
  假设 审批框打开
  当 按 Esc
  那么 产出 Deny 决策且路由器不产出 Interrupt
