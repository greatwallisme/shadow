# 审核报告：shadow-contract（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码与冻结快照 + 旧 finding 逐条复核 + 生产调用链核对；未跑 cargo） |
| crate 规模 | 2599 LOC / 6 个 .rs（`cli.rs` 162 + `lib.rs` 46 + `migration.rs` 521 + `upstream.rs` 125 + `versioning.rs` 767 + `tests/contract.rs` 978） |
| 依赖位置 | 仅依赖 `shadow-protocol`；被 `shadow-rollout`（`read_session` / `read_list_facts` / `collect_own_checkpoint_hashes` 的读路径）、`shadow-cli`（`doctor` 面 + CLI 冻结门 `tests/cli_contract.rs`）、`shadow-sdk`（`tests/sdk_surface.rs` 结构守卫）消费；permission/MCP 守卫由 `shadow-execpolicy` / `shadow-config` 各自持有 |
| 参照合约 | 034（主，2026-09-28 多轮 SC/SD 清偿修订）+ 022（SDK）；另涉及引入合约 009/029/134/165/186/192/205/193/232/228/216/219/217/180/174/225/227/190/199/204/137/141/150/155/169/181/184/187 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未跑 `agent-spec lifecycle`；未审其它 crate 守卫的内部实现（仅核对存在性与接线位置） |

## 0. 结论摘要

本轮逐条复核旧 9 条 finding：**8 条已解决**（SC-3 截断、SC-4 excluded、SC-7 台账起点、SC-8 doctor 可见面、SC-9 空行措辞均已落地并有守卫/测试），**SC-6 部分残留**（两本台账的版本集合与 `StepKind` 已加守门，但描述文本仍可静默分叉，且实际已分叉）。守卫齐备性显著提升：六面现均存在具名守卫（旧 SC-1 的"零守卫"已解决）。本轮新发现集中在 **`StepKind::EventRewrite` 机制未真正接线**——文档/spec 宣称"事件级步按构造成效"，但 `apply_step` 只作用于 header、`migrate_session` 对事件行无条件逐字透传，`EventRewrite` 匹配臂为空实现；以及台账描述单源缺失、CLI 面三重版本标签、上游适配器覆盖硬编码等。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| N-1 | **P2** | `EventRewrite` 迁移步机制未接线：`apply_step` 只吃 header，事件行在 `migrate_session` 里无条件借用透传，`EventRewrite` 臂是空实现——"按构造成效"不成立 | `migration.rs:415-443,471-487` |
| N-2 | P3 | 会话双台账只守 `(version, kind)`，描述文本仍可静默分叉且已分叉（v4 等） | `versioning.rs:298` vs `migration.rs:98`；守卫 `contract.rs:829` |
| N-3 | P3 | CLI 面三个互不校验的版本标签：快照 `snapshot_version=9`、台账 cli v7、文档写"v6-frozen" | `cli.rs:34,45`；`versioning.rs:194,710`；`cli_contract.rs:34` |
| N-4 | P3 | 上游基线"适配器全覆盖"测试硬编码三元组，新增适配器目录不会被发现 | `contract.rs:311-334` |
| N-5 | P4 | 登记/基线唯一性与连续性无结构守卫（版本跳号、重复 provider/命令名均静默通过） | `versioning.rs:104-143`；`upstream.rs:78-107`；`cli.rs:105-146` |
| 旧-SC-1 | — | 已解决（六面具名守卫齐备）；附注：Permission/Mcp 台账仍 0 条 | 见 §1 |
| 旧-SC-6 | P3 | 部分残留（版本集合+kind 已守，描述文本未守）——即 N-2 | 见 §1 |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| SC-1 | 六冻结面只有 CLI 有守卫，SDK/permission/MCP 零守卫、台账零条目 | **已解决**（守卫齐备；Permission/Mcp 台账仍 0 条属合法登记空白） | SDK 守卫 `shadow-sdk/tests/sdk_surface.rs:117` + 台账 `versioning.rs:1,205-263`；permission 守卫 `shadow-execpolicy/src/model.rs:2274`；MCP 守卫 `shadow-config/src/lib.rs:4757`；config 未知键硬报错 `shadow-config/src/lib.rs:2527-2545`；三面 doc 已归真 `lib.rs:6-20`、`versioning.rs:20-40` |
| SC-2 | 生产只调 `migrate_header`，`migrate_session_lines` 零消费者；模块文档谎称无绕过路径 | **已解决** | `shadow-rollout/src/store.rs:1447`（`read_session`）、`:2445`（`read_list_facts`）、`:544`（checkpoint 扫描）均走 `migrate_session`；模块 doc `migration.rs:11-16` 与事实一致；`migrate_session_lines` 仅测试用，但生产入口是 `migrate_session`，无绕过 |
| SC-3 | `as u32` 截断绕过未来版本拒绝 | **已解决** | `migration.rs:383-390` 改 `u32::try_from(...)` + `UnknownVersion{found: u64 全宽}`；回归 `tests/contract.rs:749`（`test_header_version_truncation_rejected`）断言 `found == 2^32/2^32+1` |
| SC-4 | `excluded` 从未被读 | **已解决** | `upstream.rs:110-125` `excluded_reason` 取首个冒号前缀匹配；`upstream.rs:88-95` 输出 `intentionally ignored` 且不影响 `passed`；测试 `tests/contract.rs:856`（`test_upstream_excluded_area_reported_ignored`） |
| SC-5 | `commands` 文档写"stable registration order"但比对顺序不敏感 | **已解决**（文档归真为 ORDER-INSENSITIVE） | `cli.rs:27-30`；比对实现 `cli.rs:131-159` |
| SC-6 | 两本并行会话台账，测试只校验版本号存在、不比对文本 | **部分解决**（版本集合 + `StepKind` 已守；描述文本仍无守卫且已分叉） | 守卫 `tests/contract.rs:829-867`；文本分叉实证 `versioning.rs:298`（"turn_usage + permission_granted"）vs `migration.rs:98`（仅"turn_usage"）；v1 两处亦不同（`versioning.rs:174-182` vs `migration.rs:78-83`） |
| SC-7 | 台账起点不一致（Session 从 1 起、Cli/Config 从 2 起） | **已解决** | Cli v1 基线 `versioning.rs:186-199`；Config v1 基线 `versioning.rs:684-696`；Sdk v1 基线 `versioning.rs:205-217`；语义已在模块 doc 钉死 `versioning.rs:6-8` |
| SC-8 | 台账/上游门禁零用户可见面（doctor 不打印） | **已解决** | `shadow-cli/src/lib.rs:1271-1289` 打印 contract 版本 + 上游基线条目；测试 `shadow-cli/tests/cli.rs:575`（`test_doctor_reports_contract_status`） |
| SC-9 | `migrate_session_lines` 静默丢弃空行，与"事件不丢失"措辞需对齐 | **已解决** | 模块 doc `migration.rs:7-9` 明写"blank lines — which are not events — are not preserved"；函数 doc `migration.rs:458-460` |

