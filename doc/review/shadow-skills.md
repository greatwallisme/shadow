# 审核报告：shadow-skills（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码 + 旧 finding 逐条复核 + 生产调用点核对；未跑 cargo） |
| crate 规模 | 1333 LOC / 4 个 rs 文件（`skill.rs` 302 + `discovery.rs` 291 + `tests.rs` 723 + `lib.rs` 17） |
| 依赖位置 | 依赖 `shadow-frontmatter`（`split`/`parse_list`/`parse_bool`）+ `shadow-protocol`（`git_repository_root`）+ `glob 0.3` + `ignore`；被 `shadow-cli`（装配/补全/斜杠激活/清单）+ `shadow-config`（reload 报告 `fingerprint_skill`）消费；`shadow-core` 经 CLI 桥接的 `SkillGateEntry`/`SkillListingEntry` 间接消费 |
| 参照合约 | 017（主）+ 171 + 217；关联 080/086/142/159/228/232 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未审 `shadow-core` orchestrator/turn 的完整实现（只核对桥接点）、未审 agents/instructions 的同类匹配语义 |

## 0. 结论摘要

旧报告（2026-09-20）的十条 finding 已被 2026-09-21/09-22/09-23 三轮修订实质性清偿：`manager.rs` 整块死代码与手写 FNV-1a 副本已删除（文件不存在），同名解析与 `paths` 条件激活已在生产发现路径 `discover()` 上落地（先激活过滤、后 keep-first 去重），`when_to_use`/`version`/`load` 路径已进入 171 清单行，`allowed-tools` 已由 spec 217 真实强制（`shadow-core/src/tools/skillgate.rs` + 编排单点过滤）。本 crate 当前质量高：解析/发现层无 `unwrap`/`todo!`/`unsafe`，frontmatter 与 git root 单源，信任门控与 IO 诊断完整。

本轮唯一 P1 不在 shadow-skills 内部，而在它的**生产消费桥接**上：reload 面用于判定「skills 类是否有变更」的 `fingerprint_skill` 漏掉了 `allowed-tools` / `user-invocable` / `disable-model-invocation` 三个字段（`shadow-config/src/reload/report.rs:259-271`），导致 `/reload` 与 watcher 自动重载在编辑这三个字段时不刷新 `SkillGateState` 与清单——正是旧 SK-10「指纹覆盖不全」的缺陷形态迁址复现于生产。其余为可达性/可观测性/文档漂移类（P3/P4）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| NEW-1 | **P1** | reload 指纹漏 `allowed-tools`/`user-invocable`/`disable-model-invocation`，编辑这三个字段后 `/reload` 不刷新 gate 与清单 | `shadow-config/src/reload/report.rs:259-271` + `shadow-cli/src/reload.rs:300-321` |
| NEW-2 | P3 | skill 自身 manifest 可自证 `paths`：scope 等于自身目录名时无条件激活 | `shadow-skills/src/discovery.rs:214-232` + `skill.rs:131-145` |
| NEW-3 | P3 | 受信项目下 scoped skill 因无树证据被静默丢弃，无任何诊断（未受信面却逐个点名） | `shadow-skills/src/discovery.rs:157-169` |
| NEW-4 | P3 | `!` 取反 pattern 经解析但永不命中且不报错（文档说「勿用」，非强制） | `shadow-skills/src/skill.rs:131-143,290-299` |
| NEW-5 | P3 | crate `CLAUDE.md` 与 spec 017 决策仍称 `allowed-tools`「未施加」，与 217 已实现矛盾 | `crates/shadow-skills/CLAUDE.md`（已知设计语义）+ `specs/shadow-017-skills.spec.md:54` |
| NEW-6 | P4 | `serde`/`serde_json` 为未使用直接依赖；Cargo `description` 仍写已删除的 `skill_listing injection` | `crates/shadow-skills/Cargo.toml:11,23-24` |
| NEW-7 | P4 | `skillgate::normalize_path` 的字典序归一与 232 新单源 `shadow_protocol::pathing::lexically_normalize` 重复实现 | `shadow-core/src/tools/skillgate.rs:172-186` vs `shadow-protocol/src/pathing.rs:17` |
| NEW-8 | P3 | 激活走树的 IO 错误与 5 万条帽命中均静默，证据可能被少计而无诊断 | `shadow-skills/src/discovery.rs:221-224` |

