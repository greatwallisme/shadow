spec: task
name: "TUI 回合运行中排队输入（P1）"
inherits: project
tags: [tui, cli, input, queue, done]
depends: [shadow-197-interrupt-responsiveness, shadow-131-m4-tui-visual-overhaul, shadow-176-m4-tui-render-discipline, shadow-141-m4-tui-bang-shell-exec]
estimate: 2d
---

## 意图

回合运行中输入栏完全不可用：drive_turn 的 mid-turn 键臂把 Char/Backspace/Submit
等全部编辑动作落入 `_ => {}` 吞掉（interactive.rs:6221-6266，注释自认 "NOT an
editing surface"），用户必须等回合结束才能输入。CC 对照行为：编辑器常驻活跃，
运行中提交进统一队列，在合适时机进入上下文，取消时排队内容回填输入栏供编辑。
本合约落地 P1（纯 TUI 排队，零 core/协议改动）：运行中键入缓冲、Enter 入队、
回合结束 FIFO 自动发出、Esc 中断时队列回填输入栏。P2（回合中工具边界注入
当前回合上下文，CC steering 完全体）另行立项，不在本合约实现。

## 已定决策

- 编辑缓冲：drive_turn mid-turn 键臂换装为 ! bang 执行循环同形（interactive.rs
  :5361-5411，合约 141 评审修复形状）——Char/Insert/Backspace/caret 移动/kill
  全部缓冲进 prompt LineEdit；Up/Down 保持时间线滚动（131 语义不变）
- Enter=入队：运行中 Submit 不再吞、不中断；非空行 push 进 Model 的排队状态
  （FIFO），输入栏清空；空行无动作
  <!-- 修订 2026-09-29b（60820ea 评审 F-4/F-11 清偿）: 入队行先 trim 再入队——
  与 idle 提交同形（idle 路径 text.trim() 后入史/路由），排队与否不再改变
  history.jsonl 与会话 JSONL 的字节；同修订：idle Submit 臂提交即清补全脏标记
  （902d26d 姊妹面——脏标记不得跨回合边界存活，否则回合结束后 idle 去抖臂对
  回合中缓冲/回填的斜杠文本无键自开补全菜单劫持 Up/Down） -->
- 队列状态单一来源：排队状态收敛为 Model 上的一个具名队列结构（带容量帽的
  FIFO），入队/取队首/回填/清空四个操作只经该结构——P2 的注入排水将消费
  同一队列，不另设第二数据源
- 斜杠命令受理：busy_refusal_for 命中的 idle-only 命令（/resume//rewind）
  入队即拒——提示原样、行保留输入栏、不入队；其余行（含普通斜杠命令）受理
  <!-- 修订 2026-09-29b（60820ea 评审 F-12 清偿）: /compact select（199 宿主
  模态 pivot picker）同列入队即拒——host-modal 命令族纪律对齐，模态不随排水
  弹开、其后队列不因此搁浅 -->
- 队列预览：输入栏下方带区一行式预览（计数+最新条文本，超长截断），无排队
  时零渲染痕迹；禁止遮盖输入栏与 footer 状态栏（010 卡片带区纪律同族约束）
  <!-- 修订 2026-09-29b（60820ea 评审 F-3/F-10/F-9 清偿）: 截断按 display
  width（unicode-width，复用 truncate_to_width 纪律——char 计数对 CJK 连未
  触发截断也 cell 溢出裁尾）；预览文本内嵌换行归一为可见分隔（单行 Span 遇
  \n 图素过滤致两词粘连）；带栈余量守卫——非 short 但高度不足以在保住
  content 地板与 footer 的前提下容纳预览行时预览让位（不渲染），Layout 求解
  器不得因预览行挤压任何 chrome 带 -->
