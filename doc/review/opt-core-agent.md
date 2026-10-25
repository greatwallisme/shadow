2026-10-25

# shadow-core / agent 面优化方案：给 AgentLoop 分簇，让 impl 各归其位

## 一、现状

| 项 | 值 |
| --- | --- |
| `crates/shadow-core/src/agent/mod.rs` 生产段 | **1,675 行**（全文件 20,001 行，其中测试段 17,558 行 / 405 个 `#[test]`） |
| 同 crate `agent/` 目录生产段合计 | **8,344 行** |
| `AgentLoop` 字段数 | **70** |
| `impl AgentLoop` 分布 | **5 个文件** |
| `mod.rs` 生产段 `fn` 数 | **90**（其中 `pub fn` 68） |

`impl AgentLoop` 的分裂现状（行数为生产非空行）：

| 文件 | 生产行 | 触碰的 `AgentLoop` 字段 | 职责 |
| --- | --- | --- | --- |
| `agent/mod.rs` | 1,675 | 34 / 70 | 构造 + 查询 + 配置 setter |
| `agent/turn.rs` | 3,303 | **48 / 70** | 回合主循环 |
| `agent/compaction.rs` | 1,346 | 28 / 70 | 压缩 |
| `agent/events.rs` | 700 | 16 / 70 | 事件发射 |
| `agent/hooks.rs` | 1,184 | 9 / 70 | hook 平面 |
| `agent/title.rs` | 136 | 0 / 70 | 纯函数（健康） |

`mod.rs` 的体积问题不在生产代码，而在**测试内联**：17,558 行测试直接写在
`mod.rs` 里，而同 crate 的 `compaction/`、`memory/`、`subagent/` 三个模块都已采用
独立 `tests.rs`，`agent/` 是唯一没有跟随该约定的模块。测试外迁属于
[opt-plan.md](opt-plan.md) 的 B0 批，与本节的分簇无关但仍需先做——否则后续每一次
改动都要在 2 万行里定位。

字段分裂本身不是问题——`turn.rs` 触碰 48 个字段是回合主循环的正常需求。问题是
**没有任何簇的边界被类型系统表达出来**：`turn.rs`、`compaction.rs`、`hooks.rs`
都是 `impl AgentLoop`，任何一个都能读写全部 70 个字段，编译器不阻止跨簇写入。

证据（跨文件写同一簇）：

| 字段簇 | `turn.rs` 写入 | `compaction.rs` 写入 |
| --- | --- | --- |
| 上下文计量（`usage_anchor`/`conversation_*`/`anchor_savings_baseline`） | 9 | 18 |
| 压缩（`collapse_store`/`file_state`/`rebuild_head_len`） | 有 | 有 |

同一簇状态被两个文件各自写回，这正是本文第五节（压缩簇）要解决的问题；
其余簇与整体分组在第二至四节。

## 二、70 个字段的真实分簇

按「谁会写它、写它的时机是否相同」分组，得到 8 簇：