旧 finding 复核：10 条中 9 条已修复/已消失，1 条（SK-10）形态迁址复现（见 NEW-1）。

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| SK-1 | 生产清单不按名去重、项目锁不住全局同名 | 已修复 | `discovery.rs:74-87`（discover 内 `apply_path_activation` 后 `dedup_by_name`）、`discovery.rs:196-199`（keep-first）；测试 `tests.rs:268-357` |
| SK-2 | `manager.rs` 死代码 + spec 017 与生产相反 | 已修复 | `manager.rs` 已删除（crate 仅 4 文件）；`lib.rs:7-9` 声明「无增量注入通道」；017 已原地修订（`specs/shadow-017-skills.spec.md:5-11,42-49`） |
| SK-3 | 条件 skill（`paths`）未接线 | 已修复 | `discovery.rs:85,153-170`（`apply_path_activation`）；测试 `tests.rs:420-472,633-654` |
| SK-4 | `allowed-tools`/`when_to_use`/`version` 零消费者 | 已修复 | `when_to_use`/`version` 入清单 `shadow-core/src/prompt/mod.rs:486-497`；`allowed-tools` 由 217 强制 `shadow-core/src/tools/skillgate.rs:56-60`、桥接 `shadow-cli/src/run.rs:3174` |
| SK-5 | 全局 tier 无路径线索 | 已修复 | 清单行尾 `load: {source_path}` `shadow-core/src/prompt/mod.rs:498-501` |
| SK-6 | 手写 FNV-1a 副本 | 已消失 | `manager.rs` 删除，全 crate 无 fnv 定义（grep 无命中） |
| SK-7 | skills/agents 列表语法分歧 | 已修复 | `skill.rs:253,291` 与 `shadow-agents/src/agent.rs:260-262` 同走 `shadow_frontmatter::parse_list` |
| SK-8 | 「gitignore 式」过度承诺，`/docs` 永不匹配 | 已（大部）修复 | 前导 `/` 归一 `skill.rs:124-125,139-142`；`**` 递归 + 单 `*` 锁分量 `skill.rs:144-152`；文档改写 `skill.rs:110-143`。残留 `!` 见 NEW-4 |
| SK-9 | 目录级 `read_dir` 失败静默 | 已修复 | `discovery.rs:246-251`（NotFound 正常跳过、其他 IO 错误上诊断） |
| SK-10 | 指纹只含 name/description/body | 部分修复（形态迁址复现） | 死代码版随 `manager.rs` 消失；同类缺陷在生产 reload 指纹复现——`shadow-config/src/reload/report.rs:259-271` 仍漏 `allowed_tools`/`user_invocable`/`disable_model_invocation`，见 NEW-1 |

## 2. 本轮新发现

### P1

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| NEW-1 | **P1** | reload 指纹漏掉 217 门控字段，`/reload` 与 watcher 重载在这些字段变更时不生效 | `shadow-config/src/reload/report.rs:259-271`；`shadow-cli/src/reload.rs:300-321` |

**详细分析**：`fingerprint_skill` 只拼 `name|description|when_to_use|version|source_path|paths|body`（`report.rs:259-271`），未含 `allowed_tools`（`skill.rs:47`）、`user_invocable`（`skill.rs:53`）、`disable_model_invocation`（`skill.rs:55`）。而 `SkillGateEntry` 正是携带这三个字段（`shadow-cli/src/run.rs:3174-3175`），且 reload 的 gate 刷新与清单重建都被 `skills_changed` 门控——`skills_changed = !skill_changes.is_empty() && !skill_rejected`（`reload.rs:300`），`applied_skills` 与 `refresh_entries` 均在其内（`reload.rs:307-321`）。spec 228 明定「重扫 → diff（复用 `reload_skills` 的指纹面）→ 重建 `SkillGateState` entries 与 `available_skills` 提示层」（`specs/shadow-228-hot-reload-wiring.spec.md:61-63`）。后果：把某 SKILL.md 的 `disable-model-invocation` 由 false 改为 true 后 `/reload` 或 watcher 重载，指纹不变 → 清单不重建、`model_activatable` 不更新，模型仍能激活该 skill；`allowed-tools` 白名单编辑同样不生效，直到下一会话。frontmatter 改动不影响 `body`（只取闭合 `---` 之后），故无法借 body 间接感知。这是安全门控的静默漂移。