- 排水：回合完成臂在收尾前取队首，非空则以该行作为下一回合的提交行继续
  驱动；排水路径复用 route_submit 单点路由（命令行按命令执行、prompt 行发给
  模型，与 idle 提交同语义），队列排空后回归 idle 循环
  <!-- 修订 2026-09-30（224 立项）: 回合中工具边界注入（224）使排队 prompt 行
  可在回合完成臂之前被当前回合消费（消费即出队）；本合约的排水链语义原样保留，
  是无工具边界回合（含纯文本回答回合）的到达路径——两类消费点共享同一队列与
  同一 route_submit 路由判定 -->
  <!-- 修订 2026-09-29b（60820ea 评审 F-1 清偿）: 「队列排空后回归 idle」为
  硬语义——命令行（Handled 路由）排水后继续取下一队首直至排空，不得以
  Handled 为出口搁浅队尾；prompt 提交失败（submit_prompt Err）同样继续排水；
  队列非空时 idle 态零滞留。修订 2026-09-29b（F-2 清偿）: 回合失败（provider
  错误等 Err 面）不排水——剩余队列与中断同形回填编辑栏，护住文本不逐行烧给
  失败的 provider；spec 排水语义仅覆盖回合完成（Ok 面）
  修订 2026-09-30c（2cfbce1+b4cdf1b 评审 F-6 清偿）: 排水链内召回失效两行
  2026-09-30b 换装 invalidate_history_recall 助手为语义保持的单源化形状
  变更，由 224 边界修订注与本注共同授权——排水语义（FIFO 路由/排空至尽/
  失败不排水）逐字节不变 -->
- Esc 恒中断（197 冻结语义不动）；Interrupt 臂置位 cancel 后把队列整体回填
  输入栏——多条以换行拼接、光标移至文本尾、队列清空、即时画一帧（176 Input
  臂 DrawNow 已有）
  <!-- 修订 2026-09-29b（60820ea 评审 F-5 清偿）: 回填保留未提交草稿——编辑
  栏既有草稿非空时以「队列在前、草稿在后」换行连接后整体replace（光标仍在
  文本尾），与 F-2 失败回填共用同一合并助手；223 前中断时编辑栏恒空，草稿
  丢失面系本合约新造，文本永不因取消/失败丢失为硬语义 -->
- 渲染策略零新增：入队/回填/预览变更走既有 WakeKind::Input 即时画面
- wire/协议零改动：队列是纯 CLI 内存状态，不进会话 JSONL、不加 EventKind、
  不动 wire 版本与会话 resume 语义（resume 后队列为空）
  <!-- lint-ack: decision-coverage — 零变更声明无独立可测行为，其可测面由 197 回归场景与行为场景钉定 -->

## 边界

