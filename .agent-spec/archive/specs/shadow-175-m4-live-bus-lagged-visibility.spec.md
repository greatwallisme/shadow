spec: task
name: "shadow-175-m4-live-bus-lagged-visibility"
inherits: project
tags: [m4, review-fix, cli, live-bus, done]
depends:
  - shadow-149-m4-tui-live-event-bus
  - shadow-155-m4-session-log-delta-consolidation
estimate: 1d
---

## 意图

修复 mid-turn 交互循环对 broadcast `RecvError::Lagged` 的静默吞事件缺陷（2026-08-30
审批弹窗调研中实证，独立于审批链路，故从 169 修订拆出独立合约）。父 loop event bus
容量 256（agent/mod.rs:657），单回合流式 delta 实测轻松过千；消费侧（render apply +
持久化 flusher.push 同线程）落后容量即 Lagged。现状 mid-turn 消费臂
`if let Ok(event) = received`（interactive.rs:1821-1842）把 `Err(Lagged(n))` 静默
丢弃，后果：PermissionGranted/Request 等低频关键事件可能整帧丢失；`live_seq` 游标
跳变后 completion 臂 tail replay 从错误位置重放（TextDelta 重复渲染风险，波及
149/155 的 live 消费面）。

## 已定决策

- Lagged 必须可见：消费臂收到 `Err(RecvError::Lagged(n))` 时向时间线记一条 notice
  （`live view lagged: {n} events`，NoticeLevel::Warn 形态），不允许静默
<!-- lint-ack: decision-coverage — 由 Lagged 记 notice 场景覆盖 -->
- 游标重同步：Lagged 后以下一个实收事件的 seq 重锚 `live_seq`（recv 正常路径已
  赋值，本轮补 Lagged 分支不回退游标、不凭空补 replay）；completion 臂 tail
  replay 以 `live_seq` 为起点，重放集合与已消费集合不得交集（重复渲染即违约）
<!-- lint-ack: decision-coverage — by 游标重同步无重复重放场景覆盖 -->
- 不改 bus 容量与传输形态：broadcast(256) 保持（容量调整是掩盖不是修复；若未来
  有背压需求另立合约）
<!-- lint-ack: decision-coverage — 由 Lagged 记 notice 场景覆盖（修复不依赖容量变更） -->

## 边界

### 允许修改
- crates/shadow-cli/src/interactive.rs（mid-turn 消费臂 Lagged 分支 + notice +
  live_seq 重锚 + completion 臂重放边界）
- specs/shadow-175-m4-live-bus-lagged-visibility.spec.md（本合约）

### 禁止做
- 不改 shadow-core 的 event bus 构造（容量/channel 类型）
- 不改 shadow-tui 渲染（notice 走既有 Notice 通道）
- 不改 155 的 flusher/persist 逻辑（游标语义属于交互循环消费侧）

## 完成条件

### Rule: lagged-visible — Lagged 不静默

场景: Lagged 记 notice（critical）
  标签: critical
  测试:
    过滤: test_lagged_records_notice
    层级: 单元
  假设 broadcast 接收端已 Lagged(n)
  当 mid-turn 消费臂收到 Err(RecvError::Lagged(n))
  那么 时间线出现含 n 的 lag notice
  并且 循环继续消费（不退出不 panic）

场景: 游标重同步无重复重放（critical）
  标签: critical
  测试:
    过滤: test_lagged_resyncs_cursor_no_duplicate_replay
    层级: 单元
  假设 Lagged 发生后 live_seq 停在旧值且后续事件已实收
  当 回合完成走 completion 臂 tail replay
  那么 重放集合与已消费集合无交集（无 TextDelta 重复渲染）
  并且 重放起点为最后实收事件的 seq

场景: 正常路径不受影响
  测试:
    过滤: test_normal_recv_path_unchanged
    层级: 单元
  假设 无 Lagged 的常规回合
  当 消费与 completion 重放照常运行
  那么 行为与修复前一致（无多余 notice、重放完整）

## 排除范围

- bus 容量调整 / 背压机制（另立合约）
- 渲染纪律重做（批量消费 + tick 量化重绘——另立合约）
- 审批弹窗可靠性（169 修订范围）