**建议修法**：把 `allowed_tools.join(",")`、`user_invocable`、`disable_model_invocation` 追加进 `fingerprint_skill` 的格式串（`report.rs:259-271`），与 `paths`/`body` 同级；同时在 `shadow-config/src/reload/tests.rs` 增一条「仅编辑 `allowed-tools` 触发 Skill diff」的回归，并在 `shadow-cli/src/reload.rs` 测试里补一条「编辑 `disable-model-invocation` 后 gate entry 的 `model_activatable` 随 `/reload` 更新」。

### P3

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| NEW-2 | P3 | skill 自身 manifest 可自证 `paths` | `discovery.rs:214-232`、`skill.rs:131-145` |
| NEW-3 | P3 | 受信项目 scoped skill 未激活无诊断 | `discovery.rs:157-169` |
| NEW-4 | P3 | `!` pattern 解析通过但永不命中 | `skill.rs:131-143,290-299` |
| NEW-5 | P3 | 文档称 `allowed-tools` 未施加 | `crates/shadow-skills/CLAUDE.md`、`specs/shadow-017-skills.spec.md:54` |
| NEW-8 | P3 | 走树 IO 错误/帽命中静默 | `discovery.rs:221-224` |

**NEW-2 详细分析**：`collect_tree_files` 只剪掉 `.git`（`discovery.rs:219`），把 `.shadow/skills/<name>/SKILL.md` 也收作证据；而裸前缀分支按「任意深度同名 component」匹配（`skill.rs:131-145`）。于是 `name: docs` + `paths: [docs]` 的 skill 会被自己的 `.shadow/skills/docs/SKILL.md` 无条件激活，条件语义失效。`tests.rs:678-682` 的测试注释已察觉该风险，特意换用不冲突的 scope 名规避，但缺陷仍在。**建议**：走树时剪掉 `<root>/.shadow/skills`（激活证据是项目内容，非 skill 元数据），或在 `active_for` 前剔除 skill 自身 `source_path`。

**NEW-3 详细分析**：未受信分支对每个被丢弃的 scoped skill 逐个 push 诊断（`discovery.rs:157-166`）；受信分支只 `retain`（`discovery.rs:167-169`），树内无匹配条目时不产生任何输出。用户在受信仓库写 `paths: [src/**]` 但仓库暂无 `src`，skill 会从清单消失且无解释。**建议**：受信分支同样对被丢弃的 scoped skill 记一条诊断（`skill name` + scope + 「no matching file in project tree」），保持两面观测量对称（086 语义）。

**NEW-4 详细分析**：`path_in_scope` 的元字符集合为 `['*','?','[',']']`（`skill.rs:131`），不含 `!`；`!test` 走裸前缀分支，按字面 component 比较，永不相等（`skill.rs:132-145`）。`parse_paths` 只用 `glob::Pattern::new` 判合法（`skill.rs:290-299`），而 `Pattern::new("!test")` 返回 `Ok`，故不会被拒。文档在 `skill.rs:139-143` 说「不要用」，但这不是强制；从 gitignore 迁移而来的用户会得到一个静默永不激活的 skill，与 086「no silent never-match」（正是 `parse_paths` 拒绝 `[` 的初衷）矛盾。**建议**：在 `parse_paths` 里对 `starts_with('!')` 的 pattern 直接返回 `InvalidValue`，与非法 glob 同等对待。

