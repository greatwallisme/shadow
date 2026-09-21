# 审核报告：shadow-flags

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-20 |
| 审核方式 | 静态审查（grep 全仓调用点 + 逐行读码；未跑编译/测试） |
| crate 规模 | 595 LOC（`src/lib.rs` + `src/registry.rs` + `bin/flag_demo.rs` + `tests/buildtime.rs`） |
| 依赖位置 | 仅依赖 `shadow-protocol`（取 `fnv1a`）；被 `shadow-config`（目录校验）、`shadow-cli`（生产装配）消费 |
| 合约 | `specs/shadow-024-feature-flags.spec.md`（7 场景，测试过滤名全部可解析）+ `specs/shadow-149` 对 streaming 旗标的补充说明 |
| 需求追溯 | `knowledge/requirements/req-shadow-026.md`（status: **proposed**） |
| 审核范围 | 全部源码、`tests/buildtime.rs`、crate `CLAUDE.md`、spec 024/149、全部生产调用点（cli run/serve/rpc、config `flags_from_config`、commands 内建命令表） |

## 结论

代码本身干净（无 `unwrap`/`unsafe`/占位，锁与并发语义正确，`fnv1a` 走单源），**问题集中在「旗标面与生产接线脱节」**：需求 REQ-SHADOW-026 的三条 MUST 里，有两条在生产环境实际不成立——

- `/experimental` 浏览与开关：`ExperimentalCommand` 全库零消费者，斜杠命令表里没有它 → **需求不可达**；
- 门闩纪律：`FlagState::cache_key` 全库零消费者，其文档声称「core 用它作为缓存键身份的一部分」与事实不符 → **保障是纸面的**，且其单元测试结构上不可能失败。

另有 1 项分层矛盾（旗标滚动下线会让 `[flags]` 配置把启动打挂）与 5 项中低severity问题。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| FL-1 | **P1** | `/experimental` 未接线，`ExperimentalCommand` 全库零消费者 → REQ-026 第 2 条 MUST 不成立 | `registry.rs:290-320`，`shadow-commands/src/commands.rs:129-136` |
| FL-2 | **P1** | `cache_key` 零消费者，文档声称 core 使用之（不实）；门闩测试是同义反复，证明不了「请求字节不变」 | `registry.rs:255-276`，`registry.rs:419-433` |
| FL-3 | P2 | 4 个内建旗标中 3 个零消费者，开关它们是无效果操作 | `registry.rs:98-127` |
| FL-4 | P2 | 旗标滚动下线 → `[flags]` 残留键 → **启动硬失败**；与本 crate 自己的「catalogue 滚动不得打挂会话」设计矛盾 | `registry.rs:163-178` vs `shadow-config/src/lib.rs:2325-2332` |
| FL-5 | P3 | 2030-01-01 时间炸弹：生产行为变化 + 一个单测必然转红 | `registry.rs:279-285`，`registry.rs:492-505` |
| FL-6 | P3 | 读取侧 `is_enabled` 对未知旗标静默返回 false，字面量写错即永久关闭功能且无诊断 | `registry.rs:196-215` |
| FL-7 | P3 | `changes` 无界增长，`changes()` 每次全量 clone | `registry.rs:117-128`，`registry.rs:243-249` |
| FL-8 | P3 | 命令面词汇不一致（render 用 `on/off`，apply 用 `true/false`）；旗标名 kebab 与 snake 混用 | `registry.rs:299-320` |
| FL-9 | P3 | spec 场景标注与实现层级不符（声称「集成」实为 crate 内单测；声称「release 二进制」实为 test 构建产物） | `specs/shadow-024` 完成条件 |

## 详细发现

### FL-1（P1）`/experimental` 全库不可达

`req-shadow-026.md:18`：`[REQ-SHADOW-026] flag MUST 可经 /experimental 浏览与开关。`；`prd.md:740/1535` 同样承诺。实际：

- `ExperimentalCommand`（`registry.rs:290`）在全仓库**只出现于 `shadow-flags` 自身**（定义 + 单元测试），无任何生产调用点。
- 斜杠命令分派器的内建表（`shadow-commands/src/commands.rs:129-136`）注册的是 `status / help / compact / dream / remember / effort / rewind`——**没有 `experimental`**。
- `shadow-commands/CLAUDE.md:11` 写明「`/experimental` 命令逻辑（`ExperimentalCommand`）在 `shadow-flags`，不在此 crate」——逻辑确实在那边，但**没有任何一方把它接到命令面上**，边界声明成了缺口的掩护。

