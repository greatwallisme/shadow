# 审核报告：shadow-cli（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码/测试 + 旧 finding 逐条复核 + 冻结面核对；未跑 cargo） |
| crate 规模 | `src/` 45451 LOC / 13 文件（`interactive.rs` 22030、`run.rs` 13342、`reload.rs` 2114、`rpc.rs` 1956、`lib.rs` 1581、`add_dir.rs` 1113、`serve.rs` 937、`completion.rs` 814、`cd.rs` 442、`editing.rs` 410、`mcp_cmd.rs` 388、`history.rs` 306、`main.rs` 18）；`tests/` 8422 LOC / 6 文件 |
| 依赖位置 | 叶子二进制入口 crate，依赖几乎全部表现层/领域层 crate；被 `shadow-contract`（`cli_contract.rs` 冻结回归）与 `tests/cli_contract.rs` 直接消费 `Cli`/`dispatch` 表面；无 crate 反向依赖 |
| 参照合约 | 009（CLI 三模式，主合约）+ 192（resume/picker）+ 205（minimal 剖面）+ 019/228（热加载接线）+ 229（hooks 事件面）+ 230（/cd）+ 231（serve 控制面）+ 232（/add-dir）；旁证 022（wire 单源）/034（CLI 冻结面）/193（gc） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未做 tmux 实机冒烟；未逐行读 `interactive.rs` 全部 22030 行（精读装配/入口/热路径/旧 finding 邻域，TUI 渲染与部分测试臂为抽样）；未审 `shadow-server`/`shadow-webui`/`shadow-sdk` 内部（仅作 cross-crate 旁证）；未核 `specs/` 文本与实现的逐字对齐（仅按证据引用） |

## 0. 结论摘要

shadow-cli 依旧是全系统接线终点，且**上一轮 17 条 finding 已全部清偿**：四个入口统一走 `resolve_startup_config_gates`（CLI-1）、`--resume` 值接入 `/resume` 词法（CLI-2）、选择类失败统一出 JSON（CLI-3）、中断标记改 `shadow_protocol::interrupt_marker` 单源（CLI-4）、JSON-RPC 信封整体收敛进 `shadow_protocol::rpc`（CLI-5/6）、错误前缀与诊断通道统一（CLI-7/9/11）、单源复用 fuzzy/`DreamTrigger::as_str`/rewind 标签（CLI-10/12/15）、测试卫生修复（CLI-14）等。生产段零 `unwrap()`/`todo!()`/`unimplemented!()`、零 file 级 allow、无裸 `eprintln!`、无违规依赖，装配单源与平台门控守住。

