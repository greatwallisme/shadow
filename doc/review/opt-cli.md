2026-10-25

# shadow-cli 优化方案：拆掉中央协调器

## 一、现状

| 项 | 值 |
| --- | --- |
| `shadow-cli` 生产 LOC | 23,944 |
| `crates/shadow-cli/src/interactive.rs` 生产段 | 10,852 行（全文件 24,593，测试段 13,107 / 331 个 `#[test]`） |
| `crates/shadow-cli/src/run.rs` 生产段 | 5,336 行（全文件 16,328） |
| 直接引用的兄弟 crate | **26 个** |

### 1.1 引用密度

`shadow-cli/src/**` 对各 crate 的符号引用次数：

```
shadow-protocol 670   shadow-core 660    shadow-config 320
shadow-provider 244   shadow-tui  213    shadow-rollout 189
shadow-mcp      124   shadow-hooks 98    shadow-commands 91
shadow-execpolicy 83  shadow-lua   54    shadow-memory  53
shadow-diag      30   shadow-flags 24    shadow-skills  20
shadow-instructions 18 shadow-server 12  shadow-sandbox 11
shadow-lsp       11   shadow-vault  8    shadow-contract 7
shadow-agents     4   shadow-sdk    3    shadow-sanitize 3
shadow-audit      3   shadow-webui  1
```

`interactive.rs` 一个文件里就有 **471 行**出现 `shadow_core::` 或 `shadow_tui::`。

这不是「依赖多」的问题——CLI 是入口，装配所有子系统是它的职责。问题是
**装配职责与决策职责没有分开**，所以任何子系统的改动都会波及 CLI 的同一批文件。

### 1.2 三个巨型函数

`crates/shadow-cli/src/interactive.rs` 生产段里有三个函数占了 45% 的行数：

| 函数 | 行范围 | 规模 | 职责 |
| --- | --- | --- | --- |
| `event_loop` | 3912–6225 | **2,313 行** | 键盘/事件分发 |
| `submit_route` | 6492–7609 | **1,118 行** | 提交行路由（`SubmitRoute` 各变体） |
| `drive_turn` | 7899–9209 | **1,311 行** | 驱动一个回合：提交、订阅、排空事件、写 model |

`submit_route` 的结构是这一组里最值得看的：

```rust
match route_submit(line) {
    SubmitRoute::Quit => { /* ... */ }
    SubmitRoute::Prompt => {}
    SubmitRoute::CompactSelect => { /* ... */ }
    SubmitRoute::Compact(instructions) => { /* ... 70 行 ... */ }
    SubmitRoute::Clear => { /* ... */ }
    SubmitRoute::Dream => { /* ... 78 行 ... */ }
    SubmitRoute::Remember(text) => { /* ... */ }
    SubmitRoute::Command(line) => { /* ... 90 行 ... */ }
    SubmitRoute::Mcp => { /* ... */ }
    SubmitRoute::Vault => { /* ... */ }
    SubmitRoute::Reload => { /* ... 90 行 ... */ }
    SubmitRoute::Cd(arg) => { /* ... */ }
    // ...
}
```

**`SubmitRoute` 枚举本身是对的**——它把「这一行是什么」的判定从处理里分离出来了。
但每个变体的处理体被内联在同一个函数里，于是：

- 15 个命令的处理逻辑共享一个 1,118 行的函数作用域；
- 每个处理体都能看到并改同一个局部状态集（`result_candidate`、`run`、
  `should_quit` 等）；
- 加一个斜杠命令 = 在这个函数里再插一段。

## 二、设计：三层分离

### 2.1 第 1 层：装配层（`assembly/`）

把「构造成什么」从「用它做什么」里抽出来。现在 `build_agent`
（`interactive.rs:591`，391 行）已经在做这件事，但它返回 18 个字段的
`TuiAssembly`，调用方再手工拆开。

