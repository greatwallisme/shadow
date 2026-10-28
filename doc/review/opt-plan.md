2026-10-25

# shadow 结构优化施工批次方案

本文是 `doc/review/opt-*.md` 那一批方案的**施工排程**。模块文档回答「改什么、为什么」，
本文回答「按什么顺序改、每批的边界在哪、每批怎么算通过」。

原则不变：**只优化，不简化**。每一批都保留全部能力，只重排结构。

## 一、测量口径与数据校正（先读这一节）

### 1.1 口径

- 统计范围：`crates/**/*.rs`。
- 排除：`crates/*/tests/`、`src/tests.rs`、`*_e2e.rs`、`invariant_guards.rs`，
  以及每个文件内 `#[cfg(test)]` 属性所驱动的**整段花括号块**。
- 计数单位：非空行。
- 括号匹配必须走词法扫描（跳过注释、字符串、raw string、字符字面量）。
  早期版本用行号截断，会把 `include_str!` 里的字面量 `#[cfg(test)]` 当成真实属性。

复现脚本见本文附录 A。

### 1.2 校正表（前序文档中的错误数字）

| 项 | 前序文档 | 实测 | 影响 |
| --- | --- | --- | --- |
| 全仓生产（非空行） | 139,224 | **123,093** | 密度类结论方向不变 |
| `crates/` 全部 `.rs` 行 | 307,639 | 307,639 | 一致 |
| 测试段（含 `tests/`） | 168,415 | 184,546（238,731 − 123,093 之外的全部行） | — |
| `agent/mod.rs` 生产段 | 11,584 | **1,675** | **结论要改**，见 1.3 |
| `agent/` 目录生产合计 | 约 21,400 | **8,344** | — |
| `tooling/` + `tools/` 生产 | 约 15,600 | **8,074**（5,989 + 2,085） | — |
| 锁中毒三策略 | 72 / 13 / 25 | **72 / 13 / 23** | 微调 |
| `HookContext` 生产构造点 | 「若 > 20 处」 | **15 处** | 第二步可一次做完 |
| `drive_turn` 行数 | 1,626 | **1,311** | 微调 |

逐 crate 生产非空行（32 个 crate，合计 123,093）：

```
shadow-core 32912  shadow-cli 23944  shadow-tui 10871  shadow-protocol 6537
shadow-lsp   5356  shadow-provider 5057  shadow-mcp 4961  shadow-config 4481
shadow-diag  3815  shadow-rollout 3805  shadow-lua 3190  shadow-hooks 2424
shadow-server 2365 shadow-contract 2061 shadow-sdk 1663 shadow-instructions 1264
shadow-execpolicy 1251 shadow-ssh 858  shadow-sandbox 811 shadow-vault 774
shadow-audit 773   shadow-commands 767  shadow-skills 685 shadow-memory 595
shadow-agents 543  shadow-sanitize 543 shadow-flags 449 shadow-frontmatter 209
shadow-webui 129
```

### 1.3 必须改写的结论：`agent/mod.rs` 不是「11,584 行生产代码」

实测结构：

| 文件 | 全文件行 | 生产非空行 | 测试非空行 | `#[test]` |
| --- | --- | --- | --- | --- |
| `agent/mod.rs` | 20,001 | 1,675 | 17,558 | 405 |
| `agent/turn.rs` | 3,483 | 3,303 | 118 | — |
| `agent/compaction.rs` | 1,385 | 1,346 | 0 | — |
| `agent/hooks.rs` | 1,237 | 1,184 | 0 | — |
| `agent/events.rs` | 741 | 700 | 0 | — |
| `agent/title.rs` | 183 | 136 | 0 | — |

因此：

- **作废**「`mod.rs` 拆到 1,500 行以内」这个目标——它现在就是 1,675 行。
- 真正的缺陷是**测试内联**：`agent/mod.rs` 有 17,558 行测试，而同 crate 的
  `compaction/`、`memory/`、`subagent/` 三个目录都采用独立 `tests.rs`。
  `agent/` 是唯一没有跟随该约定的模块。
- `AgentLoop` 的 70 字段、`impl AgentLoop` 分裂 5 文件、跨簇越界写——这三条**仍然成立**，
  它们是 `agent/` 目录内 8,344 行生产代码的结构问题，与文件行数无关。

`mod.rs` 里另有一个 `#[cfg(test)] pub(crate) mod testutil`（`TempDirGuard`），
被 `tools/orchestrator.rs`、`prompt/environment.rs`、`tooling/mod.rs`、
`tooling/tasks/tests.rs`、`subagent/tests.rs` 五处跨模块引用。
**迁移测试时必须保留 `testutil` 在 `mod.rs` 里**，只搬 `mod tests`。

## 二、批次总览

20 批，5 波。每批可独立提交、独立回滚、独立验证。