**NEW-5 详细分析**：`crates/shadow-skills/CLAUDE.md`「已知设计语义」仍写「**`allowed-tools` 解析未施加**……施加前是咨询性文本非安全属性」，而 `skill.rs:41-46` 明确「ENFORCED since contract 217」，spec 217 亦标注「已实现（2026-09-22）」。spec 017 的决策 bullet（`shadow-017-skills.spec.md:54`）同样停留在「暂不施加」。CLAUDE.md 是注入式指令文件，陈旧会误导后续改动。**建议**：更新 CLAUDE.md 该条为「217 已强制：激活期编排单点过滤，未激活不收窄」；017 决策 bullet 补一行修订注指向 217。

**NEW-8 详细分析**：`walker.flatten()` 静默丢弃遍历错误（`discovery.rs:221`），`files.len() >= MAX_ACTIVATION_SCAN_ENTRIES` 时 `break` 也无诊断（`discovery.rs:222-224`）。前者在权限异常时少收证据，后者在超大树上截断证据，二者都让 scoped skill 静默失活。**建议**：至少统计并上报一次「activation scan truncated at 50000 entries」/「walk error」诊断，复用 086 观测通道。

### P4

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| NEW-6 | P4 | `serde`/`serde_json` 未使用直接依赖；Cargo description 陈旧 | `crates/shadow-skills/Cargo.toml:11,23-24` |
| NEW-7 | P4 | `normalize_path` 与 232 单源词法归一重复 | `shadow-core/src/tools/skillgate.rs:172-186` vs `shadow-protocol/src/pathing.rs:17` |

**NEW-6 详细分析**：全 crate `src/` grep 无 `serde`/`serde_json` 命中（`Skill` 仅 derive `Debug, Clone, PartialEq, Eq`），`Cargo.toml:23-24` 的两条直接依赖为死依赖；`description`（`Cargo.toml:11`）仍写 "skill_listing injection"，而注入通道已于 2026-09-21 删除。**建议**：删两条依赖、改写 description。

**NEW-7 详细分析**：`skillgate::normalize_path`（`skillgate.rs:172-186`）先 `cwd.join` 再做 `.`/`..` 字典序折叠；232 F-14 已把「词法归一」收敛为 `shadow_protocol::pathing::lexically_normalize`（`pathing.rs:17`）。两处对 `..` 越过根的钳位处理存在细节差异，未来若只修一处会造成激活匹配与其它路径判定分叉。**建议**：`cwd.join` 之后委托 `lexically_normalize`，只保留「相对→绝对」的 skillgate 专属部分。

## 3. 性能优化建议

- **P-1 预编译 glob pattern（收益最直接）**：`path_in_scope` 对每个 (skill, pattern, candidate) 组合都调用一次 `glob::Pattern::new`（`skill.rs:147`）。50k 文件 × 多 pattern × 多 scoped skill 会产生数十万次 pattern 编译（pattern 在解析期已校验合法，见 `skill.rs:290-299`）。建议在 `apply_path_activation` 内按 skill 一次性把 `paths` 编译为 `Vec<glob::Pattern>`，循环内只做 `matches_with`。证据：`discovery.rs:167-169` + `skill.rs:147`。
- **P-2 走树产物与匹配的叉积**：`collect_tree_files` 先物化最多 5 万个 `PathBuf`（`discovery.rs:214-232`），再对每个 scoped skill 做线性 `any`（`skill.rs:81-87`）。当一个 scoped skill 永不匹配时，每个候选都全量重扫。建议改为「边走树边匹配」并在所有 scoped skill 都已满足证据时提前结束，或把候选按 component 建索引减少 `path_in_scope` 调用；至少把 `active_for_any` 的循环倒置为「对每个候选测所有 skill」以提升缓存局部性。
- **P-3 去重的名字克隆**：`dedup_by_name` 用 `BTreeSet<String>` 并对每个 skill `clone` name（`discovery.rs:196-199`）。可改用 `HashSet<&str>`（借用 skill 名，免 clone）——注意 `retain` 借用冲突需两趟，收益较小但零分配。
- **P-4 未受信面的重复 `read_dir`**：`discover()` 在未受信时跳过 `collect_dir`（`discovery.rs:76-81`），随后 `untrusted_skip_diagnostic` 又对同一批 `project_skill_dirs` 重新 `read_dir`（`discovery.rs:116-135`）。一次会话两次目录扫描，可接受；若调用密集可在同一次 `discover` 内合并统计。

