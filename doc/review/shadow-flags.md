# 审核报告：shadow-flags（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码 + 旧 finding 逐条复核 + 全仓生产调用点核对；未跑 cargo） |
| crate 规模 | 716 LOC Rust（`src/registry.rs` 628 + `src/lib.rs` 31 + `src/bin/flag_demo.rs` 19 + `tests/buildtime.rs` 38）+ `CLAUDE.md` 43 + `Cargo.toml` 31 |
| 依赖位置 | 运行时依赖仅 `chrono` + `thiserror`（`crates/shadow-flags/Cargo.toml:24-26`，旧报告的 `shadow-protocol::fnv1a` 已随 `cache_key` 删除而移除）；被 `shadow-config`（目录校验，`crates/shadow-config/Cargo.toml:32`）与 `shadow-cli`（启动装配 + `/experimental`，`crates/shadow-cli/Cargo.toml:39`）消费 |
| 参照合约 | `specs/shadow-024-feature-flags.spec.md`（主）、`specs/shadow-221-experimental-command-wiring.spec.md`（接线/门闩/台账）、邻接 `164`（[flags] 播种 + lua 接线）、`005`（门闩纪律）、`207`（Minimal 过滤）、`149`（streaming 纸面旗标） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未审 rollout/server/tui 内与本 crate 无交集的边界 |

## 0. 结论摘要

旧报告的核心矛盾（「旗标面与生产接线脱节」）在本轮已基本清偿：`/experimental` 已接入命令面与交互循环（FL-1 已修复），`cache_key` 纸面 API 已删除、门闩文档已改写（FL-2 主体已修复），过期测试已用显式时钟与墙钟解耦（FL-5 已修复），`changes` 已加 256 环形上界（FL-7 已修复），`render` 已对零消费者旗标标注 `not yet wired`（FL-3 部分修复），config 未知键硬失败被明确改述为「typo 纪律」并写入合约（FL-4 已变更）。当前的头号问题是**替换用的门闩端到端守卫自身结构上不可能失败**（NF-1，FL-2 的残余）：被测 `AgentLoop` 从不持有旗标，`flipped == control` 由构造保证。其余为易用性/健壮性/卫生项。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| NF-1 | P2 | 门闩端到端守卫 `test_flag_flip_preserves_request_bytes` 结构上不可能失败（AgentLoop 不持有旗标）——FL-2 残余 | `crates/shadow-cli/src/run.rs:12581-12638` |
| NF-2 | P3 | `apply` 对零消费者旗标回 `name: on`，无 `not yet wired` 标注——FL-3 残余 | `crates/shadow-flags/src/registry.rs:376-391` |
| NF-3 | P3 | `is_enabled` 对未知名静默返回 false，无运行时诊断——FL-6 残余 | `crates/shadow-flags/src/registry.rs:265-268` |
| NF-4 | P3 | 生产读点台账扫描只覆盖 `shadow-cli/src`，他 crate 读者可漏网 | `crates/shadow-cli/src/run.rs:12534` |
| NF-5 | P3 | `set` 释放 values 锁后才写 changes，并发同旗标翻转时台账次序可倒置 | `crates/shadow-flags/src/registry.rs:299-314` |
| NF-6 | P4 | `set` 记录 `from == to` 的空翻转，挤占 256 条窗口 | `crates/shadow-flags/src/registry.rs:307-312` |
| NF-7 | P4 | `FlagWiring::Live` 无旗标使用、无测试覆盖（匹配臂不可达） | `crates/shadow-flags/src/registry.rs:135-158` |
| NF-8 | P4 | `expiry_date()` 每次调用重解析 RFC3339；`builtin()` 调用两次 | `crates/shadow-flags/src/registry.rs:335-340,88-104` |
| NF-9 | P4 | 测试模块两处 `unwrap()` 违反仓库「禁 unwrap()」纪律 | `crates/shadow-flags/src/registry.rs:406,621` |