| 批次 | 波 | 内容 | 对应文档 | 触碰生产行（估） |
| --- | --- | --- | --- | --- |
| B0 | A | 文档数字校正 + `agent` 测试外迁 | 本文 | 0（文档）+ 1,675 文件重排 |
| B1 | B | 压缩簇统一 pipeline（decide→execute→finalize→emit） | opt-core-agent §5 | 1,346 |
| B2 | C | `EffortLevel` 移到 `provider.rs`，消除 deepseek→openai 反向依赖 | opt-provider §5.4 | ~120 |
| B3 | C | `reliability.rs` 外壳 + `backoff.rs:398` 守卫翻转 | opt-provider §5.1-5.2 | 新增 ~350 |
| B4 | C | 三家适配器逐个迁到 `ReliableDispatch`（3 次提交） | opt-provider §5.4 | 354（三家 `stream_chat`） |
| B5 | D | `shadow-protocol::lock` 单源 + `shadow-lsp` 去 4 份副本 | opt-lock-policy §3 | ~40 |
| B6 | D | `shadow-flags` 4 处 panic → `lock`；`context` latch 9 处 → `lock_verified` | opt-flags / opt-lock-policy §4 | ~30 |
| B7 | D | `into_inner` 72 处机械替换（按 crate 分 5 次提交） | opt-lock-policy §4 | 72 |
| B8 | D | `silent_ok` 14 + `map_or` 9 处人工判定 | opt-lock-policy §4.1 | 23 |
| B9 | E | `AsyncTask` 收 `HookContext`（去掉 12 组双向 clone） | opt-hooks §2-3 | ~120 |
| B10 | E | `HookContext.payload: EventPayload`（15 处构造点） | opt-hooks §4-5 | ~200 |
| B11 | F | `ToolContext` 六域分组（6 子步） | opt-core-tooling §2 | 2,085 |
| B12 | G | `EventPlane` 抽取 | opt-core-agent §4.1 | 700 + 触碰面 |
| B13 | G | `HookPlane` 抽取 + `OnceGate`（删 `struct_excessive_bools`） | opt-core-agent §4.2-4.3 | 1,184 |
| B14 | G | 其余簇内嵌 + 按簇拆文件 | opt-core-agent §3 / §七 | 1,675 |
| B15 | H | CLI `SubmitRoute` 拆函数 | opt-cli §2.2 | 1,118 |
| B16 | H | CLI `drive_turn` 拆三段 | opt-cli §2.3 | 1,311 |
| B17 | H | CLI `SessionAssembly` 抽取 | opt-cli §2.1 | 385 + run.rs |
| B18 | H | CLI `KeyOwner` + `event_loop` 拆文件 | opt-cli §2.4 | 2,313 |
| B19 | I | TUI 缓存簇归并 | opt-tui | 少量 |
| B20 | I | `config` / `rollout`：结论是保持现状，无施工 | opt-config / opt-rollout | 0 |

波次含义：A 铺路，B/C/D 互不重叠可并行，E/F 同 crate 串行，G 是最大的一块，
H 与 G 不冲突（不同 crate），I 收尾。

## 三、每批的边界与验收

### B0 文档校正 + `agent` 测试外迁

- 子步 1：把 1.2 的校正写回 `opt-index.md`、`opt-core-agent.md`、`opt-lock-policy.md`、
  `opt-hooks.md`、`opt-cli.md`。
- 子步 2：`agent/mod.rs` 的 `mod tests` 迁到新建 `agent/tests.rs`；
  `mod testutil` 留在 `mod.rs`（跨 5 处引用）。
- 验收：`cargo test -p shadow-core agent::` 通过数不变（迁移前后对比 `#[test]` 数 = 405）；
  `cargo clippy -p shadow-core --all-targets` 零警告。
- 禁区：不改任何测试名（core spec 有 1,043 个 `过滤:` 选择器绑测试名）。

### B1 压缩簇统一 pipeline

- 顺序：先加 `CompactionTrigger` / `CompactionPlan` / `decide` / `execute` / `finalize` /
  `emit` 六个符号（**新增，不删旧的**），再把 7 个分支逐个改为走新路径。
- 7 个分支的实测规模（非空行）：`compact_session` 84、`manual_compaction_round` 48、
  `compact_partial_session` 63、`compact_for_turn` 160、`auto_round_racing_cancel` 23、
  `run_recovery_compaction` 97、`apply_compaction_outcome` 52。
- 三个 `pub` 门面（`compact_session` / `manual_compaction_round` /
  `compact_partial_session`）**保留**，改为薄转发；`apply_compaction_outcome` 亦保留。
- 验收：opt-core-agent §5.13 的 10 条 invariant 各一条测试；外加结构守卫
  「`self.messages = ` / `self.file_state = ` / `self.request_cache = None`
  只出现在 `finalize_compaction` 与 `finish_store_replacement` 体内」。
- 禁区：`finish_store_replacement(head_len, voids_read_observations)` 签名不改；
  micro 路径仍传 `false`（contract 225）。
- 回滚点：新增符号与调用点改造分两个提交。

### B2 `EffortLevel` 移位

- `crates/shadow-provider/src/openai/mod.rs:43` → `provider.rs`（或新 `effort.rs`）。
- 现有反向依赖 `deepseek/mod.rs:20 use crate::openai::EffortLevel` 清零。
- 外部引用只有 `shadow-cli/src/run.rs`（`shadow_provider::openai::EffortLevel`
  12 处）——需要同步为 `shadow_provider::EffortLevel`。
- 验收：`cargo test -p shadow-provider`、`cargo test -p shadow-cli`；
  `rg 'crate::openai::EffortLevel' crates/shadow-provider` = 0 命中。