## 4. 易用性优化建议

- **U-1 补上受信面的「未激活」诊断**：即 NEW-3，用户在受信仓库最容易误以为 `paths` 生效，却是静默消失。建议按 `skill`+scope 点名一次。
- **U-2 多行 YAML 列表不支持且报错费解**：`parse_fields` 逐行 `split_once(':')`（`skill.rs:223-235`），标准 Agent Skills 中常见的块状列表（`paths:` 换行后 `  - src`）会命中 `- src` 无冒号 → `InvalidValue{field:"- src", detail:"expected key: value"}`。建议要么支持块状列表，要么把错误文案改成「`paths`/`allowed-tools` 只支持单行方括号列表」。
- **U-3 `!` 取反应显式拒绝**：即 NEW-4，把它从「文档劝阻」升级为解析期错误，用户可立即纠错而非排障。
- **U-4 清单截断对操作者不可见**：`MAX_SKILL_LISTING_LINES=50` 截断只在提示词内尾注 `[skills listing truncated]`（`shadow-core/src/prompt/mod.rs:502-510` 附近的 `push_truncation_note` + `SKILL_LISTING_TRUNCATION_NOTE`），`skills_layer_with_diagnostics` 不返回对应警告（`run.rs:3253-3271`）。建议像 memory 截断那样向 stderr 补一条 operator 可见的 warning。
- **U-5 文档/Cargo 元数据陈旧**：`Cargo.toml:11` 与 CLAUDE.md（NEW-5）是操作者与后续 agent 的第一入口，应同步到 217 现实。

## 5. 稳定性优化建议

- **S-1 消除 reload 门控漂移**：即 NEW-1（P1），是当前唯一的会话内状态分叉源。修指纹即可，且顺带覆盖 `user-invocable` 的斜杠菜单刷新。
- **S-2 走树失败与帽截断可观测**：即 NEW-8。静默少计证据会让「条件激活」在某些环境下表现不稳定（权限、超大仓库）。
- **S-3 非仓库回退到文件系统根**：`project_skill_dirs` 在无 git 仓库时以 `filesystem_root` 为界向上收集（`discovery.rs:177-190,285-291`），理论上会把 `/` 或盘根下的 `.shadow/skills` 当作项目层。受信项目下这是可控的（需写盘根权限），但建议明确一个更近的边界或至少在诊断中提示收集到的 tier 路径，避免「系统级 skill 暗中进入项目层」。
- **S-4 符号链接目录不被遍历**：`ignore::WalkBuilder` 默认 `follow_links(false)`（`discovery.rs:216-220`），若项目用 symlink 组织源码，匹配证据可能扫不到，scoped skill 静默失活。建议显式记录 `follow_links` 决策（用或不用），若启用需带环检测。
- **S-5 统一词法归一单源**：即 NEW-7，避免 217 激活匹配与 232 路径判定各自演化。
- **S-6 激活证据排除自身 `.shadow/skills`**：即 NEW-2，同时消除自证与「另一个 skill 的目录名恰好是某 scope」的偶发误激活。

## 6. 通过的检查项