| 簇 | 字段 | 数量 | 写入归属 |
| --- | --- | --- | --- |
| A 依赖注入 | `provider` `registry` `orchestrator` `context` `clock` | 5 | 构造期后不可变 |
| B 上下文与冻结前缀 | `messages` `context_manager` `schema_memo` `environment_memo` `date_memo` | 5 | 构造期 + 唯一例外 `set_working_dir` |
| C 事件管道 | `last_events` `events_mirror` `open_delta` `event_tap` `pending_events` `debug_seq` `live_forwarded` `event_bus` | 8 | `events.rs` |
| D 计量与预算 | `turn_counter` `max_output_tokens` `round_terminating_tools` `request_cache` `cache_diagnostics` `last_turn_usage` `ctx_snapshot` `hit_rate_snapshot` `compact_counter` | 9 | `mod.rs` + `turn.rs` |
| E 压缩与上下文计量 | `compactor` `file_state` `session_summary_path` `rebuild_head_len` `usage_anchor` `anchor_savings_baseline` `conversation_node` `conversation_anchor_len` `conversation_anchor_hash` `collapse_store` `collapse_enabled` `collapse_model` `collapse_stage_tokens` `collapse_summary_failures` `collapse_drained_this_turn` `auto_compact_failures` `auto_compact_breaker_notice_sent` `pending_compaction_turn` `compaction_active` | 19 | `compaction.rs`（见第五节） |
| F hook 平面 | `hooks` `hook_engine` `hook_tool_inputs` `pending_prompt_hook_text` `pending_prompt_expansion` | 5 | `hooks.rs`（34 处触碰） |
| G 策略旗标 | `turn_timeout` `reactive_recovery_enabled` `reactive_recovery_attempted` `media_strip_attempted` `stream_retry_remaining` `stream_retry_budget` `strip_images_in_request` `suppress_stop_hooks` `session_start_fired` | 9 | `turn.rs` |
| H 提醒与反馈 | `pending_memory_notices` `lazy_instructions` `todo_touched` `task_reminder_enabled` `turns_since_todo_touch` `stop_continuation_count` `subagent_feedback_count` `subagent_feedback_cap_warned` | 8 | 分散 |
| I 取消平面 | `cancel` | 1 | `CancelFlag` 内部一致协议 |
| J 时间 | `last_assistant_at` | 1 | `turn.rs` |

合计 70。

## 三、设计：内嵌组合，不拆 API

关键约束：`AgentLoop` 是 5 个入口（run / interactive / rpc / serve / SDK）共用的
公共类型，有 100+ 个 `pub fn`。**不能把它拆成多个协作对象**，那会改动全部调用方。

正确做法是**字段层面内嵌组合**：把每簇的字段收进一个 `#[derive(Debug)] struct`，
`AgentLoop` 持有这些 struct 作为字段。字段总数从 70 降到约 10，而 `pub fn` 签名
与实现全部不变——方法体里 `self.last_events` 变成 `self.events.last_events`。

```rust
/// The emission pipeline: everything the loop writes to record a turn's
/// events. Owned as ONE field so the event face's invariants (mirror parity,
/// open-delta bookkeeping, tap ordering) cannot be violated by a sibling
/// `impl AgentLoop` block reaching a bare field.
#[derive(Debug)]
struct EventPlane {
    last_events: Vec<Event>,
    mirror: Arc<RwLock<Vec<Event>>>,
    open_delta: Option<OpenDelta>,
    tap: Option<EventTap>,
    pending: Vec<Event>,
    debug_seq: Arc<AtomicU64>,
    live_forwarded: HashSet<u64>,
    bus: tokio::sync::broadcast::Sender<Event>,
}

/// The hook plane: installed hook specs plus the per-turn expansion state.
#[derive(Debug)]
struct HookPlane {
    slot: hooks::HookSlot,
    engine: HookEngine,
    tool_inputs: std::sync::Mutex<VecDeque<(String, String)>>,
    pending_prompt_text: Option<String>,
    pending_prompt_expansion: bool,
}
```

`AgentLoop` 变成：

```rust
pub struct AgentLoop {
    deps: Deps,                 // 簇 A
    prefix: PrefixState,        // 簇 B
    events: EventPlane,         // 簇 C
    budget: BudgetState,        // 簇 D
    compaction: CompactionState,// 簇 E（见第五节）
    hooks: HookPlane,           // 簇 F
    policy: TurnPolicy,         // 簇 G
    reminders: Reminders,       // 簇 H
    cancel: CancelFlag,         // 簇 I
    last_assistant_at: Option<DateTime<Utc>>,
}
```

## 四、每个簇的强约束（这是收益所在）

内嵌之后，可以给每簇写「只能从哪进」的纪律，并在测试里钉住：

### 4.1 EventPlane —— 镜像与 open-delta 必须同源

现在 `emit_event_unhooked` 同时维护 `last_events`、`events_mirror`、`open_delta`，
三者的顺序不变量靠人工。收进 `EventPlane` 后，把发射收敛为单一方法，
其余字段设为私有：