但本轮发现**一条合约承诺未交付的 P2**：合约 232 明文要求「附加根 watcher 触发的 auto-apply 每轮以当前根树重组装追加层……附加根 watcher 存在的意义就是让编辑过的 AGENTS.md/CLAUDE.md 到达 prompt」（`specs/shadow-232*.spec.md:63-65`、`:342-344`），但 watcher 的匹配谓词 `watcher_relevant_path` 只放行 `.shadow/skills/**/SKILL.md`、`.shadow/agents/**/*.md` 与两份配置文件（`reload.rs:531-550`），**附加根 `AGENTS.md` 的编辑永远不会触发 auto-apply**——该场景的测试直接调 `apply_session_reload`，绕过了 watcher（`reload.rs:2067-2107`），给出假绿。另有 `mcp remove` 帮助文案承诺删除声明但实现只删目录条目（P3）、resume 恢复的附加根不再挂 watcher（P3）、`--env` 缺 `=` 静默丢弃（P3）等。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| NEW-1 | **P2** | 附加根 `AGENTS.md/CLAUDE.md` 编辑不触发 watcher auto-apply（谓词收窄未随 232 扩面）→ 232「AGENTS.md 到达 prompt」承诺未兑现 | `reload.rs:531-550` + `:597`、`interactive.rs:6152-6161`、`specs/shadow-232*.spec.md:63-65,342-344` |
| NEW-2 | P3 | resume / fork / picker 恢复的附加根不重臂扩展 watcher，仅 `/add-dir` 成功臂挂 watcher | `interactive.rs:2525-2560`、`:758-766`、`:6152-6161` |
| NEW-3 | P3 | `shadow mcp remove` 帮助称「删除声明(project 层)与目录条目」，实现只删目录条目；`check_duplicate` 的补救指引因此不可用 | `lib.rs:249-250`、`mcp_cmd.rs:362-365`、`mcp_cmd.rs:148-153` |
| NEW-4 | P3 | `shadow mcp add --env KEY`（缺 `=`）被静默丢弃，无任何告警 | `mcp_cmd.rs:64-69` |
| NEW-5 | P4 | serve 丢弃 MCP wiring 报告，注释却称其为 serve 侧 `mcp.servers` 增量源（022 定义 `mcp.servers` 为 RpcOnly） | `serve.rs:474-479` |
| NEW-6 | P4 | `shadow-contract/src/cli.rs` 文档写「v6-frozen」，实际 `snapshot_version = 9` | `crates/shadow-contract/src/cli.rs:34` vs `:43` |
| NEW-7 | P4（待核实） | 全局 `--resume` 可选值 + 子命令相邻时的 clap 取值歧义（`shadow --resume run hi`） | `lib.rs:113-118` |
| NEW-8 | P4 | `write_declaration` 在 `read_target_config` 之后二次 `read_to_string`（重复 I/O + 微 TOCTOU 窗） | `mcp_cmd.rs:202,270` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| CLI-1 | P1：`[features] checkpointing` 误配在 `gated_context` panic | **已修复** | 四入口共享 `resolve_startup_config_gates`（含 `checkpointing_from_config`）：`run.rs:2460-2466`；调用点 `run.rs:3690`、`rpc.rs:296`、`serve.rs:368`、`interactive.rs:581`。工厂内 `panic!` 兜底保留但生产不可达（`run.rs:1629,1646`） |
| CLI-2 | P2：`--resume <标题>` 不解析标题 | **已修复** | `run.rs:3587-3608`（Exact/Ambiguous/Refused/NotFound 全分类）、`interactive.rs:214-220`（`resolve_startup_resume`）、词法单源 `interactive.rs:1955` |
| CLI-3 | P2：`run --json` 选择类失败 stdout 空 | **已修复** | `--continue` 空 store → `fail(json, CONTINUE_NO_SESSION, 2)`：`run.rs:3576-3579`；裸 `--resume`（run）→ `run::fail(json, …, 2)`：`lib.rs:461-470`；回归测试 `tests/cli.rs:402,1020` |
| CLI-4 | P2：rpc 中断标记是手搓 JSON | **已修复** | `rpc.rs:871-873` `serde_json::to_value(shadow_protocol::interrupt_marker(1))`；构造器单源 `shadow-protocol/src/event.rs:1993-2005`；一致性用例 `conformance/cases.jsonl:7` |
| CLI-5 | P2：JSON-RPC 信封跨 crate 重复真源 | **已修复** | `rpc.rs:18-21` 声明消费 `shadow_protocol::rpc`；`rpc.rs:192` `rpc::respond`、`dispatch_line` 走 `rpc::immediate_arm`；单源 `shadow-protocol/src/rpc.rs` |
| CLI-6 | P3：空批/非法批元素无响应；method-less 归 `-32700` | **已修复/已裁定** | `shadow-protocol/src/rpc.rs:333-375` 空批回 `-32700`、非法元素逐个 `-32700`、method-less `-32700`；协议文档明定该码向：`docs/protocol/protocol.md:45,76-77`（2026-09-28 修订） |
| CLI-7 | P3：网页搜索配置失败双 `shadow:` 前缀 | **已修复** | `run.rs:1058` 去前缀（`web search config error — {error}`）；单一前缀点 `run.rs:2554-2561` |
| CLI-8 | P3：`unreachable!` 与注释矛盾 | **部分修复（注释订正）** | `run.rs:2212-2219` 注释已改写为「版本偏斜守卫，宁 panic 不静默改标」；`unreachable!` 仍在（`run.rs:2218`），今日不可达（`hooks_from_config` 同 `from_str` 校验） |
| CLI-9 | P3：`discover_skills` 二次 `load_config()` | **已修复** | `interactive.rs:8923` 签名改为收 `project_trusted: bool`，函数体无 `load_config`；二次 I/O 形态消失 |
| CLI-10 | P3：picker 自造 `is_subsequence` | **已修复** | `interactive.rs:18` `use shadow_tui::complete::fuzzy_score`；`:2146-2150` 复用；全仓无 `is_subsequence` |
| CLI-11 | P3：裸 `eprintln!` | **已修复** | `grep eprintln! src/*.rs` 零命中；诊断统一 `err_out` |
| CLI-12 | P3：`DreamStarted.trigger` 硬编码 | **已修复** | `run.rs:4290` `DreamTrigger::Exit.as_str()`；interactive exit 走 `run_exit_dream`；turn-end 走 `shadow_core::memory::dream_started_event`（`interactive.rs:5776`） |
| CLI-13 | P3：`resolve_resume_arg` 文档与代码相违 | **已修复** | 注释已改为「header-only/超限经 UUID 仍 Exact，拒绝由 store 呈现」：`interactive.rs:1944-1949` |
| CLI-14 | P3：信任门测试用错变量名/未 `env_remove` | **已修复** | `tests/cli.rs:695,732,1642` 用正确 `SHADOW_TRUST_PROJECT`；`strip_ambient_shadow_env` 扫全部 `SHADOW_*`：`tests/cli.rs:918-930` |
| CLI-15 | P3：rewind 标签字面量重复 | **已修复** | 标签收敛为常量 `REWIND_LABEL_*`：`interactive.rs:2314-2320`、`rewind_mode` `:2341-2349`；round-trip 测试 `:12776-12816` |
| CLI-16 | P3：死分支 + `accept_images_override` 重复解析 | **已修复** | 单次解析 `run.rs:3695-3699`（注释明写「no second `accept_images_override` pass」）；无早返回后的恒假 `is_minimal()` 分支 |
| CLI-17 | P3：`resync_from` 空尾锚到 `cursor` | **已修复** | `interactive.rs:3060-3064` `map_or(self.cursor + 1, …)` |