### B3 `reliability.rs` + 守卫翻转

- 新增 `DispatchPolicy` / `ReliableDispatch` / `DispatchPrelude` / `ReliabilityConfig`。
- 用 fixture policy 写外壳单测（重试次数、Retry-After、breaker 门、body 固定、
  永久错误不计费、body 完成才记 success）。
- `backoff.rs:398` 的 `test_breaker_predicate_single_source` **翻转方向**：
  从「每家都要含 `breaker.lock().map_or(true,` 与 ≥2 处 `if let Ok`」
  改为「该形状在 crate 内**有且仅有一处**，且三个适配器文件都不含」。
  这是本批最容易做错的地方：把断言删掉或放宽都算违规。
- 验收：新守卫在旧代码上**必须红**（先证它会红，再让新代码绿）。
- 禁区：不得删 `test_backoff_is_permanent_client_error_verdicts`；
  `lib.rs:248` 的 anthropic 常量守卫保留。

### B4 三家迁移

- 每家一次提交，顺序 openai → deepseek → anthropic（anthropic 有 warm-up 前奏，
  放最后，此时外壳已被两家验证）。
- `stream_chat` 实测规模：openai 105 行（482-586）、deepseek 92 行（315-406）、
  anthropic 157 行（856-1012）。
- 验收（每家）：该家全部测试 + `test_openai_circuit_breaker_opens_on_sustained_5xx`、
  并发 503 回归测试、anthropic warm-up 诊断测试。
- 全部完成后：新增 `test_reliability_envelope_has_one_owner`，
  断言三适配器生产段不含重试循环（`ExponentialBackoff`）。
- 禁区：`max_retries` 语义（首次之后）、`Retry-After` 用后即 `take()`、
  循环两出口均 `return`（contract 095）、warm-up 在 breaker 门之前且只跑一次。

### B5 / B6 / B7 / B8 锁策略

- B5：`crates/shadow-protocol/src/lock.rs` 提供 `lock` / `read` / `write` / `lock_verified`。
  删除 `shadow-lsp` 的 4 份本地 `fn lock`（`connection.rs:153`、`manager.rs:36`、
  `client.rs:155`、`bin/mock_server.rs:160`）——`shadow-lsp` 已依赖 `shadow-protocol`，
  无新增依赖。
- B6：`shadow-flags` 4 处（`registry.rs:293/325/338/358`）→ `read`/`write`，
  新增 `shadow-protocol` 依赖（`shadow-flags` 当前零内部依赖，`shadow-protocol` 无依赖不成环）。
  必须保留 `set` 的双锁顺序（`values` 先、`changes` 后）。
  `context/mod.rs` 9 处 latch/prompt `expect` → `lock_verified`（唯一允许崩溃的族）。
- B7：`into_inner` 72 处按 crate 分批（core 47 → cli 8 → provider 5 → diag 6 → 其余 6），
  每批一次提交，纯机械替换。
- B8：`silent_ok` 14 + `map_or` 9 处**逐处人工判定**，分两类：
  真 `Option` 语义（保留，但改为 `lock()` 后 `.as_ref()`）vs 伪装成 `None` 的降级（改 `lock()`）。
  本批单独提交，每处附一行注释说明为何选恢复。
- 验收（B5-B8）：`cargo test --workspace`；守卫「`into_inner()` 与
  `expect("... poison")` 的生产出现只在 `lock.rs` 与 `lock_verified` 内」。
- 禁区：`CircuitBreaker` 的 fail-closed 读语义；provider 写入路径 `if let Ok` 形态；
  `DiagHandle` 采样线程不得新增 panic 面；锁不得跨 `await`。

### B9 / B10 hooks

- B9：`AsyncTask` 20 字段 → 9（`context: HookContext` 收 12 个平行字段）。
  `session_env_dir = None` 的差异用显式赋值保留。
- B10：`HookContext.payload: EventPayload`。实测生产构造点 **15 处**
  （core 12：`agent/mod.rs` 2、`turn.rs` 5、`compaction.rs` 3、`hooks.rs` 2；
  cli 2：`reload.rs`、`serve.rs`；hooks 1：`runner.rs`），
  低于先前假设的 20 处阈值，可一次切换，不需并行期。
- 验收：`cargo test -p shadow-hooks`（hooks spec 150 个选择器）；
  环境变量集合 `SHADOW_SESSION_ID` / `SHADOW_EFFORT` / `SHADOW_SUBAGENT` /
  `SHADOW_ENV_FILE` / `SHADOW_OLD_CWD` / `SHADOW_NEW_CWD` 的「存在即标记」语义不变。

### B11 `ToolContext` 六域

6 个子步（opt-core-tooling §六 已列），每步可单独提交：
抽域且字段仍 `pub` → 加同名转发方法 → 逐模块改 `ctx.x` 为 `ctx.x()` →
关可见性 → `subagent_face: bool` → `CallOrigin` →
`tools/`→`toolkit/`、`tooling/`→`builtin/` 重命名。

- 实测字段 32 个，域分配：`Workspace` 7 / `Gates` 4 / `Observers` 6 /
  `Remote` 4 / `SessionFace` 8 / `CallMeta` 3。
