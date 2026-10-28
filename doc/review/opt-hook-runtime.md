Shadow 当前已经具备很强的 hook 运行时基础设施，但还没有完全从“事件驱动 + 资源保护”升级到“统一 agent governance”。  
最关键的下一步不是再扩展新事件，而是构建统一的 runtime state + policy layer + budget + loop guard + audit trace。这样才能完成从 hook runner 到治理型 multi-agent runtime 的真正跃迁。


# Shadow Hook Runtime 治理升级方案

## 1. 文档目的

本文档用于说明当前 Shadow hook runtime 的成熟度、现状差距，以及如何从“工程化 hook runtime”继续升级到“治理型 multi-agent runtime”。该文档适合用于开发评审、方案沟通和后续实施规划。

本文档基于当前代码结构，重点审查：
- `crates/shadow-hooks/src/event.rs`
- `crates/shadow-hooks/src/runner.rs`

---

## 2. 当前实现的总体判断

当前 Shadow 的 hook 运行时已经明显从“简单脚本驱动”升级到了“受控 runtime”阶段。它已经具备以下核心能力：

- 统一的 event vocabulary
- 统一的 decision semantics
- sync / async / async_rewake 分发模型
- env whitelist 与 secret handling
- timeout / kill tree / output cap
- object-aware session/subagent identity
- bounded async execution and bounded record store

这意味着当前实现已经不再只是“能调用外部命令”的 hook layer，而是具备一定程度的工程治理能力。

然而，从“完整的多代理治理型运行时”来看，当前版本仍存在关键缺口：它还缺少统一的 runtime state、policy layer、budget system、loop guard 和 audit trace。换句话说，当前已经是“成熟的 hook runtime”，但还未完全演进到“治理型 agent runtime”。

---

## 3. 当前已实现的关键强项

### 3.1 事件与决策已集中化

`HookEvent` 已经统一定义了 lifecycle events，包括：
- session start / end
- user prompt submit / expansion
- pre/post tool use
- permission request / denial
- compact lifecycle
- subagent lifecycle
- stop / stop_failure
- config change
- task lifecycle
- file change
- cwd change
- dir added

同时，`allowed_decisions(event)` 把事件和决策能力集中在一个位置，而不是散落在不同执行路径中。这是非常关键的进步。

它解决的核心问题是：
- 事件语义不扩散
- decision semantics 不会漂移
- event-to-decision mapping 具备单一事实源

---

### 3.2 运行时已具备安全边界意识

`run_process` 里的实现，已经注意到“外部命令不能裸放继承整个父环境”的问题：

- `env_clear()`
- 仅保留最小 opertional seeds
- 继承环境遵守 whitelist
- vault 解析在 spawn 前
- `SHADOW_*` 环境变量显式注入
- `kill_on_drop` 与 process group kill
- output cap 与 truncation marker

这说明项目已经把“hook 安全边界”当作运行时的必备能力，而不是有名无实的附属功能。

---

### 3.3 Hook 派发语义已更清晰

运行时现在已经明确区分：

- Sync：同步等待
- Async：后台运行，不阻塞主流程
- AsyncRewake：后台运行并在完成后产生 wake signal

这比早期“所有 hook 都靠 shell script 直接调用”更接近真正的 runtime 机制。

同时：
- `HookDecision` 已支持 Continue / Block / Rewrite / Feedback
- `aggregate_decision` 已确保 block 是 sticky，feedback 可累计
- `apply_decision` 已明确事件允许的 lever

这说明系统已经具备“多 hook aggregation”与“decision semantics 管理”的能力。

---

### 3.4 subagent / session identity 已显式化

`HookContext`已经包含：

- session_id
- effort
- subagent
- session_env_dir
- payload

并且 context 会被镜像成 `SHADOW_SESSION_ID`、`SHADOW_EFFORT`、`SHADOW_SUBAGENT`、`SHADOW_ENV_FILE` 等环境变量。

这点很重要，因为它说明系统已经从“纯 hook 触发器”提升到“会话和子代理上下文感知”。

