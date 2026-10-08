spec: task
name: "shadow-229-hooks-event-faces-continuation"
inherits: project
tags: [hooks, event-faces, continuation, review-fix, decision-matrix, done]
depends: [shadow-013-hooks-system, shadow-079-m2-hooks-decision-semantics, shadow-184-hooks-robustness-observability, shadow-228-hot-reload-wiring]
estimate: 3d
---

## 意图

兑现 hooks 事件面的 PRD 承诺缺口（2026-10-02 审查核实：16 声明/12 可达，四个 v1 事件
无触发面，stop 无 continuation 阻断，post_tool_use 无 feedback）。本约把八个真实
触发面接上生产锚点（session_end / user_prompt_expansion / pre_compact / post_tool_batch /
notification / task_created / task_completed / file_changed），把决策语义演进到 CC 对齐
（stop/subagent_stop 可阻断回合完成并注入 continuation、带连续帽；post_tool_use 可附加
feedback），并归真 PRD §6.9 的陈旧注记。`/cd` 原语与 `cwd_changed` 另立合约 230。

## 已定决策

- **`HookEvent` 词汇表 16→21**：新增 `post_tool_batch` / `notification` / `task_created` /
  `task_completed` / `file_changed` 五变体（as_str 蛇形、`all()` 全表）；`SessionEnd` /
  `UserPromptExpansion` / `PreCompact` 三个既有变体接入真实触发面，不再是"声明无面"。
- **三分区演进 19+2+0**：`reachable_events` 12→19（增 `UserPromptExpansion`/`PreCompact`/
  `PostToolBatch`/`Notification`/`TaskCreated`/`TaskCompleted`/`FileChanged`）；
  `externally_produced_events`=[`ConfigChange`, `SessionEnd`]（后者由宿主退出漏斗生产，
  与 ConfigChange 同模式）；不可达集=∅。core `HookFace` 同步 19 面；core 三分区守卫与
  shadow-config `hooks_unreachable_events` 派生面（自动=∅，拒配清单退役）同车演进。
- **决策矩阵 CC 对齐**：`allowed_decisions` 表中 `stop`/`subagent_stop` 获 `can_block=true`
  （continuation 语义，不可 rewrite）；`post_tool_use` 获新杠杆 `can_feedback=true`
  （`DecisionSet` 增第四字段，默认 false；不可 block/rewrite）。079 的「stop 恒 continue」
  被本约推翻（2026-10-02 用户定夺 CC 对齐+连续帽）。
- **`HookDecision::Feedback(String)` 新变体**：`post_tool_use` 公告
  `{"decision":"block","reason":X}` 解析为 Feedback(X)（CC additionalContext 语义——
  工具已执行，block 只是"把 reason 作为反馈附加给模型"，非否决）；无 `can_feedback`
  杠杆的事件其 block 公告仍按 Ran 记录（079 原语义）。PRD §6.9.4「可改写模型可见的
  工具输出」措辞归真为「可附加 feedback（additionalContext）」。
- **stop continuation 环路**：awaited stop 臂（184 F1 形状）消费 verdict；blocked+reason
  → 回合不完成，reason 经 `sanitize_trusted_content`+reminder wrap 后注入为续跑指令
  （复用 `HookContextInjected` 事件面，零 wire 变化），同回合发起下一次模型请求；
  连续帽 `STOP_CONTINUATION_CAP=5`——同回合内第 6 次阻断不再注入、放行完成并出警告行；
  计数每回合归零；`suppress_stop_hooks`（198 上下文恢复耗尽）继续抑制 stop 面含阻断。
- **subagent_stop continuation**：blocked+reason → reason 作为 feedback 注入父回合
  （子代理已终结不复活；父可据此重新委派）。子代理自身的续跑由其内部 `stop` 面承担
  （子 loop 与父共用同一 stop 锚机制）。