- 验收：每步 `cargo clippy -p shadow-core --all-targets` 零警告 +
  `cargo test -p shadow-core`；重命名步额外跑 `shadow-sandbox` / `shadow-lua` /
  `shadow-mcp` 的 spec lifecycle。
- 禁区：7 个端口 trait 定义不变；`Option<Arc<dyn X>>` 的 `None` = 拒绝；
  `ToolContext::new(cwd, spill_dir)` 签名不变。

### B12 / B13 / B14 `AgentLoop` 三批

- B12 `EventPlane`：`emit` 单点、`re_baseline`、`drain_pending` 三个方法对外，
  字段私有。验收：镜像/`open_delta`/tap 顺序一致（现有 2026-10-21 记忆修复的测试保绿）。
- B13 `HookPlane` + `OnceGate`：一次性门迁到 `OnceGate`（见下方实测），
  **同时删除** `AgentLoop` 上 `clippy::struct_excessive_bools` 的 `expect`
  （理由消失后留着就是死注释）。
  - **实测偏差（2026-10-25）**：本表原写「4 个门」，但只迁这 4 个后结构体仍有
    5 个 `bool`（`suppress_stop_hooks` / `auto_compact_breaker_notice_sent` /
    `collapse_drained_this_turn` / `subagent_feedback_cap_warned` /
    `todo_touched`），lint 照报，`expect` 删不掉。实测把 7 个同形门一并迁入
    （`RecoveryGates` 3 + `InjectionGates` 1 + 2 个独门），`bool` 才降到 3 个
    （`task_reminder_enabled` / `reactive_recovery_enabled` / `collapse_enabled`
    ——全是「装配期安装开关」，不是一次性门）。
  - `session_start_fired` **不能**迁 `OnceGate`：派发锚以 `&self` 跨 `Send`
    future 读它（`AgentLoop` 必须 `Sync`），只能留 `AtomicBool`；它随其余四件
    状态一起收进 `HookPlane`，能力不变。
- B14 其余簇（A/B/D/E/G/H/I/J）内嵌 + 按簇拆到 `agent/planes/`。
  压缩簇（E）在此只是把 19 字段收进 `CompactionState`，逻辑已在 B1 定稿。
- 验收：`AgentLoop::new` 签名不变；100+ `pub fn` 签名不变；
  冻结快照唯一例外仍只有 `set_working_dir`（contract 230）。
- 禁区：不为测试把字段改回 `pub`（用同模块 `#[cfg(test)]` 访问器）。

### B15 - B18 CLI

- B15：`SubmitRoute` 每个变体 → `on_*` 方法，`match` 变 15 行转发表。
  逐变体提交。验收：`cargo test -p shadow-cli --test cli_contract`（冻结表面）。
- B16：`drive_turn`（1,311 行）→ `snapshot` / `drive` / `settle`。
- B17：`SessionAssembly::build` 抽取（`build_agent` 385 行）。
  装配顺序**逐行照搬**，否则会动缓存前缀。
  分两阶段：`interactive` 先行（cd20577）；`run` / `rpc` / `serve` 的装配并入
  `assembly/extensions.rs`（`wire_interactive` / `wire_headless` 两个函数，各自的
  注册顺序逐字照搬）。**四入口的扩展顺序本就不同**（interactive 是 LSP →
  后台 MCP，另三家是 MCP → LSP），因此不合并成一条序列；该差异由
  `test_extension_registration_order_is_pinned` 按字节位置钉住。
- B18：`KeyOwner` 从 `Model` 面板状态派生，`event_loop`（2,313 行）按 owner 分层。
  两阶段借用（决定用 `&Model`、执行才取 `&mut`）。
- 验收（B15-B18）：每步 `cli_contract` + `pty_e2e`（4,117 行终端行为测试）+
  `test_flag_flip_preserves_request_bytes`。

### B19 TUI

仅缓存簇归并。`render/mod.rs` 8,079 行生产、46 个 struct——**不拆**（先前实测否决）。

### B20 无施工

`shadow-config` / `shadow-rollout`：文档已记录为何不动（三处方案实测否决）。
本批只做一件事：确认结论未过期。

## 四、横切纪律（每批都适用）

1. `cargo clippy --workspace --all-targets` 零警告、零错误。禁止 file 级
   `#![allow]/#![expect]`；item 级必须带 `reason`。
2. `cargo fmt` 后提交。
3. `cargo test --workspace --no-fail-fast`，输出先落盘再分析
   （`> /tmp/test-<batch>.log 2>&1`），不要用 `tail`/`grep` 管道吃掉失败。
4. 动哪个 crate，就跑 `agent-spec lifecycle --code . specs/capabilities/<crate>.spec.md`。
   provider 类改动额外跑 `agent-spec lint --min-score 0.7 specs/capabilities/*.spec.md`。
5. **测试名冻结**：本仓 spec 用 `过滤: test_xxx` 绑定测试名，改名会让覆盖静默消失而
   lint 不报错。迁移位置可以，改名不行。
6. 禁 `unwrap()` / `todo!()` / `unimplemented!()`；禁占位代码。
7. 破坏性 schema 变更必须 `CURRENT_SESSION_VERSION` bump + `shadow-contract` 迁移配对。
8. 三平台同源：任何平台特例必须门控。
9. 缓存前缀第一法则：任何改变 system prompt 拼装次序、skills/记忆索引/指令注入次序、
   `FlagState::cache_key` 指纹的改动一律禁止。