### 允许修改
- crates/shadow-cli/src/interactive.rs
- crates/shadow-tui/src/**
- crates/shadow-cli/tests/**
- specs/shadow-223-tui-queued-input.spec.md

### 禁止做
- 不改 197 的「运行中 Esc=中断」语义
- 不改 131 idle 键位路由与 195/196 编辑/历史召回语义
- 不动 shadow-core 的回合循环、请求组装与消息存储
- 不动 wire schema / EventKind / 会话 JSONL 形状
- 队列预览禁止遮盖输入栏与 footer 状态栏
- 不写占位/mock 代码

## 排除范围

- P2 回合中工具边界注入（排队消息转 attachment 进当前回合上下文，CC steering
  完全体）——另行立项，将从本合约的单一队列结构消费
  （2026-09-30 注：已立项实现为 shadow-224-tui-queued-steering-injection）
- 队列优先级分级（CC now/next/later 三级）——本合约纯 FIFO
- 队列操作审计落盘（CC recordQueueOperation 形状）
- ! bang 执行循环内的排队（其缓冲+拒绝提交语义保持 141 评审修复形状不动）
- 队列持久化与跨 resume 存续

## 完成条件

场景: 回合中键入缓冲进输入栏（critical）
  标签: critical
  测试:
    过滤: test_mid_turn_typing_buffers_into_prompt
    层级: 集成
  假设 一回合正在运行（挂起网关保持运行态）
  当 键入整段文本 "fix the bug"
  那么 输入栏显示 "fix the bug"
  并且 回合仍处运行态

场景: 运行中 Enter 入队且不中断（critical）
  标签: critical
  测试:
    过滤: test_mid_turn_enter_enqueues_without_interrupt
    层级: 集成
  假设 一回合正在运行
  当 键入 "check the tests" 并按 Enter
  那么 输入栏清空且排队预览显示 1 条
  并且 回合仍处运行态且无中断标记

场景: 排队预览渲染于输入栏下方带区
  测试:
    过滤: test_queue_preview_renders_below_input
    层级: 单元
  假设 运行中已入队 2 条
  当 渲染一帧
  那么 输入栏与 footer 状态栏之间的带区显示排队计数与最新条文本
  并且 输入栏与 footer 状态栏逐行可见无遮盖

场景: 回合结束队首自动发出（critical）
  标签: critical
  测试:
    过滤: test_queued_prompt_autosubmits_after_turn
    层级: 集成
  假设 运行中已入队 "summarize results"
  当 运行回合完成
  那么 下一回合以 "summarize results" 作为用户消息启动
  并且 排队预览归零

场景: 多条排队 FIFO 逐条发出
  测试:
    过滤: test_multiple_queued_prompts_drain_fifo
    层级: 集成
  假设 运行中依次入队 "first task" 与 "second task"
  当 回合完成且两行相继排水
  那么 先以 "first task" 开启回合后以 "second task" 开启回合

场景: 排队命令行按命令路由排水
  测试:
    过滤: test_queued_command_line_routes_as_command
    层级: 集成
  假设 运行中已入队 "/status"
  当 运行回合完成
  那么 排水行按斜杠命令路由执行状态面板而非作为 prompt 发给模型

场景: Esc 中断时队列回填输入栏（critical）
  标签: critical
  测试:
    过滤: test_interrupt_restores_queue_into_prompt
    层级: 集成
  假设 运行中已入队 "alpha" 与 "beta"
  当 按 Esc 中断回合
  那么 回合终止且输入栏为 "alpha\nbeta" 且光标位于文本尾
  并且 排队预览消失

场景: idle-only 命令拒绝入队
  测试:
    过滤: test_busy_refusal_command_rejected_from_queue
    层级: 集成
  假设 一回合正在运行
  当 键入 "/resume" 并按 Enter
  那么 显示 "resume waits for the current turn to finish" 提示
  并且 "/resume" 保留在输入栏且队列计数不变

场景: 运行中空行 Enter 不入队
  测试:
    过滤: test_mid_turn_blank_enter_ignored
    层级: 集成
  假设 一回合正在运行
  当 输入栏为空时按 Enter
  那么 队列计数不变且输入栏保持空

场景: 运行中键入不打开补全菜单
  测试:
    过滤: test_mid_turn_typing_does_not_open_completion_menu
    层级: 集成
  假设 一回合正在运行
  当 键入文本 "/sta"
  那么 补全菜单不出现且文本照常缓冲进输入栏

场景: 无队列时中断行为不变（197 回归）
  测试:
    过滤: test_interrupt_without_queue_unchanged
    层级: 集成
  假设 一回合正在运行且队列为空
  当 按 Esc
  那么 回合中断且输入栏内容保持不变

场景: 排水命令行后队列继续排空（critical）
  标签: critical
  测试:
    过滤: test_command_drain_keeps_draining_queue
    层级: 集成
  假设 运行中已依次入队 "/status" 与 "follow up"
  当 运行回合完成且 "/status" 按命令路由执行
  那么 "follow up" 无需用户操作即作为下一回合发出
  并且 排队预览归零回归 idle

场景: 回合失败队列回填不排水且保留草稿
  测试:
    过滤: test_queue_restore_keeps_draft
    层级: 单元
  假设 队列已有排队行且编辑栏存在未提交草稿
  当 失败/中断回填触发
  那么 队列清空且编辑栏为「队列行在前、草稿在后」的换行拼接
  并且 光标位于文本尾

场景: 补全菜单不随回合结束自开
  测试:
    过滤: test_mid_turn_typing_does_not_open_completion_menu
    层级: 集成
  假设 idle 键入开启回合（补全脏标记已武装）且回合中键入斜杠前缀草稿
  当 回合完成回到 idle 并越过补全去抖窗
  那么 补全菜单不出现且 Up/Down 保持历史走查语义

场景: 预览截断按显示宽度
  测试:
    过滤: test_queue_preview_truncates_by_display_width
    层级: 单元
  假设 排队最新条为超宽 CJK 文本
  当 渲染一帧
  那么 预览行显示宽度不超过终端列数且计数前缀与截断标记可见

场景: 短屏排队预览让位
  测试:
    过滤: test_queue_preview_yields_on_eight_row_terminal
    层级: 单元
  假设 终端恰 8 行且已入队 1 条
  当 渲染一帧
  那么 预览行不渲染且 footer 状态行与输入栏逐行完好