## 2. 本轮新发现

### N-1（P2）`StepKind::EventRewrite` 机制未接线，文档与 spec 的"按构造成效"不成立

**位置**：`crates/shadow-contract/src/migration.rs:415-443`、`:471-487`、`:11-16`、`:34-38`

**详细分析**：034 及 `CLAUDE.md` 声称"事件级步必须随 `apply_step` 穷尽臂落变换，rollout 接线后按构造生效"。但实际代码路径是：

- `migrate_session`（`migration.rs:471`）只对**头行**调用 `migrate_header`，随后对每个事件行无条件 `out.push(Cow::Borrowed(*line))`（`migration.rs:481-486`）；事件行从不经过任何 step 变换。
- `apply_step(header: &mut Value, step)`（`migration.rs:415`）只有一个调用点：`migrate_header` 内 `apply_step(&mut header, &step)`（`migration.rs:401`），入参永远是**header**。
- 即便将来 `EventRewrite` 臂被填上"具体变换"，也不会有事件行流经它——该臂当前是空实现 `StepKind::EventRewrite => {}`（`migration.rs:442`），与紧邻注释"an unhandled kind is a compile error, not a silent skip"（`migration.rs:416-419`）**直接矛盾**：`EventRewrite` 属于已处理但什么都不做的臂，新增 `EventRewrite` 步不会产生任何编译错误。