```rust
impl EventPlane {
    /// THE emission point. Every producer goes through here so the mirror,
    /// the open-delta run bookkeeping and the tap observe ONE event in ONE
    /// order.
    fn emit(&mut self, event: Event, tap: Option<&EventTap>) { /* ... */ }

    fn re_baseline(&self) -> Vec<Event> { /* slow-consumer re-baseline */ }
}
```

纪律：`EventPlane` 的字段全部私有，只有 `emit` / `re_baseline` / `drain_pending`
三个方法暴露给 `impl AgentLoop`。

### 4.2 HookPlane —— 34 处触碰收口

`hooks.rs` 现在有 34 处触碰簇 F，其中 `hook_tool_inputs` 是一个
`Mutex<VecDeque<(String, String)>>`（pre_tool_use 捕获、post_tool_use 重放）。
这个配对关系（按 call id 配对）是 hook 平面的核心不变量，应该由 `HookPlane`
自己的方法承载：

```rust
impl HookPlane {
    fn capture_tool_input(&self, call_id: &str, input: &serde_json::Value);
    fn replay_tool_input(&self, call_id: &str) -> Option<serde_json::Value>;
    fn take_pending_prompt_text(&mut self) -> Option<String>;
}
```

### 4.3 TurnPolicy —— 把 9 个旗标变成一个状态机

簇 G 的 9 个字段里有 4 个是「已尝试过一次」的幂等门（`reactive_recovery_attempted`
`media_strip_attempted` `session_start_fired` `strip_images_in_request`），
3 个是重试预算（`stream_retry_remaining` `stream_retry_budget` `turn_timeout`），
2 个是压制开关（`suppress_stop_hooks` `reactive_recovery_enabled`）。

这是 `clippy::struct_excessive_bools` 已经在 `AgentLoop` 上 `#[expect]` 掉的那部分
（`reason` 写的是「打包成 bitflags 会隐藏 spec 指名的 per-contract 字段」）。

**注意：这个 `expect` 的理由是成立的，不要为了消 lint 而 bitflags 化。** 优化方式不是
压成位域，而是把「一次性门」表达成**消费型状态**：

```rust
/// A once-per-turn (or once-per-session) gate. Replacing the three
/// independent `bool` fields with this type makes "mark it used" and
/// "check whether it was used" one value instead of two fields that can
/// disagree.
#[derive(Debug, Default)]
enum OnceGate { #[default] Arming, Spent }

impl OnceGate {
    fn take(&mut self) -> bool { matches!(mem::replace(self, Self::Spent), Self::Arming) }
}
```

能力不变：语义从「两个 bool 各自维护」变成「一个值原子迁移」，不可能出现
`attempted=true` 而 `armed` 仍是 true 的不一致态。

## 五、压缩簇的处理（统一 pipeline）

簇 E 的 19 个字段是 `AgentLoop` 里最重的一簇，也是「多分支各自写回」问题最集中的地方。
本节给出完整设计。

### 5.1 现状：写回点分散

`crates/shadow-core/src/agent/compaction.rs` 生产段 1,385 行，各分支各自改状态：

| 函数 | 位置 | 当前行为 |
| --- | --- | --- |
| `compact_for_turn` | `compaction.rs:538` | turn 开始的门面，内含 micro / threshold / breaker 三种判定与执行 |
| `compact_session` | `compaction.rs:245` | 直接替换 `self.messages`、写 `self.file_state`、调 `end_session_compact` |
| `manual_compaction_round` | `compaction.rs:345` | 手动整轮，自己写状态 |
| `compact_partial_session` | `compaction.rs:452` | 部分压缩，自己写状态 |
| `auto_round_racing_cancel` | `compaction.rs:706` | 自动轮与取消竞速，直接 mutate |
| `run_recovery_compaction` | `compaction.rs:1112` | 溢出恢复，自己写状态 |
| `apply_compaction_outcome` | `compaction.rs:1313` | 把 outcome 逐字段 patch 回 `self` |

这 7 个函数都在写同一簇状态，于是：

- 同一字段在不同分支的更新顺序不一致；
- 失败路径与成功路径各自维护 breaker / head / read_state / cache / file_state；
- 「某个分支忘了清某一个字段」的 bug 只能靠人眼发现。

### 5.2 设计：decide → execute → finalize → emit 四层

