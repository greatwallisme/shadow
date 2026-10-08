spec: task
name: "shadow-178-m5-clear-session"
inherits: project
tags: [m4, tui, session, slash-command, done]
depends: [shadow-003-session-persistence, shadow-005-cache-discipline, shadow-062-m1r6-cache-flags-wiring, shadow-066-m1r7-compaction-fork-wiring]
estimate: 1d
satisfies: [REQ-SHADOW-008]
---
## 意图

补齐 `/clear` 斜杠命令（claude-code 同款，用户 2026-09-01 定夺）：清空活会话上下文 +
折叠 TUI 时间线，并在有 SessionStore 时把活跃指针切到 fork-at-zero 新会话文件——
旧文件一字不动、仍可 `--resume` 出清空前完整历史。/clear 是被多处引用却从未落地的
幽灵命令：005 钉了 latch「/clear 与 /compact 时重置」（[178 修订 2026-09-12 随 190] 005 已原地修订为
「/clear 重置、/compact 保留不清」——此处为起草时 005 原文引述，/clear 重置语义不变）、062 钉了
`end_session_compact(clear_latches=true)` 即 /clear 语义、`ContextManager::reset_latches`
doc 以它为前提，而 066 排除范围误指「014/050/062 覆盖」——三者实际均无 /clear 场景。
本合约收编该命令。

## 已定决策

- 命令族：`/clear`，别名 `/reset`、`/new`（claude-code parity：无独立 /new 命令，
  二者皆 alias）；词边界匹配（`/clearxyz` 不劫持，落泛型 slash 臂）
<!-- lint-ack: decision-coverage — 协议零扩展是不作为决策（不新增事件 variant）；「无 clear 标记事件写入旧文件」断言由 test_clear_command_resets_agent_and_forks_fresh_session / test_fork_at_zero_empty_prefix_and_seq_from_one 承载 -->
- 会话文件形态（用户定夺「CC 同款开新文件」）：`store.fork(sid, model, Some(0))`——
  child 继承零条父事件、seq 从 1 起、无任何 clear 标记事件写入旧文件；
  旧文件与父链原样保留可独立 resume；fork header 的 model 取自 loop 自身
  provider（单源，非硬编码名，shadow-144 纪律）
- core 语义：`AgentLoop::clear_session()` = 清空 MessageStore + `request_cache = None`
  + `rebuild_head_len = None` + `end_session_compact(true)`（clear_latches=true 即
  005/062 早已定义的 /clear 语义：latch 重置 + lazy 注入集合清空 + post-compact 标记）
  + turn/compact 计数归零 + usage 锚点清除（[178 修订 2026-09-23] ctx 快照重发不得
  锚在清空前的用量上，否则 footer ctx% 钉死到下一回合首个 usage 帧才跳水——与压缩
  路径既有规则同形）+ `publish_ctx_snapshot()`
- core 换脸规则（[178 修订 2026-09-23 评审]）：会话置换即丢弃会话派生面——
  `restore_messages` 是 /resume 中途切换（192）与 /rewind 会话臂（193）共用的
  换脸通道，落点是**替换**而非追加：store 重建 + `collapse_store` 清空（陈旧跨度是
  旧会话的 store 下标，contract 200）+ `request_cache`/`rebuild_head_len` 复位 +
  usage 锚点清除 + `publish_ctx_snapshot()`；全新 loop（boot resume、memory/dream
  child loop）各丢弃项均为 no-op
- 协议零扩展：不新增事件 variant（173 词汇表红线继续成立）；/clear 的可见反馈是
  CLI 层 timeline notice（与 /dream、/remember 同形态），不产生任何协议事件
- TUI 形态：`Model::clear_timeline()`（块流/文本归档/pending 流缓冲清空、scroll 复位、
  follow 重挂、高度缓存失效；折叠本身不动任何计数器）+ `Model::reset_session_counters()`
  （turn 计数与 usage 流量归零——清空会话=新会话，claude-code 清 session metadata 对齐）；
  /compact 折叠 + `reset_usage_flow()` 只归零 usage 流量（[178 修订 2026-09-23]
  用户定夺：compact 后输入输出归零重来，ctx% 保持真实压缩后水位），turn 计数保留。
  流量单源（[178 修订 2026-09-23 评审]）：footer 与 `refresh_stats` 直读 TurnUsage
  累计器（`Model::usage_flow`），`stats.tokens_in/out` 显示镜像退役——副本需在每个
  写点手工同步，漏一处即陈旧流量骑穿每次刷新
- resume 重放次序（[178 修订 2026-09-23 评审]）：`resume_into_session` 的计数复位
  先于事件重放——载入流自带目标会话的 TurnStarted/TurnUsage 行（provider truth，
  contract 150），重放重建 turn 计数与 ↑↓ 流量；复位落在重放之后会正好抹掉刚重建
  的总量，落在重放之前则旧会话流量不泄漏（目标会话无 usage 行时归零属诚实显示）
- 无 store 场景（rpc 等）：仅清内存上下文，不产生会话文件副作用
- 失败语义：fork 失败时指针保持旧会话、显式 error notice（「Error clearing context:」），
  绝无半切换状态（073 纪律）

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs（clear_session 入口）
- crates/shadow-core/src/agent/events.rs（restore_messages 换脸复位）
- crates/shadow-cli/src/interactive.rs（路由 + 执行臂 + run_clear_command）
- crates/shadow-tui/src/render/mod.rs（clear_timeline / reset_session_counters /
  usage_flow / Activity.compacting 相位）