因此 `migration.rs:14-16`（"a StepKind::EventRewrite step may only ship together with its event transform in apply_step, which those read paths then apply by construction"）、`migration.rs:36-38`、`versioning.rs:132-140` 的机制性承诺目前**无法兑现**。缓解措施确实存在：`shadow-rollout/src/store.rs:4996-5002` 与 `:5006-5055` 两条读路径测试各有一枚"绊线钉"（断言当前无 `EventRewrite` 步），首个 `EventRewrite` 步一落地即红，会迫使作者回到读路径——但作者若只按注释"在 `apply_step` 里补变换"，仍不会生效，因为没有事件行会到达 `apply_step`。

**建议修法**：把事件变换做成真正的构造。二选一：(a) 让 `migrate_session` 的事件循环调用一个 `apply_event_step(line, &step)`（对新引入的 `StepKind::EventRewrite` 步逐行调用），并把 `apply_step` 的 `EventRewrite` 臂改为 `unreachable!()` 或直接删除该臂使"新增 kind 即编译错误"成立；(b) 让 `StepKind::EventRewrite` 承载变换函数指针，使"标记即实现"由类型系统保证。无论哪种，都应同步把 `migration.rs:14-16` / `:36-38` / `versioning.rs:136-140` 的措辞改为与实现一致。

### N-2（P3）会话双台账描述文本无守卫且已分叉（旧 SC-6 残留）

**位置**：`crates/shadow-contract/src/versioning.rs:298`、`crates/shadow-contract/src/migration.rs:98`；守卫 `crates/shadow-contract/tests/contract.rs:829-867`

**详细分析**：守卫 `test_shipped_changelog_matches_migration_registry` 比对的是 `(version, kind)` 二元组（`contract.rs:837-846`），不含 `description`。同一版本在两本台账里的描述可长期分叉而无人察觉，且现在就已不同：v4 迁移表写 `"event vocabulary gains turn_usage (contract 150)"`（`migration.rs:98`），changelog 写 `"event vocabulary gains turn_usage + permission_granted (contract 150/153)"`（`versioning.rs:298`）；v1 亦不同（`migration.rs:78-83` "initial session JSONL schema" vs `versioning.rs:174-182` "session header gains schema_version + model fields"）。用户读 changelog 与读迁移表会得到不一致的历史。

**建议修法**：让 `shipped_changelog()` 的 Session 部分从 `session_migrations()` 派生（`MigrationStep.change.description` 单源），或在守卫中增加 `(version, description)` 断言，把分叉变成红灯。

### N-3（P3）CLI 面三个互不校验的版本标签

**位置**：`crates/shadow-contract/src/cli.rs:34,45`；`crates/shadow-contract/src/versioning.rs:194,710`；`crates/shadow-cli/tests/cli_contract.rs:34,37`

**详细分析**：同一条 CLI 表面存在三个独立计数，且措辞互相打架：

- 快照结构体 `snapshot_version: 9`（`cli.rs:45`），其上方注释却写 "The **v6-frozen** CLI surface"（`cli.rs:34`）；
- 台账 `Surface::Cli` 最新版本是 **7**（`versioning.rs:186-199` 的 v1 起，v7 = `versioning.rs:710` 的 `--add-dir`）；
- `shadow-cli/tests/cli_contract.rs:34` 的注释又写 "// **v8** (contract 193 cleanup)"，而同一函数 `:37` 赋值 `snapshot_version: 9`。

三个数字（9 / 7 / 写 6 或 8）没有任何交叉校验或文档说明其关系（快照修订号 vs 破坏性变更序号）。读者与维护者极易误判"当前 CLI 契约是第几版"。

**建议修法**：在 `CliContract`/`Snapshot` 文档中明确 `snapshot_version`（快照自身修订）与 `Surface::Cli` 台账版本（目标 schema 版本）的区别与派生关系；删除 `cli.rs:34` 的"v6-frozen"、`cli_contract.rs:34` 的"v8"等陈旧标签，或改用不含数字的措辞。

### N-4（P3）上游基线"适配器全覆盖"测试硬编码三元组

**位置**：`crates/shadow-contract/tests/contract.rs:311-334`；基线 `crates/shadow-contract/src/upstream.rs:31-66`