---

### 3.5 资源治理已在工程层面落地

当前实现已经有明显的资源约束：

- `REWAKE_RECORD_CAP`
- `IN_FLIGHT_CAP`
- `MAX_CONCURRENT_BACKGROUND_HOOKS`
- `CHILD_OUTPUT_CAP_BYTES`
- bounded in-flight registry
- bounded rewake record queue
- async output truncation with explicit marker

这表示系统不再只关心功能正确性，而开始关注：
- long-lived session 不会无限增长
- 子进程不会无限爆炸
- hook 输出不会无上限吞噬资源
- 不会造成 unbounded reaper / unbounded queue

这是工程成熟度非常强的信号。

---

## 4. 当前差距：为什么还不算“完整治理型多代理运行时”

### 4.1 缺统一的 runtime state model

当前最明显的缺口是：没有一个明确的 AgentRuntimeState / SessionRuntimeState 统一对象来描述：

- 当前 session
- 当前 turn
- 当前 agent 身份
- parent / child agent relationship
- active subagent set
- wake depth
- current policy snapshot
- decision history
- budget usage
- loop guard state

`HookContext` 只提供了“事件发生时的上下文”，但它不是“runtime state”，也不是“治理对象”。它告诉系统“事件是什么”，但没有统一表达“当前 agent 在哪一层状态、当前被多少事情干扰、是否超预算”。

结论：
- 现在有 identity
- 但没有统一 state machine

---

### 4.2 event 决策规则仍偏“事件层级”，缺“policy 层级”

`allowed_decisions(event)` 已经是非常好的 progress，但它还是事件一维规则。

真正的治理型系统需要的不是：
- event -> capability

而是：
- role + trust + session mode + runtime state -> capability

例如：
- same `pre_tool_use`
- 主 agent 与子 agent 可能不具备相同 block / rewrite 权限
- system hook 与 user plugin hook 不应该有相同访问边界
- debug mode 与 production mode 的 policy 也可能不一样

当前实现虽有集中矩阵，但仍缺少 policy layer。

---

### 4.3 预算治理还不够“全局化”

当前 cap 是非常好的工程手段，但它们更接近“bounded data structure”而不是“budget policy”。

问题是：
-没有 session-level budget
-没有 per-agent budget
-没有 subagent budget
-没有 turn-level budget
-没有 wake budget
-没有 action budget
-没有 cost escalation policy

也就是说，目前防的是“超过上限导致崩掉”，但还没形成“系统允许什么、最多多少”的治理模型。

---

### 4.4 AsyncRewake / wake system 还没有完整的 loop guard

当前实现有：
- `AsyncRewake`
- `Rewakes`
- `HookRewakeNotice`
- blocking completion detection

这些都表明系统已经在处理 wake 信号。  
但它仍然缺少：

- wake dedupe
- same wake repeated detection
- parent/child wake provenance
- loop depth limit
- wake generation cause tracking
- max consecutive wake policy

这意味着当前实现更像“可以唤醒”，而不是“可以治理 wake 风暴”。

---

### 4.5 审计和 trace 仍未成为一等公民

当前代码中有很多 warnings、计数器和分类，但这些诊断大多还是“日志/注释/分类输出”，不是统一的结构化 trace。

缺失的是：
- HookTraceRecord
- HookLifecycleTrace
- HookDecisionTrace
- ReentryTrace
- 可回放、可查询的审计结构

没有统一 trace，之后就很难：
- debug root cause
- ensure policy correctness
- replay a session
- quantify budgets
- analyze agent loops

---

### 4.6 安全边界仍偏“功能安全”，未实现“权限分层”

已经有 whitelist / env_clear / vault / SHADOW_* 环境变量输出，这说明一定程度的安全意识已存在。

但真正的治理型系统还需要：
- system hook / trusted hook / user hook 的权限分层
- hook capability set
- data access policy（prompt / tool input / session env / cwd / vault）
- subagent spawn policy
- sensitive data read policy

目前更像“尽量不泄漏”，而不是“按 trust level 决定访问能力”。