- **post_tool_use feedback 通道**：`PostToolUse` 面从 background 升级为 awaited（184 F1
  同形状）；Feedback(X) 的 X 经 033 清洗后以 reminder wrap 附加到该工具结果的模型可见
  文本尾部（不替换原文）；hooks 未装时零开销旁路不变。
- **七个 core 内 fire 点**：`PreCompact`=`compact_for_turn` 与 `manual_compaction_round`
  入口（awaited，message=触发因）；`PostToolBatch`=`execute_tool_calls` 批尾恰一次
  （批内 ≥1 调用，message=逗号 join 工具名；空批不 fire）；`Notification`=审批 ask 点
  （PermissionRequest 流转处，等待操作者输入时 fire 恰一次）；`TaskCreated`=`TaskCreate`
  builtin 成功臂；`TaskCompleted`=`TaskUpdate` builtin 成功臂且 status=completed
  （非 completed 的 TaskUpdate 不 fire）；`FileChanged`=`changed_files_before_request`
  扫描出的每个变更文件后 fire（message=path）；`UserPromptExpansion`=新入口
  `submit_expanded_prompt` 武装旗标，回合头恰一次、先于 `user_prompt_submit` 面
  （message=展开后最终 prompt；普通提交不 fire）。
- **`SessionEnd` 宿主生产三 fire 点**：interactive 退出漏斗、run 干净退出、serve 关停
  收口，各经 `build_hook_runner` 单源构建的 runner 直 fire（externally-produced 模式，
  awaited，帽内不阻塞退出；失败不阻塞退出）；rpc 零会话零 fire（065）。
- **`session_end` 不改 192 纪律**：`SessionClosed` 事件保持 host-written list-face
  （无 hook face）；run 模式不补发 `SessionClosed` 事件；hook 面与事件发射面解耦。
- **PRD §6.9 归真**：`config_change` 注记改为「228 已建生产者（reload 应用面 fire）」；
  §6.9.1 事件表状态注记 v1 面兑现与 M2+ 五事件于 229 兑现（`cwd_changed` 待 230）；
  §6.9.4 `post_tool_use` 措辞改 additionalContext feedback、`stop` 语义补 continuation
  与连续帽；§6.9.8 验收行同步。
- **2026-10-02 合约 230 修订注**：词汇表随 `cwd_changed` 演进 21→22（三分区 20+2+0，
  `/cd` 原语生产）；本约三个计数场景的选择器随词汇表换绑——
  `test_hook_event_vocabulary_is_twenty_two`、
  `test_partition_is_twenty_reachable_two_external_zero_unreachable`、
  `test_hooks_config_accepts_all_twenty_two_events`——场景正文里的 21/19 计数为
  229 时点真值，兑现断言以换绑后测试为准。
- **触达合约修订注**：`shadow-013`（事件集 21+stop 语义演进）、`shadow-079`（决策矩阵：
  stop 可阻断、post_tool_use `can_feedback`、DecisionSet 第四字段——推翻「stop 恒
  continue」）、`shadow-184`（F1 awaited stop 臂消费 verdict 演进）、`shadow-228`
  （词汇表三分守卫 19+2+0、拒配清单=∅）。