**详细分析**：`test_upstream_baseline_owners_exist_and_cover_adapters` 用字面量 `for adapter in ["deepseek", "openai", "anthropic"]`（`contract.rs:330`）校验覆盖。它能抓"基线指向不存在的模块"，但**抓不到"新适配器目录已落地却没有基线条目"**——因为候选集是硬编码的，不从 `crates/shadow-provider/src/` 目录派生。任何第四个 provider 适配器（当前目录仅 `anthropic/`、`deepseek/`、`openai/`）都会静默处于"未追踪漂移"状态，与测试注释"an adapter without a baseline entry is untracked drift by definition"（`contract.rs:313-315`）不符。

**建议修法**：从文件系统枚举 `crates/shadow-provider/src/*/`（过滤非适配器文件如 `backoff.rs` 等，可用约定或显式白/黑名单），断言每个适配器目录都有基线条目，使"全覆盖"由数据而非字面量保证。配套测试需保留对 owner 路径存在的校验。

### N-5（P4）登记/基线唯一性与连续性无结构守卫

**位置**：`crates/shadow-contract/src/versioning.rs:104-143`；`crates/shadow-contract/src/upstream.rs:78-107`；`crates/shadow-contract/src/cli.rs:105-146`

**详细分析**：

- `ChangeLog::register` 只拒绝"非严格递增"（`versioning.rs:124-136`），不拒绝跳号。Session 面因 `tests/contract.rs:856`（`registry_versions == (1..=CURRENT)`）被钉满，但 Cli/Config/Sdk 三面**无任何连续性守卫**——例如 Cli 从 v7 直接跳到 v9 会静默通过。`latest_version` 用于 doctor 展示，跳号不会被发现。
- `upstream::regression`（`upstream.rs:78-107`）用 `baselines.iter().find(|b| b.provider == change.provider)`：若基线出现重复 provider，第一条静默胜出，其余被忽略；无唯一性检查。
- `regression_report`（`cli.rs:105-146`）以名字集合比对，重复命令名同样被 set 语义吞掉。

均为低概率腐化路径，但都属于"守卫应覆盖却未覆盖"的登记纪律空白。

**建议修法**：`register` 增加 `version == last + 1`（或 v1 起点）连续性校验；对 `baseline()` 与 `cli_surface()` 各加一条"名字唯一"断言；或用 `#[non_exhaustive]`/专用构造器集中登记。

## 3. 性能优化建议

- **P-1 `session_migrations()` 每次重建 28 步并分配 28 个 `String`**（`migration.rs:68-320`）。它被 `migrate_header` 每次调用（`migration.rs:396`），而 `migrate_header` 又被 `migrate_session` 在每个会话加载（`store.rs:1447`）、每个列表事实扫描（`store.rs:2445`）以及 fork 祖先链逐文件遍历（`store.rs:1540-1565`）调用。目录里 N 个会话即 N 次 28 步重建。建议改为 `static MIGRATIONS: LazyLock<Vec<MigrationStep>>`（描述改 `&'static str` 后可用 `const`/`static` 数组），签名返回 `&'static [MigrationStep]`。
- **P-2 已是最新版本的文件仍重序列化 header**（`migration.rs:476-479`）：`out.push(Cow::Owned(serde_json::to_string(&migrated.header)?))` 无条件执行，即便 `applied.is_empty()`。对大量当前版本会话的列表扫描，每文件都多一次 JSON 序列化 + String 分配。建议在 `applied.is_empty()` 时直接 `Cow::Borrowed(header_line)`，既省 CPU/分配，又保持原始 header 字节不被规范化（见 S-4）。
- **P-3 `shipped_changelog()` / `baseline()` 每次调用重建全部条目**（`versioning.rs:171-717`、`upstream.rs:31-66`）。doctor 单次调用无碍，但若未来把契约状态接入更多只读面，建议同样 `LazyLock` 化。优先级低于 P-1。

## 4. 易用性优化建议