- **红线与纪律**：`crates/shadow-skills/` 无 `unwrap()`/`todo!`/`unimplemented!`/`unsafe`/`#![allow]`/`#![expect]`（全目录 grep "NONE"）；无 SQLite；无向量/语义检索（激活仅由 `paths` 与显式调用决定）。
- **单源纪律**：frontmatter 切分走 `shadow_frontmatter::split`（`skill.rs:213`）；列表值语法走 `parse_list`（`skill.rs:253,291`，agents 面同源 `agent.rs:260-262`）；布尔走 `parse_bool`（`skill.rs:255-268`）；git root 走 `shadow_protocol::git_repository_root`（`discovery.rs:5,178`）；清单渲染单点 `shadow_core::prompt::skill_listing_layer`（`run.rs:3354-3367`），CLI 不自拼。
- **信任门控（080/159 语义族）**：项目层受 `if self.trusted` 约束（`discovery.rs:76-81`）；`global_dir=None` 结构跳过全局 tier 而非 CWD 相对替身（`discovery.rs:60-72,82-84`）；未受信不读树、不产生激活证据（`discovery.rs:157-166`）；测试 `tests.rs:232-266`。
- **同名解析与条件激活在生产路径**：`discover()` 先激活过滤后 keep-first 去重（`discovery.rs:85-86`），项目层先收集整体胜出含门控（`discovery.rs:196-199`）；斜杠菜单与模型清单同过 `discover()`（`interactive.rs:8923-8947`、`run.rs:3298-3310`）。
- **IO 可观测（086）**：目录级（`discovery.rs:246-251`）与 manifest 级（`discovery.rs:258-276`）失败均有诊断；未受信跳过提示单源 `untrusted_skip_diagnostic`（`discovery.rs:100-113`）。
- **解析严格性**：缺 name/description、缺 frontmatter、非法布尔、非法 glob 各自报不同错误（`skill.rs:15-26,290-299`；`tests.rs:105-180`、`tests.rs:592-604`）。
- **合约场景落地**：抽查 15 个 017/171/217 过滤名全部有对应测试（如 `test_project_skill_discovery`、`test_paths_activation_is_trust_gated`、`test_skills_snapshot_stable_within_session`、`test_allowed_tools_narrow_orchestration`、`test_subagent_does_not_inherit_activation`），无悬空。
- **217 门控实现（旁证）**：`ActiveSkill::allows` 精确匹配、模式条目永不命中（`skillgate.rs:56-60`）；编排单点过滤 `skill_refusal_outcome`（`orchestrator.rs:55-78`）；子代理上下文不克隆 gate（`subagent/mod.rs:590-597`）。
- **待核实**：未跑 `cargo clippy`/`cargo test`/`agent-spec lifecycle`，零警告零失败结论未在本轮独立验证（受并发 agent 与「不跑 cargo」纪律限制）。

## 7. 建议优先级