连带后果：`FlagState::set` 的唯一生产路径是 `from_overrides_report`（启动期一次性播种，cli/run.rs:1596），也就是说**运行期开关（024 的「两级门控」之一）在生产环境没有入口**；`is_enabled` 只能读到配置初值。024 的「运行期」一级目前只是构造期。

另外 spec 024 把「/experimental 浏览与开关」标为 `层级: 集成`，而 `test_experimental_command` 是 `registry.rs` 内的单元测试（不在 `tests/`），标注与实现不符（见 FL-9）。

**建议**：在 `CommandDispatcher::new()` 注册 `experimental` 并把 `ExperimentalCommand::render/apply` 接上（注意 `FlagState` 需在命令分派处可见——这是设计问题，可能正是它没接上的原因：命令面在 `shadow-commands`，而 `shadow-commands` 只依赖 `shadow-lua`，拿不到 `FlagState`）。若决定不接，则应把 REQ-026 该条降级为「未实现」并在 prd/spec/CLAUDE.md 三处同步，不能让「MUST」停在纸面。

### FL-2（P1）`cache_key` 是纸面保障，门闩测试是同义反复

`registry.rs:255-276` 的文档写：

> The core uses this as part of the cache-key identity: toggling a session-variable flag never invalidates the prompt-cache prefix (contract 005).

事实：`FlagState::cache_key` 在 `shadow-flags` 之外**零调用点**（全仓 grep；`shadow-provider` 的 `cache_key` 是同名不同物，指 OpenAI 的 `prompt_cache_key`）。所以「core 用它作为缓存键身份的一部分」不成立——不是「接上了且稳定」，而是**没接**。

`test_flag_flip_latch`（`registry.rs:419-433`）也证明不了它宣称的东西：

```rust
let before = state.cache_key();
state.set("beta-parallel-orchestrator", true, now)...;
state.set("beta-parallel-orchestrator", false, now)...;
let after = state.cache_key();
assert_eq!(before, after, "a value flip never changes the cache key");
```

`cache_key` 只读 `self.registry.names()`，而 `registry` 是构造后不可变的 `Arc<FlagRegistry>`；值存在另一个 `RwLock<BTreeMap>` 里，`set` 根本不碰 registry。**这个断言在结构上不可能失败**，无论 `set` 做什么（哪怕它顺手把 registry 换掉也测不出来，因为 `set` 没有那条路径）。它验证的是「两个不相关的东西不相关」，不是「请求字节不变」。spec 024 的门闩场景写的是「当 检查请求字节」，而测试检查的是同一个进程内两个纯函数输出。

**建议**：二选一，不要维持现状——
1. 真接线：让核心的稳定前缀指纹（`shadow-core/src/context/mod.rs:103` 那条 `fnv1a` 路径）把旗标名指纹纳入身份，并用「翻转旗标前后请求字节逐字节相同」的集成测试钉死（这才是 spec 措辞的意思）；
2. 真删除：若旗标本就不进缓存前缀（当前事实），删掉 `cache_key` 与对应场景，把「门闩纪律」改述为「旗标不参与前缀拼装」并加一条守卫测试（防止将来有人把旗标值塞进 system prompt）。

无论哪条，`registry.rs:255-259` 那句「The core uses this…」必须改成与事实相符的表述。

### FL-3（P2）3/4 内建旗标零消费者

按旗标名全仓 grep（排除 `registry.rs` 定义处）：

| 旗标 | 消费者 |
| --- | --- |
| `experimental_lua` | ✅ `cli/run.rs:1646` 的 `wire_lua_into_registry` |
| `beta-parallel-orchestrator` | ❌ 全库零出现 |
| `experimental-shell-tooling` | ❌ 全库零出现 |
| `streaming-ui-deltas` | ❌ 全库零出现（`specs/shadow-149:16` 已明确承认「自 024 起全库零消费者，是纸面能力」，并声明「024 面不动，本合约不接线其运行时消费」） |

`req-shadow-026.md` 的场景「运行期门控：Given 一个 flag 关闭 / When 触发其功能路径 / Then 功能不生效」对这三个旗标无对象可谈——它们没有功能路径。`cli/src/lib.rs:880-882` 的配置模板注释已经老实写了「当前只有 `experimental_lua` 一个消费者」，但 `FlagDefinition` 的 `description`（如 `beta-parallel-orchestrator` = "Run independent tool calls through the parallel gate"）读起来像是已存在的能力。一旦 FL-1 接线，用户会打开一个**什么都不发生**的开关，且 `render` 会如实显示 `on`——这是最难排查的一类「成功但无效」。

