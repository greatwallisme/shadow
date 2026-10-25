2026-10-25

# shadow-core / tooling + tools 面优化方案：端口按域分组

## 一、现状

`shadow-core` 的生产段 44,506 行里，工具面占：

| 文件 | 生产 LOC |
| --- | --- |
| `crates/shadow-core/src/tooling/mod.rs` | 2,845 |
| `crates/shadow-core/src/tools/mod.rs` | 2,241 |
| `crates/shadow-core/src/tools/orchestrator.rs` | 894 |
| `crates/shadow-core/src/tools/read_state.rs` | 1,479 |
| `crates/shadow-core/src/tooling/tasks.rs` | 892 |
| `crates/shadow-core/src/tools/ask.rs` | 1,306 |
| `crates/shadow-core/src/tools/park.rs` | 471 |
| `crates/shadow-core/src/tools/approval_park.rs` | 约 500 |
| 其余 tooling 子模块 | 约 4,000 |

`ToolContext`（`crates/shadow-core/src/tools/mod.rs:910`）**32 个 pub 字段**，
是每个工具调用都拿到的共享结构。

### 1.1 必须说清楚：这不是「端口太多」的问题

32 个字段里有 7 个是 `Option<Arc<dyn Trait>>` 端口：

| 端口 | 生产实现者 |
| --- | --- |
| `PermissionGate` | `PolicyGate`（`tools/mod.rs:358`）、`RestrictedGate`（子代理，`subagent/mod.rs:235`） |
| `ApprovalGate` | `ParkApprovalGate`（`tools/approval_park.rs:101`） |
| `SandboxGate` | 平台门控实现 + `StoreExemptSandbox`（测试豁免） |
| `SubagentRunner` | `TaskRunner`（`subagent/mod.rs:2481`） |
| `QuestionGate` | `ParkQuestionGate`（`tools/ask.rs:353`） |
| `LspEditHook` | `LspManager`（**跨 crate**：`shadow-lsp/src/manager.rs:943`） |
| `LspDiagnosticsSource` | `LspManager`（`shadow-lsp/src/manager.rs:951`） |

**用 trait 做端口是正确设计，不是反模式。** 它让 `shadow-lsp` 能实现 core 的端口
而不让 core 依赖 lsp，方向是对的。问题不在这里。

### 1.2 真正的问题：端口之外的东西也挂在同一处

剩下的 25 个字段里，混着五类**语义完全不同**的东西：

| 类别 | 字段 |
| --- | --- |
| 路径与工作目录 | `cwd`（`CwdSlot`） `additional_dirs` `additional_context` `task_root` `spill_dir` |
| 传输与远端 | `ssh` `ssh_session` `ssh_warnings` `bash_command_prefix` |
| 会话身份与上下文 | `session_id` `project_context` `session_env_dir` `session_env_requested` `effort` |
| 编辑与读取状态 | `file_history` `lsp_edit` `lsp_diagnostics` `read_state` |
| 调用与来源标记 | `call_id` `subagent_face` `queued_prompt_source` `lua_run_report` `accepts_images` `web_search` `timeout` |

后果：

1. **任何新增能力都触碰这个共享结构。** 加一个 web 搜索后端 = 加一个字段；
   加一个 LSP 面 = 加一个字段。这个 struct 是扩张热点。
2. **字段的可选性没有语义。** 17 个字段带 `Option`，但「为什么是 None」
   对每组都不同：有的是「这个宿主没配置」，有的是「测试环境」，
   有的是「这个 profile 不装」。读者无法从类型上区分。
3. **端口与数据混在一起。** 一个工具想知道「我的审批门是谁」和「我的 spill 目录
   在哪」，读的是同一个 struct 的两个字段，但前者是能力探测、后者是配置读取——
   两种心智模型。

## 二、设计：域分组，字段私有，能力通过方法探测

### 2.1 目标结构

```rust
pub struct ToolContext {
    /// Where this call runs and where its artifacts go.
    workspace: Workspace,
    /// The ports a tool consults to DECIDE whether it may act.
    gates: Gates,
    /// The ports a tool consults to OBSERVE or RECORD side effects.
    observers: Observers,
    /// Remote-execution configuration.
    remote: Remote,
    /// The session identity a tool may echo into its output.
    session: SessionFace,
    /// Per-call metadata the orchestrator hands down.
    call: CallMeta,
}
```