| 层 | 职责 | 禁止 |
| --- | --- | --- |
| decide | 判断是否要 compact，返回 `CompactionPlan` | 改任何 state、emit 事件 |
| execute | 调 compactor 产出 `CompactionOutcome` | 改 `self`、更新 breaker、清 cache |
| finalize | **唯一**状态写回点 | emit 事件 |
| emit | 只发 Compaction / hook / 诊断事件 | 改 state |

### 5.3 新增类型

放在 `agent/compaction.rs`（或新 `agent/compaction/trigger.rs`）：

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionTrigger {
    Manual,
    Threshold,
    Time,
    OverflowRecovery,
    Partial { direction: PartialDirection, pivot_seq: u64 },
}

#[derive(Debug, Clone)]
pub struct CompactionPlan {
    pub trigger: CompactionTrigger,
    pub preserve_unsent: bool,
    pub restore_files: bool,
    pub session_summary_path: Option<std::path::PathBuf>,
    pub instructions: Option<String>,
}

impl CompactionPlan {
    pub fn manual(session_summary_path: Option<PathBuf>, instructions: Option<&str>) -> Self {
        Self { trigger: CompactionTrigger::Manual, preserve_unsent: false,
               restore_files: true, session_summary_path,
               instructions: instructions.map(str::to_owned) }
    }
    pub fn threshold(session_summary_path: Option<PathBuf>) -> Self {
        Self { trigger: CompactionTrigger::Threshold, preserve_unsent: true,
               restore_files: true, session_summary_path, instructions: None }
    }
    pub fn time(session_summary_path: Option<PathBuf>) -> Self {
        Self { trigger: CompactionTrigger::Time, preserve_unsent: true,
               restore_files: false, session_summary_path, instructions: None }
    }
    pub fn overflow_recovery(session_summary_path: Option<PathBuf>) -> Self {
        Self { trigger: CompactionTrigger::OverflowRecovery, preserve_unsent: true,
               restore_files: true, session_summary_path, instructions: None }
    }
}
```

各 trigger 的 `preserve_unsent` / `restore_files` 取值是不同的能力差异，
**不是可统一掉的冗余**：`Manual` 不保留未发送尾（操作员主动整轮压缩），
`Time`（micro）不恢复文件（它原地排空 span，对话里的 read 结果仍在）。

### 5.4 decide 层

把散在 `compact_for_turn` 里的判定拆出来，只返回 plan：

```rust
impl AgentLoop {
    async fn decide_compaction_trigger(&mut self) -> Option<CompactionPlan> {
        let Some(compactor) = self.compactor.clone() else {
            return None;
        };
        // 1. micro compaction: time-based
        {
            let sent = &self.messages.get()[..self.messages.sent_count()];
            let micro = compactor
                .micro_compact(sent, self.last_assistant_at, self.rebuild_head_len)
                .await;
            if let Ok(Some(_)) = micro {
                return Some(CompactionPlan::time(self.session_summary_path.clone()));
            }
        }
        // 2. threshold auto compaction
        let used_tokens = self.projected_used_tokens();
        if compactor.should_compact(used_tokens)
            && self.auto_compact_failures < crate::compaction::MAX_AUTO_COMPACTION_FAILURES
        {
            return Some(CompactionPlan::threshold(self.session_summary_path.clone()));
        }
        None
    }
}
```

禁止：调 `apply_compaction_outcome` / `finish_store_replacement`、emit 事件、
改 `auto_compact_failures`、改 `last_assistant_at`。

### 5.5 execute 层

```rust
impl AgentLoop {
    async fn execute_compaction_plan(
        &mut self,
        plan: &CompactionPlan,
    ) -> Result<crate::compaction::CompactionOutcome, LoopError> {
        let Some(compactor) = self.compactor.clone() else {
            return Err(LoopError::CompactionFailed("no compactor wired".to_owned()));
        };
        let outcome = match plan.trigger {
            CompactionTrigger::Manual => {
                let sent = self.messages.get();
                compactor.compact(sent, &self.file_state,
                    plan.session_summary_path.as_deref(), plan.instructions.as_deref())
                    .await.map_err(|e| LoopError::CompactionFailed(e.to_string()))?
            }
            CompactionTrigger::Threshold => {
                let sent = &self.messages.get()[..self.messages.sent_count()];
                compactor.compact(sent, &self.file_state,
                    plan.session_summary_path.as_deref(), None)
                    .await.map_err(|e| LoopError::CompactionFailed(e.to_string()))?
            }
            CompactionTrigger::Time => {
                let sent = &self.messages.get()[..self.messages.sent_count()];
                compactor.micro_compact(sent, self.last_assistant_at, self.rebuild_head_len)
                    .await.map_err(|e| LoopError::CompactionFailed(e.to_string()))?
                    .ok_or_else(|| LoopError::CompactionFailed(
                        "micro compaction returned no outcome".to_owned()))?
            }
            CompactionTrigger::OverflowRecovery => {
                let all = self.messages.get();
                compactor.compact(all, &self.file_state,
                    plan.session_summary_path.as_deref(), None)
                    .await.map_err(|e| LoopError::CompactionFailed(e.to_string()))?
            }
            // Partial keeps its own executor: `compact_partial_session`
            // already owns the pivot/span semantics and must not be folded
            // into the whole-round path.
            CompactionTrigger::Partial { .. } => {
                return Err(LoopError::CompactionFailed(
                    "partial compactions run through compact_partial_session".to_owned(),
                ));
            }
        };
        Ok(outcome)
    }
}
```

禁止：写 `self`、更新 breaker、emit 事件、清 cache、改 head_len。

### 5.6 finalize 层（唯一状态写回点）

```rust
impl AgentLoop {
    async fn finalize_compaction(
        &mut self,
        plan: CompactionPlan,
        outcome: crate::compaction::CompactionOutcome,
    ) -> Result<(), LoopError> {
        // 1) rebuild the message store from the outcome
        let mut rebuilt: Vec<ChatMessage> = outcome.messages.clone();

        // 2) preserve the unsent tail when the trigger requires it
        let unsent = if plan.preserve_unsent {
            let tail = self.messages.unsent().to_vec();
            rebuilt.extend_from_slice(&tail);
            Some(tail)
        } else {
            None
        };

        // 3) restore recent file payloads when required
        let restored_count = if plan.restore_files
            && outcome.strategy != crate::compaction::CompactionStrategy::Micro
        {
            let reader: Arc<dyn crate::compaction::restore::RestoreReader> =
                Arc::new(crate::compaction::restore::FsRestoreReader);
            let restored = crate::compaction::restore::restore_messages(&self.file_state, &reader)
                .collect::<Vec<_>>();
            rebuilt.extend(restored.iter().cloned());
            restored.len()
        } else {
            0
        };

        // 4) replace the message store in one shot
        self.messages = crate::context::MessageStore::new();
        for msg in rebuilt {
            self.messages.push(msg);
        }

        // 5) the single derived-state finalization point
        let head_len = outcome.head_len + restored_count;
        self.finish_store_replacement(Some(head_len), true);

        // 6) merge file state back
        if !outcome.file_state.read.is_empty() || !outcome.file_state.modified.is_empty() {
            self.file_state = outcome.file_state.clone();
        }

        // 7) trigger-specific counter updates
        self.apply_compaction_counters(&plan);

        // 8) post-compaction cache mark
        self.mark_post_compact();

        // 9) publish the snapshot after the replacement
        self.publish_ctx_snapshot();

        let _ = unsent;
        Ok(())
    }
}
```

### 5.7 `finish_store_replacement` 是既有实现，签名不要改

实测当前签名（`compaction.rs:1286`）：

```rust
pub(super) fn finish_store_replacement(
    &mut self,
    head_len: Option<usize>,
    voids_read_observations: bool,
)
```

它已经清了 `collapse_store` / `usage_anchor` / `anchor_savings_baseline` /
`request_cache`，并按 `voids_read_observations` 决定是否 `tracker.clear()`。

**不要把第二个参数改成 `StoreReplacementKind` enum**——那是纯重命名，
且现有 6 个调用点用的正是这个布尔语义：

| 调用点 | 实参 | 含义 |
| --- | --- | --- |
| `events.rs:619` | `(None, true)` | `/clear` 类重置，作废读观察 |
| `compaction.rs:300` | `(Some(head_len), true)` | 手动整轮重建 |
| `compaction.rs:492` | `(Some(head_len), true)` | 部分压缩重建 |
| `compaction.rs:1002` | `(None, false)` | micro 排空，**不作废**读观察 |
| `compaction.rs:1354` | `(Some(head_len), true)` | apply outcome 路径 |
| `mod.rs:1419` | `(None, true)` | 会话清空 |

要改的只是**调用点的收敛**：`compaction.rs:300 / 492 / 1354` 三处都进入
`finalize_compaction` 之后合并成一次调用；`events.rs:619`、`mod.rs:1419`、
`compaction.rs:1002` 三处保留原位（它们不属于压缩 finalize 路径）。

### 5.8 计数器更新收口

```rust
impl AgentLoop {
    fn apply_compaction_counters(&mut self, plan: &CompactionPlan) {
        match plan.trigger {
            CompactionTrigger::Manual => self.end_session_compact(false),
            CompactionTrigger::Threshold => {
                self.auto_compact_failures = 0;
                self.auto_compact_breaker_notice_sent = false;
                self.last_assistant_at = Some(self.clock.now());
                self.end_session_compact(false);
            }
            CompactionTrigger::Time | CompactionTrigger::OverflowRecovery => {
                self.last_assistant_at = Some(self.clock.now());
                self.end_session_compact(false);
            }
            CompactionTrigger::Partial { .. } => self.end_session_compact(false),
        }
    }
}
```

### 5.9 失败路径统一

```rust
impl AgentLoop {
    async fn handle_compaction_failure(
        &mut self,
        events: &mut Vec<Event>,
        err: &crate::compaction::CompactionError,
        trigger: CompactionTrigger,
    ) {
        match err {
            // A concurrent round is not a capacity failure: no breaker advance.
            crate::compaction::CompactionError::Busy => return,
            crate::compaction::CompactionError::BaseOverBudget { .. }
            | crate::compaction::CompactionError::SummaryFailed(_) => {
                if matches!(trigger,
                    CompactionTrigger::Threshold | CompactionTrigger::OverflowRecovery)
                {
                    self.auto_compact_failures += 1;
                }
                self.emit_compaction_failed(events, err).await;
            }
        }
    }
}
```

失败分支的硬约束：不改 messages、不 restore 文件、不改 `file_state`、
不重置 store、不改 `head_len`，**只**推进 breaker 计数并 emit 失败事件。

### 5.10 pipeline 入口与 emit 层

四条层之间由一个显式入口串起来，供 `manual_compaction_round` /
`compact_session` / `compact_partial_session` 三个 `pub` 门面共用：

```rust
impl AgentLoop {
    /// decide → execute → finalize → emit, in that order. This is the ONE
    /// shape every compaction face takes; the `pub` faces below are thin
    /// wrappers that build the plan and call this.
    async fn run_compaction_pipeline(
        &mut self,
        plan: CompactionPlan,
        events: &mut Vec<Event>,
    ) -> Result<(), LoopError> {
        let outcome = self.execute_compaction_plan(&plan).await?;
        let trigger = plan.trigger;
        self.finalize_compaction(plan, outcome).await?;
        self.emit_compaction_events_for_plan(events, trigger).await;
        Ok(())
    }
}
```

emit 层只发事件，不写状态：

```rust
impl AgentLoop {
    /// Emits the Compaction event, the pre/post hook faces and any failure
    /// diagnostics. It NEVER touches messages / file_state / caches — the
    /// finalizer already finished before this runs.
    async fn emit_compaction_events_for_plan(
        &mut self,
        events: &mut Vec<Event>,
        trigger: CompactionTrigger,
    ) { /* emit Compaction / hook faces / diagnostics */ }
}
```

两个命名说明：`emit_compaction_events` 与 `emit_compaction_events_for_plan`
是同一件事的简/全名，落地时统一取后者（它点明入参是 plan 派生的东西）；
`restore_recent_files(...)` 是最初草案里的示意名，实际实现是
`crate::compaction::restore::restore_messages(&file_state, &reader)`
配合 `FsRestoreReader`，第 5.6 节用的是真实签名。

### 5.11 主入口收敛

```rust
pub(super) async fn compact_for_turn(&mut self, events: &mut Vec<Event>) {
    let Some(plan) = self.decide_compaction_trigger().await else {
        return;
    };
    match self.execute_compaction_plan(&plan).await {
        Ok(outcome) => {
            self.finalize_compaction(plan, outcome).await
                .expect("finalizer must succeed for valid outcomes");
            self.emit_compaction_event_for_trigger(events, &plan).await;
        }
        Err(err) => {
            self.handle_compaction_failure(events, &err.into_compaction_error(), plan.trigger).await;
        }
    }
}
```

`compact_for_turn` 现在头部那条注释（`compaction.rs:528-535`：「former
`#[expect(clippy::too_many_lines)]` retired with the dead SessionMemory arm removal」）
保留，它记录的 arm 顺序（micro housekeeping → breaker gate → threshold announce →
round → outcome match）仍是契约边界序列。