- **2026-10-02 评审清偿修订注（34 findings 批）**：subagent_stop 的 blocked feedback
  **verdict 三投递面（live relay / 回合头 drain / 批尾 drain）都消费**，注入统一延迟到
  `emit_outcome_results` 之后（tool_result 配对不被打断），父回合 feedback 计入每回合帽
  （与 `STOP_CONTINUATION_CAP` 同族、超帽出一次警告行）；post_tool_use feedback 附加落
  `HookContextInjected`（hook=`post_tool_use`）事件面——持久+审计+resume 重建，零新 wire
  变体；deny 拒绝文本（`backfill_hook_denials`）的 hook 公告 reason 过
  `sanitize_trusted_content`（033 面补齐）；decision 词表收编 CC 拼法 `block`（=`blocked`
  别名，`shadow-013` 修订注承载）；多 hook 的 Feedback 累积合并且 Block 粘滞、
  `apply_decision` 的 feedback 臂先于 `continue_on_block` 软化臂（软失败语义本身不变，
  `shadow-079` 修订注承载）；`TaskCompleted` 改按状态迁移判定（批前快照，仅
  pre!=completed 且成功臂 fire）；`announcement_diagnosis_needed_parsed` 扩 `can_feedback` 杠杆、
  未知 decision 值出诊断行、`fire_host_event` 上浮 `TimedOut`（`shadow-184` 修订注承载）；
  198 恢复压缩轮 fire `pre_compact`；`compact-<n>` turn id 单源（pre 面与 Compaction
  事件同 id）；`manual_compaction_round` 失败路径保留 pre 失败记录、返回批 seq 全批唯一；
  TUI `/compact` 入口与 rpc 同面 fire；宿主 `session_end` fire 收敛单源助手、serve
  关停/server 出口两臂同面（执行级 Failed/TimedOut 出警告行、server future 出口不漏
  fire）。新增 Rule: review-fix-229 钉新行为。

## 边界