**建议**：在 `FlagDefinition` 上加一个显式状态（如 `wired: bool` / `paper: bool`），`render` 对未接线旗标标注「not yet wired」，或在接线前把这三个从目录里移除（滚动下线机制本来就有）。至少不要让描述文本承诺不存在的能力。

### FL-4（P2）旗标滚动下线会把启动打挂——与本 crate 的设计意图相反

`registry.rs:163-171` 的注释：

> Overrides outside the catalogue are rejected by the config parser first, so a miss here is a catalogue roll-off and **must not fail the session build**.

`from_overrides_report` 于是把 catalogue miss 降级为 warning。但唯一的生产路径把这条设计推翻了：

- `shadow-config/src/lib.rs:2325-2332`：`flags_from_config` 遇到不在 `FlagRegistry::builtin()` 里的键名 → `Err(...)`（「unknown feature flag …」）；
- `cli/run.rs:1594-1598`：`flag_state_from` 里 `flags_from_config(config)?` → 错误直接上抛 → **启动失败**；
- `cli/run.rs:1591-1593` 的注释也确认：「A config error (non-boolean value, unknown flag name) fails the session build」。

于是「过期旗标从可切换面移除」（`CLAUDE.md` 关键不变量）与「用户 `shadow.toml` 里留着 `[flags] <已下线名> = true`」两件事叠加时，升级 shadow 的用户会**开不了机**，错误信息是「unknown feature flag」，而正确语义应该是「该旗标已下线，忽略」——后者正是本 crate 自己写下的意图。目前是潜伏缺陷（builtin 目录还没发生过滚动下线），但机制已具备触发条件（`expiry_date()` = 2030 只是把值忽略，不动目录；真正的下线是改 `builtin()`）。

**建议**：让 config 侧对 `[flags]` 的未知键降级为 warning（与 `from_overrides_report` 对齐），或区分「目录里从没有过」与「曾有过、已下线」。这条也应在 024 的 spec 里写死语义，否则下一轮滚动下线必然踩。

### FL-5（P3）2030 时间炸弹：生产行为变化 + 一个单测必然转红

`expiry_date()` 硬编码 `2030-01-01T00:00:00Z`，`experimental-shell-tooling` 与 `experimental_lua` 都带它；`is_enabled` 走 `Utc::now()`（`registry.rs:196`）。

- 生产：2030-01-01 之后，用户的 `[flags] experimental_lua = true` 被忽略，Lua 工具通道静默关闭。好在 `from_overrides_report` 会给一条 warning（`cli/run.rs:1599-1605` 打印），不是完全无声。
- 测试：`test_from_overrides_seeds_runtime_values`（`registry.rs:492-505`）断言 `state.is_enabled("experimental_lua")`——2030 后 `is_enabled` 返回 `def.default`（false），**该测试必然失败**。测试与生产共用同一个固定过期日，到点自动红，且失败原因与「代码坏了」无法区分。

**建议**：给测试注入显式时钟（`is_enabled_at` 已是私有函数，加个 `pub(crate)` 或 `#[cfg(test)]` 构造即可），把测试与墙钟解耦；生产侧的过期日建议改成「按旗标声明 + 启动期报告」，而不是让固定日期同时决定测试命运。

### FL-6（P3）读取侧对未知旗标静默 false

`is_enabled_at`（`registry.rs:203-215`）：catalogue 里查不到 → `return false`。生产读取点用的是字符串字面量（`flags.is_enabled("experimental_lua")`，`cli/run.rs:1646`），写错一个字符就是**永久关闭该功能且零诊断**——而写入侧（config 的 `[flags]`）对同一个错误是硬报错。两侧的严格度不一致，且严格的那侧不覆盖真正危险的读取侧。

**建议**：加 `try_is_enabled(&self, name) -> Result<bool, FlagError>`，或至少在启动期对所有「生产读取用的名字」做一次 catalogue 校验（一个 const 名字数组 + 断言即可，成本为零）。

### FL-7（P3）`changes` 无界增长 + 全量 clone

`FlagChange` 每条 `set` 都 push（含 `at` 时间戳），`changes()` 返回整个 Vec 的 clone。归因诊断只需要最近若干条。一旦 FL-1 接线（用户在 TUI 里反复切开关）或任何循环调用方出现，就是无界内存增长。建议加容量上界（环形缓冲，例如保留最近 256 条）并在文档里写明是「最近 N 条」而非「全部」。

### FL-8（P3）命令面词汇与命名风格不一致