```rust
// crates/shadow-cli/src/assembly/mod.rs

/// Everything one entry point resolves before the session exists. The SAME
/// assembly serves `run`, `interactive`, `rpc` and `serve`: each supplies its
/// own face decisions, never its own wiring order.
pub struct SessionAssembly {
    pub agent: AgentLoop,
    pub restored: Vec<Event>,
    pub store: Option<SessionStore>,
    pub lsp_manager: Option<Arc<LspManager>>,
    pub flags: Option<Arc<FlagState>>,
    pub profile: StartupProfile,
    // ...
}

pub struct AssemblyFaces {
    pub approval: Option<Arc<dyn ApprovalGate>>,
    pub question: Option<Arc<ParkQuestionGate>>,
    pub debug: Option<DebugSink>,
    pub no_approve: bool,
    pub interactive: bool,
}

impl SessionAssembly {
    pub async fn build(
        config: Option<Config>,
        selection: ResumeSelection,
        faces: AssemblyFaces,
        add_dirs: Vec<String>,
    ) -> Result<Self, String>;
}
```

三个好处：

1. `interactive.rs` 的 `build_agent` 与 `run.rs` 的装配段变成同一个调用；
2. 装配顺序约束（config precheck → provider → registry → limits → persistence seed）
   写在一个地方，而不是靠注释维持；
3. 子系统新增装配步骤时，只有 `assembly/` 一个文件要动。

### 2.2 第 2 层：命令层（`routes/`）

把 `submit_route` 的每个变体搬成独立函数，`SubmitRoute` 的 `match` 只做转发：

```rust
// crates/shadow-cli/src/routes/mod.rs
match route_submit(line) {
    SubmitRoute::Quit => self.on_quit(),
    SubmitRoute::Prompt => {}
    SubmitRoute::CompactSelect => self.on_compact_select(),
    SubmitRoute::Compact(i) => self.on_compact(&i).await,
    SubmitRoute::Clear => self.on_clear().await,
    SubmitRoute::Dream => self.on_dream().await,
    SubmitRoute::Remember(t) => self.on_remember(&t).await,
    SubmitRoute::Command(l) => self.on_command(&l).await,
    SubmitRoute::Mcp => self.on_mcp().await,
    SubmitRoute::Vault => self.on_vault().await,
    SubmitRoute::Reload => self.on_reload().await,
    SubmitRoute::Cd(a) => self.on_cd(a).await,
}
```

每个 `on_*` 是 `impl TuiSession` 上的一个方法，返回统一的控制信号：

```rust
/// What a route handler asks the loop to do next. Every handler ends with
/// one of these, so the loop's control flow is a single fact per route
/// instead of N mutable locals that any inlined body could set.
enum RouteOutcome {
    Continue,
    Quit,
    Redraw,
    RunTurn(Box<PendingTurn>),
}
```

这样 `submit_route` 从 1,118 行的处理体集合，变成一张 15 行的转发表。

### 2.3 第 3 层：回合驱动（`turn_feed/`）

`drive_turn`（1,311 行）做四件独立的事，混在一个函数里：

1. 提交 prompt（`agent.submit_prompt` / `submit_expanded_prompt`）；
2. 抓取快照（`ctx_snapshot` / `hit_rate_snapshot` / `compaction_active_handle` / `events_mirror`）；
3. 驱动 `agent.run_turn()` 并排空事件流到 model；
4. 收尾（持久化、model 更新、队列推进）。

拆成：

```rust
struct TurnFeed<'a> {
    agent: &'a mut AgentLoop,
    model: &'a mut Model,
    rx: broadcast::Receiver<Event>,
}

impl TurnFeed<'_> {
    fn snapshot(&self) -> TurnSnapshot;        // 第 2 件
    async fn drive(&mut self) -> TurnOutcome;  // 第 3 件
    fn settle(&mut self, outcome: TurnOutcome); // 第 4 件
}
```

第 1 件留在路由层（它本来就属于「提交了什么」）。

### 2.4 第 4 层：事件循环（`input/`）

`event_loop`（2,313 行）是键盘事件分发。它的处理对象是
`crossterm::event::Event` 与 `ApprovalSignal` / `QuestionSignal` / `MemoryEvent`
这几路 channel 的 `select!`。

拆分依据是**当前开了什么面板**——这个状态已经在 `Model` 里
（`approval` / `completion` / `mcp_panel` / `vault_panel` / `subagent_view` /
`status_panel` / `resume_picker` / `rewind_picker` / `rewind_choice` /
`compact_pivot` / `compact_direction` / `question` / `tasks_panel_open` / `help`）。

```rust
// crates/shadow-cli/src/input/mod.rs
/// The keyboard owner: exactly one of these is active per frame, derived
/// from the Model's panel state. Every arm has the same shape (key -> action),
/// so a new panel adds a variant and a handler, never a branch inside a
/// 2,300-line match.
enum KeyOwner {
    Panel(PanelKind),
    Completion,
    Editor,
}
```