---

## 5. 目标架构：治理型 multi-agent runtime

要把当前 runtime 升级为治理型模型，可以重新设计成下面的架构。

### 5.1 核心对象

1. SessionRuntime
- session_id
- current turn
- current agent
- active agents
- runtime policy version
- budget usage
- history stream

2. AgentRuntime
- agent_id
- parent_agent_id
- trust_level
- role
- active hook set
- decision history
- budget state
- wake status

3. SubagentRuntime
- child agent identity
- parent reference
- inherited policy
- allowed capabilities
- wake guard data

4. HookContext
- 不再只是 payload
- 应附带 runtime metadata
- 如：
  - session_id
  - agent_id
  - parent_agent_id
  - turn_id
  - runtime_state
  - policy version

5. HookPolicy
- event-specific policy
- role-specific policy
- trust-specific policy
- budget constraints
- capability checks

6. BudgetPolicy
- per-turn
- per-agent
- per-session
- per-subagent

7. ReentryGuard
- dedupe wake keys
- max recursive wake depth
- cycle detection

8. HookTraceRecord
- structured lifecycle record
- 可审计，可回放，可分析

---

## 6. 核心设计原则

### 6.1 单一事实源
所有事件、状态、预算、审计信息必须读自统一 source。

当前项目在 event.rs / runner.rs 中已经大量遵守 single-source-of-truth 的思路。这个原则应该一直延续，而不是破坏。

### 6.2 角色差异化
同一事件在不同角色和信任级别下不应该拥有相同权限。

例如：
- system hook
- main agent hook
- subagent hook
- user-defined hook

它们的数据和能力边界应该分开治理。

### 6.3 预算优先
任何 hook 都应先由 BudgetManager 评估，再决定是否启动。

预算不仅是资源限制，还应该有策略动作：
- fail_fast
- drop_oldest
- warn_only
- defer
- require_operator_approval

### 6.4 失效必须可分类
失败不应该只是一条 generic error，而至少要区分：
- timeout
- policy-denied
- budget-exhausted
- loop-detected
- capability-denied
- spawn-failed

### 6.5 trace 是一等公民
Hook 不是最终产物，事件与决策的历史记录才是治理的关键基础。

---

## 7. 建议的重构方案

### 7.1 event.rs：从事件枚举升级为 policy + capability 定义层

建议在 event.rs 中增加：

- HookRole
- HookTrustLevel
- HookCapabilitySet
- DecisionPermission
- HookPolicyRule

新的设计应该不是只提供 `allowed_decisions(event)`，而是提供：

```rust
fn allowed_decisions_for(
    event: HookEvent,
    role: HookRole,
    trust: HookTrustLevel,
    mode: HookMode,
) -> DecisionPermission
```

这样才能把 event rule 提升到 runtime policy。

---

### 7.2 runner.rs：拆解治理职责

当前 `runner.rs` 很大，而且已经肩负了很多职责。建议拆成：

1. HookDispatcher
- 负责分发 hook
- 决定 sync / async / async_rewake

2. PolicyGate
- 读取 runtime state
- 读取 policy
- 判断是否允许 block / rewrite / feedback

3. BudgetManager
- 跟踪 in-flight / output / wake / time budgets
- 实施 strategy choices

4. ReentryGuard
- dedupe / loop detection / wake provenance
- 防止 self-wake / child-parent loop

5. TraceSink
- 统一记录 hook lifecycle
- 统一结构化输出

这样 runner 不再只是“执行一个事件的所有 hook”，而是“一个控制面”。

---

## 8. Budget 管理设计

建议至少设计 3 层 budget：

### 8.1 per-turn budget
用于限制一次逻辑轮次内：
- hook count
- async wake count
- temporary output bytes
- total runtime

### 8.2 per-agent budget
用于限制单个 agent 的行为：
- max rewrites
- max async hooks
- max wake events
- max feedback attachments

### 8.3 per-session budget
用于限制全 session：
- max concurrent hooks
- max total rewakes
- max total output
- max number of subagent spawns

