spec: task
name: "shadow-149-m4-tui-live-event-bus"
inherits: project
tags: [m4, review-fix, tui, cli, core-loop, protocol, done]
depends:
  - shadow-146-m4-tui-exit-arms-and-input-source-lifecycle
estimate: 1d
---

## 意图

处置用户实测 findings（2026-08-23，HEAD 00c538b 全量验证属实）：交互 TUI 回合进行中
思考/文本/工具全部不渲染，只在回合结束后一次性弹出——`interactive.rs` 回合循环的
select 四臂没有任何一臂消费 agent 事件，全部事件经 `run_turn()` 返回后
`agent.last_events()` 回放（interactive.rs:836-900）；registry 里的
`streaming-ui-deltas` 旗标自 024 起全库零消费者，是纸面能力（024 的旗标面
独立于本合约，不在其边界内接线）。本合约建立
core→TUI 的实时事件总线：`AgentLoop` 边产边发、interactive 回合内实时渲染、
SDK 与既有消费面行为不变，并以 PTY e2e 钉死「回合中屏幕在动」这个
lifecycle 单元级场景从未覆盖的集成事实。

## 已定决策

- 事件通道形态：`AgentLoop` 持 `tokio::sync::broadcast::Sender<Event>`（容量
  256），`run_turn()` 每产生一个事件在压入内部 Vec 的同一位置经
  `send()` 广播；订阅端经 `subscribe()` 得 receiver，无订阅者时 send 落 Err
  逐出（hold 不改语义，正常路径）
- 消费点唯一：interactive 回合内循环加第五个 select 臂 `event = turn_rx.recv()`
  逐事件 `model.apply(event)`；`run_turn()` 完成臂改为**增量已渲染回放去重**
  （游标记已消费条数），持久化仍以 `run_turn()` 返回的完整事件列表为单源
- 发射点单源：事件广播与 Vec 压入在 core 内同点发生（一个私有 helper 或同一
  语句对），禁止任何「先攒后批量发」形态；`last_events()` 语义与调用者不动
- 通道活动性：订阅端 lagged（`RecvError::Lagged`）跳至最新继续，不崩溃不
  退出；`Closed` 视为回合异常终止按现有失败路径处理
- streaming 旗标：`streaming-ui-deltas` 的注册表定义与本合约行为一致（默认
  on）；实时总线无条件生效——订阅即流式，不设旗标开关回路（旗标注册表属
  shadow-flags crate，024 面不动，本合约不接线其运行时消费）
<!-- lint-ack: decision-coverage — 由 live-broadcast 与 bus-liveness 规则场景覆盖 -->
- PTY e2e 形态：以本地 mock SSE 网关（`provider.deepseek.base_url` 指向
  测试端点，两段式 chunk：先发 delta 帧再挂起，收到注入信号后收尾）驱动
  真实 `shadow` 二进制，断言挂起窗口内 PTY 屏幕已含 delta 文本——这是
  「集成级真流式」的机械证据，单元级 apply 语义测试无法替代
<!-- lint-ack: decision-coverage — 由 pty-live-streaming 规则场景覆盖 -->

## 边界