### 5.12 必须保留的能力（一条都不减）

- [ ] 自动压缩（threshold）、手动整轮（manual）、时间触发（micro）、
      溢出恢复（overflow recovery）、部分压缩（partial）**五条路径全部保留**
- [ ] `compact_partial_session` 仍是 partial 的独立执行器（pivot/span 语义不外移）
- [ ] `compact_session` / `manual_compaction_round` / `compact_partial_session`
      三个 `pub` 函数**保留为薄门面**（内部改为 decide→execute→finalize→emit），
      **不删除**——它们是 CLI 与 SDK 的调用面
- [ ] `apply_compaction_outcome` 的逐字段语义并入 finalizer，但函数若被外部引用则保留转发
- [ ] `finish_store_replacement` 的签名与 6 个调用点语义不变
- [ ] micro 路径的 `voids_read_observations = false`
- [ ] `MAX_AUTO_COMPACTION_FAILURES` 的 breaker 上限
- [ ] `auto_compact_breaker_notice_sent` 的一次性通知
- [ ] `pending_compaction_turn` 的 `compact-<n>` 独立 turn id（contract 075/106）
- [ ] `rebuild_head_len` 作为 micro 压缩 head 边界的 PRIMARY source（contract 173）
- [ ] `FileState` 只在非空时被 outcome 覆盖（避免清空已有观察）
- [ ] `read_state` ledger 的清理只在 `finish_store_replacement(voids_read_observations=true)`
      内发生（contract 225）；micro 路径传 `false`，不得清——它原地排空 span，
      对话里的 read 结果仍在