- **U-1 doctor 契约面无未打印的字段**：`shadow-cli/src/lib.rs:1272-1289` 只打印 cli/config/session/sdk 四面的已登记版本，未打印 `snapshot_version`（CLI 快照修订号），也未列出 Permission/MCP 两面的守卫状态（仅在文案尾括注）。spec 034 场景"doctor 契约可见面"措辞为"各冻结面已登记版本"，建议补打印 permission/mcp 的守卫位置或"未登记变更"状态，使六面信息对用户对称。
- **U-2 三重 CLI 版本标签**（见 N-3）：给用户与维护者一个可读的版本关系说明，避免"cli v7 / snapshot v9 / doc v6"的困惑。
- **U-3 `latest_version` 返回 0 的歧义**（`versioning.rs:153-161`）：未登记的表面（Permission/Mcp）与"尚未登记任何变更"都返回 0，用户无法区分"冻结基线未登记"与"该面从未变更"。建议返回 `Option<u32>` 或提供"已知面清单 + 是否登记"查询。
- **U-4 两本台账描述不一致对读者可见**（见 N-2）：changelog 与迁移表应给出一致的历史说明，否则 `doctor`/文档面向用户展示哪一本会成为偶然。

## 5. 稳定性优化建议

- **S-1 接线 `EventRewrite` 机制**（见 N-1）：这是本轮最重要的稳定性缺口。当前"绊线钉"（`store.rs:4996-5002`）能提醒作者，但机制本身不成立；应让事件行真正流经 step 变换，使"漏接事件级变换"成为编译或测试红灯。
- **S-2 Surface 穷尽性守卫**：`versioning.rs:11-40` 的 `Surface` 有 6 个变体，但无测试断言"每个变体要么已登记、要么显式声明为空"。建议加一条穷尽 match（无通配）的测试，新增 surface 即编译红，并同时校验各面台账起点语义一致。
- **S-3 台账单源**（见 N-2）：以 `session_migrations()` 为 Session 单一真源派生 changelog，消除双份手写历史。
- **S-4 保持无变更文件的字节稳定**（与 P-2 相关）：`migrate_session` 当下对已最新文件重写 header 的 JSON 序列化形式；若任何持久化面日后回写迁移结果，会导致 key 顺序/空白变化。`applied.is_empty()` 时返回原 header 行可同时获得性能与字节稳定性收益。
- **S-5 上游适配器覆盖派生自文件系统**（见 N-4）：把"全覆盖"从字面量变为目录事实，防止新增适配器静默脱离基线。
- **S-6 登记连续性/唯一性**（见 N-5）：补 `register` 连续性校验与 `baseline`/`cli_surface` 唯一性断言。

## 6. 通过的检查项

- **红线核对**：无 SQLite / 嵌入式库、无向量 / embedding、无 OpenAI Responses API（`upstream.rs:47-50` 反把 `/v1/responses` 列为 PRD §1.3 non-goal 并入台账）；无 `unwrap()` / `todo!()` / `unimplemented!()` / `panic!`（全 crate grep 命中为空）；无 `unsafe`。
- **lint 纪律**：无 file 级 `#![allow]`/`#![expect]`；三处 `#[allow]` 均为 item 级且带 `reason`（`versioning.rs:168-171`、`migration.rs:64-67` 的 `too_many_lines`，`tests/contract.rs:504-507`）。
- **CLI 冻结面一致性**：`regression_report` 从 clap 活表面比对（`cli_contract.rs:13-45` 提取活表面 + `:53-60` 跑门），非自证；`test_cli_contract_snapshot_covers_add_dir_flag`（`:62-73`）钉 `snapshot_version == 9` 与 `--add-dir` 在列。
- **快照与实现不漂移**：`snapshot_version` 在冻结快照（`cli.rs:45`）与活表面提取处（`cli_contract.rs:37`）分别写死后由 `cli.rs:117-121` 比对兜住；改一处即红。
- **迁移链钉死**：`test_shipped_changelog_matches_migration_registry`（`contract.rs:829-867`）断言迁移表版本集恰为 `1..=CURRENT_SESSION_VERSION` 且与 changelog 的 `(version, kind)` 逐条相等；`test_session_version_three_registered_and_v2_loads`（`contract.rs:406-455`）用字面量 `applied` 数组钉满 3..=28。
- **版本拒绝语义**：截断（`contract.rs:749`）与畸形版本（`contract.rs:783`）各有精确错误形状断言；`test_unknown_version_rejected`（`contract.rs:296`）断言 `UnknownVersion{found,current}`。
- **`excluded` 判定与回归**：`upstream.rs:110-125` 实现 + `contract.rs:856-897` 双向验证（忽略区不进 passed、区外仍映射 owner）。
- **守卫存在性（六面）**：CLI `shadow-cli/tests/cli_contract.rs:53`；SDK wire 022 conformance + Rust 类型面 `shadow-sdk/tests/sdk_surface.rs:117`（含签名钉 `:39-104`）；Session 本 crate 迁移链；Config 未知键硬报错 `shadow-config/src/lib.rs:2527-2545`；permission `shadow-execpolicy/src/model.rs:2274`；MCP `shadow-config/src/lib.rs:4757`。`Surface::Sdk` v1/v2/v3 已入台账（`versioning.rs:205-263`）。
- **生产接线（034「不绕过迁移直读」）**：`read_session`（`store.rs:1447`）与 `read_list_facts`（`store.rs:2445`）均以 `migrate_session` 为唯一变换，事件行借入零拷贝（`migration.rs:481-486`）。