## 2. 本轮新发现

### NEW-1（P2）附加根 AGENTS.md/CLAUDE.md 编辑不触发 watcher auto-apply

合约 232 的两处定案明确把「附加根 watcher」的**存在意义**绑到 AGENTS.md 热更新上：

```text
// specs/shadow-232*.spec.md:63-65
评审修订：`/reload` 与附加根 watcher 触发的 auto-apply 每轮以当前根树重组装追加层
（重组装文本变化加入重建条件——附加根 watcher 存在的意义就是让编辑过的
AGENTS.md/CLAUDE.md 到达 prompt，只重扫 skills 层则槽文本冻结在 `/add-dir` 时刻）
```

`/add-dir` 成功臂确实为每个附加根挂了一个 watcher（`interactive.rs:6156-6161`），且 `apply_session_reload` 每轮都会以当前根树重组装附加层（`reload.rs:401-411`）。**但 watcher 线程的匹配谓词把指令文档过滤掉了**：

```rust
// reload.rs:531-550
pub(crate) fn watcher_relevant_path(cwd: &std::path::Path, path: &std::path::Path) -> bool {
    let Ok(relative) = path.strip_prefix(cwd) else { return false; };
    if relative == std::path::Path::new("shadow.toml")
        || relative == std::path::Path::new(".shadow.local").join("shadow.toml")
    { return true; }
    if relative.starts_with(std::path::Path::new(".shadow").join("skills")) {
        return relative.file_name().is_some_and(|name| name == "SKILL.md");
    }
    if relative.starts_with(std::path::Path::new(".shadow").join("agents")) {
        return relative.extension().is_some_and(|ext| ext == "md");
    }
    false
}
```

附加根 watcher 以**附加根本身为 `cwd`** 调 `spawn_extension_reload_watcher(outcome.dir.clone())`（`interactive.rs:6157-6159`），线程内 `if watcher_relevant_path(&cwd, &path) && tx.send(()).is_err()`（`reload.rs:597`）——附加根的 `AGENTS.md` 命中不了任何分支，落 `false`，信号永不发出。会话 cwd watcher 也覆盖不到（附加根必在会话 cwd 之外，域内会被 `AlreadyInDomain` 拒绝，见 `add_dir.rs:37-50`）。因此：**编辑附加根的 AGENTS.md 不会唤醒 auto-apply，槽文本冻结在 `/add-dir` 时刻，直到某个 skills/agents 文件恰好也被改动或操作者手动 `/reload`**——正是 F-4 修复要根除的现象。

测试给了假绿：`test_reload_recomposes_additional_instruction_layer` 的注释写「The tree edit the watcher detects」（`reload.rs:2078-2083`），但它直接 `apply_session_reload(face(...))`（`reload.rs:2085-2086`），从未经过 `watcher_relevant_path`；`test_add_dir_watches_additional_root` 只 touch `.shadow/skills/w/SKILL.md`（`add_dir.rs:1095`），同样不覆盖 AGENTS.md。

**建议修法**：给附加根的谓词分支放行指令文档（如 `AGENTS.md`/`CLAUDE.md`，或广义 `.md` 于根层，与 228「收窄」的零噪声目标折中），或为附加根 watcher 单列一个 `watcher_relevant_path_extra`；同时把场景测试改为经 `spawn_extension_reload_watcher` 的真实信号链（或补一条端到端测试），否则该 critical 场景不可回归。

### NEW-2（P3）resume/fork/picker 恢复的附加根不重臂 watcher