这些都不是单纯 cap，而是治理策略。

---

## 9. Loop guard 设计

推荐增加：

```rust
struct WakeKey {
    event: HookEvent,
    agent_id: String,
    turn_id: String,
    matcher: Option<String>,
    payload_hash: String,
}
```

LoopGuard 维护：
- seen wake keys
- repeated count
- wake depth
- max consecutive wake threshold
- parent/child relationship

当满足以下条件时：
- same wake key repeated
- loop depth exceeded
- child self-wakes parent repeatedly

系统应：
- ignore duplicate
- trace it
- block subsequent re-entry
- require operator approval or policy override

---

## 10. 审计记录设计

建议新增如下结构：

```rust
struct HookTraceRecord {
    session_id: Option<String>,
    agent_id: Option<String>,
    parent_agent_id: Option<String>,
    turn_id: Option<String>,
    event: HookEvent,
    hook_label: String,
    hook_kind: String,
    mode: HookMode,
    role: HookRole,
    trust_level: HookTrustLevel,
    decision: Option<String>,
    reason: Option<String>,
    exit_code: Option<i32>,
    duration_ms: Option<u128>,
    output_summary: Option<String>,
    wake_depth: u32,
    budget_exhausted: bool,
    loop_detected: bool,
    created_at: SystemTime,
}
```

它的价值在于：
- 可以解释 block / rewrite / feedback 是怎么发生的
- 可以分析是否因为 budget 限制而中断
- 可以分析是否存在 wake loop
- 可以回放整个 hook lifecycle

---

## 11. 最关键的实施顺序

### 第一阶段：State model
优先新增：
- SessionRuntimeState
- AgentRuntimeState
- TurnRuntime
- runtime metadata in HookContext

目标：
- 让一切 hook 都知道自己属于哪个 session / agent / turn

### 第二阶段：Policy layer
优先新增：
- HookRole
- HookTrustLevel
- HookCapabilitySet
- HookPolicyRule

目标：
- 把 event rule 变成 runtime policy

### 第三阶段：Budget + Loop
优先新增：
- BudgetManager
- ReentryGuard
- WakeKey + dedupe
- max depth / repeated wake logic

目标：
- 解决 long-lived multi-agent session 的 uncontrolled wake / fanout

### 第四阶段：Audit / Trace
优先新增：
- HookTraceRecord
- TraceSink
- runtime audit export

目标：
- 让系统可以解释过去，能够回放与诊断

---

## 12. 对当前项目的最终判断

当前代码已经具备以下价值：

- 事件定义已经统一
- decision semantics 已集中
- runtime 已经具备安全边界约束
- session/subagent identity 已开始显式化
- async / wake / output / in-flight 已有工程治理

这已经说明项目已经越过“简单 hook executor”的阶段，走到了“runtime with governance”阶段。

但它还未完成“multi-agent governance runtime”的最后一环：  
统一的 runtime state + policy layer + budget + loop guard + audit trace。

如果顺着这个路线继续推进，Shadow 的 hook system 就可以从“强大的运行时基础设施”升级为“真正可治理的多代理框架”。

---


# Shadow Hook Runtime 重构计划（按 Rust 文件拆分）

本文档面向开发实现，详细说明如何把当前的 hook runtime 从“工程化的 hook runner”继续升级为“治理型 multi-agent runtime”。这里重点落在两份文件：

- `crates/shadow-hooks/src/event.rs`
- `crates/shadow-hooks/src/runner.rs`

这个方案不是扩展新功能，而是把现有好的基础能力继续抽象成：
- 统一 runtime state
- 策略化 policy
- budget management
- wake / loop guard
- trace / audit

---

## 1. 重构目标

当前实现已经有很多优秀基础设施：
- 事件枚举已集中
- decision 语义已集中
- env whitelist / vault / timeout / output cap 已具备工程意识
- session/subagent identity 已显式化
- async / async_rewake / in-flight / rewake bounded store 已构成可用运行时

但它仍然缺少一层“治理抽象”，导致它更像“一个强健的 hook executor”，而不是“一个完整的 runtime governor”。

