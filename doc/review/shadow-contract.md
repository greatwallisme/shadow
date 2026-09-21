# 审核报告：shadow-contract

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-20 |
| 审核方式 | 静态审查（逐行读码 + 全仓调用点计数 + 活表面/台账/迁移表三方交叉核对 + spec 034/022 比对；未跑编译/测试） |
| crate 规模 | 1742 LOC（`versioning.rs` 517 + `migration.rs` 348 + `cli.rs` 157 + `upstream.rs` 101 + `lib.rs` 34 + `tests/contract.rs` 585） |
| 依赖位置 | 仅依赖 `shadow-protocol`；被 `shadow-rollout`（resume 读路径的 `migrate_header`）消费；CLI 冻结门在 `shadow-cli/tests/cli_contract.rs` |
| 合约 | 034（契约稳定性，8 场景）+ 022（SDK conformance）+ 各版本引入合约（134/137/141/150/155/165/169/181/184/187/190/192/193/199/204/205/216） |
| 需求追溯 | REQ-SHADOW-023 |
| 审核范围 | 全部源码与测试、crate `CLAUDE.md`、spec 034/022、生产调用链（`rollout/store.rs:917-980`、`cli/tests/cli_contract.rs`）、以及 `Surface::Sdk/Permission/Mcp` 三面的守卫存在性核查 |

## 结论

这个 crate 的**核心机制是真接线、真守门的**，而且规避了同类守卫最常见的自证陷阱：

- CLI 冻结门从 `clap::CommandFactory` 提取**活表面**再与快照比对（`shadow-cli/tests/cli_contract.rs:13-45`，注释明写「comparing it to itself would be a tautology」）——这是冻结类守卫的正确形态；
- 变更台账被**钉在协议常量上**：`test_shipped_changelog_registered` 断言 `latest_version(Session) == CURRENT_SESSION_VERSION`，所以「改了 `CURRENT_SESSION_VERSION` 却不登记」必然红；
- 迁移链用**字面量 `applied` 数组**钉住（`[3,4,…,21]`），任何一步漏加都会让断言失败；
- 未知未来版本拒绝有精确错误形状断言；`migrate_header` 连「present-but-null `model` 不受 `#[serde(default)]` 保护」这个 serde 陷阱都处理了。

问题集中在**覆盖面**：034 声明冻结六个表面，但只有 CLI 面有机械守卫；会话面的文件级迁移（`migrate_session_lines`）在生产零接线；另有 5 处文档/实现不一致。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| SC-1 | **P2** | 六个「冻结表面」只有 CLI 有快照+回归；SDK/permission/MCP 三面零守卫、台账零条目 | `cli.rs`（唯一快照），`versioning.rs:16-29` |
| SC-2 | **P2** | 生产只调 `migrate_header`，`migrate_session_lines` 零消费者；模块文档却声称「没有绕过迁移的直读路径」 | `migration.rs:1-9,296-320`，`rollout/store.rs:978` |
| SC-3 | P2 | `version` 的 `as u32` 截断：≥2^32 的未来版本被静默当成旧版本迁移，绕过「未来版本拒绝」 | `migration.rs:252-256` |
| SC-4 | P3 | `UpstreamBaseline.excluded` 从未被读，文档声称「excluded 区域报为有意忽略」 | `upstream.rs:24,60-66` |
| SC-5 | P3 | `CliContract.commands` 文档说「stable registration order」，比对却按名字（顺序不敏感） | `cli.rs:26-30,105-125` |
| SC-6 | P3 | 两本并行会话台账（changelog / migration table），测试只校验版本号存在、不比对文本 | `versioning.rs:150-460` vs `migration.rs:38-260` |
| SC-7 | P3 | 台账起点不一致：Session 从 1 起、Cli/Config 从 2 起（无 v1 条目），`latest_version` 语义三面不同 | `versioning.rs` |
| SC-8 | P3 | 台账与上游门禁零用户可见面（`shadow doctor` 不打印契约状态），产出只能读源码 | 全 crate |
| SC-9 | P3 | `migrate_session_lines` 静默丢弃空行，与「事件不丢失」的措辞需要对齐 | `migration.rs:312-316` |

## 详细发现

### SC-1（P2）六个「冻结表面」中只有 CLI 有守卫

`lib.rs:4-10` 与 `CLAUDE.md` 都写「After v1 the following surfaces are frozen … CLI flags and command semantics / SDK type surface / session JSONL format / configuration schema / permission flow semantics / MCP configuration format」，`Surface` 枚举也照抄了这六项。但逐项核查守卫：