### 5.13 必须加的 invariant 测试

- `request_cache == None` after every compaction
- `collapse_store` is empty after rebuild
- `usage_anchor == None` after rebuild
- `rebuild_head_len` is valid when rebuild occurred
- read_state ledger cleared on rebuild path, **not** on micro path
- unsent tail restored exactly once
- no duplicate compaction marker
- `file_state` consistent with actually restored content
- breaker only increments on counted failures
- time / threshold / overflow / manual all end in the same finalizer

最后一条用结构守卫实现：断言 `compaction.rs` 生产段内
`self.messages = ` / `self.file_state = ` / `self.request_cache = None`
只出现在 `finalize_compaction` 与 `finish_store_replacement` 两个函数体内。

### 5.14 与本文其余簇的关系

压缩簇在 `AgentLoop` 里是一个字段 `compaction: CompactionState`。这个 struct 的
**内部**结构（19 个字段）由本节定义；它**对外**只有 finalizer 一个写入口。

施工顺序：**本节先落地**，第三节的内嵌（第 4 步）直接引用它的结果。
反过来先做内嵌，会出现「把 19 个字段搬进一个 struct，然后本节再拆开重写一遍」
的重复劳动。

## 六、收益

| 项 | 现在 | 优化后 |
| --- | --- | --- |
| `AgentLoop` 字段数 | 70 | 10 |
| 可被兄弟 `impl` 越界写的字段 | 70 | **0**（簇内字段私有） |
| 事件发射点 | 分散在 `events.rs` + `turn.rs` + `mod.rs` | 1 个 `EventPlane::emit` |
| `hook_tool_inputs` 配对逻辑 | 散落 34 处 | `HookPlane` 3 个方法 |
| 一次性门的不一致态 | 可能（两个 bool） | 结构上不可能 |
| 公共 API（100+ `pub fn`） | — | **完全不变** |