### 允许修改
- crates/shadow-core/src/agent/**
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/tests/**
- crates/shadow-cli/src/lib.rs

### 禁止做
- 不改变 `last_events()` 返回语义与其调用者（SDK/audit/持久化面不动）
- 不改变事件 schema：`shadow-protocol::Event`/`EventKind` 字段与 serde 形状
  一律不动（会话 JSONL 兼容面）
- 不引入 UI 依赖进 shadow-core（core 只暴露通道，不感知 TUI；依赖方向红线）
- 不改变 145/146 的 shutdown/exit 四出口臂语义与挂断观察者形态
- 不以轮询 `last_events()` 逼近「流式」——事件必须推送到订阅端，禁止 ticker
  轮询 Vec 的形态
- 不改动现有测试断言下的事件顺序（TurnStarted 先行/终局事件收尾的顺序不变）

## 完成条件

### Rule: live-broadcast — core 边产边发

场景: run_turn 期间事件实时广播（critical）
  标签: critical
  测试:
    过滤: test_run_turn_broadcasts_events_while_running
    层级: 单元
  假设 AgentLoop 装配 ScriptedProvider 其流在发出 2 个 text delta 后挂起
  当 订阅 receiver 后驱动 run_turn 并等待挂起窗口
  那么 挂起窗口内 receiver 已收到 2 个 TextDelta 事件且 run_turn 未返回

场景: 无订阅者时 run_turn 正常完成
  测试:
    过滤: test_run_turn_without_subscriber_completes
    层级: 单元
  当 不订阅任何 receiver 直接驱动 run_turn 至完成
  那么 run_turn 返回完整事件列表且与广播通道存在前的基线形状一致

场景: 广播与 last_events 单源一致
  测试:
    过滤: test_broadcast_stream_equals_last_events
    层级: 单元
  当 驱动 run_turn 至完成并收集全部广播事件
  那么 广播收集的序列与 run_turn 返回列表逐事件相等（seq 顺序一致）

场景: 发射点单源结构守卫
  测试:
    过滤: test_single_emission_site_structural
    层级: 守卫
  假设 shadow-core 生产段源码
  当 扫描 agent 模块中事件压入 Vec 与广播 send 的位置
  那么 两者仅出现在同一 helper 内且生产段无第二处 events.push 形态

### Rule: interactive-live-consume — 回合内实时渲染

场景: 回合中 delta 实时上屏（critical）
  标签: critical
  测试:
    过滤: test_turn_events_render_during_turn
    层级: 集成
  假设 交互循环装配了 mock turn 且 mock 事件按节奏到达
  当 回合仍在进行时读取渲染模型
  那么 model 已含进行中事件（TextDelta/ReasoningDelta/ToolCall 均已折叠进
  Model）且 activity.running 仍为 true

场景: 完成臂增量去重不重绘
  测试:
    过滤: test_completion_replay_skips_rendered
    层级: 集成
  当 回合结束后完成臂处理返回事件列表
  那么 已消费于回合内的事件不再次进入 model（游标去重）且终局事件不丢失

场景: 持久化单源不变
  测试:
    过滤: test_persistence_uses_returned_events_exactly
    层级: 集成
  当 回合完成并持久化
  那么 append_batch 收到的列表与 run_turn 返回列表相等（不因实时渲染改变
  持久化输入；155 修订注：调用方仍逐字传入，落盘内容自 store 内的
  consolidate 投影起算——断言为「落盘结果 == 返回列表的投影」；
  155 增量刷盘修订注（2026-08-30）：回合内 live 前缀可先经 append_batch
  增量落盘，完成臂只补 seq>游标 的尾部——两部分合起来仍与返回列表的
  投影等价，单源语义不变，见 spec 155 midturn-flush 规则；
  155 评审修复修订注（2026-08-30）：完成臂经 persist_turn_tail 单一尾部
  谓词落盘且返回推进后的游标——对全落盘列表再次落盘为无操作（幂等））


### Rule: bus-liveness — 通道边界行为

场景: 订阅端 lag 后恢复
  测试:
    过滤: test_subscriber_lagged_skips_to_latest
    层级: 单元
  假设 广播容量 256 且订阅端落后超过容量
  当 生产端继续发送
  那么 recv 返回 Lagged 后订阅端从最新位置继续消费不崩溃

场景: 通道关闭即异常终止
  测试:
    过滤: test_channel_closed_ends_turn
    层级: 单元
  当 回合进行中关闭广播通道发送端
  那么 交互循环按既有失败路径呈现该终局而不是永久挂起

### Rule: pty-live-streaming — 集成级真流式

场景: PTY 挂起窗口内屏幕已含流式文本（critical）
  标签: critical
  测试:
    过滤: test_pty_screen_shows_delta_during_suspended_turn
    层级: e2e
  假设 PTY harness 经本地 mock SSE 网关驱动（delta 帧已发出、收尾帧被网关
  扣住）
  当 挂起窗口内读取 PTY 屏幕内容
  那么 屏幕包含 delta 文本且回合未收尾（无终局标记）

场景: 无订阅完成回放完备
  测试:
    过滤: test_completion_replay_covers_unconsumed_tail
    层级: 集成
  假设 回合事件部分经实时臂消费、部分仅存在于返回列表
  当 完成臂回放
  那么 游标后的事件全部补齐渲染且游标前的事件不重复应用

## 排除范围

- 事件 schema 变更与 JSONL 持久化粒度重设计（session 记录颗粒度属独立合约）
- token 统计的真实性与单位（150 范围）
- 工具卡布局与结果展示形态（151 范围）
- server/webui/SDK RPC 的事件流透传（另立合约）