旧 finding 仍存在（含部分残留）3 条：FL-2 → NF-1、FL-3 → NF-2、FL-6 → NF-3。

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| FL-1 | `/experimental` 未接线，`ExperimentalCommand` 全库零消费者 | **已修复** | `crates/shadow-commands/src/commands.rs:186` 注册 `experimental`；`crates/shadow-cli/src/interactive.rs:8736` `experimental_route`、`:6278` 处理臂、`:8643-8650` 调 `render`/`apply`；`crates/shadow-cli/src/run.rs:12617` 端到端经命令面翻转；spec 221 为该接线立约 |
| FL-2 | `cache_key` 零消费者、文档不实；门闩测试为同义反复 | **部分修复**（残余见 NF-1） | `cache_key` 已全删除（`grep cache_key crates/shadow-flags` 无结果），`lib.rs:8-22` / `CLAUDE.md:14-16` 文档已改述；但新守卫 `run.rs:12581-12638` 仍不可能失败（NF-1） |
| FL-3 | 4 个内建旗标中 3 个零消费者，开关无效果 | **部分修复**（残余见 NF-2） | `WIRED_FLAGS`（`registry.rs:148`）仅列 `experimental_lua`；`render` 经 `wired_annotation`（`registry.rs:163-170`）对名单外旗标标 `not yet wired`，测试 `registry.rs:475` 钉死；但 `apply` 不标（NF-2）；spec 149:16 仍承认 streaming 为纸面能力 |
| FL-4 | 旗标滚动下线 → 残留 `[flags]` 键 → 启动硬失败；与本 crate「不得打挂会话」意图矛盾 | **已变更（设计决定反转并写入合约）** | 旧矛盾已通过学习合约消解：`registry.rs:180-187` 注释改为「typo 纪律…rolled-off flag 的残留键在此处使 STARTUP 失败，操作者移除键」；`shadow-config/src/lib.rs:2432-2441` 仍硬失败；spec 024「`[flags]` 未知键在 config 门硬失败…不得静默改行为」 |
| FL-5 | 2030 时间炸弹：生产行为变化 + 一个单测必然转红 | **已修复** | 私有显式时钟缝合 `from_overrides_report_at`（`registry.rs:233-249`）；`test_from_overrides_seeds_runtime_values`（`registry.rs:596`）用 `is_enabled_at`；新增 `test_expired_seed_reports_default_at_clock`（`registry.rs:616`）确定性钉死 2030 后行为；`CLAUDE.md:38-40` 说明 |
| FL-6 | `is_enabled` 对未知旗标静默 false，字面量写错即永久关闭且无诊断 | **部分修复**（残余见 NF-3） | 生产字面读点被两组测试钉住：`run.rs:12512`（读点在目录内）、`run.rs:12523-12568`（字面读者集合 == `WIRED_FLAGS`）；但运行时 API 对变量名/未知名仍静默 false（`registry.rs:265-268`） |
| FL-7 | `changes` 无界增长 + 每次全量 clone | **已修复** | `CHANGES_CAP = 256`（`registry.rs:187`）+ 环形 `pop_front`（`registry.rs:313-315`）；测试 `test_changes_capped_ring`（`registry.rs:502`）；`changes()`（`registry.rs:322-328`）仍 clone，但上界 256 有界 |
| FL-8 | 命令面词汇不一致（render `on/off` vs apply `true/false`）；kebab 与 snake 混用 | **已修复 / 已变更** | 词汇统一：`apply` 现用 `on`/`off`（`registry.rs:389-392`），测试 `registry.rs:491-492`；命名混用被显式保留为配置键稳定性决定（`registry.rs:73-80`，spec 221 排除范围「kebab/snake 命名统一（维持现状）」） |
| FL-9 | spec 场景层级标注与实现不符 | **已修复** | spec 024 现标 `/experimental` 场景 `层级: 单元`（`specs/shadow-024-feature-flags.spec.md` flag-gate 规则）；构建期场景措辞改为「编译二进制产物（测试构建）」；7 个过滤名与实现函数全对得上 |

## 2. 本轮新发现

### NF-1（P2）门闩端到端守卫结构上不可能失败

