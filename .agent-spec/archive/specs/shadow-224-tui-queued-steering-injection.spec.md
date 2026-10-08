spec: task
name: "TUI 排队输入回合中注入（P2）"
inherits: project
tags: [tui, cli, core, queue, steering, done]
depends: [shadow-223-tui-queued-input, shadow-204-lsp-diagnostics-wiring, shadow-044-m1r4-core-loop, shadow-196-tui-prompt-history, shadow-197-interrupt-responsiveness]
estimate: 2d
---

## 意图

223（P1）落地后，回合运行中入队的行只能在回合结束才发出（排水链开新回合）。
CC 对照（query.ts:1654-1696）：运行回合在每次「工具结果已进消息列表后组装下一
请求前」取排队快照，把排队消息作为当前回合的下一请求内容（steering），消费即
出队——用户不必等回合尾即可纠偏。本合约落地 P2：223 的单一队列在 core 的
请求组装点（204 LSP 注入同族位置）被排水，排队 prompt 行作为 user 消息尾部
追加进当前回合；命令行与回合尾排水链（223 语义）原样保留为无工具边界回合的
到达路径。

## 已定决策

- 注入事件复用 `EventKind::UserPrompt`：排队行进入当前回合与回合首提交同词汇
  （TUI 用户消息块、会话 JSONL、resume 重建、audit/redaction 面全部既有），
  steering 事实由事件携带的 turn_id 与 seq 位置可导出；零 wire schema、零
  EventKind 词表、零会话版本变化。044 的 `EventKind::Steer`（程序化
  `[system instruction]` 控制面）不复用
  <!-- 修订 2026-09-30b（2cfbce1 评审 F-9 清偿）: pty 集成面同名测试更名
  test_queued_prompt_injects_at_tool_boundary_pty，本场景（core wire 面）的
  选择器回到单一证明，--code . 全仓扫描下不再两层同名互为背书 -->
- 注入点=core `drive_turn` 请求循环头、自第二次迭代起：迭代 1 是回合首请求
  （无工具结果可依据），迭代 2+ 的上一迭代刚落了工具结果——与 CC 快照点同形，
  也与 204 LSP 注入同位同族（emit_tail_injection 单源）；每请求至多排空一次，
  provider 重试与溢出恢复不再入循环头（drain-once，重试字节稳定）
- 队列单一来源不破：`QueuedPrompts` 内部收敛为共享句柄（Arc + 锁），TUI 的
  Model 与 core 注入源闭包持同一句柄；入队/预览/回填/回合尾排水/回合中注入
  全部经同一队列，无第二数据源
  <!-- 修订 2026-09-30c（2cfbce1+b4cdf1b 评审 F-12 清偿）: 类型宿主自
  shadow-tui/render 迁 shadow-core/src/tools/queued_prompts.rs（与注入源槽
  同域）——224 后该类型是跨 crate steering 单源，宿主在渲染层 crate 意味着
  后续 serve/rpc steer 接线须依赖渲染栈或再造第二队列；shadow-tui 新增对
  shadow-core 的依赖边（表现层→领域层，与 sdk/server 同向），TUI 只读该
  队列渲染预览，决策面不变 -->

- 可注入判定复用 `route_submit`：仅 `SubmitRoute::Prompt` 行进入回合；斜杠命令、
  `!` bang、`exit` 等 Quit 词不注入，保持 223 回合尾排水链的路由语义
  （与 CC isSlashCommand「排队命令路由、不作为文本发模型」同纪律）
- 注入为纯尾部追加：既有消息序列逐字节不变，注入行以 user 角色 push 至消息尾
  （缓存前缀纪律）；hook 面天然为零（user_prompt_submit 挂点由 submit_prompt
  独享置位，注入路径不置位）
  <!-- 修订 2026-09-30b（2cfbce1 评审 F-1 清偿）: 「hook 面天然为零」由发射面
  执法——注入族的尾带发射走无 hook 派发面（bus/mirror/events 三面同序，不进
  dispatch_hooks），163 的 user_prompt_submit 面仍由 submit_prompt 的 pending
  通道独享、回合头恰跑一次。首实现把注入的 UserPrompt 事件推进了 emit anchor
  （hook_face_for 对该词汇有面），配置的钩子对每条注入行真跑且 prompt 形
  ContextInjected verdict 被弃——本修订使实现与既定语义一致
  （2026-09-30c 评审 F-1 清偿: 发射仪式单源化——emit_event 的 push 体委托
  无 hook 面 emit_event_unhooked（bus 先行、push 先于 dispatch、无 hook
  路径零 kind/turn-id 克隆的零开销形状全部保留），同文件三份逐字复制的
  发射仪式收敛为单主体） -->