## 7. 建议优先级

1. **N-1 / S-1**：`EventRewrite` 机制接线与文档归真——这是 034 唯一的机制性缺口，虽当前无 `EventRewrite` 步、无实时数据损失（有绊线钉兜底），但首个事件级破坏性变更一落地即触发静默跳过风险。
2. **N-2 / S-3**：台账描述单源（消除已存在的 v4/v1 文本分叉）。
3. **N-4 / S-5**：上游适配器覆盖派生自文件系统，堵住新增 provider 静默脱离基线。
4. **N-3 / U-2**：清理 CLI 三重版本标签并写明关系。
5. **P-1 / P-2**：迁移表 `LazyLock` 与"无变更借用原 header"（性能 + 字节稳定性）。
6. **N-5 / S-2 / S-6 / U-1 / U-3 / U-4**：登记连续性、唯一性、Surface 穷尽性与 doctor 面收尾。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：034 的六冻结面守卫、迁移链钉死、上游基线、doctor 可见面均已落地，但「事件级迁移步（`StepKind::EventRewrite`）必须随 `apply_step` 穷尽臂落变换、rollout 接线后按构造成效」这一**机制性设计承诺当前无法兑现**（`apply_step` 只吃 header，事件行无条件透传，`EventRewrite` 臂为空实现），是本节最高影响项；其余为上游「适配器全覆盖」以硬编码三元组代替目录事实、CLI 三处版本标签互不校验、登记连续性/唯一性无守卫、双台账描述文本已分叉。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| 034 已定决策（specs/shadow-034…:24-27） | 迁移步携 `StepKind`（`HeaderIdentity`\|`EventRewrite`），「事件级步必须随 `apply_step` 穷尽臂落变换，rollout `read_session` 接线后按构造生效」 | `apply_step` 唯一调用点在 `migrate_header` 内、入参恒为 header；`migrate_session` 事件行 `Cow::Borrowed` 无条件透传；`EventRewrite` 臂空实现 `{}` | 未实现 | `crates/shadow-contract/src/migration.rs:415-443, 471-487, 11-16, 34-38` |
| 034 已定决策（:16） | 六冻结面各注守卫（CLI/SDK/会话/配置/权限/MCP） | 六面具名守卫齐备（SDK 结构守卫 + conformance、config 未知键硬报错、permission 冻结流、MCP 词表快照） | 一致 | `tests/contract.rs:829`；`shadow-sdk/tests/sdk_surface.rs:117`；`shadow-execpolicy/src/model.rs:2274`；`shadow-config/src/lib.rs:2527-2545, 4757`；`shadow-cli/tests/cli_contract.rs:53` |
| 034 已定决策（:22） | 上游兼容性基线：固定 provider SDK/API 版本，映射 owner 模块，port 行为并测试；有意排除项记录 | `baseline()` 三条目（deepseek/openai/anthropic）+ `regression` 判定 + `excluded` 忽略区 | 部分实现（"适配器全覆盖"测试硬编码三元组，不从 provider 目录派生；新增适配器静默脱管） | `crates/shadow-contract/src/upstream.rs:37-58, 78-110`；`tests/contract.rs:311-334` |
| 034 已定决策（:23） | 契约回归扩展为「外部契约回归」，变更前跑兼容快照 | `regression_report` 从 clap 活表面比对（名字集合） | 一致 | `crates/shadow-contract/src/cli.rs:105-146`；`shadow-cli/tests/cli_contract.rs:13-60` |
| 034 已定决策（:53） | 会话双台账以 `(version, kind)` 对相等守卫防静默分叉 | 守卫只比 `(version, kind)`，**描述文本未守且已分叉**（v4：`migration.rs:98` vs `versioning.rs:298`；v1 亦不同） | 部分实现 | `tests/contract.rs:829-867`；`crates/shadow-contract/src/migration.rs:98`；`versioning.rs:298` |
| 034 已定决策（:54,57-58） | 版本越界拒绝不截断（`u32::try_from`→`UnknownVersion` 全宽）；畸形 version 报 `BadHeader` 不折叠 v0 | 两臂均实现并有精确错误断言 | 一致 | `crates/shadow-contract/src/migration.rs:383-390, 57-58`；`tests/contract.rs:749, 783` |
| 034 已定决策（:59） | `doctor` 打印冻结面版本与上游基线（只读可见面） | 实现打印四面已登记版本 + 上游基线条目 | 一致 | `crates/shadow-cli/src/lib.rs:1271-1289` |
| 034 已定决策（:24-27,53）/CLAUDE.md:8-9 | 「首个 `EventRewrite` 步须同步扩登记面」 | `ChangeLog::register` 恒定记 `StepKind::HeaderIdentity`；机制未接线前该承诺无落地路径 | 部分实现 / 待定夺 | `crates/shadow-contract/src/versioning.rs:130-141`；`crates/shadow-contract/src/migration.rs:415-443` |
| 034 CLI 冻结快照版本语义（cli.rs:34-45, versioning.rs:194,710） | CLI 冻结面单一、可读的版本标识 | 三处互不校验：`snapshot_version=9`、注释 "v6-frozen"、台账 `Surface::Cli` 最新 7、测试注释 "v8" | 偏离（文档-实现不同步） | `crates/shadow-contract/src/cli.rs:34, 45`；`crates/shadow-contract/src/versioning.rs:194, 710`；`shadow-cli/tests/cli_contract.rs:34, 37` |
| 034 上游/登记纪律（:22,53） | 基线/登记应具唯一性与连续性 | `register` 只拒非严格递增不拒跳号；`regression` 重复 provider 首条静默胜出；`regression_report` 重复命令名被 set 吞 | 部分实现 | `crates/shadow-contract/src/versioning.rs:104-143`；`crates/shadow-contract/src/upstream.rs:86`；`crates/shadow-contract/src/cli.rs:105-146` |