- 位置：`crates/shadow-cli/src/run.rs:12581-12638`
- 分析：`test_flag_flip_preserves_request_bytes` 的被测 `AgentLoop` 由 `AgentLoop::new(provider, registry, context)` 构造（`run.rs:12610`），**四个构造参数都不含 `FlagState`**；翻转只作用于一个与之无关联的旁路 `FlagState`（`run.rs:12629` 构造，`:12617` apply）。因此 `flipped` 与 `control` 两次抓取的请求字节只能相同——断言 `assert_eq!(flipped, control, ...)`（`run.rs:12635`）在结构上无失败路径，与旧 FL-2 批评的同义反复同型。测试自注已承认该边界（`run.rs:12577-12580`），但 spec 221 把该场景标为 `critical`，并把「门闩纪律只有同义反复单测」列为已消除的缺口（spec 221 意图段）——实际未消除：删除该测试，没有任何生产路径回归会被它捕获。
- 建议修法：二选一。(a) 用**生产装配**构造会话：经 `flag_state_from` + `TuiLoop`/`route_submit` 把 `FlagState` 真正穿入被测请求路径，再做逐字节对照；并加一条**正对照**——刻意把旗标值泄漏进前缀（临时夹具），证明该守卫能转红，杜绝假绿。(b) 若确认旗标值在设计上永不进入请求路径，则应把守卫降级为「结构断言」（例如 grep 请求组装路径不含 `FlagState`），并把 spec 221 critical 场景的措辞从「端到端字节对照」改为「结构不接线」。

### NF-2（P3）`apply` 对零消费者旗标不标 `not yet wired`

- 位置：`crates/shadow-flags/src/registry.rs:376-391`（`apply`）、`:153-158`（`wiring_note`）、`:163-170`（`wired_annotation`）
- 分析：`render` 用 `wired_annotation`，对 `WIRED_FLAGS` 名单外旗标返回 `" (not yet wired)"`；`apply` 用 `wiring_note`，对同一旗标返回 `""`。于是 `ExperimentalCommand::apply(state, "beta-parallel-orchestrator", true, now)` 产出 `"beta-parallel-orchestrator: on"`（`run.rs:12633-12638` 与 `interactive.rs:19415` 两处测试正断言此形）。用户打开一个不存在的功能、拿到「成功」确认且无任何提示，正是本 crate 立约要消灭的「成功但无效」类（`registry.rs:159-165` 明文写「the render never hides that」，但 apply 面隐藏了）。文档「like render, never overstates the effect」只兑现了 `next session` 半边。
- 建议修法：`apply` 改用与 `render` 同一个注释函数（`wired_annotation`），未接线旗标确认改为 `name: on (not yet wired)`；同步 spec 221 `test_experimental_output_faces` 与交互测试。

### NF-3（P3）`is_enabled` 运行时静默 false 仍未收口

- 位置：`crates/shadow-flags/src/registry.rs:258-268`
- 分析：`is_enabled` → `is_enabled_at`，catalogue 查不到直接 `return false`，无错误、无日志（`registry.rs:265-268`）。生产字面读点已由 `run.rs:12512/12523` 两组测试钉住，但任何非字面读点（例如经命令面 `state.is_enabled(name)`，`interactive.rs:8645`）拼错/下线旗标名仍是永久静默关闭。旧 FL-6 的严格度不一致（写入侧硬失败 vs 读取侧静默）依旧。
- 建议修法：增 `try_is_enabled(&self, name) -> Result<bool, FlagError>`（或 `enabled_or_diagnose`），生产读点改走该形态；或至少保留现状并在 `CLAUDE.md` 明确「读取侧依赖台账守卫，不在运行时诊断」的边界。

### NF-4（P3）读点台账守卫仅覆盖 `shadow-cli/src`

- 位置：`crates/shadow-cli/src/run.rs:12534`（`Path::new(env!("CARGO_MANIFEST_DIR")).join("src")`）
- 分析：`test_production_flag_readers_sit_on_wired_ledger` 只遍历 `shadow-cli/src` 的 `*.rs`（且 `read_dir` 非递归）。`shadow-config` 已依赖 `shadow-flags`（`Cargo.toml:32`），`shadow-tui`/`shadow-core` 未来若读旗标值，均不会进入该守卫的读者集合，台账的「双向集合相等」保证在这些 crate 失效；`WIRED_FLAGS` 文档却宣称「the cli-side source scan…in both directions」（`registry.rs:143-147`），只对 cli 成立。
- 建议修法：把扫描面扩到全仓 `crates/*/src`（排除测试段），或把「仅 cli 面」写进 spec/`CLAUDE.md` 的守卫边界，避免误以为全仓覆盖。