因此，下一步重构的关键不是再加 event，而是把“运行时治理”融到现有结构中。

---

## 2. 重构总原则

1. 不破坏现有 event vocabulary
   - 保持 HookEvent 作为事件源头
   - 把 policy 抽象从 event 之上扩展出来

2. 不破坏现有 decision semantics
   - 继续保留 `allow_decisions(event)` 作为基础 fallback
   - 新增 runtime-aware 版本 `allowed_decisions_for(...)`

3. 不让 runner 成为大而全的单体
   - runner 负责 orchestrate
   - policy / budget / guard / trace 分开职责

4. 让 trace 成为一等公民
   - 每个 hook dispatch 都要有结构化 trace record

---

## 3. `event.rs` 重构方案

`event.rs` 的主要重构方向是：从“只定义事件”升级为“定义事件 + 角色 + 权限 + 策略”。

### 3.1 新增：HookRole

建议新增以下枚举：

```rust name=event.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookRole {
    MainAgent,
    Subagent,
    System,
    External,
}
```

作用：
- 区分主 agent / 子代理 / 系统 hook / 外部 hook
- 为不同角色赋予不同能力

---

### 3.2 新增：HookTrustLevel

```rust name=event.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookTrustLevel {
    System,
    Trusted,
    User,
    Untrusted,
}
```

作用：
- 区分 hook 的信任级别
- 决定是否允许读取 prompt / tool_input / cwd / vault / env

---

### 3.3 新增：HookCapabilitySet

```rust name=event.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HookCapabilitySet {
    pub can_block: bool,
    pub can_rewrite: bool,
    pub can_feedback: bool,
    pub can_async: bool,
    pub can_spawn_subagent: bool,
    pub can_read_vault: bool,
    pub can_access_prompt: bool,
    pub can_access_tool_input: bool,
    pub can_access_cwd: bool,
    pub can_write_session_env: bool,
}
```

作用：
- 这是“权限能力簇”
- runner / policy gate 会检查它，而不是只看 event

---

### 3.4 新增：DecisionPermission

```rust name=event.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DecisionPermission {
    pub allow_block: bool,
    pub allow_rewrite: bool,
    pub allow_feedback: bool,
    pub allow_continue: bool,
    pub allow_async: bool,
    pub allow_background: bool,
}
```

作用：
- 这是 event + role + trust + mode 计算后的最终权限
- 它是运行时真正使用的 decision metadata

---

### 3.5 新增：HookPolicyRule

```rust name=event.rs
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookPolicyRule {
    pub event: HookEvent,
    pub role: HookRole,
    pub trust: HookTrustLevel,
    pub mode: HookMode,
    pub capabilities: HookCapabilitySet,
    pub decisions: DecisionPermission,
}
```

作用：
- 每条 rule 是一个单独策略
- 以后可以配置化加载、持久化、可审计

---

### 3.6 扩展：allowed_decisions_for

保留原有的 `allowed_decisions(event)` 作为基础 fallback。新增新的版本：

```rust name=event.rs
#[must_use]
pub fn allowed_decisions_for(
    event: HookEvent,
    role: HookRole,
    trust: HookTrustLevel,
    mode: HookMode,
) -> DecisionPermission {
    // runtime-aware gate
}
```

建议其行为：
- 先用兼容层回落到旧规则
- 然后按 role / trust / mode 做修正
- 最终返回 DecisionPermission

例如规则逻辑如下：
- `PreToolUse`:
  - MainAgent + trusted/system: block + rewrite + async allowed
  - Subagent: block maybe allowed, rewrite restricted
  - External: block disabled
- `PostToolUse`:
  - allow feedback only for trusted/system or main agent
  - not for external / untrusted
- `Stop` / `SubagentStop`:
  - system/main agent can block
  - subagent block may be restricted or downgraded

---

### 3.7 建议保留旧 API，保持兼容

```rust name=event.rs
#[must_use]
pub fn allowed_decisions(event: HookEvent) -> DecisionSet
```