| 域 | 字段 | 数量 |
| --- | --- | --- |
| `Workspace` | `cwd` `additional_dirs` `additional_context` `task_root` `spill_dir` `read_state` `timeout` | 7 |
| `Gates` | `permission` `approval` `sandbox` `question` | 4 |
| `Observers` | `file_history` `lsp_edit` `lsp_diagnostics` `subagent` `lua_run_report` `skill_activations` | 6 |
| `Remote` | `ssh` `ssh_session` `ssh_warnings` `bash_command_prefix` | 4 |
| `SessionFace` | `session_id` `effort` `project_context` `session_env_dir` `session_env_requested` `accepts_images` `web_search` `queued_prompt_source` | 8 |
| `CallMeta` | `call_id` `subagent_face` `cancel` | 3 |

合计 32，一个不少。

`skill_activations` 归 `Observers`（不是 `SessionFace`）：它是工具被激活时写入的
观测记录槽（`tools/mod.rs:1022`，配 `with_skill_activations` 注入，
`tools/skill_activation.rs` 的 `SharedSkillActivations`），
与 `lua_run_report` 同类——工具往这里记"我做过什么"，而不是读会话身份。

### 2.2 统一的可空语义

现在 17 个字段带 `Option`——14 个是顶层 `Option<T>`（能力未安装），
3 个是 `Arc<RwLock<Option<..>>>`（值可空但槽恒在：`session_id` / `effort` /
`session_env_dir`）。两种可空语义混在一起，而「`None` 是拒绝还是未设置」
每条都得看注释。分组后，每组的 `Option` 有统一读法：

```rust
/// The ports that DECIDE. `None` means "this capability is not installed on
/// this host", which every caller must treat as a REFUSAL, never as an
/// allow — the headless default (an approval-gated call without a gate is
/// denied immediately, the same shape the pre-existing `approval: None`
/// already had).
#[derive(Debug, Clone, Default)]
pub struct Gates {
    pub permission: Option<Arc<dyn PermissionGate>>,
    pub approval: Option<Arc<dyn ApprovalGate>>,
    pub sandbox: Option<Arc<dyn SandboxGate>>,
    pub question: Option<Arc<dyn QuestionGate>>,
}
```

这条 doc 把「None 是拒绝还是允许」这一个当前靠各处注释维持的约定，变成类型上
一处的、可被测试钉住的规则。

### 2.3 保留 `ToolContext` 的所有现有访问路径

32 个字段都是 `pub`，全仓（含测试）有大量 `ctx.permission`、`ctx.cwd` 直接访问。
**不能一次性改成 `ctx.gates.permission`**，那会波及数百处调用。

分两步：

**第一步（本文方案的落地形态）**：字段私有关闭，同时为新路径提供**同名转发方法**：

```rust
impl ToolContext {
    /// The permission gate, if this host installed one.
    #[must_use]
    pub fn permission(&self) -> Option<&Arc<dyn PermissionGate>> {
        self.gates.permission.as_ref()
    }
    // ... 每个端口一个
}
```

**第二步**：调用点逐个从 `ctx.permission` 改成 `ctx.permission()`，改完一处
删一处旧路径。因为 `Option<&Arc<T>>` 和 `Option<Arc<T>>` 在几乎所有用法上
可以透明替换（`.as_ref()` 链、`if let Some(gate) = ctx.permission()` 后
`gate.ask(...)`），机械替换风险低。

### 2.4 工具侧不再按需自建

现在有些工具已经在自己解决「我需不需要这个端口」的问题，导致 `ToolContext`
出现 `subagent_face: bool`、`queued_prompt_source`、`lua_run_report` 这类
「为某个工具族定制的旁路字段」。

分组后，这类字段收进对应域，并且**移除「用 bool 标记我是谁」的模式**：

```rust
// 现在
pub subagent_face: bool,

// 分组后：由 CallMeta 表达调用来源，而不是一个可以被误设的 bool
pub enum CallOrigin { Main, Subagent }
```

`subagent_face: bool` 的语义是「这个 context 属于子代理」——它是一个
**来源标记**，和 `call_id` 同域。用 enum 表达后，「主循环」和「子代理」
互斥且穷尽，不存在 `subagent_face=false` 但实际在子代理里的不一致态。

## 三、`tooling/` 与 `tools/` 的边界

现在两个模块的名字几乎不区分：