**明确 deferred / excluded（非差距）**

| 项 | 设计出处 | 定性 |
| --- | --- | --- |
| SDK 协议规范本体 | 034 排除范围（specs/shadow-034…:238） | 归 022 管辖，非本 crate 差距 |
| 配置热加载 | 034 排除范围（:239） | 归合约 019，非差距 |
| OAuth 订阅类 provider、自定义 provider 扩展、网络代理 | PRD §7.9（prd.md:624-627）、prd-non-v1-inventory 第 9a/9b/9c 项 | roadmap 零实现；非 034 差距 |
| `shadow-219` 等既有词汇迁移步 | 034 已定决策（:19-21） | 已登记（`HeaderIdentity`），非差距 |

<!-- 清偿批注 2026-10-13（第三方复审修复战役批6-#3）：N-1/S-1 已修复——`StepKind::EventRewrite` 事件级迁移机制接线：变换随步携带（`MigrationStep.event_transform` 字段 + `event_step` 唯一构造口，无变换的事件步不可表达，手写 PartialEq 排除 fn 地址比较），`migrate_session` 按适用版本区间折叠应用每条事件行（合成双步表判别测试红验实弹：剥折叠分支即转红），`apply_step` 的 `EventRewrite` 臂归真为头行侧有意 no-op；顺带归真三处假命题=「only two event-line consumers」（实为三，checkpoint-hash 扫描超限分支哈希 raw 行，store.rs 绊线钉已点名对账义务）+「every consumer routes all lines」+「synthetic-table tests drive 本缝」。本报告 :16/:44-56/:117/:147/:151 的「apply_step 空实现/机制无法兑现」表述及 :158「首个 EventRewrite 步须同步扩登记面无落地路径」自此失效（落地路径=双台账守卫红→扩 register），行号以批6-#3 提交为准。 -->