这仍然保留，用作：
- old tests
- fallback for legacy behavior
- compatibility in limited contexts

---

### 3.8 迁移重点

event.rs 不应该只承担 event vocabulary 这一层职责，它还需要承担：

- role policy
- trust policy
- permissions
- decision gating

这一步是“从事件表升级为治理表”的关键。

---

## 4. `runner.rs` 重构方案

`runner.rs` 需要从“单体执行器”升级为“runtime orchestrator + policy gate + trace + budget + guard”。

---

### 4.1 新增：SessionRuntimeState

建议新增：

```rust name=runner.rs
#[derive(Debug, Clone, Default)]
pub struct SessionRuntimeState {
    pub session_id: Option<String>,
    pub turn_id: Option<String>,
    pub active_agents: Vec<String>,
    pub current_agent: Option<String>,
    pub budget: SessionBudget,
    pub wake_state: WakeState,
    pub trace: Vec<HookTraceRecord>,
}
```

作用：
- 统一 session 级状态
- 让 hook 和 wake 都能看到整个 session 状态
- 供 policy gate / budget manager / trace sink 共同使用

---

### 4.2 新增：AgentRuntimeState

```rust name=runner.rs
#[derive(Debug, Clone, Default)]
pub struct AgentRuntimeState {
    pub agent_id: String,
    pub parent_agent_id: Option<String>,
    pub role: HookRole,
    pub trust: HookTrustLevel,
    pub active_hooks: Vec<String>,
    pub decision_history: Vec<String>,
    pub budget: AgentBudget,
    pub wake_depth: u32,
    pub loop_guard: LoopGuardState,
}
```

作用：
- 这才是“真正的 agent governor”
- 让每个 agent 都有自己的治理状态
- 后续实现 `subagent` 和 `parent-agent` 协同很自然

---

### 4.3 新增：SessionBudget / AgentBudget

```rust name=runner.rs
#[derive(Debug, Clone, Default)]
pub struct SessionBudget {
    pub max_concurrent_hooks: usize,
    pub max_wake_events_per_turn: usize,
    pub max_total_output_bytes: usize,
    pub max_total_runtime_ms: u128,
}

#[derive(Debug, Clone, Default)]
pub struct AgentBudget {
    pub max_rewrites_per_turn: usize,
    pub max_feedback_per_turn: usize,
    pub max_async_hooks_per_turn: usize,
    pub max_wake_depth: u32,
}
```

作用：
- 真正的 policy-driven budget
- 不是单纯 `MAX_CONCURRENT_BACKGROUND_HOOKS` 这种硬编码死值

---

### 4.4 新增：WakeState 与 LoopGuardState

```rust name=runner.rs
#[derive(Debug, Clone, Default)]
pub struct WakeState {
    pub pending: Vec<WakeEvent>,
    pub processed: Vec<WakeEvent>,
    pub current_depth: u32,
    pub max_depth: u32,
}

#[derive(Debug, Clone, Default)]
pub struct LoopGuardState {
    pub seen_keys: Vec<String>,
    pub last_seen: Option<std::time::SystemTime>,
    pub repeated_count: usize,
}
```

作用：
- 处理 async_rewake loop
- 去重
- 检测 continued re-entry
- 保护主 agent / 子 agent 不被 wake 风暴拖死

---

### 4.5 新增：HookTraceRecord

这很重要，必须在 `runner.rs` 中定义：

```rust name=runner.rs
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookTraceRecord {
    pub session_id: Option<String>,
    pub agent_id: Option<String>,
    pub parent_agent_id: Option<String>,
    pub turn_id: Option<String>,
    pub event: HookEvent,
    pub hook_label: String,
    pub kind: String,
    pub mode: HookMode,
    pub role: HookRole,
    pub trust: HookTrustLevel,
    pub decision: Option<String>,
    pub reason: Option<String>,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<u128>,
    pub output_summary: Option<String>,
    pub wake_depth: u32,
    pub budget_exhausted: bool,
    pub loop_detected: bool,
    pub created_at: std::time::SystemTime,
}
```