### 允许修改
- crates/shadow-hooks/src/**（event.rs 词汇表+决策矩阵、runner.rs Feedback 变体与解析、
  lib.rs 导出、tests）
- crates/shadow-config/src/**（hooks 拒配派生面随可达集演进+测试）
- crates/shadow-core/src/agent/**（hooks.rs 面/verdict、turn.rs fire 点与 continuation、
  events.rs 提交入口、compaction.rs 入口 fire、mod.rs 守卫与测试）
- crates/shadow-core/src/tools/**（如 task 工具臂取参需要）
- crates/shadow-cli/src/**（interactive 退出漏斗/run 退出/serve 关停三 fire 点、
  mcp_prompt_expansion 改调 submit_expanded_prompt、测试）
- doc/prd.md（§6.9 归真）
- specs/shadow-013*.spec.md、specs/shadow-079*.spec.md、specs/shadow-184*.spec.md、
  specs/shadow-228*.spec.md（修订注）
- CLAUDE.md（测试计数同步）

### 禁止做
- 不改 wire schema、不增 `EventKind` 变体（v27 冻结；continuation 复用
  `HookContextInjected`）
- 不改 4 命令类（command/prompt/http/agent）枚举面
- 不建 `/cd`、`cwd_changed`、env-hook 体系、持久 shell 副作用检测（另立 230 或 roadmap）
- 不动 `SessionClosed` 事件发射面（192 host-written 纪律保持）
- 不复活 `config_change` exit 2 veto（HK-1 退役定案）
- 不改 `continue_on_block` 软失败语义与 FailedContinue/FailedAbort 失败语义
- 不引入 SQLite/向量检索/Responses API（项目红线）

## 完成条件

### Rule: event-vocabulary — 词汇表 21 与三分区

场景: 词汇表恰 23 个事件（2026-10-07 评审收口随迁：229/230/232 扩位后选择器与计数归真）
  标签: critical
  测试:
    过滤: test_hook_event_vocabulary_is_twenty_three
    层级: 单元
  假设 `HookEvent` 枚举
  当 取 `all()` 全表并逐一 `as_str`
  那么 恰 23 个变体且含 `post_tool_batch`、`notification`、`task_created`、
    `task_completed`、`file_changed` 等蛇形名

场景: 三分区 21+2+0 零重叠（2026-10-07 随迁）
  测试:
    过滤: test_partition_is_twenty_one_reachable_two_external_zero_unreachable
    层级: 单元
  假设 词汇表 23 事件
  当 取 `reachable_events` 与 `externally_produced_events` 两集
  那么 可达恰 21、外生产恰 [`ConfigChange`, `SessionEnd`]、不可达集为空且三集零重叠

场景: core 面分区与词汇表同源
  测试:
    过滤: test_hook_event_unreachable_set_matches_rejection
    层级: 单元
  假设 core `HookFace` 枚举
  当 对 21 事件做面映射分区断言
  那么 19 个可达事件各有 core 面、2 个外生产事件无 core 面、零事件漏配

### Rule: decision-matrix-continuation — stop 面可阻断

场景: stop 与 subagent_stop 获阻断杠杆（critical）
  标签: critical
  测试:
    过滤: test_allowed_decisions_stop_and_subagent_stop_can_block
    层级: 单元
  假设 `allowed_decisions` 表驱动单源
  当 查询 `stop` 与 `subagent_stop`
  那么 两事件 `can_block=true` 且 `can_rewrite=false`

场景: stop 公告 blocked 产出阻断决策（critical）
  标签: critical
  测试:
    过滤: test_stop_blocked_announcement_yields_block_decision
    层级: 单元
  假设 一个 stop hook 输出 `{"decision":"blocked"}` 占满 stdout
  当 stop 事件派发该 hook
  那么 汇总决策为 Block（079 旧语义「按 Ran 记录」随矩阵演进退役）

场景: post_tool_use 获 feedback 杠杆
  测试:
    过滤: test_allowed_decisions_post_tool_use_can_feedback
    层级: 单元
  假设 `allowed_decisions` 表
  当 查询 `post_tool_use` 与其余事件
  那么 `post_tool_use` 的 `can_feedback=true` 且不可 block/rewrite，其余事件
    `can_feedback=false`

场景: post_tool_use 公告 block+reason 解析为 Feedback
  测试:
    过滤: test_post_tool_use_block_reason_becomes_feedback_decision
    层级: 单元
  假设 一个 post_tool_use hook 输出 `{"decision":"block","reason":"check the diff"}`
  当 `post_tool_use` 事件派发该 hook
  那么 汇总决策为 `Feedback("check the diff")`

场景: 无 feedback 杠杆事件的 block 公告仍按 Ran 记录
  测试:
    过滤: test_post_tool_use_without_feedback_lever_records_ran
    层级: 单元
  假设 一个 `post_compact` hook 输出 `{"decision":"blocked"}`
  当 `post_compact` 事件派发该 hook
  那么 汇总决策为 Continue 且公告按 Ran 记录（079 原语义对无杠杆事件保持）

### Rule: config-acceptance — 配置侧全量放行

场景: 全部 23 事件可配置（2026-10-07 随迁）
  测试:
    过滤: test_hooks_config_accepts_all_twenty_three_events
    层级: 单元
  假设 shadow-config 装载器
  当 对 23 个事件逐一解析 `[hooks.<event>]` 段
  那么 零分类启动错误（`session_end`/`user_prompt_expansion`/`pre_compact` 拒配退役）

场景: 不可达集派生为空
  测试:
    过滤: test_hooks_unreachable_events_is_empty
    层级: 单元
  假设 `hooks_unreachable_events` 单源派生
  当 全 23 减可达 21 减外生产 2
  那么 返回空集

### Rule: continuation-loop — stop continuation 环路

场景: stop 阻断注入 reason 并续跑（critical）
  标签: critical
  测试:
    过滤: test_stop_continuation_injects_reason_and_continues_turn
    层级: 单元
  假设 装好 hooks 的会话，stop hook 恒输出 `{"decision":"blocked","reason":"run the tests"}`
  当 回合到达 stop 锚且帽未耗尽
  那么 回合不完成（无 `TurnCompleted`），reason 经清洗后以
    `HookContextInjected` 落会话，且同回合发起下一次模型请求（请求消息含注入文本）

场景: 连续帽到放行完成并出警告（critical）
  标签: critical
  测试:
    过滤: test_stop_continuation_cap_forces_completion_with_warning
    层级: 单元
  假设 stop hook 恒阻断
  当 同回合内连续阻断达 `STOP_CONTINUATION_CAP`（5）次后再次到达 stop 锚
  那么 第 6 次不再注入、回合照常完成且会话事件流含一次帽警告

场景: 计数每回合归零
  测试:
    过滤: test_stop_continuation_reset_each_turn
    层级: 单元
  假设 上一回合曾达连续阻断帽
  当 新回合的 stop hook 再次阻断
  那么 新回合从零计数、注入照常发生

场景: 上下文恢复耗尽抑制面继续覆盖阻断
  测试:
    过滤: test_stop_continuation_suppressed_on_context_recovery_exhaustion
    层级: 单元
  假设 `suppress_stop_hooks` 已置位（198）
  当 stop hook 恒阻断且回合到达 stop 锚
  那么 不派发、不注入、回合完成（死亡螺旋防护优先于 continuation）

场景: subagent_stop 阻断注入父回合 feedback
  测试:
    过滤: test_subagent_stop_block_injects_parent_feedback
    层级: 单元
  假设 subagent_stop hook 输出 `{"decision":"blocked","reason":"verify the output"}`
  当 子代理终结、父侧 `subagent_stop` 面派发并获阻断
  那么 reason 经清洗后注入父回合（`HookContextInjected`），子代理不复活

### Rule: post-tool-feedback — feedback 附加通道

场景: feedback 附加到工具结果（critical）
  标签: critical
  测试:
    过滤: test_post_tool_use_feedback_attaches_to_tool_result
    层级: 单元
  假设 post_tool_use hook 对某工具输出合法 Feedback 公告
  当 该工具调用完成、结果组装时
  那么 模型可见的工具结果尾部含经 033 清洗与 reminder wrap 的 feedback 文本，
    原结果正文不被替换

场景: hooks 未装时工具路径零等待
  测试:
    过滤: test_post_tool_use_zero_cost_without_hooks
    层级: 单元
  假设 未装任何 hook 的会话
  当 工具批执行
  那么 `PostToolUse` awaited 臂零派发（`is_empty` 旁路），工具路径无 hook 开销

### Rule: trigger-faces — 七个 core 内 fire 点

场景: pre_compact 在自动与手动压缩入口各 fire
  测试:
    过滤: test_pre_compact_fires_at_auto_and_manual_compaction
    层级: 单元
  假设 装 hook 记录器的会话
  当 分别触发自动压缩与手动 `manual_compaction_round`
  那么 两入口各 fire 恰一次 `pre_compact`（先于压缩体运行，message 含触发因）

场景: post_tool_batch 批尾恰一次
  测试:
    过滤: test_post_tool_batch_fires_once_per_batch_with_tool_names
    层级: 单元
  假设 单回合一个含三个工具调用的并行批
  当 批全部 resolve、下次模型请求前
  那么 `post_tool_batch` fire 恰一次且 message 含三个工具名

场景: 空批不 fire
  测试:
    过滤: test_post_tool_batch_skipped_for_empty_batch
    层级: 单元
  假设 回合无工具调用
  当 回合完成
  那么 `post_tool_batch` 零 fire

场景: notification 在审批等待点 fire
  测试:
    过滤: test_notification_fires_at_approval_request
    层级: 单元
  假设 ask 模式权限门拦下一条命令
  当 审批请求产生并挂起等待批准
  那么 `notification` fire 恰一次且 message 含审批摘要

场景: task_created 在 TaskCreate 成功臂 fire
  测试:
    过滤: test_task_created_fires_on_task_create
    层级: 单元
  假设 内建 `TaskCreate` 工具成功执行
  当 回合处理该 outcome
  那么 `task_created` fire 恰一次且 `tool_name=TaskCreate`；工具失败臂不 fire

场景: task_completed 仅在 completed 状态 fire
  测试:
    过滤: test_task_completed_fires_only_on_completed_status
    层级: 单元
  假设 内建 `TaskUpdate` 分别以 status=completed 与 status=in_progress 成功执行
  当 回合处理两个 outcome
  那么 仅 completed 臂 fire `task_completed` 恰一次，in_progress 臂零 fire

场景: file_changed 按变更文件逐个 fire
  测试:
    过滤: test_file_changed_fires_per_changed_file
    层级: 单元
  假设 台账内两个文件被外部修改
  当 请求头扫描发现变更并发 FileChangeNotice
  那么 `file_changed` fire 恰两次且每次 message 为对应路径

### Rule: expansion-face — 展开 prompt 面

场景: 展开提交先 fire expansion 再 fire submit
  测试:
    过滤: test_user_prompt_expansion_fires_before_submit_face
    层级: 单元
  假设 经 `submit_expanded_prompt` 提交一条 MCP prompt 展开文本
  当 回合头 prompt 面运行
  那么 `user_prompt_expansion` 先 fire（message=最终 prompt）、`user_prompt_submit`
    后 fire，各恰一次

场景: 普通提交不 fire expansion
  测试:
    过滤: test_user_prompt_expansion_not_fired_on_plain_submit
    层级: 单元
  假设 经 `submit_prompt` 提交普通文本
  当 回合头 prompt 面运行
  那么 `user_prompt_expansion` 零 fire、`user_prompt_submit` 恰一次

### Rule: session-end-external — 宿主生产面

场景: interactive 退出漏斗 fire session_end
  测试:
    过滤: test_session_end_fires_on_interactive_exit
    层级: 集成
  假设 装 hook 记录器的交互会话
  当 退出漏斗执行（`/quit` 路径）
  那么 `session_end` fire 恰一次且 fire 失败不阻塞退出

场景: headless run 干净退出 fire session_end
  测试:
    过滤: test_session_end_fires_on_headless_run_exit
    层级: 集成
  假设 装 hook 记录器的 run 一次性会话
  当 回合完成进程干净退出
  那么 `session_end` fire 恰一次

场景: rpc 模式零会话零 fire
  测试:
    过滤: test_session_end_not_fired_in_rpc_mode
    层级: 集成
  假设 rpc 模式（零会话 JSONL，065）
  当 EOF 关闭
  那么 `session_end` 零 fire

场景: PRD 与触达合约注记归真（critical）
  标签: critical
  测试:
    过滤: test_prd_and_contract_notes_match_229_semantics
    层级: 单元
  假设 doc/prd.md §6.9 与 `shadow-013`/`shadow-079`/`shadow-184`/`shadow-228` 四份合约
  当 文本守卫扫描归真标记
  那么 PRD 的 `config_change` 注记为「228 已建生产者」、`post_tool_use` 措辞含
    feedback、stop 语义含 continuation；四份合约各含 2026-10-02 229 修订注

### Rule: review-fix-229 — 投递面 verdict 消费与清偿修订

场景: subagent_stop feedback 经 live relay 抵达父回合
  测试:
    过滤: test_subagent_stop_feedback_via_live_relay_reaches_parent
    层级: 单元
  假设 root 会话装 blocked 的 subagent_stop hook 且 live relay 活跃（depth==1）
  当 task 工具 spawn 的子代理结束、事件走 live relay 转发
  那么 父回合仍收到含公告 reason 的 reminder 注入（`HookContextInjected` 事件，
    hook=subagent_stop）——live 面消费 verdict 而非丢弃

场景: subagent_stop 注入落在 tool_result 之后
  测试:
    过滤: test_subagent_stop_feedback_injection_lands_after_tool_results
    层级: 单元
  假设 subagent_stop hook blocked 且子代理事件走批尾 drain 面
  当 工具批收尾
  那么 注入 user 消息位于该批全部 tool_result 消息之后（provider 配对不破）

场景: subagent_stop 父回合 feedback 计帽
  测试:
    过滤: test_subagent_stop_feedback_capped_per_turn
    层级: 单元
  假设 同回合内 7 个子代理全部被 blocked
  当 父回合 feedback 注入计数达帽（5）
  那么 第 6 个起不再注入且出恰一次 cap 警告行（`HookFailed` 事件）

场景: pre_compact 面与 Compaction 事件共享 compact-<n> 且批 seq 唯一
  测试:
    过滤: test_pre_compact_shares_compaction_turn_id
    层级: 单元
  假设 装会失败的 pre_compact hook
  当 手动压缩轮运行并返回事件批
  那么 hook 失败记录与 Compaction 事件 turn_id 相同、返回批 seq 全批唯一递增

场景: 压缩体失败时 pre_compact 失败记录仍发射
  测试:
    过滤: test_manual_compact_preserves_pre_events_on_error
    层级: 单元
  假设 pre_compact hook 失败且随后的 summary 请求失败
  当 `manual_compaction_round` 返回 Err
  那么 hook 失败记录仍经锚发射（live 可观测）而非随 pre 向量丢弃

场景: TUI /compact 入口 fire pre_compact
  测试:
    过滤: test_interactive_compact_fires_pre_compact
    层级: 集成
  假设 交互会话装 pre_compact hook 记录器
  当 操作员执行 /compact
  那么 pre_compact fire 恰一次（与 rpc agent.compact 同面）

场景: deny 公告 reason 过 033 清洗
  测试:
    过滤: test_hook_denial_reason_sanitized
    层级: 单元
  假设 pre_tool_use hook 公告的 reason 携伪造闭合标签与指令文本
  当 工具被 deny、拒绝文本进入模型上下文与 wire
  那么 两处均为 `sanitize_trusted_content` 清洗后文本

场景: async 模式 cwd_changed 携 old/new 载荷
  测试:
    过滤: test_async_cwd_changed_carries_payload
    层级: 单元
  假设 cwd_changed hook 配 async 模式
  当 /cd 触发后台派发、AsyncTask 重建 HookContext
  那么 stdin JSON 含 old_cwd/new_cwd 实值且 SHADOW_OLD_CWD/SHADOW_NEW_CWD env 在位

场景: post_tool_use feedback 落 HookContextInjected 事件
  测试:
    过滤: test_post_tool_use_feedback_persisted_as_event
    层级: 单元
  假设 post_tool_use hook 公告 blocked+reason
  当 feedback 附加到该工具结果
  那么 同批发射 hook=post_tool_use 的 `HookContextInjected` 事件（会话 JSONL 可查、
    resume 重建可见）

场景: TaskCompleted 仅状态迁移时 fire
  测试:
    过滤: test_task_completed_fires_on_transition_only
    层级: 单元
  假设 任务已处 completed
  当 TaskUpdate 再次置 completed 且成功
  那么 task_completed 零 fire；对照先 in_progress 再 completed 恰 fire 一次

场景: 恢复压缩轮 fire pre_compact
  测试:
    过滤: test_recovery_compaction_fires_pre_compact
    层级: 单元
  假设 198 溢出恢复触发全量压缩轮且装 pre_compact hook
  当 恢复轮运行
  那么 pre_compact fire 恰一次（message=auto recovery）

场景: serve 关停上浮 session_end 执行失败
  测试:
    过滤: test_serve_reports_failed_session_end_hook
    层级: 集成
  假设 serve 配会失败的 session_end hook
  当 关停收口
  那么 stderr 出警告行（与 interactive/run 漏斗同面）

场景: serve server 出口臂补 fire session_end
  测试:
    过滤: test_serve_fires_session_end_on_server_exit
    层级: 集成
  假设 server future 自行完成（非信号路径）
  当 进程退出
  那么 session_end fire 恰一次（出口臂不漏）

## 排除范围

- 合约 230：`/cd` 原语（stat 校验/chdir/提示词与记忆缓存失效/watcher 重臂）+
  `cwd_changed` hook 面（old_cwd/new_cwd payload）
- CC env-hook 体系（hook 返回 watchPaths 扩充监听、env 文件注入、持久 shell 副作用
  检测）——shadow 无等价物，语义适配分歧由 230 或 roadmap 记档
- `notification` 的 idle 等待计时面（CC 60s 空闲通知——shadow 无该原语，v1 只挂审批点）
- worktree 体系（CC 的 EnterWorktree/ExitWorktree chdir 面）
