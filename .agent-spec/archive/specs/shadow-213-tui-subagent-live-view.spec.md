spec: task
name: "subagent 运行详情实时查看面：Ctrl-R 聚焦视图，进程内事件流全量可见"
inherits: project
tags: [tui, subagent, overlay, view, feature, done]
depends: []
estimate: 1d
---

## 意图

subagent 运行时 TUI 只有一行折叠摘要（最近工具名 + tokens），用户看不到该子代理
在干什么、遇到了什么问题——尽管 187 live forwarding 已把子代理全量事件（文本、
工具调用、工具结果、错误）实时推进 TUI 进程，渲染层却只折叠一行、其余丢弃。
本合约建立实时查看面：Ctrl-R 从任务卡打开聚焦视图，完整显示该子代理的实时事件流；
数据源为进程内已到达事件，零 core / 协议 / 日志写面改动。

## 已定决策

- 形态=仅`实时`视图 [2026-09-19 用户定夺]：数据生命周期=本进程存活期，进程退出即失；
  不做后验查看器，211 日志族保持只写不读（重开保留与空态两场景证）
- 入口=Ctrl-R [2026-09-19 用户定夺]：最新 task 卡的最近子代理行一步直达；
  无 task 卡或该卡无子代理行时 Ctrl-R 为无操作（不 panic、时间线不变）
- 数据源=`日志`为主、进程内为辅 [2026-09-19 用户定夺+同日评审修订]：视图打开时从
  211 运行日志全量装载；进程内事件流只补实时增量。修订原因：重任务（审核类）产生
  事件洪水，TUI 消费端 lag 重同步（`live view lagged`，复刻实证 2358 事件被丢弃）
  使纯进程内缓冲天然残缺；211 日志由 core 生产端直写、不经过消费通道，永不丢事件
- 读面 format id 校验（2026-09-22 评审修订）：`read_run_log` 的头行除解析外必须
  自声明 `SUBAGENT_LOG_FORMAT_ID`——「子日志永不被当 forked 会话读」的不变量由
  format id **强制执行**而非仅靠字段形状（211 模块文档的原声明由读侧兑现）；
  `version` 保持诊断标签，头形状解析错误仍是 schema 门。211 写面与既有读返回
  形态（缺文件=None、坏行跳过）零变化
- 视图=modal overlay 家族成员（`Esc` 关闭证）：纳入 editor_suspended 集合、
  draw_modal_overlays 分发、键在 key_router 之前分类（模态独占焦点）
- 视图内交互（面板家族既有语言）：Esc 或再次 Ctrl-R 关闭；↑/↓ 与 PageUp/PageDown
  滚动；Tab 在全部 task 卡的子代理行之间切换（各行按时间序拍平——并行扇出跨多卡
  全部可达，2026-09-19 评审修订）；字符键 inert
- 运行中打开（2026-09-19 评审修订）：turn 循环内视图同样独占键盘——Esc 关闭视图
  绝不漏到运行中 Esc=中断分支（否则整个回合与全部运行中子代理被取消）；
  bang-shell 循环同纪律（Esc 关视图不杀命令）
- 自动跟随（`跟随` 两场景证）：视图贴底时新事件到达自动滚至最新；
  用户手动上滚后暂停跟随，回到底部恢复
- 渲染投影：assistant 文本为正文、tool_call 含参数摘要行、tool_result 按 ok/错误
  区分（错误红）、Error 事件红字、subagent_start/stop/usage 生命周期行可见、
  TurnUsage 与 DebugTrace 不渲染（噪声面）
- 缓冲有界：每子代理环形窗口 4096 事件（常数单源定义），溢出丢最旧，内存不无界
- 关闭重开：缓冲保留，重开显示既有全部内容（`test_subagent_view_reopen_keeps_buffer`）
- 主时间线零变化（`主时间线` 证）：折叠行（apply_subagent_live_payload 面）与
  全部既有块渲染在视图开/关前后逐字节不变

## 边界