- `render` 输出 `on`/`off`（`registry.rs:299-310`），`apply` 的确认文案是 `format!("{name}: {applied}")`，`applied: bool` → 输出 `name: true`/`name: false`（`registry.rs:315-320`）。同一个命令面的两种词汇。
- 目录内混用 kebab-case 与 snake_case：`beta-parallel-orchestrator` / `experimental-shell-tooling` / `streaming-ui-deltas` vs `experimental_lua`。而 `[flags]` 的配置键**就是旗标名**（`flags_from_config` 直接取键名匹配），所以用户要在同一张表里记住两种风格。建议统一（kebab 更符合 TOML 裸键与其余键名习惯）。

### FL-9（P3）spec 场景标注与实现层级不符

- 「/experimental 浏览与开关」标 `层级: 集成`，实际是 `registry.rs` 内的单元测试（`tests/` 下只有 `buildtime.rs`）。
- 「构建期死代码消除」写「当 编译 release 二进制」，实际测试读的是 `CARGO_BIN_EXE_shadow-flag-demo`（`cargo test` 构建的 debug 产物，`tests/buildtime.rs:20-27`）。cfg 门控下两种构建都成立，所以结论没错，但措辞不精确。

7 个场景的 `过滤:` 名与实现中的测试函数名**全部对得上**（`test_runtime_flag_toggle` / `test_build_time_dead_code_elimination` / `test_expired_flag_removed` / `test_experimental_command` / `test_flag_flip_latch` / `test_invalid_flag_rejected`），没有悬空过滤名——这点是好的。

## 通过的检查项

- **红线核对**：无 SQLite/向量检索/Responses API；无 `unwrap()`/`todo!()`/`unimplemented!()`（`expect` 仅用于常量解析与锁中毒，均有 reason 文本）；无 `unsafe`；无 `#![allow]` 或 item 级无 reason 的 allow；未放宽任何 lint。
- **单源纪律**：哈希走 `shadow_protocol::fnv1a`（`registry.rs:275`），未自建；catalogue 单源（`FlagRegistry::builtin()`）被 config 侧校验复用（`shadow-config/src/lib.rs:2325-2326`），没有第二份旗标清单；`/experimental` 的渲染逻辑没有在 `shadow-commands` 里重复实现（它只是没接线，不是双实现）。
- **缓存前缀纪律（就本 crate 内部而言）**：`cache_key` 只指纹旗标**名**、值存 out-of-band（`registry.rs:113-116` 的设计注释与实现一致），`BTreeMap` + `sort_unstable` 保证顺序确定——设计方向正确，缺的是接线与证据（FL-2）。
- **并发正确性**：`set` 在读 `from` 时持有 values 写锁（`registry.rs:222-228`），避免记录到过期的翻转前值；`test_toggle_recorded_from_in_lock` 覆盖；锁中毒用 `expect` 带 reason，无静默吞错。
- **过期语义一致**：`is_expired` 用 `now >= expiry`，`render`/`set`/`is_enabled_at` 三处共用显式时钟，`test_toggle_near_expiry_effective_for_command_clock` 钉死了「命令时钟与墙钟在边界处不打架」这个真实坑。
- **构建期门控**：`demo-buildtime` feature 走 `#[cfg]` 真死码消除，集成测试**对编译后产物做字节扫描**（不是「跑一遍看输出」），并额外断言运行期 fallback 路径——这是本 crate 质量最高的一处测试设计。
- **跨平台**：无平台特定代码（`tests/buildtime.rs` 的二进制扫描用 `CARGO_BIN_EXE_`，不依赖 `sh`/路径分隔符特例），三平台同源成立。
- **配置播种的失败语义**：`from_overrides_report` 把「目录拒绝的种子」变成具名诊断并上抛（164 review fix F12），有测试（`test_from_overrides_report_names_refused_seeds`）；`flag_state_from` 确实把 warning 打到 stderr（`cli/run.rs:1599-1605`）——不是「写了 warning 没人用」。

## 建议优先级

1. **FL-1 / FL-2**：这两条是需求级的「纸面能力」。先决定接线还是降级需求，再动代码——否则 `/experimental` 与门闩纪律会一直以「已实现」的姿态留在 spec、CLAUDE.md 与 prd 里。
2. **FL-4**：旗标滚动下线是既定机制，配置侧硬失败是必然踩的坑，且修法很小（降级为 warning）。
3. **FL-3**：接线后立刻暴露的「成功但无效」面，建议与 FL-1 同批处理。
4. **FL-5**：测试与墙钟解耦（2030 到点自动红，属于可预约的假失败）。
5. FL-6 / FL-7 / FL-8 / FL-9：收尾项，成本低，建议一并清掉。