watcher 只在 `/add-dir` 成功臂挂载（`interactive.rs:6152-6161` 是 `additional_watcher_stops.push` 的唯一生产点）。`resume_into_session`（`/resume` Exact、fork、picker Confirm 三臂共用，`interactive.rs:2525-2560`）与启动 resume（`interactive.rs:758-766`，经 `seed_from_session` 恢复纯态 + `seed_additional_dirs` 拼层）都会把会话记录的附加根装回槽，但**不会为这些根挂 watcher**，`additional_watcher_stops` 也不含它们。后果与 NEW-1 同族：resume 回来的附加根，其任何变更（含 skills/agents，本可触发）都进不了 `IdleWake::AutoReload`，只有会话 cwd 的 watcher 在跑。建议在 resume 恢复出非空附加集时，按 `/add-dir` 同样的「一根一 watcher + forwarder 喂 combiner」重臂（复用同一 helper）。

### NEW-3（P3）`shadow mcp remove` 帮助承诺删除声明，实现不删

```rust
// lib.rs:249-250
/// Remove a server's declaration (project layer) and catalog entry.
Remove { ... }
```
```rust
// mcp_cmd.rs:362-365
fn remove(name: &str) -> ExitCode {
    shadow_mcp::catalog::remove(name);
    crate::out(format!("mcp {name}: catalog entry removed"));
    ExitCode::SUCCESS
}
```
实现只删 `shadow_mcp::catalog` 条目，绝不改配置层，输出也自称「catalog entry removed」。但 `check_duplicate` 的拒绝文案把 `mcp remove` 当作解除声明的手段：

```rust
// mcp_cmd.rs:148-153
"server `{name}` is already declared in {}; edit it there or `shadow mcp remove {name}` first"
```
于是用户照指引 `mcp remove x` 后再 `mcp add x` 仍会被 `already declared` 拒绝（`mcp_cmd.rs:95-100` 的重复检查在握手前先跑）。合约 186 的 remove 场景只承诺目录条目删除（`specs/shadow-186*.md:537-544`），故这是 **CLI 帮助文案与补救文案同实现不一致**，而非合约漂移。建议二选一：让 `remove` 真正从 project 层 shadow.toml 摘除该 server（需保留文件布局，可复用 `write_declaration` 的 TOML 读写），或改写帮助与 `check_duplicate` 文案为「手动编辑配置删除声明」。

### NEW-4（P3）`--env` 缺 `=` 静默丢弃

```rust
// mcp_cmd.rs:64-69
let env: Vec<(String, String)> = env_vars
    .iter()
    .filter_map(|pair| {
        pair.split_once('=')
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
    })
    .collect();
```
`shadow mcp add x -- <argv> --env FOO`（漏写 `=VALUE`）会被 `filter_map` 静默吞掉，既不告警也不报错；用户以为已设置的环境变量实际未写入声明（`write_declaration` 只在 `!server.env.is_empty()` 时写 `env`）。建议改为收集解析失败的条目，`err_out` 逐条告警或直接 `exit 2`（与互斥参数/缺失参数的既有分类失败一致，`mcp_cmd.rs:82-91`）。

### NEW-5（P4）serve 丢弃 MCP 报告，注释与 022 定义相左

```rust
// serve.rs:474-479
// Contract 183: reports are the serve-side `mcp.servers` increment
// source; the failed list rides for parity with interactive/rpc.
// Contract 207: Minimal skips the wiring entirely — zero connections,
// zero MCP tools, zero prompt recomposition.
if !startup_profile.is_minimal() {
    let (_mcp_reports, _mcp_failed, _wiring_warnings) =
        crate::run::wire_mcp_into_registry(&registry, config.as_ref()).await;
}
```
注释称报告是「serve 侧 `mcp.servers` 增量源」，但三个返回值全部下划线丢弃。契约 022 明确 `mcp.servers` 为 **RpcOnly** 词表面（`specs/shadow-022-sdk.spec.md:23`），`shadow-server`/`shadow-webui` 全仓无 `mcp.servers` 消费点，故丢弃本身可能是对的，但注释误导。建议删掉「increment source」措辞（或注明 serve 无该面，报告仅用于 parity 占位）。

### NEW-6（P4）CLI 冻结面文档版本注释漂移

`crates/shadow-contract/src/cli.rs:34` 写「The v6-frozen CLI surface」，同文件 `:43` `snapshot_version: 9`；注释末句虽逐项列出 add-dir 等修订，但「v6」与实际版本号矛盾。建议改为「v9-frozen」或改为不带版本号的「The frozen CLI surface」。

### NEW-7（P4，待核实）`--resume` 可选值与子命令相邻的 clap 歧义