## 七、施工顺序

1. **先做压缩簇的统一 pipeline（第五节）**：它是其余所有步骤的前置——簇 E 的
   19 个字段必须先收成 `CompactionState` 并统一到单一 finalizer，后面第 5 步的
   内嵌才有对象可搬。这一步可独立验证（5.12 的 invariant 测试）。
2. **事件簇**（收益最直接、风险最低）：`EventPlane` 抽取，`events.rs` 里
   16 处触碰全部改用方法。测试名不改。
3. **hook 簇**：`HookPlane` 抽取，`hooks.rs` 34 处触碰收口。
4. **`OnceGate`**：4 个一次性门迁移，同时删除 `AgentLoop` 上那条
   `clippy::struct_excessive_bools` 的 `expect`（理由消失后它必须消失，
   留着就是死注释）。
5. **B/D/G/H/J 簇的内嵌**——纯机械搬运，`pub fn` 签名不变。

## 八、必须保留的约束

- [ ] `AgentLoop::new` 签名不变（5 个入口共用）
- [ ] 全部 100+ `pub fn` 签名与语义不变
- [ ] 事件顺序：`last_events` / mirror / tap 观察到的是同一个顺序
- [ ] `open_delta` 的折叠块 seq 语义（2026-10-21 记忆修复）
- [ ] `live_forwarded` 的 `HashSet<u64>` 去重语义（187-F7）
- [ ] `hook_tool_inputs` 的 call-id 配对（pre 捕获 / post 重放）
- [ ] 冻结快照的唯一例外仍然只有 `set_working_dir`（contract 230）
- [ ] `schema_memo` / `environment_memo` / `date_memo` 的 session-frozen 语义
      （contract 158 / 206，重算会破坏缓存前缀第一法则）