### 4.1 spec 选择器冻结清单

| spec | `过滤:` 数量 |
| --- | --- |
| `shadow-core.spec.md` | 1,043 |
| `shadow-provider.spec.md` | 190 |
| `shadow-hooks.spec.md` | 150 |
| `shadow-flags.spec.md` | 8 |

施工后必须复核：选择器数量不减、命中的测试仍存在。

## 五、推进节奏

- 一批 = 一个会话单元 = 一次（或少数几次）提交。不跨批混提交。
- 每批结束在 `doc/review/opt-plan.md` 的进度表打勾，并记录实测变化。
- 批次顺序可按需调整，但**依赖**不可颠倒：
  B3 → B4；B5 → B6/B7/B8；B1 → B14；B7 → B8（同一 crate 内先后无强制，
  但 B8 需要 B5 的 `lock()` 已存在）。

### 5.1 进度表

| 批次 | 状态 |
| --- | --- |
| B0 | 完成 |
| B1 - B16 | 完成 |
| B17 | 完成（两阶段：`interactive` 先行 cd20577；`run` / `rpc` / `serve` 并入共享扩展装配层） |
| B18 - B20 | 完成 |

全部 20 批已落地。回填说明（2026-10-25）：本表此前长期停在「B0 进行中 /
B1-B20 待开工」未回填，与 `progress.md` 台账和提交历史不符；现按实际状态补齐。

## 六、何以此顺序（与 opt-index 的对应）

opt-index §六 的顺序是：压缩簇 → provider → lock → hooks → flags → tooling →
AgentLoop → cli → tui。本文的差异只有两处，理由如下：

1. **B0 前置**：数字校正与测试外迁。前者防止按错误行数做决策，后者让后续
   所有 `agent/` 改动可读。它不改变任何行为。
2. **provider 拆成 B2/B3/B4**：单批改 5,000 行 crate 无法验证。拆成
   「移位（零行为）→ 外壳（新增不接线）→ 三家逐个迁移」之后，每一步都能单独证明
   「行为未变」，且 B3 结束时新守卫已经就位。

其余顺序与 opt-index 一致：压缩簇在 agent 面其余步骤之前（B1 先于 B14），
lock 类在 flags/hooks 之前（B5-B8 先于 B9）。

## 七、第二轮第三方审核：逐条评估与新一轮排程

2026-10-27 收到两份第二轮第三方审核文档。本节把它们的意见**逐条对当前代码取证**，
判为「成立 / 部分成立 / 不成立」，再把成立的项排成 C 系列批次。
不成立的项连同证伪依据一起记录，避免下一轮重新提出。

### 7.1 评估口径

每条意见都要回答三个问题，缺一不可：

1. **它描述的机制在当前代码里是什么形态？**（读源码，不读文档）
2. **它的前提是「从来没有」还是「曾经有、已修」？**（`git log -S` 定位）
3. **修了能改变什么可观察行为？**（说不出可观察差异的，属于风格偏好，不进批次）

`opt-compact.md`（300 行，7 项「已达标」/ 7 项「需要收口」/ 0 项「未完成」）
`opt-hook-runtime.md`（1,245 行，治理层升级提案，两篇文章合订）分别评估。

### 7.2 `opt-compact.md`：7 条「需要收口」的逐条取证

该文档描述的是 **B1 / B14 之前**的代码形态。它点名的两个核心符号在当前代码里
已经不存在：

| 文档点名 | 当前事实 | 判定 |
| --- | --- | --- |
| `apply_compaction_outcome`（§2.2、§7.1） | **符号不存在**。B1 拆成 `finalize_compaction_store`（唯一写回）+ `apply_compaction_counters`（计数器） | 已被重构消化 |
| 裸 `self.messages = ` / `self.file_state = `（§3.2、§7.1） | **零出现**。B14 把 store 收进 `PrefixState`，写面只有 `replace_store` | 已被重构消化 |
| `finish_store_replacement` 被多处直接调用（§3.3） | 4 个调用点全是**文档化的 reset 臂**：`finalizer`、`collapse_drain`、`restore_messages`、`clear_session`。`test_compaction_state_writes_single_sited` 钉住压缩面「恰好两次 store 替换、其中一次属于 finalizer」 | 不成立（分布是设计） |
| `compact_session` / `compact_partial_session` / `run_recovery_compaction` 仍直接改状态（§2.2、§7.1） | 三个函数**都**经 `finalize_compaction_store`；`test_every_trigger_ends_in_the_same_finalizer` 钉住前两者的函数体含该调用，且 auto 驱动的两个臂都走它 | 不成立 |
| breaker 计数分散（§5.2） | `note_auto_compact_failure()` 有 4 个调用点（965 / 975 / 1360 / 1493），但分属**四条互斥失败路径**（auto 的两个错误臂、reactive 预算耗尽臂、recovery 的 `Err` 臂）。同一次失败走不到两处，不存在「记两次」 | 部分成立：分布正确，但**没有守卫禁止第五个调用点** |
| event 与 state 耦合（§4.2） | `EventPlane::emit` 只做四件事：心跳、tap、折叠/广播、写完 mirror。它不读 `self.compaction` / `self.prefix` 的任何派生值。`test_event_plane_emit_observes_before_the_fold` 钉住 observe 先于折叠 | 不成立 |
| invariant 未统一成强约束（§6.2） | **成立，且是本轮最有价值的一条。** `MAIN_COMPACT_RESET_SURFACES`（9 项）只被断言了 `len() == 9` —— 一条都不逐项验证。`test_main_compact_resets_only_enumerated_state` 手工断言了其中 3 项（`rebuild_head_len` / `usage_anchor` / `request_cache`），另 6 项（`message-store` / `file-state` / `cache-diagnostics-baseline` / `lazy-injected-set` / `collapse-store` / `read-state-ledger`）**没有任何一条路径的表驱动断言** | **成立** |
| `ensure_role_alternation` 直接写 `replace_store`（审计未点名，本轮查出） | `turn.rs:819-834` 直接调 `replace_store` + `drop_pricing` + `set_rebuild_head_len`，不经 finalizer——因为头部边界要按插入数平移。是修复面不是压缩回合，属设计 | 不成立（但需要注释说明「为何能绕」） |