```rust
// lib.rs:113-118
#[arg(long, global = true, num_args = 0..=1)]
resume: Option<Option<String>>,
```
三态文法（缺省 / 裸旗标=P`icker / 带值）是合约 192 的正当表达。**待核实**：`shadow --resume run hi` 这类「全局可选值紧邻子命令」的写法，clap 的 `num_args(0..=1)` 行为是否会把 `run` 吞成 resume 的值（从而报未知子命令），还是正确识别子命令。仓库内测试均用 `run … --resume <v>`（旗标在子命令之后，如 `tests/cli.rs:1036,1085`），未覆盖前置写法。因未跑 cargo 无法实证，列为待核实，建议补一条 usage 测试并考虑文档提示「带值请用 `--resume=<id>`」。

### NEW-8（P4）`write_declaration` 二次读同一文件

`read_target_config(&path)` 已在 `mcp_cmd.rs:202` 读过并校验 TOML，随后 `mcp_cmd.rs:270` 又 `std::fs::read_to_string(&path).unwrap_or_default()` 重读一遍用于拼接。除重复 I/O 外，两读之间存在一个微小的 TOCTOU 窗（人工编辑并发时可能 append 到已变内容）。影响低（同一操作者文件，且后续 `mcp add` 不重读），建议把首读文本透传复用（同模块 effort 路径退役「二次 load」的纪律）。

## 3. 性能优化建议（启动、装配、回合循环、阻塞 IO、分配）

- **watcher 每根一线程 + forwarder task**（`reload.rs:573-608`、`interactive.rs:6156-6161`）：每个附加根一条 `std::thread` 轮询（30s 等待片）+ 一个 `tokio::spawn` forwarder。追加 N 个根即 N 线 N task；可评估共用单个 notify 实例 watch 多根、或把 forwarder 合并进 watcher 线程内直发 combiner，减少调度面（非阻塞问题，量级有限）。
- **resume/picker/`--continue` 的 `session_summaries()` 多趟扫描**：启动期 `resolve_startup_faces` 在 partial 分支对 `session_summaries()` 有 2-3 次独立调用（`interactive.rs:203,238`），`/rename` 又扫一遍（`:2792`）。虽走 sidecar facts（`store.rs:1640-1740`）而非全文，仍建议把启动期结果缓存传参（旧 77ec1b2 F-6 已删过一处「无人使用的额外 pass」，可同法收敛）。
- **回合内 mid-turn flusher**：`take_batch` 每次 due 检查对 `pending` 做 `retain` + `closed_run_prefix` 全量走（`interactive.rs:3197-3216`），已有 `rearm_after_empty_take` 把空批限频（`:3174-3184`），但开放 delta run 期间仍按窗扫描整个 pending。长回合可考虑记录「最后一个 closed 边界游标」避免重复全扫（当前实现正确，仅成本优化）。
- **`persist_workspace_dirs_snapshot` 链式尾扫**（`add_dir.rs:203-243`）：每次 `/add-dir` 先 `last_workspace_dirs_snapshot` 链扫再 append，已是 F-10 收敛后的廉价形；若后续出现高频加根，可把「最后快照」并入会话内存态。
- **同步文件 I/O 在 async 上下文**：`open_resume_picker`（`interactive.rs:2160-2177`）、`hydrate_subagent_view_logs`（`:2965-2995`）、append 类（`persist_turn_tail` 已走 off-loop lane，良好）多数为一次性面板打开；若 store 规模大，可评估把 picker 打开与 run-log hydrate 放 `spawn_blocking`（`gc`/read_state 已有该先例）。
- **`warm_up_rebuilt_prefix` 网络往返**：`/cd`、`/add-dir`、`/reload` 每次 prompt 重建都会对支持的 provider 发一次 warm-up（`run.rs` `warm_up_rebuilt_prefix`，10s 帽）。语义正确（缓存前缀重稳定），但操作者高频 `/cd` 会产生多次出网请求；可在 UI 文案/文档中明示，或对「仅 cwd 变化且无 provider 支持」短路提示（现状已按 `warm_up_supported` 门控）。

## 4. 易用性优化建议（CLI flag、错误信息、斜杠命令、文档、补全）

- **NEW-3 / NEW-4** 两条属易用性正确性，优先级见上。
- **`shadow mcp add` 的手工 `-- <argv>` 解析**：`--add-dir B` 与 `/cd` 已统一到一条词边界循环（`interactive.rs:8791-8808`），`route_submit` 的命令识别整体已收敛；但 `mcp add` 的 `command/url` 二选一与 `--env` 校验仍各自手写，建议抽一个统一的「参数契约」小 helper，保证「互斥报错 / 必填报错 / 非法值报错」三类文案同形。
- **`--resume` 前置写法**（NEW-7）：文档建议在 `--resume` 帮助里注明带值推荐 `--resume=<id|title>`，并补 usage 测试。
- **错误文案一致性**：`mcp` 族错误前缀为 `shadow mcp add:` / `shadow mcp refresh:`（`mcp_cmd.rs:83,90,120` 等），而会话面是 `shadow:`；`config`/`doctor` 用 `shadow: config error:`（`lib.rs:1147`）。整体可接受，但可归一到「`shadow <subcommand>: <msg>`」以便脚本化匹配。
- **补全**：`completion.rs` 仅对 `/` 与 `@` 两类 token 开菜单（`:279-345`），新增的 `/cd`、`/add-dir` 依赖 dispatcher 注册表进入 slash 候选（`interactive.rs:8287-8288`）。建议核对 `/cd` 补全是否提示目录参数（当前似乎只补命令名+skills），可在文档或后续迭代补「`/cd ` 后的路径候选」。
- **`--minimal` 说明**：帮助已写明「resume follows the session HEADER's profile」（`lib.rs:105-112`），语义清晰；`serve` 接受、`rpc` 骨架接受、其余拒绝的分类行为与 spec 205 一致，无需改。

## 5. 稳定性优化建议（信号/中断、退出、超时、平台差异、恢复）

- **watcher retire 延迟 ≤30s**（`reload.rs:585-607`）：`/cd` 重挂根时旧 watcher 最长 30s 后才退出，期间可能对旧树发一次幻影信号（`WatcherStop::retire` 注释自陈 `:581-584`）。已有 F-22/F-23 缓解（重挂即重基线），但可把等待片缩短或在 retire 后立即 drain 一次旧通道，进一步压窗。
- **`process::exit(0)` 看门狗**（`interactive.rs:3420-3431`）：torn-pty 兜底硬退，item 级 `allow(clippy::exit)` 带 reason，合理；确认其仅在 `#[cfg(unix)]` 编译（`#[allow]` 上方 `#[cfg(unix)]`，`:3416-3419`）——无跨平台泄漏。
- **resume 恢复的附加根不可达 watcher**（NEW-2）：除功能缺口外也是恢复面的一致性风险，建议一并修。
- **`hooks_from_config(...).unwrap_or_default()`**（`serve.rs:857-862`）：boot 已校验故今日不可达，注释已如实；保留可，但若未来 precheck 顺序变动会静默变成「退出时零 hook」，建议加一条结构断言。
- **`strip_windows_verbatim` 在 unix 无条件下运行**（`cd.rs:69-82`）：病理路径（unix 文件名含字面 `\\?\`）会被误剥前缀。文档已自陈「pathological / unconditional and pure」，属已知限界；若求稳可加 `#[cfg(windows)]` 门控（代价是 Windows 分支测试需保留）。
- **`--add-dir` 快照在只读 cwd 的降级**：`persist_workspace_dirs_snapshot` 失败仅告警不阻断（`add_dir.rs:203-243`），与「内存集已 live」纪律一致，正确；建议文档提示「只读会话的附加集不跨 resume」。