| 表面 | 机械守卫 | 台账条目 |
| --- | --- | --- |
| CLI | ✔ 快照 + `test_cli_contract_stable`（活表面来自 clap） | 3 条（v2/v3/v4） |
| Session | ✔ `session_migrations()` 链 + 字面量 `applied` 断言 + `CURRENT_SESSION_VERSION` 钉死 | 21 条 |
| Config | ⚠️ 无快照；仅靠 `[features]` 目录的「未知键硬报错」间接守（`shadow-config` 侧） | 1 条（v2，无 v1） |
| **SDK** | ❌ 本 crate 无快照/回归；协议层由 022 的 conformance 套件守（`shadow-sdk/tests/sdk.rs:165,178`） | **0 条** |
| **Permission** | ❌ 全仓无 frozen/snapshot 守卫（`grep` execpolicy 零命中） | **0 条** |
| **MCP** | ❌ 同上（mcp 的 snapshot 指 TUI 面板快照，非格式冻结） | **0 条** |

`Surface::Sdk` / `Surface::Permission` / `Surface::Mcp` 三个变体**从未被 `register` 调用**（全仓 `surface: Surface::` 统计：Cli 3、Config 1、Session 21）。

「台账零条目」本身是合法的（没坏就不用登记），问题在于**没有任何东西会在这些面被破坏时提醒**：`ChangeLog` 只是登记簿，不是检测器；CLI 面之所以有效，靠的是 `shadow-cli` 里那份活表面对比。所以文档把六面并列为「frozen」会让读者高估后三面的保障强度——尤其 permission 流语义（安全相关）。

**建议**：二选一——(a) 为 permission / MCP 各补一份最小快照 + 回归（permission 可钉 `Decision` 词表与 `ApprovalPolicy` 语义表；MCP 可钉 `plugin.json`/server 配置键白名单），SDK 面则在文档里明确「由 022 conformance 套件守，本 crate 只登记」；(b) 把 `lib.rs` 的措辞从「六面冻结」改为「六面冻结，其中 CLI/Session 有机械守卫，其余靠登记纪律」，并在 `Surface` 各变体上注明守卫位置。

### SC-2（P2）文件级迁移零接线，而文档声称没有绕过路径

`migration.rs:1-9` 的模块文档：

> Loading a file older than `CURRENT_SESSION_VERSION` migrates it forward automatically, **event-by-event**, with nothing dropped … **There is no direct-read path around migration by construction: these helpers are the only transform**, and they never drop events.

生产接线只有一处：`rollout/store.rs:978` 调 `shadow_contract::migrate_header(&header_line)`——**只迁移头行**。`migrate_session_lines`（头 + 事件行）全仓零消费者（`grep shadow_contract::migrate_session_lines` = 0，唯一使用是 `tests/contract.rs`）。事件行由 rollout 直接 `serde_json::from_str` 反序列化。

今天这不产生差异，因为**每一个 step 都是 header-identity**（`apply_step` 只对 `version == 1` 做 `model` 默认填充，其余 20 步是空操作，注释也逐条说明「header unchanged」）。但：

- 文档的「event-by-event 迁移」与「没有直读路径」与事实不符——事件行确实在没有任何 transform 的情况下被读；
- 一旦出现需要**改写事件行**的破坏性变更（例如某 kind 的字段重命名，这类变更在本仓库的 21 步历史里已经出现过形态：187-F23 删过 `subagent_usage` 的 kind 内字段，当时靠「未知键反序列化为忽略」侥幸双向兼容），只接线头行的读路径会**静默跳过**事件级迁移——正是 034 的「禁止做：不绕过 `version` 迁移直接读取旧格式」想防的事。

**建议**：补一条结构守卫比补接线更划算——在 `shadow-rollout` 的读路径测试里断言「当 `session_migrations()` 中出现非 header-identity 的 step 时，读路径必须调用 `migrate_session_lines`」（可用一个显式的 `StepKind::HeaderIdentity | EventRewrite` 标记让判定机械化，而不是靠文本扫描）。同时把模块文档改成与事实一致（「当前全部 step 为 header-identity，事件行按设计直读；出现事件级 step 时必须接线」）。

### SC-3（P2）`version` 截断绕过未来版本拒绝

`migrate_header`（`migration.rs:252-256`）：

```rust
let from = obj.get("version").and_then(Value::as_u64).unwrap_or(0) as u32;
if from > CURRENT_SESSION_VERSION {
    return Err(MigrationError::UnknownVersion { found: from, current: CURRENT_SESSION_VERSION });
}
```