- 注入源经 ToolContext 具名槽接线、按回合在 drive_turn 入口刷新：闭包在
  drive_turn 入口由 CLI 安装（捕获共享队列句柄与会话句柄），子代理上下文
  field-by-field 构建永不接收该字段（与 204 lsp_diagnostics 同族结构性门）
  <!-- 修订 2026-09-30c（评审 F-11 清偿）: 访问面收敛——pub 字段 + 槽原语
  get/set + 构造期 with_queued_prompt_source builder 三层并存退役为两层:
  运行期 repoint 直走 slot.set，一行转发包装（set_queued_prompt_source /
  queued_prompt_source）删除 -->

- 注入行在消费点入史：注入即提交被受理（196 写时机语义的延伸），与回合尾
  排水链的 history::record 同点同形；会话 id 烘焙于回合入口（回合内不变）
  <!-- 修订 2026-09-30b（2cfbce1 评审 F-2/F-3 清偿）: 「同点同形」补全两步——
  召回快照失效（history_nav 复位 + entries 会话标清空）由回合尾收束臂统一补做
  （196 三点单源助手，注入行 Up 可召回）；注入行同步武装 160 prose 门
  （note_user_prompt，消费点 fire-and-forget），recall prefetch 仍为回合入口
  独有时点（回合中注入的行无本回合召回可预热）
  （2026-09-30c 评审 F-4/F-5 清偿: 消费点两个 I/O 副作用——history::record
  曾同步内联在 core 请求组装热路径（阻塞 flock + 全量读），note 曾 spawn 但
  JoinHandle 丢失使 /quit 丢写——两者收敛为单任务 spawn，句柄入 TUI 侧
  memory-arms 台账，退出排水面 join 兜底；热路径零阻塞 I/O，退出不丢写，
  会话内 fire-and-forget 语义不变） -->
- 消费即出队：被注入的行离开队列，排队预览计数随之归零；未被注入的行
  （命令行及其后行）留在队列
- Esc 中断（197）不追回已注入行：已注入行是回合会话内容（已持久化），仅
  剩余队列按 223 回填输入栏
- 回合尾排水链保持 223 语义不动：无工具边界的回合（含纯文本回答回合）仍以
  排水链逐条开回合；排水链是注入不可达时的到达路径
- 渲染零新带区：注入行按既有 UserPrompt 面孔渲染为时间线用户消息块，排队
  预览行按既有 223 十区带栈归零；无新 Constraint、无新 chrome
  <!-- lint-ack: decision-coverage — 零新增面声明无独立可测行为，其可测面由场景 11 的时间线与预览断言钉定 -->

## 边界

