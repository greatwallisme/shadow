2026-10-25

# shadow-hooks 优化方案：把可空事件负载收进一个 payload

## 一、现状

| 项 | 值 |
| --- | --- |
| `shadow-hooks` 生产 LOC | 2,424 |
| `crates/shadow-hooks/src/runner.rs` 生产段 | 1,631 行（全文件 1,714，测试在 `src/tests.rs`） |
| `AsyncTask` 字段 | **20** |
| `HookContext` 字段 | 13 |

`AsyncTask`（`crates/shadow-hooks/src/runner.rs:1642`）是异步 hook 派发给后台任务的
**自有信封**——spawn 之后 dispatcher 不再持有任何东西，所以它必须把所有 dispatch
输入复制一份进去。

### 1.1 复制现场：12 个字段逐字 clone

`background_task`（`runner.rs:716`）构造 `AsyncTask` 时，12 个字段是对
`HookContext` 的逐字 `clone`：

```rust
AsyncTask {
    hook_event: event,
    tool_name: context.tool_name.clone(),      // ┐
    tool_input: context.tool_input.clone(),    // │
    message: context.message.clone(),          // │
    command: context.command.clone(),          // │
    cwd: context.cwd.clone(),                  // │ 12 个字段
    old_cwd: context.old_cwd.clone(),          // │ 与 HookContext
    new_cwd: context.new_cwd.clone(),          // │ 逐字对应
    added_dir: context.added_dir.clone(),      // │
    dirs: context.dirs.clone(),                // │
    session_id: context.session_id.clone(),    // │
    effort: context.effort.clone(),            // │
    subagent: context.subagent,                // ┘
    allowed_env_vars: hook.spec.allowed_env_vars.clone(),
    env_spec: hook.spec.env.clone(),
    vault: self.vault.clone(),
    timeout: hook.spec.timeout,
    command_kind: hook.spec.command.clone(),
    agent_runner: self.agent_runner.clone(),
    env_file: session_env_file(context, event, hook_index),
}
```

字段集合的精确关系：

| 类别 | 字段 |
| --- | --- |
| 与 `HookContext` 同名同义 | `tool_name` `tool_input` `message` `command` `cwd` `old_cwd` `new_cwd` `added_dir` `dirs` `session_id` `effort` `subagent`（12 个） |
| 仅 `AsyncTask` 有 | `hook_event` `allowed_env_vars` `env_spec` `vault` `timeout` `command_kind` `agent_runner` `env_file`（8 个） |
| 仅 `HookContext` 有 | `session_env_dir`（1 个，且 `AsyncTask` 把它写成 `None`） |

### 1.2 更糟的是反向重建

`AsyncTask::run`（`runner.rs:1669`）在后台把 `HookContext` **重新拼回来**：

```rust
let context = HookContext {
    tool_name: self.tool_name.clone(),      // 又 clone 一遍
    tool_input: self.tool_input.clone(),
    message: self.message.clone(),
    command: self.command.clone(),
    cwd: self.cwd.clone(),
    old_cwd: self.old_cwd.clone(),
    new_cwd: self.new_cwd.clone(),
    added_dir: self.added_dir.clone(),
    dirs: self.dirs.clone(),
    session_id: self.session_id.clone(),
    effort: self.effort.clone(),
    subagent: self.subagent,
    session_env_dir: None,
};
```

于是同一次 dispatch 里，这 12 个字段被 `clone` **两遍**：一次进 `AsyncTask`，
一次在后台重建 `HookContext`。而 `HookContext` 是 `#[derive(Clone)]`
（`event.rs:394`）——**一次 `context.clone()` 就能替代这 12 行**。

这就是「打补丁」的典型形态：每次新增一个 hook 事件负载（`cwd_changed` 加
`old_cwd`/`new_cwd`、`dir_added` 加 `added_dir`/`dirs`），都要在**三个地方**
同步加：`HookContext` 一个字段、`AsyncTask` 一个字段、两处构造各一行。
2026-10-30 的 `cwd_changed` 修复（`runner.rs:1650` 的注释记录了「前置版本给两个
字段都写了 None」）正是漏了第三处的产物。

## 二、设计：`AsyncTask` 持有 `HookContext` 而不是展开它

```rust
struct AsyncTask {
    hook_event: HookEvent,
    /// The dispatch inputs, moved wholesale. `HookContext` is `Clone` and
    /// every one of its fields is consumed verbatim by the background run,
    /// so flattening it into parallel fields (the pre-fix shape) only created
    /// two places to forget when a new event payload arrives.
    context: HookContext,
    allowed_env_vars: Vec<String>,
    env_spec: Vec<(String, String)>,
    vault: Option<Arc<dyn VaultResolver>>,
    timeout: std::time::Duration,
    command_kind: HookCommand,
    agent_runner: Option<Arc<dyn AgentHookRunner>>,
    env_file: Option<PathBuf>,
}
```

字段数从 20 降到 **9**，且「新增一个事件负载」从三个地方变成一个地方
（只加 `HookContext` 的字段）。

`background_task` 变成：

```rust
fn background_task(&self, hook: &Hook, event: HookEvent, context: &HookContext, hook_index: usize) -> AsyncTask {
    AsyncTask {
        hook_event: event,
        context: context.clone(),
        allowed_env_vars: hook.spec.allowed_env_vars.clone(),
        env_spec: hook.spec.env.clone(),
        vault: self.vault.clone(),
        timeout: hook.spec.timeout,
        command_kind: hook.spec.command.clone(),
        agent_runner: self.agent_runner.clone(),
        env_file: session_env_file(context, event, hook_index),
    }
}
```

`AsyncTask::run` 变成：

