spec: task
name: "shadow-066-m1r7-compaction-fork-wiring"
inherits: project
tags: [m1, review-fix, wiring, compaction, done]
depends: [shadow-027-compaction, shadow-062-m1r6-cache-flags-wiring, shadow-003-session-persistence, shadow-014-slash-commands]
estimate: 2d
---
## 意图

处置 M1 第七轮评审发现的压缩与会话 fork 生产零接线（CONFIRMED，全仓 grep 实证）。R6（合约 062）已把
`end_session_compact` / `set_latch` / `rebuild_system_prompt` 钩子接入 `AgentLoop` API 面，但 `grep` 实证
`AgentLoop::end_session_compact`、`toolset_changed_rebuild`、`Compactor::compact`、`micro_compact`、
`SessionStore::fork`（store.rs:168）**全仓零生产调用者**（仅测试）。后果：027 压缩驱动器随二进制不可达——
没有 CLI 子命令、没有斜杠命令触发压缩；003 会话树（fork + fork 父链 resume）仅在 store 单元测试中被驱动，
resume 的 fork 父链/循环守卫生产路径永不到达；压缩后的冷缓存重热标记（062 钩子）无生产触发点。本合约接通
**显式 `/compact` 生产入口**：提供生产 SummaryGenerator、`compact_session` 压缩入口、`/compact` 斜杠命令、
以及压缩时的会话 fork 接线，使 027 + 003 + 062 机制全部生产可达。

[027 修订 2026-09-01] 生产生成器升级为 `LlmSummaryGenerator`（见 027 修订）；
`/compact` 的 fork 由「父末 seq」改为「fork_point=0」：压缩后的续写是只含压缩
边界自身事件的新 child 文件——父历史已折叠进摘要，继续继承会让 resume 重放全部
被压缩事件（压缩对重启无效的根因之一）；父文件原样保留可独立 resume。

[2026-09-29 修订] 生产生成器换装落地：027 修订承诺的 `LlmSummaryGenerator` 此前
**零生产调用方**——五个生产构造点（auto 装配父/子两处 `subagent/mod.rs`、TUI
`/compact` 臂、`/compact select`、core `manual_compaction_round`）全部接截断
生成器，属「承诺-实现半途」（tmux 实机 + 探针 + 本地 provider 请求日志三证在案，
/compact 时间窗零请求、摘要为机械 `role: text` 拼接）。本修订全点换装：经单源
生产构造 `Compactor::with_provider` / `AgentLoop::production_compactor`，截断
生成器退为测试替身与保留回退（不再出现在任何生产构造点，可达性守卫成员随之
更名）。

## 已定决策

- 生产 SummaryGenerator：把 `TruncatingGenerator`（现 `pub(crate)`，compaction/mod.rs:177）提升为 `pub`，并暴露
  `Compactor::default_truncating()`（或等价生产构造，命名可按实现调整）——不新建 027 摘要生成器
  （fork 子代理生成器属 027 演进，不在本合约）
- 新增生产压缩入口 `compact_session`（shadow-core，`AgentLoop` 方法或配套模块）：运行
  `compactor.compact(messages, file_state, session_summary_path)` → 用 `outcome.messages` 替换会话消息 →
  经 `compaction_events` 追加 `Compaction` 事件 → 调 `end_session_compact(false)` 标记下一次 run_turn 为 post-compact；
  `file_state` 与 `session_summary_path` 由调用方（CLI）按会话目录构造，无磁盘摘要时传空
- 会话 fork 接线：[027 修订 2026-09-01] `/compact` 且提供 `SessionStore` 时，
  fork 当前会话于零点（`store.fork(parent_id, model, Some(0))`）：child 继承零条
  父事件、首事件即 `Compaction` 边界、seq 从 1 起；父文件不动且可独立 resume——
  接通 003 会话树（血缘保留）同时根治「resume 重放被压缩历史」；store 语义零改动
- `/compact` 斜杠命令：shadow-commands `Builtin` 增 `Compact`，`dispatch` 路由到压缩处理；交互循环与 rpc 的命令
  入口识别 `/compact`
- 绑定测试覆盖生产可达（不再是测试专属）：命令派发、压缩结果生效、post-compact 标记、fork 链 resume、生产生成器

## 边界

### 允许修改
- crates/shadow-core/src/compaction/mod.rs（TruncatingGenerator 可见性 + 默认构造器）
- crates/shadow-core/src/agent/mod.rs（compact_session 入口）
- crates/shadow-commands/src/commands.rs（Builtin::Compact + 派发）
- crates/shadow-cli/src/interactive.rs、crates/shadow-cli/src/rpc.rs（`/compact` 命令接线）
- crates/shadow-rollout/src/store.rs（仅按需暴露既有 `fork` 的包装，不改语义）

### 禁止做
- 不实现 027 的自动触发/上下文接近阈值自动压缩（本合约只接通显式 `/compact`；自动触发留 027）
- 不改变 fork / resume / AppendSeq 的既有语义与续号规则（`SessionStore` 本体
  零改动；`/compact` 调用点传 `Some(0)` 属调用方语义，不属本条）
- 不改变 `SUMMARY_CAP_TOKENS` 等常数
- [027 修订废止原条] 生产生成器 = `LlmSummaryGenerator`（027 修订唯一生产实现）；
  `TruncatingGenerator` 保留为无 provider 回退，不再要求其作为唯一生产生成器
- 不把压缩决策写入 TUI 层（命令入口收口在 CLI 的命令派发层）