`as u32` 是**截断转换**：`version: 4294967296`（2^32）→ `from = 0` → 被当作 v0 走「补 `model`」迁移并把 version 重写成 21；`4294967297` → 1 → 同样放行。也就是说一个「未来版本」文件只要版本号 ≥ 2^32 就会被**静默当作旧文件加载**，而这条 guard 的存在意义正是「拒绝读不懂的未来格式以免丢数据」。触发需要损坏/伪造的头行（低概率），但后果是静默的错误加载，且修复成本极低。

注意 workspace 的 lint 配置显式放行了截断类 cast（`cast_possible_truncation = "allow"`，理由写的是「Numeric code … provably safely」）——这里是**不**安全的一处反例。

**建议**：`u32::try_from(raw)`，失败即 `UnknownVersion`（或先按 u64 比较再转换），并补一条 `version: 4294967296` 的回归用例。

### SC-4（P3）`excluded` 字段从未被读

`UpstreamBaseline.excluded`（`upstream.rs:24`，注释「Areas intentionally excluded from tracking, with reasons」）在 `regression()`（`upstream.rs:74-95`）里**完全没有参与判定**——只按 `provider` 找 owner，找到就 `mapped` + `passed = true`。而 `regression` 的文档写：

> Changes on **excluded areas** are reported as intentionally ignored; changes on untracked providers are unmapped drift and fail the gate.

于是 `{provider: "openai", detail: "/v1/responses added"}`（基线里明确列为 non-goal）会被报成 `mapped: … -> crates/shadow-provider/src/openai`，而按文档应当是「intentionally ignored」。字段与文档都承诺了一件事，实现没做。

**建议**：要么实现（按 `detail` 与 `excluded` 文案的匹配判定，输出 `ignored: …` 且不影响 `passed`），要么删字段并把文档改成「excluded 只是台账备注，不参与判定」。

### SC-5（P3）命令顺序声明与实际比对不一致

`CliContract.commands` 的字段文档写「Commands in **stable registration order**」，但 `regression_report`（`cli.rs:105-125`）只做名字集合比对与逐命令 flag 集合比对——**顺序完全不参与**。活表面来自 clap 的 `get_subcommands()`（注册顺序），所以重排 CLI 命令顺序不会被判为漂移。顺序对用户可见（`--help` 列表顺序），算不算冻结面是个决定，但文档与实现得一致。

### SC-6（P3）两本并行会话台账

同一段 v1→v21 的历史写了两遍：

- `versioning::shipped_changelog()`：21 条 `BreakingChange`（描述如「event vocabulary gains reasoning_delta (thinking-mode replay)」）；
- `migration::session_migrations()`：21 条 `MigrationStep`（描述如「event vocabulary gains reasoning_delta (contract 137)」）。

测试只断言「两处都含版本 N」（`tests/contract.rs` 里一长串 `migrations.iter().any(|s| s.change.version == N)`），**不比对文本**，所以两处的描述可以静默分叉（187-F23 那两条的措辞就已经不同）。版本集合目前是一致的（我逐条核对 1..21 两侧齐备）。

**建议**：让一处引用另一处（如 `shipped_changelog` 从 `session_migrations()` 派生 Session 部分，只额外挂 `automatic` 文案），或在测试里断言两侧的 `(version, surface)` 集合相等——后者更便宜。

### SC-7（P3）台账起点不一致

`Session` 的首条是 `version: 1`（v0→v1 step，语义是「目标 schema 版本」）；`Cli` 的首条是 `version: 2`、`Config` 的首条是 `version: 2`（语义是「第 2 次变更」）。`register` 只校验单调性（`change.version <= last` 即拒绝），所以两种语义混用不会被发现，而 `latest_version(Cli) == 4` 这种读数在「目标版本」语义下会误导（CLI 并没有 v1 条目，读者无法判断 v1 是否存在过）。

**建议**：在 `ChangeLog`/`Surface` 文档里把版本号语义写死（推荐「该表面的目标 schema 版本，v1 = 冻结基线」），并给 Cli/Config 各补一条 v1 基线条目。

### SC-8（P3）台账与上游门禁没有用户可见面

`shipped_changelog` / `session_migrations` / `baseline` / `upstream_regression` / `ChangeLog` 的 crate 外调用点均为 **0**（唯一例外是生产用的 `migrate_header`）。台账里的 `automatic` 迁移文案（写给用户看的「会怎么迁移」）没有任何出口，上游基线也只能靠读源码。`shadow doctor` 子命令存在，但不打印契约状态。