### NF-5（P3）`set` 的两把锁之间有窗口，台账次序可倒置

- 位置：`crates/shadow-flags/src/registry.rs:299-314`
- 分析：`set` 先取 values 写锁算 `from` 并写入，`drop(values)`（`:302`）后才取 changes 写锁 push（`:307`）。对同一旗标的两个并发 `set`：T1 读 `from=false` 写 true、T2 读 `from=true` 写 false，若 T2 先夺 changes 锁，则台账记录为 `true→false` 在 `false→true` 之前，与值写入次序相反。注释（`:294-295`）声称保证并发正确性，实际只保证单条 `from` 不陈旧，未保证次序。当前唯一调用方（命令面）单线程，无生产并发切换者，故为边界/健壮性项。
- 建议修法：在同一临界区内完成「读 from → 写值 → push change」（先取 changes 锁再取 values 锁，或合并为一把锁），使台账与值变更原子有序。

### NF-6（P4）`set` 记录空翻转

- 位置：`crates/shadow-flags/src/registry.rs:307-312`
- 分析：`from == value` 时仍 push（如连续两次 `on`），空翻转挤占 256 条归因窗口，可能把真正的状态变化挤出诊断窗口。
- 建议修法：`if from == value { return Ok(value); }`（仍返回当前值，不记录），或在 push 前跳过相同值并写注释。

### NF-7（P4）`FlagWiring::Live` 无使用、无覆盖

- 位置：`crates/shadow-flags/src/registry.rs:135-158`
- 分析：`WIRED_FLAGS` 仅 `("experimental_lua", AtStartup)`；`wiring_note` 的 `FlagWiring::Live` 臂（`:156`）不可达，`Live` 语义（会话内即时生效）无任何旗标或测试覆盖。作为已发布抽象，若将来加入 Live 旗标，其「不标注」行为从未被验证。
- 建议修法：加一个 `#[cfg(test)]` 夹具以 `Live` 旗标验证 `render`/`apply` 不出注记，或在接线前删掉该变体（`render`/`apply` 只需 `AtStartup` 与「未接线」两态）。

### NF-8（P4）`expiry_date()` 每次重建并解析

- 位置：`crates/shadow-flags/src/registry.rs:335-340`；调用点 `:92, :103`
- 分析：`builtin()` 对 `experimental-shell-tooling` 与 `experimental_lua` 各调一次 `expiry_date()`，每次都 `DateTime::parse_from_rfc3339` 字符串再转时区。构造期一次性成本，非热路径，但属可消除的重复解析。
- 建议修法：改为 `const` 常量或 `std::sync::OnceLock<DateTime<Utc>>`，一次解析全目录共享。

### NF-9（P4）测试模块 `unwrap()` 违反纪律

- 位置：`crates/shadow-flags/src/registry.rs:406`、`:621`
- 分析：`Utc.with_ymd_and_hms(...).unwrap()` 两处。仓库级纪律为「禁 unwrap()」（`AGENTS.md`），且 workspace lints 未启用 `unwrap_used`（`Cargo.toml:130-169` 的 restriction 清单不含），故编译期不报；但书面规则是绝对条款。
- 建议修法：改 `.expect("fixed test instant")` / `.expect("2030 instant")`，与同文件其余 `expect` 风格一致。

## 3. 性能优化建议