- [ ] `cancel` 仍由 `CancelFlag` 独占一致协议（epoch-guarded reset）

## 九、风险

**风险 1：簇内字段私有化会打破测试。**
`agent/mod.rs` 里有 405 个测试、17,558 行，直接构造/读写字段。
对治：先做 [opt-plan.md](opt-plan.md) 的 B0（测试外迁到 `agent/tests.rs`，`mod testutil`
留在 `mod.rs` 供 5 处跨模块引用）；外迁后簇内字段私有化，测试通过同模块
`#[cfg(test)]` 访问器读取。**不允许**为了测试把字段改回 `pub`。

**风险 2：内嵌导致 `self.x.y` 链变长，影响可读性。**
这是真实代价。对治：对高频路径提供 `#[inline]` 的转发方法（如
`fn emit(&mut self, e: Event)` 而不是 `self.events.emit(...)` 出现在 200 处），
让调用点保持单层。

**风险 3：分簇不会让 `mod.rs` 的生产代码变小——它本来就只有 1,675 行。**
前序版本把 11,584 当成生产行数是测量错误（那 17,558 行是测试）。因此本节的目标
不是「拆小一个巨型生产文件」，而是：

1. 把测试迁出去（B0），让 `mod.rs` 的 20,001 行降到约 1,700 行；
2. 把 70 个字段收进 10 个簇（第三节），让跨簇越界写不可能；
3. 各簇的 `impl` 与类型定义移到 `agent/planes/{events,hooks,policy,reminders}.rs`，
   与现有 `turn.rs` / `compaction.rs` / `events.rs` 的粒度对齐。

外迁之后 `mod.rs` 的目标就是「定义 + 构造 + 跨簇查询」约 1,000-1,500 行——
这个目标在迁移测试后**已经基本达成**，不再需要额外的拆文件动作。