作用：
- 统一 hook lifecycle trace
- 决策与执行都能审计
- 支持后续 debug / replay / observability

---

### 4.6 新增：PolicyGate

建议新增到 runner.rs：

```rust name=runner.rs
pub struct PolicyGate;
impl PolicyGate {
    pub fn validate(
        &self,
        event: HookEvent,
        context: &HookContext,
        role: HookRole,
        trust: HookTrustLevel,
        mode: HookMode,
    ) -> Result<DecisionPermission, HookError>;
}
```

作用：
- 统一处理 policy 的 runtime gate
- 事件 / 角色 / 信任 / mode 一起判断
- 把 `allowed_decisions(event)` 抽到运行时 policy 之上

---

### 4.7 新增：BudgetManager

```rust name=runner.rs
pub struct BudgetManager;

impl BudgetManager {
    pub fn check_session_budget(
        &self,
        state: &SessionRuntimeState,
        event: HookEvent,
    ) -> Result<(), HookError>;

    pub fn check_agent_budget(
        &self,
        state: &AgentRuntimeState,
        event: HookEvent,
    ) -> Result<(), HookError>;
}
```

作用：
- 统一检查资源预算
- 只有通过检查才允许实际分发
- 如果超限，返回 classified failure / policy block

---

### 4.8 新增：ReentryGuard

```rust name=runner.rs
pub struct ReentryGuard;

impl ReentryGuard {
    pub fn should_allow_wake(
        &self,
        wake: &WakeEvent,
        agent_state: &AgentRuntimeState,
        session_state: &SessionRuntimeState,
    ) -> bool;

    pub fn record_wake(
        &self,
        wake: WakeEvent,
        agent_state: &mut AgentRuntimeState,
        session_state: &mut SessionRuntimeState,
    );
}
```

作用：
- 处理重复 wake
- 处理循环唤醒
- 处理子代理和父代理 loop

---

### 4.9 新增：WakeEvent

```rust name=runner.rs
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeEvent {
    pub event: HookEvent,
    pub agent_id: String,
    pub parent_agent_id: Option<String>,
    pub turn_id: Option<String>,
    pub matcher: Option<String>,
    pub payload_hash: String,
    pub created_at: std::time::SystemTime,
}
```

作用：
- 用于 dedupe / loop detection
- 统一 wake provenance

---

### 4.10 重构 `HookRunner`

当前 `HookRunner` 里有很多职责，建议保持其核心接口，但内部职责需要拆分。

建议保留：

```rust name=runner.rs
pub struct HookRunner {
    registry: Arc<HookRegistry>,
    env: Arc<dyn EnvSource>,
    agent_runner: Option<Arc<dyn AgentHookRunner>>,
    vault: Option<Arc<dyn VaultResolver>>,
    in_flight: Arc<std::sync::Mutex<Vec<InFlightHook>>>,
    rewake_notices: Arc<std::sync::Mutex<Vec<HookRewakeNotice>>>,
    rewake_notify: Arc<tokio::sync::Notify>,
    background_gate: Arc<tokio::sync::Semaphore>,
}
```

但新增以下字段：

```rust name=runner.rs
pub struct HookRunner {
    // existing fields...
    policy_gate: Arc<PolicyGate>,
    budget: Arc<BudgetManager>,
    reentry_guard: Arc<ReentryGuard>,
    session_state: Arc<Mutex<SessionRuntimeState>>,
    agent_state: Arc<Mutex<HashMap<String, AgentRuntimeState>>>,
    trace: Arc<Mutex<Vec<HookTraceRecord>>>,
}
```

并新增：

```rust name=runner.rs
impl HookRunner {
    pub fn with_runtime_state(
        mut self,
        session_state: SessionRuntimeState,
        agent_state: HashMap<String, AgentRuntimeState>,
    ) -> Self;

    pub fn evaluate_policy(
        &self,
        event: HookEvent,
        context: &HookContext,
        role: HookRole,
        trust: HookTrustLevel,
        mode: HookMode,
    ) -> Result<DecisionPermission, HookError>;

    pub fn enforce_budget(
        &self,
        state: &SessionRuntimeState,
        agent: &AgentRuntimeState,
        event: HookEvent,
    ) -> Result<(), HookError>;

    pub fn record_trace(
        &self,
        record: HookTraceRecord,
    );

    pub fn take_trace(&self) -> Vec<HookTraceRecord>;
}
```