1. `render` 的 O(n²) 查找（`registry.rs:348-364`）：`state.registry.active(now)` 先线性过滤出 `Vec<&FlagDefinition>`，随后对每个 def 调 `is_enabled_at` → `registry.get` 又一次线性 `iter().find`（`registry.rs:110-112, 265`）。n=4 时可忽略，但目录增长后是平方复杂度。建议 `render` 直接迭代 `registry.definitions`，或让 `get` 走 `BTreeMap`/排序二分。
2. `render` 每次调用分配 `Vec<&FlagDefinition>` + `Vec<String>` 再 `join`（`registry.rs:349-366`）。可改为单个 `String` 累加（`write!`），避免两次分配；命令面虽低频，但属零成本可回收。
3. `expiry_date()` 重复解析见 NF-8（`registry.rs:335-340`）。
4. `changes()` 全量 clone（`registry.rs:322-328`）：已由 256 上界兜底（FL-7），若调用方只需最近一条，可提供 `last_change()` 借读访问器，避免诊断路径复制整个窗口。
5. `WIRED_FLAGS.iter().find/any`（`registry.rs:154, 164`）为每次 `render`/`apply` 线性匹配；台账只有 1 项，无需优化，但若扩展建议改为 `match name` 或 `phf` 常量表。

## 4. 易用性优化建议

1. `apply` 的未接线确认缺 `not yet wired`（NF-2）：用户点开 `beta-parallel-orchestrator` 拿到 `on` 却无效果，是最难排查的一类「成功但无效」。应与 `render` 同词汇。
2. 运行时 `FlagError::UnknownFlag` 只报 `unknown feature flag \`x\``（`registry.rs:12-15`），不带可用名全集；而 config 侧同类错误会列出目录全集（`shadow-config/src/lib.rs:2435-2440`）。建议运行时错误同样附目录名（一次 `names().join(", ")`），`/experimental <typo>` 的报错即可自解释。
3. `render` 固定列宽 `{:<32}`（`registry.rs:357`）：旗标名超过 32 字符即错位。当前最长 `beta-parallel-orchestrator` 26 字符尚可，建议以实际最大名宽计算列宽或截断。
4. 配置可发现性：`crates/shadow-cli/src/lib.rs:1082-1095` 的注释已提示「当前只有 experimental_lua 一个消费者」，但 `shadow.toml.example` 侧无 flags 段落示例；建议补一段注释示例，并把 `not yet wired` 语义写进示例旁注。
5. `/experimental` 页脚与 usage 文法已三面同串（`registry.rs:364-367`、`interactive.rs:8586`、`commands.rs:337`），保持即可；建议在 `render` 页脚追加一句「not yet wired = 切换无效果」图例，降低首见困惑。

## 5. 稳定性优化建议

1. `set` 的锁窗口（NF-5）：把「读 from→写值→记台账」收进单一临界区，消除并发次序不保证。
2. 空翻转记录（NF-6）：跳过 `from == to`，避免 256 窗口被无意义记录挤出真实历史。
3. 过期旗标的静默面：`experimental_lua` 带 2030 过期（`registry.rs:88-104`）。生产侧仅在用户**显式写 `[flags] experimental_lua=true`** 时经 `from_overrides_report` 得到一条启动 warning（`run.rs:1741-1748`）；若用户依赖默认路径则 2030 后无声关闭。建议在 `render` 对临近过期的旗标加剩余时间提示，或把过期降级为「目录移除」而非「值忽略」，让 `/experimental` 的可见面与生效面一致。
4. 台账扫描面（NF-4）：扩展或明示边界，避免「台账双向相等」的保证在 cli 之外失效。
5. 平台差异：本 crate 无平台特定代码（`tests/buildtime.rs` 用 `CARGO_BIN_EXE_`，不依赖 `sh`/路径分隔符），三平台同源成立；保持即可。
6. 资源上限：`CHANGES_CAP` 已兜底；`values` 为 `BTreeMap<String,bool>`，键只来自 catalogue 或命令面，无外部无界输入，无需额外上限。

## 6. 通过的检查项