## 6. 通过的检查项

- **红线核对（CLI 冻结面一致）**：`shadow-contract/src/cli.rs` 快照 v9 与 `Cli` clap 表面逐项一致（global flags `--add-dir/--continue/--debug/--minimal/--no-approve/--resume`；命令 run/rpc/serve/config/doctor/gc/audit/mcp），`tests/cli_contract.rs:test_cli_contract_stable` 用 `Cli::command()` 与冻结面比对（非自等），`--add-dir` 另有专项断言。
- **装配单源（正面）**：`precheck_hooks`（`run.rs:2442-2450`）、`resolve_startup_config_gates`（`:2460-2466`）、`gated_context`（`:1562`）、`seed_additional_dirs(_ctx)`（`add_dir.rs:286-318`）、`restore_additional_dirs(_ctx)`（`:310-333`）、`compose_system_prompt`（`run.rs:3096`）均为单一入口；`AdditionalDirsSlot` 由 `sandbox_gate` 与 `gated_context` 双收参，编译器强制四装配面（run/interactive/serve/rpc）接线（`specs/shadow-232*.spec.md` F-8；`add_dir.rs:1007-1028` 结构守卫）。
- **`unwrap/todo!`**：`src/*.rs` 生产段 `grep '\.unwrap()'` 零命中、`todo!/unimplemented!` 零命中；生产 `panic!/unreachable!/expect` 仅剩序列化 `expect`（`run.rs:2557,2665,3407,4054`、`rpc.rs:873`、`lib.rs:1143`）与不可达的 `gated_context` 再武装（`run.rs:1629,1646`）、版本偏斜 `unreachable!`（`run.rs:2218`，注释已对齐）。
- **lint 放宽**：零 file 级 `#![allow]`/`#![expect]`；42 处 item 级 `allow/expect` 均带 `reason`（如 `interactive.rs:3416-3420` 的 `clippy::exit`、`lib.rs:314-320` 的 `struct_excessive_bools`、`rpc.rs:479-482` 的 `too_many_lines`）。
- **stdout/stderr 纪律**：`out` 只写 stdout、`err_out` 只写 stderr（`lib.rs:258-267`）；`run --json` 的每条已测 pre-turn 失败出单行 `{"ok":false,...}`（`run.rs:2554-2561`），turn 进度行与成功摘要走 stderr（`run.rs:4060-4070`）；无裸 `println!/eprintln!`。
- **`--minimal`（205）**：`config/doctor/gc/audit/mcp` 经 `NO_FLAGS` 拒绝、`serve`/`rpc` 按合约接受（`lib.rs:401-406,472-497`），装配面 `is_minimal()` 门一致（`run.rs:2838,3037,3490`、`serve.rs:361,471,489`）。
- **安全与平台**：`--no-approve` 单一接线 `permission_model`（`lib.rs:648-661`）；serve 固定 `no_approve=false` 并拒绝该 flag（`serve.rs:19-24`、`lib.rs:490-497`）；`config --init`/`audit` 用 `symlink_metadata` 防跟随不覆盖（`lib.rs:1168-1176,1213-1221`）；`libc`/PTY 看门狗全部 unix 门控；`global_skills_dir` 无 HOME 返回 `None` 不回退 cwd。
- **无违规依赖**：`grep sqlite/rusqlite/embedding/ollama/llama`（src）零命中；无 Responses API 直连；`Cargo.toml` 依赖均为 workspace 内部 crate + 许可通用库。
- **冻结 wire 单源**：`docs/protocol/protocol.md:45,76-77,134` 与 `shadow-protocol/src/rpc.rs`、`event.rs::interrupt_marker` 一致；`workspace_dirs_changed` 记录于协议（`add_dir.rs:1004` 文档守卫）。