**小结**：7 条里 5 条已被 B1/B14 消化（文档写于重构之前），1 条是设计分布被误读，
**1 条成立**（invariant 无表驱动断言），另发现 1 条文档没点到的注释缺口。

### 7.3 `opt-hook-runtime.md`：治理层五件的逐条取证

该文档提出五层抽象。逐条对代码：

| 提案 | 当前事实 | 判定 |
| --- | --- | --- |
| `SessionRuntimeState` / `AgentRuntimeState`（§4.1、§5.1） | **零存在**。`HookContext` 6 字段里只有 `session_id` / `effort` / `subagent: bool`；**没有 `turn_id`**，也没有 parent/child 关系面 | 成立：hook 侧确实无法知道「我在哪一轮、我属于哪个 agent 树」 |
| `HookRole` / `HookTrustLevel` / `HookCapabilitySet` / `allowed_decisions_for`（§4.2、§7.1） | **零存在**。`allowed_decisions(event)` 是纯事件维度。所有 hook 共享同一权限面 | 部分成立：详见 7.4 的否决理由 |
| `BudgetManager`（§4.3、§8） | **零存在**。现有全是 bounded structure：`REWAKE_RECORD_CAP` / `IN_FLIGHT_CAP` / `MAX_CONCURRENT_BACKGROUND_HOOKS` / `REWAKE_NOTICE_CAP` / `REWAKE_OUTPUT_TAIL_CAP_BYTES`。没有 per-turn / per-session 的 hook 计数预算 | 成立：这些 cap 限的是「单个容器多大」，不是「一轮能跑多少 hook」 |
| ReentryGuard / WakeKey / loop guard（§4.4、§9） | **部分存在但位置错了。** `REWAKE_CHAIN_CAP = 3` 确实存在，但它在 `crates/shadow-cli/src/interactive.rs:4323`——**只在交互入口**。`run` / `rpc` / `serve` / SDK 对 `rewake_chain` 零命中，且 `take_rewake_notices` 也不被它们消费 | **成立（已由 C2 修复）**：真实缺陷在**委托完成驱动的后续回合**（`run` / `rpc` 各有一个无上限的 `loop`），现在由共享交付点 `deliver_delegation_completions` 统一闸住 |
| `HookTraceRecord` / `TraceSink`（§4.5、§10） | **部分存在**。`HookExecution` 记录 event/kind/matcher/status/label/duration，但**只在内存里**（`HookRunSummary.executions`），落盘的只有失败面 `EventKind::HookFailed{hook,event,reason}`。成功执行的 duration 和 exit code 不落盘 | 部分成立：失败可审计，成功不可审计 |

### 7.4 明确否决的三条（连同理由，避免重提）

| 提案 | 否决理由 |
| --- | --- |
| `HookRole` / `HookTrustLevel` 权限分层（`allowed_decisions_for(event, role, trust, mode)`） | **当前没有「谁写的 hook」这个维度可用。** shadow 的 hook 全部来自配置层（global / project / `.shadow.local/`），而 security-key 剥离（`layers.rs:37` `is_security_key` → `shadow_execpolicy::SecurityKeyPolicy`）已经在**配置加载期**把不可信层的敏感键剥掉了。再加一层运行期 trust 判定，等于对同一件事做第二次判定，且判定对象（`HookRole::System/MainAgent/Subagent/External`）在配置里**无法表达**——加字段就是给配置面加新键，那是新特性不是优化 |
| 把 `runner.rs` 拆成 5 个文件（§5） | `runner.rs` 1,695 行，最大函数 `run_process` 166 行、`run` 88 行。**没有单体函数问题**，只有文件行数。B19 复核 `opt-tui` 时已确立同一判据：拆了只增加 `use` 行 |
| `HookCapabilitySet` 让主/子 agent 有不同 block 权限 | 子代理的 hook 面已经由 `ContextOrigin`/`subagent: bool` 与 `HookFace` 分类控制；再叠一层 capability set 会与 `allowed_decisions` 形成两个真源——正是 `AGENTS.md` 单源纪律禁止的形态 |

### 7.5 成立项 → C 系列批次