**建议**：把「冻结面 + 各自当前版本 + 上游基线」接到 `shadow doctor`（只读输出，零风险），让升级前的用户能自查契约状态；这同时会让台账的文本质量有真实读者。

### SC-9（P3）空行被静默丢弃

`migrate_session_lines`（`migration.rs:312-316`）只保留非空行：`if !line.trim().is_empty() { out.push(...) }`。迁移后文件行数可能与源文件不同（尾部空行、中间空行都会被丢）。空行不是事件，无数据损失，但模块文档的「event-by-event … with nothing dropped」宜改为「所有事件行原样保留，空行不保留」。

## 通过的检查项

- **CLI 冻结门是真守门**：活表面从 `clap::CommandFactory` 提取（`shadow-cli/tests/cli_contract.rs:13-45`），并与 `shadow_contract::cli_surface()` 比对；注释明确「comparing it to itself would be a tautology」，且 `snapshot_version` 这个无法从 clap 派生的字段被两边各自写死后由比对兜住（改一处即红）。冻结门覆盖命令名 + 顶层 long flags（嵌套子命令如 `mcp add` 明确声明不在冻结内，注释交代了理由——诚实）。
- **台账钉在协议常量上**：`test_shipped_changelog_registered` 断言 `latest_version(Session) == CURRENT_SESSION_VERSION`（`tests/contract.rs:40-46`），`test_session_version6_registration_and_roundtrip` / `test_session_version_v13` 里还有 `assert_eq!(CURRENT_SESSION_VERSION, 21)` 的显式钉——「升版本号不登记」必然失败。这是 034 最关键的一条自动守卫，形态正确。
- **迁移链逐版本钉死**：`applied` 用字面量数组断言（`vec![13,14,…,21]`、`vec![3,4,…,21]`），漏一步或加一步都会红；`test_unknown_version_rejected` 断言拒绝的错误形状（`UnknownVersion { found, current }`），不是只断言「出错了」。
- **`migrate_header` 的细节处理**：v0→v1 对 `None | Some(Value::Null)` 都补 `model` 默认值——注释指出「`#[serde(default)]` 不适用于 present-but-null」，这是真实且容易漏的 serde 陷阱；未知字段在 `Value` 往返中保留（不会被静默剥离）；`version` 被重写为当前值。
- **事件保全语义**：`migrate_session_lines` 对事件行**逐字保留**（不重新序列化），有测试断言 `migrated[1] == event_line`（v7 / v10 两个 vintage 各一条）。
- **上游基线有结构性守卫**：`test_upstream_baseline_owners_exist_and_cover_adapters` 校验每个 owner 路径**真实存在**，并断言 deepseek/openai/anthropic 三个适配器目录都有基线条目且目录存在——「台账指向不存在的模块」这类腐化会被抓到。
- **登记纪律可执行**：`ChangeLog::register` 拒绝空迁移文案（`MissingMigration`）与同 surface 版本回退（`VersionRegression`），有测试；「每个破坏性变更必须带迁移路径」这条 034 决策是机械的。
- **红线核对**：无 SQLite/向量/Responses API（`upstream.rs:40-48` 还把 `/v1/responses` 显式列为 PRD §1.3 的 non-goal 并进了基线台账）；无 `unwrap()`/`todo!()`/`unimplemented!()`（`expect("… registers")` 在构建 shipped 台账处，属常量数据的启动期断言）；无 `unsafe`；两处 `#[allow(clippy::too_many_lines)]` 均带 reason；未放宽 lint。
- **spec 过滤名**：034 的 8 个场景过滤名全部可解析（`test_cli_contract_stable` 在 `shadow-cli/tests/cli_contract.rs`，其余在 `tests/contract.rs`）。

## 建议优先级

1. **SC-1**：覆盖面问题，决定「补守卫还是改措辞」。三面零守卫里 permission 是安全相关，建议优先。
2. **SC-2 / SC-3**：都在迁移读路径上——SC-3 是修法极小的真漏洞（截断绕过拒绝），SC-2 是给未来事件级变更留的陷阱（建议用 `StepKind` 标记把它机械化）。
3. **SC-4**：字段与文档二选一，成本都低。
4. **SC-5 / SC-6 / SC-7 / SC-8 / SC-9**：文档与台账收尾；其中 SC-8 若做（接 `shadow doctor`）会顺带提升台账质量。