| 模块 | 内容 |
| --- | --- |
| `tools/` | `Tool` trait、`ToolContext`、`ToolRegistry`、`ToolOrchestrator`、审批/提问/park 等基础设施 |
| `tooling/` | `builtin_registry` 与各内置工具实现（bash/read/write/edit/glob/grep/ssh/web/tasks/image...） |

`crates/shadow-core/src/tooling/mod.rs` 头部注释写的是
「Built-in tool implementations (contract 006)」，`tools/mod.rs` 写的是
「Tool system (contract 006): tool definitions, registry and orchestration」。

边界是清楚的（基础设施 vs 实现），但**名字不允许读者推断**。优化方向是
命名而非结构：

- `tools/` → `toolkit/`（基础设施）
- `tooling/` → `builtin/`（内置实现）

这是 `pub use` 层面的重命名，`shadow-sandbox`、`shadow-lua`、`shadow-mcp` 三处
外部引用（`shadow_core::tooling::builtin_registry`、`shadow_core::tools::*`）
需要同步。收益是可读性，代价是一次全仓符号替换。

**取舍建议：做。** 因为 `tools` 和 `tooling` 两个名字在 27 个 crate 的语境里
无法区分，而这个混淆是每次定位「这个函数该写哪」的真实成本。

## 四、必须保留的约束

- [ ] 7 个端口的 trait 定义与语义完全不变（`shadow-lsp` 的两处实现不能受影响）
- [ ] `Option<Arc<dyn X>>` 的 None 语义：**拒绝**，与现在一致
- [ ] `cwd` 仍是 `CwdSlot`（共享单元，`/cd` 后所有消费者看到新值）
- [ ] `additional_dirs` / `additional_context` 仍是共享 slot（contract 232 的
      「mid-session join 到达所有消费者」语义）
- [ ] `cancel` 仍是 `OnceLock<Arc<AtomicBool>>`（turn 的取消旗标，contract 153）
- [ ] `session_id` / `effort` / `session_env_dir` 仍是 `Arc<RwLock<..>>`
      （跨 context clone 共享）
- [ ] `read_state` / `file_history` 的单源语义（编辑前置读取、写前备份）
- [ ] `ToolContext::new(cwd, spill_dir)` 签名不变（全仓测试在用）

## 五、收益

| 项 | 现在 | 优化后 |
| --- | --- | --- |
| `ToolContext` 顶层字段 | 32 | 6 |
| `Option` 语义 | 17 个字段各自解释（14 顶层 + 3 槽内） | 每域一条统一规则 |
| 新增能力触碰点 | 顶层 struct | 对应域 |
| `subagent_face: bool` 不一致态 | 可能 | 结构上不可能（enum） |
| 端口 trait | 7 个 | **7 个不变** |
| 外部 crate 引用 | — | 需要一次符号替换（仅限重命名项） |

## 六、施工顺序

1. 抽出 6 个域 struct，`ToolContext` 改为持有它们；字段**先仍 pub**，
   保证编译通过、测试全绿。
2. 为每个原字段加同名转发方法。
3. 全仓把 `ctx.<field>` 改 `ctx.<field>()`，逐模块推进（`tooling/` 先、
   `tools/` 次、跨 crate 后）。
4. 关闭域内字段可见性（`pub(crate)` 或私有），确认 clippy 零警告。
5. 把 `subagent_face: bool` 改 `CallOrigin` enum。
6. 最后做 `tools/` → `toolkit/`、`tooling/` → `builtin/` 重命名。

第 1 步之后每一步都可以单独提交、单独验证，不需要一次做完。

## 七、风险

**风险 1：`ctx.<field>` 直接访问点极多，替换期长。**
对治：转发方法让第 1 步与第 3 步之间可以共存任意长时间，不阻塞其他工作。

**风险 2：`pub(crate)` 会打破 `shadow-lsp` / `shadow-mcp` 的访问。**
它们访问的是 trait 类型（`LspEditHook`），不是字段，所以不受影响；
但需在关闭可见性时逐 crate 编译确认。

**风险 3：重命名会破坏 spec 里的 `过滤:` 选择器。**
对治：spec 的过滤器绑的是测试名不是模块路径，重命名不改测试名即可。
施工后必须跑 `agent-spec lifecycle --code . specs/capabilities/shadow-core.spec.md`
和 `shadow-sandbox` / `shadow-lua` / `shadow-mcp` 的对应 spec。