## 完成条件

### Rule: mechanism-reachability — 压缩/fork 机制生产可达（类级）

本规则把「零生产调用者的 pub 机制」作为**一个类**约束：压缩与 fork 的全部入口（`compact_session` /
`end_session_compact` / `SessionStore::fork` / 生产压缩构造）修复后必须各有生产调用者；
任何新增 pub 机制不得再次零生产调用者（通用可达性守卫在合约 072 常驻）。
[2026-09-29 修订] 类成员「生产压缩构造」由 `TruncatingGenerator` 更名为
`Compactor::with_provider` / `AgentLoop::production_compactor`（027 修订换装后
截断生成器退为测试替身与保留回退，不再是生产机制成员）。

场景: 压缩与 fork 入口均有生产调用者（critical，结构守卫）
  标签: critical
  测试:
    过滤: test_compaction_fork_have_production_callers
    层级: 单元
  当 扫描生产源码（非测试段）对 compact_session / end_session_compact / SessionStore::fork /
  生产压缩构造（Compactor::with_provider 或 AgentLoop::production_compactor）的引用
  那么 每个入口至少有一个非测试调用者（零生产调用者即失败）

场景: 可达性守卫能抓回已知死机制（守卫有效）
  测试:
    过滤: test_reachability_guard_detects_dead_mechanism
    层级: 单元
  假设 守卫复用 072 的通用可达性检测（或等价实现）
  当 对一个仅测试调用、无生产调用者的 pub 入口运行守卫
  那么 该入口被标记为违反（证明守卫本身能抓死机制，非空转）

### Rule: compaction-reachable-via-command — 压缩经命令生产可达

场景: /compact 斜杠命令可派发（critical）
  标签: critical
  测试:
    过滤: test_compact_slash_command_dispatch
    层级: 单元
  假设 CommandDispatcher 注册了内置命令
  当 dispatch_line("/compact")
  那么 路由到压缩命令且返回成功结果（非 unknown command）

场景: compact_session 替换会话消息并追加压缩事件（critical）
  标签: critical
  测试:
    过滤: test_compact_session_replaces_messages_and_marks_post_compact
    层级: 单元
  假设 一个含长会话消息的 AgentLoop（mock provider + TruncatingGenerator 生产构造）
  当 调用 compact_session
  那么 循环内消息被替换为摘要 + file_state（tokens_after < tokens_before），
  且产生 `Compaction` 事件，且下一次 run_turn 记录的 TurnUsage.is_post_compact 为真

场景: 交互命令入口路由 /compact 到压缩路径
  测试:
    过滤: test_interactive_compact_command_wires_compact_session
    层级: 集成
  假设 交互命令派发入口 + 已构建 AgentLoop
  当 提交 "/compact"
  那么 触发压缩路径（产生 Compaction 事件或等价标记），而非当作普通提示注入

### Rule: production-generator-wired — 生产摘要生成器可用

场景: 生产构造经 provider 完成压缩（2026-09-29 修订：生产生成器 = 027 修订的
  `LlmSummaryGenerator`，构造经 `with_provider` 单源；原 default_truncating
  构造场景废止——换装前五个生产点全接截断生成器，实现违约于 2026-09-29 清偿）
  测试:
    过滤: test_production_generator_default_compacts_via_provider
    层级: 单元
  假设 Compactor 经生产构造 with_provider（LlmSummaryGenerator + resolved 窗口对）
    挂 scripting provider
  当 compact(长会话消息, 空 file_state, None)
  那么 返回 Ok(outcome)，strategy 为 Full，provider 恰收到一次摘要请求
  并且 消息首条为摘要标记消息

### Rule: session-fork-chain-wired — 会话 fork 链生产可达

场景: /compact 时 fork 零点且 child 续号正确（critical，027 修订）
  标签: critical
  测试:
    过滤: test_compact_forks_session_and_child_continues
    层级: 集成
  假设 一个含若干事件的父会话 + compact_session 带 SessionStore
  当 压缩触发 fork_at=0，向 child 会话文件写入 own 事件
  那么 生成 child 会话（header 含 parent_id 与 fork_point=0）；resume child 不继承
  任何父事件、首事件即 Compaction 边界；append 到 child 的事件 seq 从 1 续号无碰撞；
  父文件原样保留且可独立 resume

场景: fork 父链 resume 端到端（回归）
  测试:
    过滤: test_fork_resume_chain_end_to_end
    层级: 集成
  假设 父会话已写若干事件，child 在其 fork_point 处创建并追加 own 事件
  当 resume(child)
  那么 返回事件 = 父前缀（≤ fork_point）+ child own 事件，顺序正确，无缺失无重复

场景: fork 未知父会话返回错误（错误路径）
  测试:
    过滤: test_compact_fork_unknown_parent_errors
    层级: 单元
  假设 一个不存在的 parent_id + compact_session 带 SessionStore
  当 触发 fork
  那么 返回 SessionError（UnknownParent），不生成残缺 child 会话、不吞错

## 排除范围

- 027 压缩驱动器的自动触发（上下文预算阈值、自动压缩时机、fork 子代理摘要生成）——属合约 027
- 缓存命中率 CI 门禁阈值与诊断报告格式（合约 020/051 覆盖）
- `/clear` 斜杠命令注册与语义（shadow-178；原注「014/050/062 覆盖」为误指——三者均无 /clear 场景）
- 压缩期间的缓存隔离 wire 细节（合约 027/039 覆盖，本合约消费其产物）