---

### 4.11 `run()` 方法重构方向

当前 `run()` 逻辑主要做了：
- 查 hooks
- 执行 hook
- aggregate decision
- break on block

建议新增的运行时流程为：

```rust name=runner.rs
pub async fn run(
    &self,
    event: HookEvent,
    context: &HookContext,
    matcher: Option<&str>,
    role: HookRole,
    trust: HookTrustLevel,
) -> Result<HookRunSummary, HookError> {
    // 1. policy gate
    // 2. budget check
    // 3. runtime state read
    // 4. dispatch hooks
    // 5. aggregate decision
    // 6. write trace
    // 7. update runtime state
}
```

注意：这里需要在调用处固定 `role` / `trust`，不能只靠 `event` 去推断。

---

### 4.12 迁移重点

runner.rs 重构最重要的是把“执行逻辑”从“统一大函数”拆成以下构成：

- dispatcher
- policy gate
- budget manager
- reentry guard
- trace sink

也就是说，runner 不再只负责“执行命令”，而是负责“治理一次 hook lifecycle”。

---

## 5. 建议新增文件（如果允许拆更多文件）

如果后面重构允许新增模块，最好拆成：

- `crates/shadow-hooks/src/runtime.rs`
- `crates/shadow-hooks/src/policy.rs`
- `crates/shadow-hooks/src/budget.rs`
- `crates/shadow-hooks/src/trace.rs`
- `crates/shadow-hooks/src/wake.rs`

这样职责更清楚，文件会更小，也更容易维护。

如果项目当前强烈偏好保持两三个文件，至少要做：
- `event.rs`：policy + capability + rules
- `runner.rs`：runtime state + policy gate + budget + guard + trace

---

## 6. 核心实施顺序

### 第一阶段：最小改造
目标：
- 不破坏现有行为
- 先新增 role / trust / policy-aware API

实施步骤：
1. 在 event.rs 中新增 HookRole / HookTrustLevel / HookCapabilitySet
2. 在 event.rs 中实现 `allowed_decisions_for(...)`
3. 保留原 `allowed_decisions(event)`，作为 fallback
4. 在 runner.rs 中增加 `PolicyGate` stub，先接入到 `run()`

---

### 第二阶段：State model
目标：
- 让 hook run 有真正的 runtime state

实施步骤：
1. 新增 SessionRuntimeState
2. 新增 AgentRuntimeState
3. HookContext 增加 runtime metadata
4. `HookRunner` 维护 session_state / agent_state

---

### 第三阶段：Budget + Loop
目标：
- 做真正的治理控制

实施步骤：
1. 新增 SessionBudget / AgentBudget
2. 新增 BudgetManager
3. 新增 WakeEvent / WakeState / ReentryGuard
4. 在 async_rewake path 接入 wake dedupe

---

### 第四阶段：Trace / Audit
目标：
- 让 multi-agent runtime 可解释

实施步骤：
1. 新增 HookTraceRecord
2. `record_trace()` 在每次 dispatch / finish / block 时写入
3. 在 runner 里暴露 `take_trace()`
4. 输出审计日志 / 可查询结构

---

## 7. 最后给开发的简要结论

当前 `event.rs` 和 `runner.rs` 已经是一个非常好的工程基础。  
下一步的关键，不是继续堆 event，而是将当前运行时升级成：

- runtime state aware
- policy aware
- budget aware
- loop aware
- trace aware

也就是说，下一版本的关键字不是“更多 hook”，而是“更强的 runtime governance”。

如果做得对，Shadow 的 hook 运行时将从“可靠的 hook executor”升级为“真正治理型 multi-agent runtime”。