- **红线核对**：无 SQLite/向量检索/Responses API；无 `todo!()`/`unimplemented!()`；无 `unsafe`；crate 内无任何 `#[allow]`（`grep allow crates/shadow-flags` 无结果）。
- **单源纪律**：不再依赖 `shadow-protocol`，无自建哈希；`[flags]` 目录校验复用 `FlagRegistry::builtin()`（`shadow-config/src/lib.rs:2432`），无第二份旗标清单；`/experimental` 渲染逻辑单点在 `shadow-flags`，命令层仅 host 壳（`commands.rs:326-337`）。
- **门闩设计方向**：旗标值存旁路 `Arc<RwLock<BTreeMap>>`，`registry` 构造后不可变，值不进前缀拼装（`registry.rs:190-200`）；`lib.rs:8-22` 描述与实现一致。
- **并发正确性（部分）**：`set` 持 values 写锁算 `from`，避免记录陈旧值（`registry.rs:294-301`），`test_toggle_recorded_from_in_lock`（`registry.rs:538`）覆盖；锁中毒用带 reason 的 `expect`（`registry.rs:274,299,306,325`）。
- **过期语义一致**：`is_expired` 用 `now >= expiry`；`render`/`set`/`is_enabled_at` 共用显式时钟；`test_toggle_near_expiry_effective_for_command_clock`（`registry.rs:558`）钉死边界。
- **台账守卫（cli 面）**：`test_wired_flags_in_catalogue`（`registry.rs:524`）、`test_production_flag_reader_in_catalogue`（`run.rs:12512`）、`test_production_flag_readers_sit_on_wired_ledger`（`run.rs:12523`）三方交叉。
- **构建期门控**：`demo-buildtime` 走 `#[cfg]` 真死码消除，集成测试对编译后产物做字节扫描并断言运行期 fallback（`tests/buildtime.rs:14-37`）。
- **Minimal 过滤**：`experimental` 入 `MINIMAL_FILTERED_BUILTINS`（`interactive.rs:8233`），flags 在 Minimal 下不构建（`interactive.rs:642-645`），过滤面先于解析结果（`interactive.rs:6278-6290`）。
- **spec 过滤名齐全**：024/221 全部 `过滤:` 名在实现中均有对应 `fn`（`registry.rs:410/426/502/616`；`run.rs:12523/12571`；`interactive.rs:19328/19375`）。

## 7. 建议优先级