### 允许修改
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/tools/**
- crates/shadow-core/src/subagent/tests.rs（「子代理上下文无注入源」场景的宿主测试文件）
- crates/shadow-mcp/tests/transports.rs（ToolContext 新增 pub 字段令字面构造强制连带；2026-09-30 评审 F-8 补列，204 当轮同因连带过；2026-09-30c 评审 F-3 清偿改走 with_permission builder，字面构造退役）
- crates/shadow-tui/src/**
- crates/shadow-tui/Cargo.toml（依赖面新增 shadow-core：队列类型宿主迁 core，2026-09-30c 评审 F-12）
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/history.rs
- crates/shadow-cli/tests/**
- specs/shadow-224-tui-queued-steering-injection.spec.md
- specs/shadow-223-tui-queued-input.spec.md（修订注）
- specs/shadow-196-tui-prompt-history.spec.md（修订注；2026-09-30c 评审 F-10 增回合尾收束臂场景）
- specs/shadow-002-core-loop.spec.md（修订注）

### 禁止做
- 不改 197 的「运行中 Esc=中断」语义
- 不改 223 回合尾排水链的语义与代码形状（其为 fallback 到达路径）
  <!-- 修订 2026-09-30c（评审 F-6 清偿）: 条款绑定的是语义——FIFO 路由、
  排空至尽、到达路径次序不变；形状级单源化换装（2026-09-30b 已把排水链内
  召回失效两行换装 invalidate_history_recall 助手，语义逐字节保持）由本注
  与 223/196 修订注共同授权，后续同类换装随修订注入约 -->
- 不动 wire schema、EventKind 词表、会话 JSONL 形状、会话版本常量
- 不引入队列优先级分级或 one-at-a-time 模式
- 子代理上下文不得获得注入源字段
- 注入不得改写、重排或删除任何既有消息（纯尾部追加）
- 不写占位/mock 代码

## 排除范围

- SDK / rpc / serve 的 steer 接线（core 注入源是通用缝，宿主后续可接；这些
  面不装注入源即天然零行为变化）
- 队列优先级分级（CC now/next/later）与 pi one-at-a-time 模式
- 注入前审批/确认 UI（CC attachment 确认面）
- 队列跨 resume 存续（223 既有排除面延续）
- 044 程序化 steer 控制面的任何改动

## 完成条件

场景: 回合中工具边界注入当前回合（critical）
  标签: critical
  测试:
    过滤: test_queued_prompt_injects_at_tool_boundary
    层级: 单元
  假设 回合首请求返回工具调用、第二请求组装前队列已有排队行 "steer now"
  当 第二请求组装
  那么 第二请求的消息序列含 "steer now" 的 user 消息且位于工具结果之后
  并且 队列归零

场景: 注入以 UserPrompt 事件恰好入流一次
  测试:
    过滤: test_queued_prompt_drains_once_as_user_prompt
    层级: 单元
  假设 队列有一行且回合经历一次工具边界
  当 回合完成
  那么 事件流恰含一条该行的 UserPrompt 事件且 turn_id 为当前回合
  并且 后续请求组装不再重复注入

场景: 首请求不含注入
  测试:
    过滤: test_queued_prompt_skips_first_request
    层级: 单元
  假设 回合启动时队列已有排队行
  当 回合首请求组装
  那么 首请求的消息序列不含该排队行

场景: 注入为纯尾部追加
  测试:
    过滤: test_queued_prompt_injection_appends_tail_only
    层级: 单元
  假设 注入前消息序列为已知长度
  当 注入一行
  那么 消息序列仅在尾部新增恰一条 user 消息且既有消息逐字节不变

场景: 命令行截断注入
  测试:
    过滤: test_drain_while_stops_at_command_line
    层级: 单元
  假设 队列依次为 "fix it"、"/status"、"more"
  当 注入源排水
  那么 仅 "fix it" 被取出且 "/status"、"more" 留在队列保持 FIFO

场景: 斜杠命令行不注入留待回合尾路由
  测试:
    过滤: test_queued_command_not_injected_mid_turn
    层级: 集成
  假设 回合首请求返回工具调用且队列已有 "/status"
  当 第二请求组装
  那么 第二请求不含 "/status" 且该行留待回合尾按命令路由

场景: 空队列注入为空操作
  测试:
    过滤: test_queued_prompt_source_empty_queue_noop
    层级: 单元
  假设 队列为空
  当 注入源被排水
  那么 返回空且消息序列不变且零事件

场景: 子代理上下文无注入源
  测试:
    过滤: test_queued_prompt_source_absent_in_subagent_contexts
    层级: 单元
  假设 主上下文已安装注入源
  当 子代理上下文构建
  那么 子代理上下文的注入源为空

场景: 注入源装自模型队列（结构守卫）
  测试:
    过滤: test_queued_prompt_source_wired_from_model_queue
    层级: 单元
  假设 interactive 的回合驱动源码
  当 结构扫描
  那么 注入源闭包从 Model 的共享队列句柄排水而非自建容器

场景: 注入行按消费点入史
  测试:
    过滤: test_injected_prompt_recorded_in_history
    层级: 集成
  假设 回合中排队行 "steer now" 在工具边界被注入
  当 注入完成
  那么 history.jsonl 恰含一条 "steer now" 记录且不随回合尾排水重复

场景: 注入行上时间线且队列预览归零
  测试:
    过滤: test_injected_prompt_renders_and_queue_empties
    层级: 集成
  假设 回合中排队行已在工具边界注入
  当 渲染回合中的帧
  那么 注入行以用户消息块出现在时间线且排队预览行消失

场景: 中断不追回已注入行且回填剩余队列
  测试:
    过滤: test_interrupt_after_injection_preserves_injected_and_restores_rest
    层级: 集成
  假设 队列 "/status" 与 "steer now" 中仅 "steer now" 已被注入
  当 按 Esc 中断回合
  那么 输入栏回填 "/status" 且会话中 "steer now" 的 user 消息留存

场景: 无工具边界回合尾排水不变（223 回归）
  测试:
    过滤: test_queued_prompt_autosubmits_after_turn
    层级: 集成
  假设 运行中已入队一行且回合无工具相位
  当 运行回合完成
  那么 该行作为下一回合发出（223 语义）

场景: 多行无工具边界回合 FIFO 逐条开回合（223 回归）
  测试:
    过滤: test_multiple_queued_prompts_drain_fifo
    层级: 集成
  假设 运行中依次入队两行且回合无工具相位
  当 回合完成且两行相继排水
  那么 先后开启两个回合

场景: 回合失败剩余队列回填不注入
  测试:
    过滤: test_turn_failure_restores_queue_without_injection
    层级: 集成
  假设 回合首请求即失败（provider 错误）且队列已有排队行
  当 失败回合收尾
  那么 排队行不被注入且回填输入栏（223 失败面语义）