### Allowed Changes
- crates/shadow-tui/**
- crates/shadow-cli/src/interactive.rs
- crates/shadow-rollout/src/**（2026-09-19 评审修订：211 日志读面 read_run_log）
- specs/shadow-213-tui-subagent-live-view.spec.md

### 禁止做
- 不改 shadow-core / shadow-protocol（零 wire 变更）
- 不改 211 日志写面（read_run_log 只读，append_batch 分流语义逐字节不变）
- 不新增 cargo 依赖
- 不改主时间线折叠行与既有块渲染逻辑
- 不改 approval / question / mcp / status / resume / rewind 既有 overlay 行为
  （editor_suspended 集合扩展除外）
- 视图不得阻塞或丢弃父回合事件（视图纯读缓冲与日志，不参与决策）

## 排除范围

- WebUI / server 面的子代理视图
- 折叠行自身形态改造（另一渲染面）

## 完成条件

<!-- lint-ack: bdd-rule-grouping — 平铺结构与 212 等 TUI 家族合约一致，单一行为面无需 capability 提升 -->

场景: Ctrl-R 打开视图显示缓冲全量（critical）
  标签: critical
  测试:
    过滤: test_subagent_view_opens_with_buffered_events
    层级: 单元
  假设 最新 task 卡的子代理已缓冲文本、tool_call、tool_result 三类事件
  当 按下 Ctrl-R
  那么 视图打开且三类事件行全部可见、视图标题含 agent 名

场景: 异 format id 头读为不存在（2026-09-22 评审修订，critical）
  标签: critical
  测试:
    过滤: test_read_run_log_rejects_foreign_format_id
    层级: 单元
  假设 头行携带全部必填字段但 format 为 shadow-session
  当 read_run_log 读取
  那么 返回 None（异家族头不是子代理运行日志，format id 由读侧强制）

场景: 视图打开时新事件实时到达并自动跟随
  测试:
    过滤: test_subagent_view_live_arrival_follows_bottom
    层级: 单元
  假设 视图已打开且滚动位置在底部
  当 该子代理新事件到达
  那么 视图行数增长且自动滚动至最新行

场景: 无 task 卡时 Ctrl-R 为无操作
  测试:
    过滤: test_subagent_view_no_task_card_inert
    层级: 单元
  假设 时间线无任何 task 卡
  当 按下 Ctrl-R
  那么 视图不打开且时间线与提示词区渲染逐字节不变、不 panic

场景: task 卡无子代理行时 Ctrl-R 为无操作
  测试:
    过滤: test_subagent_view_card_without_rows_inert
    层级: 单元
  假设 最新 task 卡存在但其 subagent_rows 为空
  当 按下 Ctrl-R
  那么 视图不打开且不 panic

场景: Esc 关闭视图并恢复编辑器
  测试:
    过滤: test_subagent_view_esc_closes_and_restores_editor
    层级: 单元
  假设 视图已打开且提示词含文本
  当 按下 Esc
  那么 视图关闭、编辑器恢复绘制且提示词文本逐字节不变

场景: 视图打开时字符键不落入提示词缓冲
  测试:
    过滤: test_subagent_view_modal_focus_exclusive
    层级: 单元
  假设 视图已打开且提示词缓冲为空
  当 视图打开期间到达一个可打印字符键
  那么 提示词缓冲保持为空且视图状态不变

场景: Tab 在多子代理行间切换
  测试:
    过滤: test_subagent_view_tab_switches_rows
    层级: 单元
  假设 最新 task 卡有 2 个子代理行且各自缓冲非空
  当 在视图中按下 Tab
  那么 视图切换为另一子代理的事件流且标题随之变化

场景: 日志源装载补全 lag 丢失的工作内容
  测试:
    过滤: test_subagent_view_hydrates_from_run_log
    层级: 单元
  假设 进程内缓冲因消费端 lag 仅剩 1 条
  当 打开视图并从 211 运行日志装载
  那么 事件流完整重建且空日志不清空既有缓冲

场景: 并行扇出多卡子代理全部可达
  测试:
    过滤: test_subagent_view_flattens_all_task_cards
    层级: 单元
  假设 两张 task 卡各有 1 个子代理行
  当 Ctrl-R 打开视图
  那么 行数为 2 且选中最新行、Tab 可达另一卡的行

场景: 运行中关闭键绝不漏到中断分支
  测试:
    过滤: test_subagent_view_close_key_never_reaches_router_interrupt
    层级: 单元
  假设 回合运行中且视图已打开
  当 按下 Esc
  那么 键分类为关闭视图而非中断（运行中中断会取消全部子代理）

场景: 手动上滚暂停自动跟随
  测试:
    过滤: test_subagent_view_scroll_up_pauses_follow
    层级: 单元
  假设 视图已打开且用户向上滚动离开底部
  当 该子代理新事件到达
  那么 滚动位置保持不变（不强制拉底）

场景: 回到底部恢复自动跟随
  测试:
    过滤: test_subagent_view_bottom_resumes_follow
    层级: 单元
  假设 跟随已因上滚暂停
  当 滚动回到底部后新事件到达
  那么 自动滚动至最新行恢复

场景: 缓冲超限丢弃最旧
  测试:
    过滤: test_subagent_view_buffer_bounded
    层级: 单元
  假设 单子代理缓冲上限为 4096 事件
  当 灌入 5000 个事件后打开视图
  那么 视图仅呈现最近 4096 个事件且渲染不 panic

场景: Error 事件红字可见
  测试:
    过滤: test_subagent_view_error_event_rendered_red
    层级: 单元
  假设 缓冲含一条 Error 事件
  当 视图渲染
  那么 该事件行可见且前景色为红色

场景: 工具结果错误行可见
  测试:
    过滤: test_subagent_view_tool_result_error_visible
    层级: 单元
  假设 缓冲含一条 is_error 的 tool_result
  当 视图渲染
  那么 该行带错误标记且区别于 ok 行

场景: 关闭重开缓冲保留
  测试:
    过滤: test_subagent_view_reopen_keeps_buffer
    层级: 单元
  假设 视图曾显示 10 条事件后关闭
  当 再次 Ctrl-R 打开
  那么 10 条事件行全部仍在

场景: 无缓冲行打开视图显示空态
  测试:
    过滤: test_subagent_view_empty_buffer_degraded_face
    层级: 单元
  假设 子代理行存在但本进程内无其缓冲（resume 后旧行）
  当 Ctrl-R 打开该行视图
  那么 显示空态提示行且不 panic、不读文件

场景: 视图开合不改变主时间线
  测试:
    过滤: test_subagent_view_timeline_unchanged
    层级: 单元
  假设 固定事件流已渲染主时间线
  当 打开再关闭视图
  那么 主时间线拼接文本与开视图前逐字节一致

场景: 审批弹窗盖在实时视图之上
  测试:
    过滤: test_approval_dialog_paints_over_the_live_view
    层级: 单元
  假设 视图打开中、子代理触发父 gate 权限询问
  当 询问弹窗与视图同帧堆叠渲染
  那么 弹窗与选项文本可见（视图沉底），与键分发序（dialog 先）一致

场景: 日志装载合并不吞未持久化尾部
  测试:
    过滤: test_hydrate_merge_keeps_the_unpersisted_tail
    层级: 单元
  假设 缓冲含已落地闭合 run 与尚未持久化的开放文本尾部
  当 用运行日志装载该子代理流
  那么 日志块去重落地、开放尾部保留且无任何行双写

场景: 长行折行渲染且跟随抵达真实底部
  测试:
    过滤: test_long_lines_wrap_and_follow_reaches_the_true_bottom
    层级: 单元
  假设 视图含超宽文本行、跟随模式开启
  当 视图渲染
  那么 长行按时间线同一 WordWrapper 折行、折行尾部在跟随态可见

场景: 合并文本块字节有界
  测试:
    过滤: test_merged_text_block_is_byte_bounded
    层级: 单元
  假设 纯文本流持续灌入单块合并
  当 单块达到 64 KiB 合并上限
  那么 合并断开新起一块，任何块都不超上限

场景: resync 丢弃已落地前缀并重锚 next_seq
  测试:
    过滤: test_flusher_resync_drops_landed_prefix_and_reanchors_next_seq
    层级: 单元
  假设 mid-turn 已落地 seq 1..=4 后广播 Lagged，生产端镜像含全回合
  当 flusher 以镜像重基线
  那么 pending 只含 seq>cursor、后续活事件被连续接受且不重写已落地行

场景: 视图键分发单源消费
  测试:
    过滤: test_dispatch_subagent_view_key_consumes_exclusively
    层级: 单元
  假设 同一分发帮助函数被 idle/bang/turn 三个循环共享
  当 视图开/合两态下分发各类按键
  那么 开态全消费（分类键驱动、其余吞掉）、合态零消费模型不动
<!-- lint-ack: error-path — 无操作面（3/4）、模态焦点（6）、暂停跟随（8）、缓冲有界（10）、错误面（11/12）、空态退化（14）、主时间线不变（15）、堆叠/装载/折行/合并/resync/单源（16-21）即本合约异常路径主体，对 2 个 happy path 已失衡于异常侧 -->