只收「改完有可观察差异」的项。三批，按依赖排序：

| 批次 | 内容 | 依赖 | 可观察差异 |
| --- | --- | --- | --- |
| **C1** | 压缩不变量表驱动化：让 `MAIN_COMPACT_RESET_SURFACES` 的 9 项**逐项**被断言——用 `[fn(&AgentLoop) -> bool; 9]` 与常量同长同序，任一路径漏清一项即红 | 无 | 无（纯守卫加强）；但把「注释里的 invariant」变成「编译器能核对的 invariant」 |
| **C2** | 无人值守完成链上限：判定从「只在 `interactive.rs`」移进共享交付点 `deliver_delegation_completions`，四个入口同享同一数字 | C1 | `run` / `rpc` / `serve` 的「委派完成 → 后续回合」自我维持循环被截断（此前零防护） |
| **C3** | hook 执行留痕可见：让 `HookExecution` 的 label/duration/exit_code 有一个**消费面**（原写「落盘成 `hook_executed` 事件」；实测改判为上 `/status` 面板，理由见下） | C2 | `/status` 面板出现成功 hook 的归属、耗时与退出码；此前只有失败面 `hook_failed` 落盘 |

**C1 已完成（2026-10-27）**：`RESET_SURFACE_PROBES` 九行表与常量逐位对齐，
新增两条守卫 `test_reset_surface_probes_match_the_enumeration`（表对齐）与
`test_every_enumerated_reset_surface_has_a_probe_and_clears`（九面实跑）。
后者要求每个面**先证脏再证净**——少了前半段，`clean` 断言就可能对一个回合根本
没碰过的面通过。为读 `cache-diagnostics-baseline` 的「排除已武装」状态，给
`CacheDiagnostics` 加了 `#[cfg(test)] post_compact_armed()`：该面是九项里**唯一
以「武装」而非「清空」为终态**的一个（窗口本身必须活到稳态命中率还能算）。
变异验证 5 条：移除 `forget_replaced_conversation` / `clear_lazy_injected` /
`drop_request_cache` / read-state 清理、以及把探针表改序，各自红在预期面名上。

**C2 已完成（2026-10-27），且施工中推翻了本节的原始前提。** 原写「把
`REWAKE_CHAIN_CAP` 搬进 `runner.rs` 的出队面」——实测发现 `run` / `rpc` / `serve`
**根本不消费** `take_rewake_notices`（headless 无 idle 循环可唤醒，rewake 事实只在
退出时作为事件落盘），所以 hook 通告在 headless 侧不构成自唤醒链。真正没有上限的是
**委托完成驱动的后续回合**：`run` / `rpc` 都是 `loop { deliver…; if delivered > 0 {
run_turn().await } }`，而交互侧对同一现象早有 `REWAKE_CHAIN_CAP = 3`。落点因此改为
`deliver_delegation_completions`（三个 headless 入口共享的唯一交付点）：
`SubagentRunner` 增 `admit_completion_chain` / `reset_completion_chain` 两个默认方法，
`TaskRunner` 持 `Arc<AtomicU32>`，`MAX_UNATTENDED_COMPLETION_CHAIN = 3`。
**拒绝必须无损**（队列不取，等价于交互侧的 lossless deferral），且真实操作者提交处
必须复位——缺了复位，计数器只会一路涨到进程结束。变异验证 2 条：闸恒允许 →
红在「the exhausted chain refuses the hop」；拒绝时顺手取队 → 红在「the refusal is
LOSSLESS」。

**为什么 C3 最后**：原判是「它动事件词汇表，要过 wire 版本门」。**这个前提在施工时被推翻了。**

**C3 已完成（2026-10-27/28），落点从「落盘」改判为「上板」，理由如下。**
原方案要给每条成功 hook 写一条 `hook_executed` 事件。实测该改动要付三项成本：
`EventKind` 新变体过 `shadow-protocol` 的 wire 版本门（`event.rs:3632`
`test_hook_rewake_event_version_gate` 形态）、`event.rs:1487` 的「哪些变体不持久化」
分支同步、以及**每个会话文件为诊断数据永久增行**——一次长会话上千条 hook，而
消费方（操作员看「这条 hook 跑多久」）只需要最近若干条。

落点因此改为 `/status` 面板段：`shadow-cli/src/diag.rs` 的
`hook_status_section`（有界，`HOOK_PANEL_ROWS = 5`；行尾写明溢出条数）渲染
`AgentLoop::hook_diagnostics()` 的 trail（核心侧上限 128 行）。配套三件事：

1. **归属投影单源** `shadow_protocol::hook_attribution`：配置钩子显示 `config`、
   Lua 显示模块名（可带 `#hook`）、历史绝对路径归约为模块目录名——**任何形态都
   不把绝对路径印给操作者**。TUI 的 `HookFailed` / `HookRewake` /
   `HookContextInjected` 三个渲染点同走它。
2. **`render_hook_line` 去 Debug 形态**：`exit={code:?}` 曾印出 `exit=Some(0)`，
   且 `None` 会被读成退出码 0。
3. **Lua `register_hook` 增可选第三参 `name`**：同一模块在同一事件挂多条 hook 时，
   这是唯一能区分它们的手段。