## 7. 建议优先级

1. **NEW-1（P2）**：扩 `watcher_relevant_path`（或新增附加根专用谓词）放行 AGENTS.md/CLAUDE.md，并把 232 指令追加层的 critical 场景测试改为走真实 watcher 信号链——这是本轮唯一合约承诺未兑现项。
2. **NEW-2（P3）**：resume/fork/picker 恢复附加集后按 `/add-dir` 同形重臂 watcher（抽共享 helper）。
3. **NEW-3（P3）**：修 `mcp remove` 帮助与 `check_duplicate` 文案，或让 remove 真删 project 层声明。
4. **NEW-4（P3）**：`--env` 非法形分类报错而非静默丢弃。
5. **NEW-5/6/8（P4）**：订正 serve MCP 注释、`shadow-contract` 版本注释、`write_declaration` 二次读。
6. **NEW-7（P4）**：补 `shadow --resume run` 前置写法的 usage 测试并文档化 `--resume=<v>`。
7. **性能/易用/稳定性**：按 §3–§5 逐项评估（watcher 合并、启动期 summaries 缓存、flusher 边界游标、`spawn_blocking` 化面板 I/O、`--cd` 补全目录候选）。

## 8. 设计与实现差距（2026-10-04 补审）

一句话结论：CLI 门面的设计面（三模式、`run --json`、resume picker/续跑、rewind picker、多行输入面、会话列表共用面）基本兑现；实际差距集中在「自定义命令」的 CLI 侧消费面缺失、232 附加根 watcher 未按设计让指令文档到达 prompt，以及 L10n / Git 集成 / IDE 集成等 roadmap 项（非 v1）。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `specs/shadow-009-cli-modes.spec.md:16` | 三模式 `shadow` / `shadow run "<prompt>" [--json]` / `shadow rpc` 共享同一 core | 已实现，冻结面与集成用例齐备 | 一致 | `crates/shadow-contract/src/cli.rs:48-75`；`crates/shadow-cli/tests/cli.rs:206`（`test_run_json_structured_output`）、`:761`（`test_plain_stdout_clean`） |
| `specs/shadow-009-cli-modes.spec.md:16-17` | `--json` 可被 `serde_json` 解析且无日志污染 | 已实现 | 一致 | `crates/shadow-cli/src/run.rs:2554-2561`；`crates/shadow-cli/tests/cli.rs:206,761` |
| `specs/shadow-009-cli-modes.spec.md:20` | 辅助命令 `shadow reload` / `shadow config` / `shadow doctor` | `reload` 子命令已由 228 退役（会话内 `/reload` 接管），但 009 决策行仍列名且无退役注 | 文档未回改 | `specs/shadow-009-cli-modes.spec.md:20` vs `crates/shadow-contract/src/cli.rs:48-90`（命令表无 `reload`）、`crates/shadow-cli/CLAUDE.md:22`、`specs/shadow-228*.spec.md:46-47` |
| `specs/shadow-192-tui-resume.spec.md:32-52` | `/resume` 词法 + 可选值 `--resume` + `-c/--continue` + picker/fork/预览 | 已实现 | 一致 | `crates/shadow-contract/src/cli.rs:41-44,52-56`；`crates/shadow-cli/src/interactive.rs:1944-1949,1999,2165`；`crates/shadow-tui/src/render/mod.rs:1444-1497` |
| `specs/shadow-192-tui-resume.spec.md:48-50`；`doc/session-list-redesign.md:143-144` | 启动 unclean-exit 检查与 `--continue` 共用会话列表单源 | 共用 `session_summaries()`（194 facts 读路径） | 一致 | `crates/shadow-cli/src/interactive.rs:203,236-239,1873-1882` |
| `specs/shadow-193-checkpoint-rewind.spec.md:69-73` | `/rewind` 无参打开 picker、行内三选、运行中拒绝 | 已实现 | 一致 | `crates/shadow-cli/src/interactive.rs:2341-2349,11827,11915`；`crates/shadow-tui/src/render/mod.rs:1516-1617,5336` |
| `specs/shadow-195-tui-input-multiline-editing.spec.md:19-59` | 换行键/readline 行编辑/多行光标/滚轮 | 已实现 | 一致 | `crates/shadow-cli/src/editing.rs:308-309`；`crates/shadow-tui/src/render/mod.rs:13369` |
| `specs/shadow-196-tui-prompt-history.spec.md:18-69` | `.shadow/history.jsonl` 100 条、倒序召回、草稿保留 | 已实现 | 一致 | `crates/shadow-rollout/src/history.rs:18,100,140`；`crates/shadow-cli/src/history.rs:2,267` |
| `specs/shadow-014-slash-commands.spec.md:14-15` | 用户自定义命令由 markdown 文件或 Lua 脚本实现，经统一 `/command` 分发 | 命令枚举/分派体在位，但生产无 loader；CLI 交互面也不注册任何 markdown/Lua 命令 | 未实现 | `crates/shadow-commands/src/commands.rs:260,269,367-371`；唯一构造点 `crates/shadow-commands/src/tests.rs:46,72`；`crates/shadow-commands/CLAUDE.md:7` |
| `specs/shadow-232-additional-working-dirs.spec.md:63-65` | 附加根 watcher 存在的意义：让编辑过的 AGENTS.md/CLAUDE.md 到达 prompt（auto-apply 每轮重组装） | 谓词 `watcher_relevant_path` 不放行指令文档，附加根 AGENTS.md 编辑永不触发 auto-apply（本轮 NEW-1） | 偏离 | `crates/shadow-cli/src/reload.rs:531-550,597`；`crates/shadow-cli/src/interactive.rs:6152-6161`；`specs/shadow-232-additional-working-dirs.spec.md:63-65,342-344` |
| `specs/shadow-226/230/232` 命令扩展 | `mcp__server__prompt` 斜杠命令、`/cd`、`/add-dir` 在 CLI 交互面可达 | 已实现 | 一致 | `crates/shadow-cli/src/interactive.rs:8791-8808`；`crates/shadow-commands/src/commands.rs:188-189` |

明确 deferred / excluded（非差距）：

| 设计项 | 出处 | 状态 |
| --- | --- | --- |
| L10n 中文 UI | `doc/prd.md:279,953`；`doc/prd-non-v1-inventory.md` §二.7 | roadmap，非 v1 |
| Git 集成 | `doc/prd.md:54,953`；`doc/prd-non-v1-inventory.md` §二.5 | roadmap，非 v1 |
| IDE 集成（app-server JSON-RPC） | `doc/prd.md:762,953`；`doc/prd-non-v1-inventory.md` §二.1 | roadmap，非 v1 |
| 渐进装载（D4） | `doc/session-list-redesign.md:142`；`specs/shadow-194*.spec.md` 排除范围 | D4 定案不随首轮立项 |
| serve/webui/rpc 侧 resume 面 | `specs/shadow-192-tui-resume.spec.md:103` | v1 仅本地 TUI 与 CLI |
