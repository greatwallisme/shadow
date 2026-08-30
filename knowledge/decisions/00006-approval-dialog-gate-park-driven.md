---
kind: decision
id: ADR-00006
status: Accepted
---

## Context

shadow 交互模式的审批弹窗（allow bash command）自 153 起采用事件驱动：弹窗开由
PermissionRequest 事件驱动、工具挂起由 DialogApprovalGate 驱动、弹窗关由工具执行完毕后
回填的 PermissionGranted 事件驱动——三条路径三个时钟。169 v1 在该框架内打补丁
（pre_decided 单槽 + just_resolved 闩锁 + has_inflight 路由条件），2026-08-30 用户实测
仍复发（弹窗有时弹不出、y/n/Esc 有时无响应或吃到旧键、要按多次 y 才生效），且调研实证
补丁本身引入新窗口（B1 闩锁丢首键、B3 滞留泄漏、B9 cancel 假 inflight 吞键），另有
事件路径结构性失明的场景（A：subagent 的 ask 事件发子 loop 自有 bus，父 TUI 永不可见；
B7：resume 重放旧档 PermissionRequest 复活死弹窗）。

三家对照（2026-08-30 逐行取证，见 knowledge/context/approval-ui-forensics.md）：
codex 审批视图是底部 pane「临时替换 composer」的模式互斥形态；claude code
PermissionDialog 是会话流底部全宽块（仅顶部圆角边框）+ Select 选项列表 + Tab to amend；
pi 无内置审批门。三家均：审批面在底部、单焦点、自描述选项、无等待超时。

## Decision

1. 弹窗真源改为 gate park 驱动：`DialogApprovalGate` 持 mpsc 通知通道，`approve()`
   在 park 临界区发出 Opened{kind,tool,text}，决策送达的同一临界区关弹窗。事件流
   （PermissionRequest/Granted/Denied）降级为纯审计（JSONL/hooks/serve），不再驱动
   TUI 弹窗状态。
2. 门状态机改单槽：删 pending HashMap / pre_decided / just_resolved 三套补丁状态。
   合法性依据：bash/ssh/task 的 is_concurrency_safe 全为 false，orchestrator 对
   state-changing 调用串行 barrier——任意时刻至多一个 Ask 挂起是结构保证。
3. 审批视图重做为底部 pane 模式替换（codex 同构）：输入区整体被审批视图替换、
   编辑器挂起、模式互斥（其余按键忽略，绝不漏进输入框）、决策后 prompt 原样恢复；
   自描述选项列表 + 命令全文换行。
4. 键位 y/a/n + Enter + ↑↓ + Esc；Ctrl-C 只取消此请求（不再打断回合）；a 键接线
   既有 PolicyGate::approve（会话 allowlist，首个生产调用者）；决策瞬间时间线插
   留痕 notice。
5. broadcast Lagged 静默吞事件为独立缺陷，拆独立合约（shadow-175）修。

## Consequences

Good, because …

- 弹窗与挂起原子同步：pre-park 丢键、滞留泄漏、跨 ask 边界、resume 死弹窗四类窗口
  在构造上消失（不再是补丁堵窗口）；
- subagent 的 ask 不修自愈（park 到共享 gate 即通知，不依赖子 loop 事件总线）；
- 一次按键必须生效成为可钉死的合约行为（用户实测「要按多次 y」的根因被铲除）；
- 事件流纯审计化后 schema/hooks/serve 零波及，core 面零变化；
- a 键让 execpolicy 会话 allowlist 从死代码变为生产行为。

Bad, because …

- 弹窗状态多一条通知通道（gate 持 tx），reset 需要 drain 防迟到通知；
- 留痕 notice 在时间轴上先于 JSONL 审计事件（决策瞬间 vs 工具跑完回填），两者
  语义不同位（已定夺接受：用户视角决策即事实）；
- HashMap→单槽依赖 orchestrator 串行语义，若未来引入并发的 Ask 工具需重估。

## Alternatives Considered

- 继续事件驱动框架内打补丁（169 v1 路线）：被否——每修一个窗口引入新窗口，两轮实证。
- 弹窗数据由 CLI 从事件流对齐 gate 挂起（双源同步）：被否——仍是两个真源，时序窗口
  依旧存在，只是更难触发。
- bus 容量调大掩盖 Lagged：被否——掩盖不是修复，且 Lagged 波及面（TextDelta 重复
  渲染）与审批无关（shadow-175 独立修）。