两条守卫钉住接线而非只钉渲染器（渲染函数存在但没人调用等于没做）：
`test_status_panel_carries_the_hook_execution_section`（断言 `/status` 臂体内出现
`hook_status_section(` 与 `hook_diagnostics()`）、
`test_status_panel_carries_the_skill_activation_section`（同形，skill 段）。

**边界（诚实记录）**：成功的 hook 执行仍只在内存（上限 128 行，进程退出即失），
持久化词汇只承载失败。这个取舍写进了 `hook_status_section` 的文档注释——为诊断
数据抬 wire 版本并让每个会话文件永久增行，不划算。若将来真有离线消费者，再按真实
字段需求开事件，而不是先按提案的清单一次建全（见 §7.6）。

**为什么 C1 先于 C2**：C1 是纯守卫，零行为改动，风险最低；C2 改变四个入口的行为，
必须先有 C1 那种「表驱动、变异可证」的守卫习惯垫底，否则又会出现「改了机制、守卫
空过」的老问题（B18 的 `Turn(_) | Handled` 空洞就是先例）。

### 7.6 不进的项（记录，不做）

- `SessionRuntimeState` 全量状态机（`opt-hook-runtime.md` §5.1 的 7 个对象）：
  与 C1-C3 无依赖，且当前没有任何消费方能读它——先建状态机再找消费者是反向顺序。
  等 C3 落地、trace 真有人读之后再评估。
- `HookTraceRecord` 的 16 字段全量版：先落 C3 的最小面（label / duration / exit_code），
  字段按真实消费者加，不按提案的清单一次建全。

## 附录 A：测量脚本

```python
# 用法: python3 measure.py  （在仓库根执行）
# 输出：全仓生产非空行 + 逐 crate 汇总
import os, re

def code_mask(src):
    """1 = 该字节是代码（非注释/字符串/字符字面量）。"""
    mask = bytearray(len(src)); i = 0; n = len(src)
    while i < n:
        c = src[i]
        if c == '/' and i + 1 < n and src[i+1] == '/':
            j = src.find('\n', i); i = n if j < 0 else j; continue
        if c == '/' and i + 1 < n and src[i+1] == '*':
            d = 1; i += 2
            while i < n and d:
                if src.startswith('/*', i): d += 1; i += 2
                elif src.startswith('*/', i): d -= 1; i += 2
                else: i += 1
            continue
        if c == 'r' and i + 1 < n and src[i+1] in '#"':
            j = i + 1; h = 0
            while j < n and src[j] == '#': h += 1; j += 1
            if j < n and src[j] == '"':
                close = '"' + '#' * h
                k = src.find(close, j + 1); i = n if k < 0 else k + len(close); continue
        if c == '"':
            i += 1
            while i < n:
                if src[i] == '\\': i += 2; continue
                if src[i] == '"': i += 1; break
                i += 1
            continue
        if c == "'":
            if i + 2 < n and (src[i+1] == '\\' or src[i+2] == "'"):
                i += 1
                while i < n:
                    if src[i] == '\\': i += 2; continue
                    if src[i] == "'": i += 1; break
                    i += 1
                continue
            i += 1; continue
        mask[i] = 1; i += 1
    return mask

def test_spans(src, mask):
    """每个 #[cfg(test)] 驱动块在源码中的 [start, end] 字节区间。"""
    out = []
    for m in re.finditer(r'#\[cfg\(test\)\]', src):
        if not mask[m.start()]: continue          # 字符串/注释里的假属性
        d = 0; started = False; end = len(src)
        for i in range(m.end(), len(src)):
            if not mask[i]: continue
            ch = src[i]
            if ch == '{': d += 1; started = True
            elif ch == '}':
                d -= 1
                if started and d == 0: end = i; break
            elif ch == ';' and not started: end = i; break
        out.append((m.start(), end))
    return out

def production_lines(path):
    src = open(path, encoding='utf-8', errors='replace').read()
    mask = code_mask(src); spans = test_spans(src, mask)
    off = 0; n = 0
    for ln in src.split('\n'):
        if ln.strip() and not any(a <= off <= b for a, b in spans):
            n += 1
        off += len(ln) + 1
    return n

SKIP = ('/tests/', '/benches/')
def skipped(p):
    b = os.path.basename(p)
    return any(s in p for s in SKIP) or b == 'tests.rs' or b.endswith('_e2e.rs') \
        or b == 'invariant_guards.rs'

per = {}; total = 0
for dp, _, fs in os.walk('crates'):
    for f in fs:
        if not f.endswith('.rs'): continue
        p = os.path.join(dp, f)
        if skipped(p): continue
        n = production_lines(p)
        total += n
        per[p.split('/')[1]] = per.get(p.split('/')[1], 0) + n
print('TOTAL', total)
for c in sorted(per, key=lambda k: -per[k]):
    print(f'{c:24} {per[c]:>7}')
```

本脚本对 `agent/mod.rs` 的判定依据是第 1789 行与第 1825 行的两个真实
`#[cfg(test)]` 属性；文件内其余 20 处同名字样都在字符串字面量里
（`source.split("#[cfg(test)]")` 这类守卫断言），词法掩码会把它们排除。
用行号截断的旧脚本正是因此把 `mod.rs` 的测试段算成了生产代码。