- crates/shadow-contract/src/migration.rs、versioning.rs（v7 session 迁移步骤与
  changelog 注册——随 027 修订的 summary 字段同批落地）

### 禁止做
- 不引入与内建命令冲突的顶层命令名（/clear、/reset、/new 三个名均未被占用，已核）
- 不绕过权限模型执行命令体（/clear 不触发任何工具、不发起任何 provider 请求）
- 不引入平台特定逻辑（三平台同源：纯内存操作 + 既有跨平台 store API）
- 不改 SessionStore 语义与 resume 规则（fork_at=0 是既有 fork API 的既有语义组合）
- 不向旧会话文件写入任何 clear 标记或截断事件
- 不新增 protocol 事件词汇表

## 完成条件

### Rule: clear-command — /clear 全套语义

场景: /clear 后新提交落全新会话文件且 seq 从 1 起（critical）
  标签: critical
  测试:
    过滤: test_clear_command_resets_agent_and_forks_fresh_session
    层级: 单元
  假设 一个含历史事件的活跃会话
  当 执行 /clear（有 store）
  那么 活跃指针切到新 child 会话、活会话消息清空、父文件原样可 resume、
  child 文件零事件（首个提交后 seq=1）

场景: /clear 后旧会话仍可独立 resume（critical）
  标签: critical
  测试:
    过滤: test_fork_at_zero_empty_prefix_and_seq_from_one
    层级: 单元
  假设 fork_at=0 的 child 已建立并 append own 事件
  当 resume(child) 与 resume(parent)
  那么 child 事件流零父前缀、seq 从 1 起；parent 事件流完整未动

场景: /clear 路由含别名与词边界
  测试:
    过滤: test_clear_routes_with_aliases
    层级: 单元
  假设 命令族 /clear + /reset + /new
  当 提交三者或前缀形似串（/clearnow、/newest）
  那么 三者路由 Clear，形似串落泛型 slash 臂

场景: core 清空后上下文归零且后续回合正常
  测试:
    过滤: test_clear_session_then_turn_runs_fresh
    层级: 单元
  假设 AgentLoop 有在途对话
  当 clear_session 后 inject 并 run_turn
  那么 provider 请求不含任何清空前内容，ctx 快照归零

场景: TUI 折叠与计数分治
  测试:
    过滤: test_clear_timeline_and_reset_counters
    层级: 单元

场景: /clear fork 失败指针保持且会话不清空
  测试:
    过滤: test_clear_fork_failure_keeps_pointer_and_reports
    层级: 单元
    替身: store seam（fork 未知会话 id）
  假设 活动指针指向 store 未知的会话（在 fork seam 注入失败）
  当 执行 /clear 路径
  那么 返回命名 fork 失败的 Err 且指针保持旧会话不变
  并且 活动会话不被清空（调用方将错误渲染为 Error clearing context notice）
<!-- lint-ack: external-io-error-strength — fork 失败经 store seam 注入（未知会话 id 即磁盘失败触发的同一 Err 臂），073 纪律钉的是指针与清空次序而非 I/O 本身，无真实磁盘注入必要 -->
<!-- lint-ack: verification-metadata-suggestion — 层级/替身已声明（store seam 单元面），matcher 未识别中文元数据键 -->
    层级: 单元
  假设 Model 有块流、归档与累计计数
  当 /compact 路径调 clear_timeline、/clear 路径再调 reset_session_counters
  那么 折叠清块流与归档且高度缓存失效；turn 计数与 usage 流量仅被 /clear 归零

场景: /compact 后 usage 流量归零而 ctx 保持真实水位（178 修订 2026-09-23）
  测试:
    过滤: test_reset_usage_flow_zeroes_accumulator
    层级: 单元
  假设 Model 带有累计 usage 流量
  当 /compact 臂调 reset_usage_flow
  那么 流量累计器归零且 turn 计数保留（ctx% 由压缩路径的重锚与快照重发保持真实水位）

场景: 清空后 ctx 快照不锚在清空前的用量上（178 修订 2026-09-23）
  测试:
    过滤: test_clear_session_resets_conversation_state
    层级: 单元
  假设 AgentLoop 带有上一回合遗留的 usage 锚点与在途对话
  当 clear_session 复位
  那么 usage 锚点一并清除、ctx 快照归零、turn 计数重启

场景: 换脸装入新会话替换旧对话且清锚（178 修订 2026-09-23 评审）
  测试:
    过滤: test_restore_messages_replaces_conversation_and_drops_anchor
    层级: 单元
  假设 活跃 loop 带有旧会话消息与遗留 usage 锚点
  当 restore_messages 装入另一会话的历史
  那么 装入的历史替换旧对话而非追加、usage 锚点随被置换的对话清除、
  ctx 快照按新会话自行计量

场景: resume 切换重放重建计数器（178 修订 2026-09-23 评审）
  测试:
    过滤: test_resume_switch_replays_usage_into_counters
    层级: 单元
  假设 目标会话文件带有持久化 TurnUsage 行、模型带有上一会话流量
  当 resume_into_session 切换会话
  那么 计数复位先于重放执行、重放后 ↑↓ 流量为目标会话重放总量而非零或旧值

## 排除范围

- /compact 自定义指令、LLM 摘要生成器、摘要落盘（027 修订覆盖）
- auto-compact / 阈值触发语义（173 红线；本合约只做手动入口）
- SessionStart hooks 重注入（shadow 无该 hook 面；latch/lazy 重置已覆盖等价语义）
- rpc 模式的 agent.clear JSON-RPC 方法（后续按需另立）