这不是新机制——`Model` 里的 14 个 `Option<...Panel>` 已经在表达「谁是模态」。
现在的问题是这个事实没有被类型化，于是 `event_loop` 要靠嵌套 `if model.x.is_some()`
逐层判断。把 `KeyOwner` 提出来只是把这个已有事实命名。

## 三、必须保留的约束

- [ ] `event_loop` 里现有的每一条快捷键映射不变（含 `Ctrl-O` 展开、`Ctrl-R`
      子代理视图、`Ctrl-T` 任务面板、`Esc` 关面板、`?` 帮助）
- [ ] 模态纪律：面板打开时编辑器挂起、时间线不动
- [ ] 审批/提问的队列语义（2026-10-23 队列修复：队列而非错误）
- [ ] 提交队列 FIFO 与中断恢复（contract 223）
- [ ] `TuiAssembly` 的 18 个字段全部仍被消费（含 `fresh_session` 的
      post-first-turn auto title、`project_trusted` 的单次 config 读取）
- [ ] `--no-approve` 覆盖在装配时应用、在显示时读取 boolean 面
- [ ] `run` / `interactive` / `rpc` / `serve` 四个入口的装配**顺序**不变
- [ ] 退出漏斗：`Ctrl-C` 二次确认、SIGHUP/SIGTERM 归还终端、LSP 有序 reap
- [ ] `pty_e2e.rs` 的 4,117 行端到端测试必须继续全绿（它锁的是终端行为）

## 四、收益

| 项 | 现在 | 优化后 |
| --- | --- | --- |
| `interactive.rs` 生产行 | 10,852 | 目标 3,000 以内 |
| 单函数最大行数 | 2,313（`event_loop`） | 目标 400 以内 |
| 斜杠命令加一个的成本 | 在 1,118 行函数里插一段 | 加一个 `on_*` 方法 + 一个枚举变体 |
| 四入口装配点 | 各自手写 | `SessionAssembly::build` 一处 |
| 快捷键归属判断 | 嵌套 `is_some()` | `KeyOwner` 一个 enum |
| 能力 | 全集 | **全集不变** |

## 五、施工顺序

1. **`SubmitRoute` 拆函数**（收益最直接、风险最低）：每个变体搬成 `on_*`，
   `match` 变转发表。可以逐变体提交，每个都能单独验证。
2. **`drive_turn` 拆三段**：`snapshot` / `drive` / `settle`。
3. **`SessionAssembly` 抽取**：先让 `interactive` 用它（行为零变化），
   再让 `run` / `rpc` / `serve` 迁移。
4. **`KeyOwner` 提取**：从 `Model` 的面板状态派生，`event_loop` 的
   `match` 按 owner 分层。
5. **`event_loop` 按 owner 拆文件**。

每一步之后都要跑 `cargo test -p shadow-cli --test cli_contract`
（冻结表面回归）与 `pty_e2e`，因为 CLI 表面是本仓冻结项。

## 六、风险

**风险 1：`event_loop` 的 `select!` 分支与借用关系复杂，拆函数会撞借用检查器。**
这是真实风险：`agent` 是 `&mut`，`model` 也是 `&mut`，`rx` 是 `&mut`，
三者同时被多个分支使用。对治：`KeyOwner` 只在**决定阶段**用不可变借用
（`&Model`）算出归属，然后进入**执行阶段**才取 `&mut`。两阶段分离之后
借用冲突消失，这也是这次拆分的附带收益——现在混在一起正是借用纠缠的成因。

**风险 2：`pty_e2e` 的 4,117 行会因为时序变化而不稳。**
对治：拆分不改任何 `await` 点的相对顺序；每步之后单独跑 pty_e2e，
失败时先比对实际时序差而不是放宽断言。

**风险 3：装配层抽取会改变初始化顺序，进而改变缓存前缀。**
这是最需要警惕的一条。`compose_system_prompt` 的拼装次序是缓存前缀第一法则
的载体（contract 005/039）。对治：`SessionAssembly::build` 必须**逐行照搬**
现有顺序，不允许"顺手整理"；抽取后立即跑
`test_flag_flip_preserves_request_bytes` 与 provider spec 的前缀稳定性场景。