```rust
async fn run(&self, env: &dyn EnvSource) -> Result<(Option<i32>, String, String), HookError> {
    run_command_kind(
        &self.command_kind,
        self.hook_event,
        &self.context,          // 不再重建
        HookIO { /* ... */ },
        self.timeout,
        self.agent_runner.as_deref(),
    )
    .await
}
```

## 三、一处必须保留的差异

`AsyncTask` 现在的 `run` 把 `session_env_dir` 写成 `None`，而 `HookContext`
在同步路径里可能带值。这不是遗漏，是有意的：`env_file`（
`runner.rs:108` 的 `session_env_file`）已经在 dispatch 时算好了绝对路径，
后台不需要原始目录。

收进 `context` 之后这个差异仍然要保留：

```rust
fn background_task(&self, ...) -> AsyncTask {
    let mut context = context.clone();
    // The env-file path is resolved at dispatch time (`env_file`); the
    // background run must not re-derive it, so the directory is cleared
    // here — the pre-fix code expressed this by simply not copying the
    // field, which is also why a new payload field could be forgotten.
    context.session_env_dir = None;
    AsyncTask { /* ... */ context, /* ... */ }
}
```

## 四、`HookContext` 自身的 8 个可空负载

更根本的问题是：`HookContext` 的 13 个字段里有 **8 个是 Option，且互斥**——
`old_cwd`/`new_cwd` 只在 `CwdChanged` 有值，`added_dir`/`dirs` 只在
`DirAdded` 有值，`tool_name`/`tool_input` 只在工具事件有值，
`message` 只在 prompt 事件有值，`command` 只在权限事件有值。

这是「用可空字段表达枚举」的教科书形态。正确的表达是：

```rust
pub struct HookContext {
    /// Fields every event carries.
    pub cwd: PathBuf,
    pub session_id: Option<String>,
    pub effort: Option<String>,
    pub subagent: bool,
    pub session_env_dir: Option<PathBuf>,
    /// What this event is about. Exactly one variant per event kind, so a
    /// hook dispatcher can no longer read `old_cwd` on a tool event and find
    /// `None` for a reason unrelated to the event it is handling.
    pub payload: EventPayload,
}

#[derive(Debug, Clone)]
pub enum EventPayload {
    None,
    Tool { name: String, input: Option<serde_json::Value> },
    Prompt { message: String },
    Permission { command: String },
    CwdChanged { from: PathBuf, to: PathBuf },
    DirAdded { dir: PathBuf, all: Vec<String> },
}
```

字段从 13 降到 5 + 1 个 enum。

## 五、但第 3 节必须分两步做，且第 2 步有条件

`HookContext` 的字段是 `pub`，构造点遍布 `shadow-core`（`agent/turn.rs`
的 `hook_identity_context` 等）与 `shadow-cli`。一次性改成 enum 会波及大量调用点。

**因此：**

- **第 1 步（本文主要方案）**：`AsyncTask` 收 `HookContext`。这是内部改动，
  外部零影响，收益是去掉 12 组双向 clone 和「三处同步」的陷阱。
- **第 2 步（`EventPayload` enum）**：需要先统计全部构造点。

第 2 步的实际前置条件（施工前必须量出来，不能假设）：

```bash
rg -n 'HookContext \{' crates --glob '*.rs' | grep -v '/tests/' | wc -l
```

如果构造点超过 20 处，第 2 步应该拆成「先给 `HookContext` 加一个
`payload: EventPayload` 字段且保留旧字段（并行期），迁移完调用点后再删旧字段」，
而不是一次性切换。

## 六、必须保留的约束

- [ ] hook 子进程的环境变量集合不变：`SHADOW_SESSION_ID` / `SHADOW_EFFORT` /
      `SHADOW_SUBAGENT` / `SHADOW_ENV_FILE` / `SHADOW_OLD_CWD` / `SHADOW_NEW_CWD`
      的「存在即标记、缺失即无」语义
- [ ] `env_file` 在 dispatch 时解析、后台不重新推导
- [ ] `subagent: bool` 的「主会话完全不导出该 key」语义（不是空值）
- [ ] `HookIO` 的 `allowed_env_vars` / `spec_env` / `vault` 解析时机
- [ ] 异步 hook 永不阻塞 dispatch（contract 013）
- [ ] `asyncrewake` 的完成记录写入 `rewake_sink`（contract 085）
- [ ] 退出 reaper 能看到 in-flight 任务（contract 184 F4）
- [ ] `exit_failure_message` 的单源（contract 088）：信号死亡 ≠ ok

## 七、收益

| 项 | 现在 | 优化后 |
| --- | --- | --- |
| `AsyncTask` 字段 | 20 | 9 |
| 每次 dispatch 的重复 clone | 12 字段 × 2 遍 | 1 次 `context.clone()` |
| 新增事件负载要改的地方 | `HookContext` + `AsyncTask` + 2 处构造 = 4 | 1（第 2 步后仍是 1） |
| `cwd_changed` 类遗漏的可能性 | 成立（曾发生） | 消除 |

## 八、施工顺序

1. `AsyncTask` 改持有 `context`，`run` 不再重建。跑
   `cargo test -p shadow-hooks`（`src/tests.rs` 2,719 行）。
2. 确认 `session_env_dir = None` 的语义用显式赋值保留（第 3 节）。
3. 统计 `HookContext {` 构造点数量，决定第 2 步（`EventPayload`）的实现形态。
4. 做第 2 步。

## 九、风险

**风险 1：`HookContext::default()` 被用作占位，收进 `AsyncTask` 后行为不变，
但 `EventPayload::None` 的引入会让 default 语义变模糊。**
对治：第 1 步不引入 `EventPayload`，`HookContext` 保持原样。

**风险 2：`src/tests.rs` 的 2,719 行测试直接构造 `AsyncTask`。**
它们在同模块内，改字段名即可；测试名不动。