1. **NF-1（P2）**：先补一条能真失败的守门（正对照）或改用生产装配做字节对照——否则 spec 221 critical 场景的「门闩已守卫」是纸面的，与旧 FL-2 同类。
2. **NF-2（P3）**：`apply` 复用 `wired_annotation`，让确认不再对零消费者旗标报「成功的无效操作」；与 NF-1 同批，都是「标注/守卫是否兑现」的诚实性问题。
3. **NF-3（P3）**：`try_is_enabled` 或明示读取侧边界，收口旧 FL-6。
4. **NF-5 + NF-6（P3/P4）**：`set` 单临界区 + 跳过空翻转，一次改动同时修次序与窗口浪费。
5. **NF-4（P3）**：扩展台账扫描面或把边界写进合约。
6. **NF-7 / NF-8 / NF-9（P4）**：`Live` 变体取舍、`expiry_date` 常量化、测试 `unwrap` 改 `expect`，收尾卫生项。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：运行期一级门控 + `/experimental` 命令接线已与 024/221 全量对齐；构建期一级门控只有 `demo-buildtime` 演示 feature、目录内无任何旗标走 `#[cfg]` 死码消除；目录 4 旗标中 3 个（`beta-parallel-orchestrator` / `experimental-shell-tooling` / `streaming-ui-deltas`）生产零消费者，其中 `beta-parallel-orchestrator` 所述并行编排在生产已无条件生效、`experimental-shell-tooling` 所述能力全仓未实现——归为「部分实现 + 文档未回改」。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `specs/shadow-024-feature-flags.spec.md:11,16`（意图） | 构建期死代码消除 + 运行期开关两级门控 | 运行期已全量实现（`FlagState` + `/experimental`）；构建期仅 `demo-buildtime` 演示 feature，目录 4 旗标无任何 `#[cfg]` 门控 | 部分实现 | `crates/shadow-flags/src/registry.rs:79-104`；`crates/shadow-flags/tests/buildtime.rs:14-37`；`crates/shadow-flags/src/lib.rs:5-12,26-31` |
| `specs/shadow-024-feature-flags.spec.md` flag-gate；`specs/shadow-221-experimental-command-wiring.spec.md` | `/experimental` 浏览目录、翻转、显式设值与内建过滤 | 已接线（命令注册 + 交互臂 + Minimal 过滤面） | 一致 | `crates/shadow-commands/src/commands.rs:186`；`crates/shadow-cli/src/interactive.rs:6278,8643-8650` |
| `specs/shadow-024-feature-flags.spec.md:23-26`；spec 221 | 台账携生效层级；零消费者旗标注 `not yet wired` | `WIRED_FLAGS` 仅 `experimental_lua`；`render` 经 `wired_annotation` 标注，`apply` 经 `wiring_note` 不标注（同报告 NF-2） | 部分实现 | `crates/shadow-flags/src/registry.rs:148,163-170,376-391` |
| `specs/shadow-149-m4-tui-live-event-bus.spec.md:16,35-37` | `streaming-ui-deltas` 为纸面旗标；实时总线无条件生效，注册表面不动、不接线其运行时消费 | 注册默认 `true` 但零消费者；实时总线（149）不读该旗标，翻转无效果 | 部分实现（设计已承认纸面） | `crates/shadow-flags/src/registry.rs:94-97`；`specs/shadow-149-m4-tui-live-event-bus.spec.md:16,35-37` |
| `specs/shadow-024-feature-flags.spec.md:17`（flag 清单）+ `crates/shadow-flags/src/registry.rs:79-104` | `beta-parallel-orchestrator`：「Run independent tool calls through the parallel gate」 | 零消费者；并行编排在生产无条件执行（`run_parallel_segment`），旗标翻转无效果、描述与现状不符 | 未实现（旗标）+ 文档未回改（描述） | `crates/shadow-flags/src/registry.rs:82-86`；`crates/shadow-core/src/tools/orchestrator.rs:278,341` |
| `specs/shadow-024-feature-flags.spec.md:17`（flag 清单）+ `crates/shadow-flags/src/registry.rs:79-104` | `experimental-shell-tooling`：「Expose the shell-escape helper tool」 | 零消费者，且 shell-escape helper 工具全仓无实现 | 未实现 | `crates/shadow-flags/src/registry.rs:87-92`；`crates/`（grep 无该工具） |
| `specs/shadow-024-feature-flags.spec.md:26`；spec 164/221 | `experimental_lua` 装配期读、台账唯一项 | 已接线，装配期门控 `[lua] enabled` 双闸 | 一致 | `crates/shadow-flags/src/registry.rs:148`；`crates/shadow-cli/src/run.rs:1805-1842` |
| `specs/shadow-024-feature-flags.spec.md:21` | `[flags]` 未知键在 config 门硬失败并点名目录 | config 侧复用 `FlagRegistry::builtin()` 校验，未知键报错并打印受支持集 | 一致 | `crates/shadow-config/src/lib.rs:2410-2444`；`crates/shadow-config/src/lib.rs:2432` |
| `specs/shadow-024-feature-flags.spec.md:68-74`（过期 flag 移除） | 过期旗标移出可开关面、运行期值忽略 | 两旗标带 2030 过期；`is_expired` 用显式时钟；归因台账 `CHANGES_CAP=256` 环形 | 一致 | `crates/shadow-flags/src/registry.rs:43-51,88-104,187,313-315` |

**明确 deferred / excluded（非差距）**

| 项 | 设计出处 | 性质 |
| --- | --- | --- |
| kebab/snake 旗标命名统一 | `specs/shadow-221-experimental-command-wiring.spec.md` 排除范围 | 明确排除（维持现状） |
| config 侧 `[flags]` 未知键硬失败语义 | `specs/shadow-221-experimental-command-wiring.spec.md` 排除范围 | 维持现状（024 钉死） |
| `streaming-ui-deltas` 的运行时消费接线 | `specs/shadow-149-m4-tui-live-event-bus.spec.md:35-37` | 设计选择（本合约不接线），非缺陷 |
| 零消费者 `cache_key` 纸面 API | `specs/shadow-221-experimental-command-wiring.spec.md` 排除范围（024 原地修订） | 已删除（Non-gap） |
| 旗标值进入 prompt / 前缀拼装 | `specs/shadow-024-feature-flags.spec.md:37`（禁止做）；spec 005 | 硬禁止，实现一致（旁路表） |