1. **NEW-1（P1）**：修 `fingerprint_skill` 覆盖 217 门控字段，消除 reload 静默漂移。
2. **NEW-2（P3）**：激活证据排除 `.shadow/skills`，恢复条件语义正确性。
3. **NEW-3（P3）**：受信面补 scoped skill 未激活诊断，对齐未受信面。
4. **NEW-4（P3）**：解析期拒绝 `!` pattern，兑现 086 无静默永不命中。
5. **P-1（性能）**：预编译 glob pattern，消除每候选重编译。
6. **NEW-5（P3）**：同步 CLAUDE.md / spec 017 的 `allowed-tools` 状态。
7. **NEW-8（P3）**：走树错误与帽截断补可观测诊断。
8. **NEW-7（P4）**：`normalize_path` 委托 protocol 单源。
9. **U-2 / U-4（易用性）**：块状列表错误文案、清单截断 operator 警告。
10. **NEW-6（P4）**：清理未用依赖与陈旧 Cargo `description`。
11. **S-3 / S-4（稳定性）**：非仓库回退边界与 symlink 决策显式化。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：017/171 的项目层 + 全局层两级发现、同名解析、`paths` 条件激活、双门控与静态清单快照均已落地；`skill_listing` 增量注入是**已废弃面**（171 静态层原地替代、代码已删，仅 Cargo `description` 未回改）；marketplace 第三级 roadmap 零实现；另有两处文档未回改——PRD §8.3:677 与 crate `CLAUDE.md` 仍称 `allowed-tools`「未施加」，而 217 已强制。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| PRD §8.3:672；017 spec:已定决策 | frontmatter 封闭字段集 `name`/`description`/`when_to_use`/`version`/`allowed-tools`/`paths`/`user-invocable`/`disable-model-invocation` | 全部解析（多词键中横线/下划线双拼写） | 一致 | `crates/shadow-skills/src/skill.rs:40-47,252-253`；`specs/shadow-017-skills.spec.md:21-27` |
| PRD §8.3:672 | `argument-hint`/`arguments`/`model`/`context`/`agent`/`effort`/`shell`/`hooks` 为预留未解析 | 未知键静默忽略 | 一致（设计预留） | `doc/prd.md:672`；`crates/shadow-skills/src/skill.rs`（未知键忽略） |
| PRD §8.3:673；017 spec:已定决策 | 发现 = 项目级 `.shadow/skills/`（cwd→git root）+ 全局 `~/.shadow/skills/` | 实现（trusted 门控项目层、全局层 Option 化） | 一致 | `crates/shadow-skills/src/discovery.rs:78-84` |
| PRD §8.3:673；017 spec:同名解析 | 同名 skill 项目层整体胜出（含 `disable-model-invocation` 锁全局同名）；激活过滤先于去重 | 实现（keep-first 在 `apply_path_activation` 之后） | 一致 | `crates/shadow-skills/src/discovery.rs:85-87,153,196-199` |
| PRD §8.3:676；017 spec:条件 skill | `paths` 非空时受信项目树一次走树，匹配才激活；无效 glob 解析期拒绝；未受信零树读 | 实现 | 一致 | `crates/shadow-skills/src/discovery.rs:153-170`；`crates/shadow-skills/src/skill.rs:290-299` |
| PRD §8.3:674；171 spec（清单形态） | 清单由 `shadow-core::prompt::skill_listing_layer` 渲染为**静态**系统提示词快照层（171） | 实现；171 静态层**替代** 017 原「`skill_listing` 附件注入 user 轮 + `sentSkillNames` 去重」设计，增量注入类型已删除 | 一致（原设计已废弃） | `crates/shadow-core/src/prompt/mod.rs:475,76`；`crates/shadow-skills/src/lib.rs:7-9`；`specs/shadow-017-skills.spec.md:14-16,49` |
| 017 spec:49（原注入设计删除后遗留） | 删除后 Cargo 元数据应同步 | `crates/shadow-skills/Cargo.toml` 的 `description` 仍写 "Agent Skills specification and skill_listing injection." | 文档未回改 | `crates/shadow-skills/Cargo.toml:11` |
| PRD §8.3:677；017 spec:54 | `allowed-tools`「保留解析、暂不施加」（consultive） | 217 已于 2026-09-22 强制（激活边界 + 编排单点过滤 + wire v23）；PRD 与 crate `CLAUDE.md` 未回改 | 文档未回改 | `doc/prd.md:677`；`specs/shadow-217-skill-allowed-tools-enforcement.spec.md:13-14`；`crates/shadow-skills/src/skill.rs:40-41`；`crates/shadow-skills/CLAUDE.md:26-27`；`specs/shadow-017-skills.spec.md:54` |
| PRD §8.6:703；inventory #6:23 | 发现 = 项目级 + 全局 + marketplace 分发（roadmap） | 仅项目级 + 全局级两级；marketplace 第三级零实现 | 未实现（roadmap） | `doc/prd.md:703`；`doc/prd-non-v1-inventory.md:23`；`crates/shadow-skills/src/discovery.rs:78-84` |

### 明确 deferred / excluded（非差距）

| 设计出处 | 设计面 | 性质 |
| --- | --- | --- |
| specs/shadow-171-...:100-106 排除范围 | Skill 专用调用工具（CC SkillTool）、按需发现提醒、清单动态预算与单条描述截断、MCP skills 并入清单 | 明确 excluded |
| specs/shadow-017-skills.spec.md:14-16 | 原 `skill_listing` 增量注入 + `sentSkillNames` | 已废弃（被 171 静态快照层替代） |
| doc/prd.md:703 | marketplace 分发第三级 | roadmap（主表已列） |
| specs/shadow-017-skills.spec.md:禁止做 | 不在会话中期回灌磁盘 skill 变更 | 快照纪律约束，实现一致 |
