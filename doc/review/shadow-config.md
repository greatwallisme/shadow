# 审核报告：shadow-config（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码与测试 + 旧 finding 逐条复核 + 跨 crate 消费点核对；未跑 cargo） |
| crate 规模 | 7107 LOC / 8 文件（`lib.rs` 5571＝生产 1–3023＋测试 3025–5571；`layers.rs` 87；`reload/{mod,report,diff,watcher,tests}.rs` 22/414/203/393/417） |
| 依赖位置 | 上游：`shadow-protocol`（`REDACTED`/`redact_tree`/`redact_sensitive_leaves`/`fnv1a`/`is_provider_credential_key`/`SENSITIVE_KEYS`/`platform::home_dir`）、`shadow-execpolicy::security::SecurityKeyPolicy`（安全键单源）、`shadow-frontmatter::parse_bool`、`shadow-skills::parse_skill`、`shadow-agents::parse_agent`、`shadow-hooks`（`HookEvent`/`reachable_events`/`externally_produced_events`）、`shadow-flags::FlagRegistry::builtin`；dev-dep `shadow-audit`。被 `shadow-cli`（装配、`config` 命令、`/reload` 应用面 `shadow-cli/src/reload.rs`、扩展/调试 watcher）、`shadow-core`（`resolve_*`/`MemorySettings`/`DEFAULT_MAX_DEPTH`/`DEFAULT_SUBAGENT_CONCURRENCY` re-export）、`shadow-sdk`（`SessionLimits`/`AgentSettings`）消费。**`shadow-mcp` 已不再依赖本 crate**（旧报告列为消费者；现状 `grep shadow-config crates/shadow-mcp` 零依赖，仅 `wiring.rs:166` 文档提及） |
| 参照合约 | 主：008、019、228；关联 013、047、052、058、080、086、125、134、139、144、156、160/180、161、163、164、165、187/188、193、200、203、208、229、230、232 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未审 TUI/webui 渲染面与 provider 上游 wire；未实测 `/reload` 与 watcher 运行期行为 |

## 0. 结论摘要

静态加载路径（六层合并、安全键委托单源、信任门控、`[include]` 逃逸防护、redaction 三面单源）依旧高质量，本轮**未发现生产可达的 P1**。旧报告的 **CF-1 已被合约 228 实质修复**：`/reload` 应用面 `shadow-cli/src/reload.rs` 现在真实消费 `ReloadKind::{Skill,Agent,Permission,Settings,Hook}`、`ReloadScope::Immediate`、`config_changes`、`ReloadReport`。仍存在的问题以 **CF-2**（019 已定决策的 watch 参数从未实现且未归真）和一批 **文档/样例漂移**为主：操作者样本 `shadow.toml.example`（＝`SAMPLE_CONFIG`）仍写「12 个可触发事件、config_change 无生产者」，与现状 21+2=23 全可达矛盾（含 228 点名要归真的条款）；多个新键家族（232 workspace、200 compaction、188 agents、208 subagent_turn_timeout、181 accept_images）未进样本。此外新发现 **reload 分类严格区分大小写而加载器大小写不敏感**、**未知键在多节静默忽略**、**环境层白名单与安全键文档宣称的 env 可达性不一致**。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| CF-2（旧） | **P2** | 019 已定决策的 watch 参数（settings depth:0/1s、skills/agents depth:2/300ms）从未实现，实际为单递归 300ms watcher；019 该 bullet 未归真 | `specs/shadow-019-config-hot-reload.spec.md:21` vs `shadow-cli/src/reload.rs:573` |
| SC-2（新） | **P3** | reload 分类按原文字符串比较（`permissions.`/`sandbox.` 前缀），加载器却把键小写化；`[Permissions]` 等大小写变体编辑被误分类，apply 臂不执行 | `reload/report.rs:320,215` vs `lib.rs:854` |
| SC-1（新） | **P3** | 样例/SAMPLE_CONFIG 的 hooks 词汇表过期：称 12 事件、config_change 无生产者，实为 23 事件全可达 | `shadow.toml.example:219-223`、`shadow-cli/src/lib.rs:1038-1040` |
| SC-3（新） | **P3** | `resolve_memory_settings` 无未知键校验（flags/features/compaction 都有目录），`[memory]` 拼错键静默忽略 | `lib.rs:1361-1420` |
| SC-4（新） | **P3** | 安全键文档称「global/env/trusted-local 可设」，但 `ENV_SCOPE` 只含 6 段；workspace/features/hooks/lsp/web/audit 等经 `SHADOW_*` 设置是静默空操作 | `lib.rs:725-736` vs `shadow-execpolicy/src/security.rs:33,55,67,75` |
| CF-3（旧） | **P3** | `MERGE_SCOPE` 仍零消费者且语义失真（合并对所有 section 通用） | `lib.rs:40-51` |
| CF-4（旧） | **P3** | `Config::outbound()`/`Outbound` 仍仅测试消费，008「集成」场景实为单元断言 | `lib.rs:113-119,396-405,3915` |
| CF-5（旧） | **P4** | `hooks_from_config` doc 称混合 form 分类报错，实现静默按优先级择一 | `lib.rs:2691-2694` vs `lib.rs:2825-2833` |
| CF-6（旧） | **P4** | `validate_types` 未覆盖 `permissions.mode`/`todo.reminder_enabled`，错型静默回落 | `lib.rs:1017-1060,386-388,239-243` |
| CF-7（旧） | **P4** | `insert_path` 遇非 Table 中间节点静默丢弃后续键 | `lib.rs:787-801` |
| CF-1 残余 | **P4** | `ReloadKind::{Plugin,Command}` 仍零生产者（预留，`Command` 有文档说明）；`ReloadReport::prefix_rebuild/attributed` 仅测试消费 | `reload/report.rs:79-86,90-96`；`reload/tests.rs:269` |
| SC-5（新） | **P4** | 死 API：`provider_names`/`sandbox_force`/`project_name` 全仓（含测试）零消费者 | `lib.rs:301,372,276` |
| SC-6（新） | **P4** | 剥安全键后留下空表骨架，敌意项目的 `[provider.evil]` 会造出无键的 provider 条目 | `layers.rs:66-78`、`lib.rs:301` |
| SC-7（新） | **P4** | 样例缺 232/200/188/208/181/006 等已实现键族与 `sse+tls://` scheme 文档 | `shadow.toml.example`（grep 计数 0） |
| SC-8（新） | **P4** | crate doc 仍写「16-event vocabulary」（词汇表已 23） | `lib.rs:2695` |
| SC-9（新） | **P4** | 本地 `shadow.toml` 与样例非字节镜像且内含过时的全局路径（`~/.config`）；本地文件为 gitignore 用户私有，「待核实」是否属镜像约束 | `shadow.toml` vs `shadow.toml.example`（`cmp` 不一致，line 7 起） |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据 |
| --- | --- | --- | --- |
| CF-1 | 019 分类机生产零消费者（P2） | **已修复（主体）** | `shadow-cli/src/reload.rs:167-170,228-231,254-266,452-453,491` 真实构造/消费 `Skill`/`Agent`/`Permission`/`Settings`/`Hook` 与 `ReloadReport`；`ReloadScope::Immediate` 由 `permission_changed` 臂消费（`reload.rs:284-286,348-356`）。残余：`ReloadKind::Plugin`/`Command` 无生产者（`reload/tests.rs:269` 明记 Command 预留），`prefix_rebuild`/`attributed` 仅测试 |
| CF-2 | 019 watch 参数未实现，唯一 watcher 只 diff 不 apply（P2） | **仍存在（部分修复）** | 029 已定决策仍写 `specs/shadow-019-config-hot-reload.spec.md:21`「settings depth:0、1s；skills/agents depth:2、300ms」；实际 `shadow-cli/src/reload.rs:573-600` 为单递归 `DebouncedWatcher::watch(&cwd, 300ms)`、`watcher_relevant_path` 收窄路径；191 debug watcher `run.rs:3499-3538` 仍只 `settings_diff_summary` 发 trace。228 已在别处说明「019 承诺的 watch 面从未建成」（`specs/shadow-228-hot-reload-wiring.spec.md:18-19`），但 019 该 bullet 未加修订注 |
| CF-3 | `MERGE_SCOPE` 零消费者且语义失真（P3） | **仍存在** | `lib.rs:40-51`；全仓 `grep MERGE_SCOPE` 仅定义处 1 命中；`load()` 对所有 section 通用 `deep_merge`（`lib.rs:590,690-711`） |
| CF-4 | `Config::outbound()`/`Outbound` 仅测试消费（P3） | **仍存在** | `lib.rs:113-119,396-405`；全仓 `.outbound()` 仅 `lib.rs:3915/3923` 测试调用；008 `config-privacy` 场景标「集成」但绑定 `test_zero_telemetry_no_outbound`（`lib.rs:3915`），未真跑会话网络外发 |
| CF-5 | `hooks_from_config` doc 与实现矛盾（P4） | **仍存在** | doc `lib.rs:2691-2694` 称混合两 form 为「classified error naming the event and both keys」；实现 `lib.rs:2825-2833` 在 `present.len() > 1` 时按 `["command","prompt","http","agent"]` 静默择一，无报错分支 |
| CF-6 | `validate_types` 覆盖不全（P4） | **部分修复** | `lib.rs:1017-1060` 现覆盖 4 个 bool 键 + `sandbox.writable` + 新增 `workspace.additional_directories`；仍缺 `permissions.mode`（`lib.rs:386-388` `get_str().unwrap_or("ask")`）与 `todo.reminder_enabled`（`lib.rs:239-243` `get_bool().unwrap_or(true)`） |
| CF-7 | `insert_path` 遇非 Table 静默丢弃（P4） | **仍存在** | `lib.rs:787-801`：`if let Value::Table(sub) = entry { insert_path(...) }` 无 else 分支，冲突变量被静默丢弃 |

## 2. 本轮新发现

### 新 P3

**SC-2 reload 分类与加载器大小写语义不一致**
位置：`crates/shadow-config/src/reload/report.rs:320-328`、`reload/report.rs:215-219`、`reload/diff.rs:60-70`（`flatten`）vs `lib.rs:854-871`（`lowercase_keys`，合约 047）。
详细：加载器把所有 TOML 键小写化，故 `[Permissions] mode="allow"` 与 `[permissions]` 等价加载；但 `config_changes` 在**原始文本**上 flatten（`flatten` 不 lowercase），`classify_config_key` 用 `key.starts_with("permissions.")`、`requires_restart` 用 `key.starts_with("sandbox")` 大小写敏感比较。于是操作者写 `[Permissions]`/`[Sandbox]` 时，`/reload` 把变更分类成 `Settings/HotReload`（而非 `Permission/Immediate`、`Sandbox→Restart`），`permission_changed`/restart 臂不触发，变动对生效模型不可见，直到下次重启。生产可达（编辑配置即触发）。
建议：`config_changes` 的路径在分类前统一小写（或在 `classify_config_key`/`requires_restart` 内 `to_ascii_lowercase()`），并对齐 `lowercase_keys` 的语义。

**SC-1 样例 hooks 词汇表过期**
位置：`shadow.toml.example:219-223`（＝`SAMPLE_CONFIG` `crates/shadow-cli/src/lib.rs:1038-1040`，镜像测试 `shadow-cli/src/lib.rs:1349`）；正确真源 `crates/shadow-hooks/src/event.rs:99`（`all() -> [Self; 23]`）、`:139`（`reachable_events -> 21`）、`:176`（`externally_produced_events -> 2`）。
详细：样例写「当前可触发的事件名有 12 个…其余 4 个（session_end / user_prompt_expansion / pre_compact / config_change）当前没有生产者，配置了会启动报错（合约 184）」。现状 `hooks_unreachable_events()` 为空（`lib.rs:3459-3466` 测试钉定），四者全部可生产，另有 7 个新事件（post_tool_batch/notification/task_created/task_completed/file_changed/cwd_changed/dir_added）未列出。该行 `git log -S` 显示自 2026-09-05（合约 184）后从未更新；而 228 明确把「shadow.toml.example（hooks 注释归真）」列入改动范围（`specs/shadow-228-hot-reload-wiring.spec.md:143`），229/230/232 又各自扩充词汇表却只改了 `event.rs`。事件单一源注释自称「example-file vocabulary note … derive from this」（`event.rs:145-151`），实际样例是硬编码 era-count，名实不符。
建议：删除样例中的硬编码事件清单/计数（或由 `HookEvent::all()` 生成），至少改为「23 个事件全部可达，config_change 由重载应用面生产」；同步删除 019/228 修订注中对归真的悬挂承诺。

**SC-3 `[memory]` 未知键静默忽略**
位置：`lib.rs:1361-1420`（`resolve_memory_settings`）；对照 `flags_from_config`（`lib.rs:2410-2444`，未知旗标报错并打印目录）、`FEATURE_KEYS`/`COMPACTION_KEYS` 目录（`lib.rs:2447,2452`）。
详细：记忆面是 13 键的扁平开关板，但解析器只逐键 `config.get_bool/get`，从不遍历 `memory.keys()` 拒绝未知键。操作者把 `auto_extract_noninteractive` 拼错（如 `auto_extract_noninteractiv`）时既无默认生效也无启用，静默失效，违背本 crate 对 `[flags]`/`[features]`/`[compaction]` 已立的 042 纪律（`FEATURE_KEYS`/`COMPACTION_KEYS` 目录分别见 `lib.rs:2447,2452`，`flags_from_config` 未知旗标报错见 `lib.rs:2410-2444`）。相关：`resolve_lsp_server`/`resolve_mcp_declaration` 也容忍未知键（`test_mcp_config_vocabulary_frozen` 显式记「unknown keys are tolerated」），同一模式在此面风险更高（13 键易错）。
建议：为 `[memory]` 增加键目录校验，未知键启动报错并列出受支持集；mcp/lsp 至少在启动诊断中警告一次未知键。

**SC-4 env 白名单与安全键可达性文档不一致**
位置：`lib.rs:725-736`（`ENV_SCOPE: [&str; 6] = ["permissions","provider","sandbox","telemetry","effort","model"]`）、`lib.rs:758-781`（仅遇 `__` 且首段在 scope 内才注入）；对照 `shadow-execpolicy/src/security.rs:33`（HookCommand）、`:55`（Checkpointing）、`:67`（LspServer）、`:75`（WorkspaceDirs）注释均称「only global/**env**/trusted-local layers may set」。
详细：`SHADOW_WORKSPACE__ADDITIONAL_DIRECTORIES`、`SHADOW_FEATURES__CHECKPOINTING`、`SHADOW_HOOKS__…`、`SHADOW_LSP__…`、`SHADOW_WEB__SEARCH__…`、`SHADOW_AUDIT__…` 因首段不在 `ENV_SCOPE` 被静默丢弃（`lib.rs:779-781` 门未过即不注入），而安全键文档把 env 列为合法层。运维按文档设置会得到「无效果且无提示」。
建议：二选一——(a) 把安全键家族的顶层段补入 `ENV_SCOPE`（或让 env 层对安全键放行）；(b) 在安全键 doc 中如实写「仅 global/trusted-local（env 白名单未含该段）」，至少在 `ENV_SCOPE` 丢弃安全键前缀变量时打印一次诊断。

### 新 P4

**SC-5 死 API**
位置：`lib.rs:276`（`project_name`）、`lib.rs:301`（`provider_names`）、`lib.rs:372`（`sandbox_force`）。全仓（含测试）零调用（`grep` 仅定义处）。建议删除或接线（如 `shadow doctor`/`shadow config` 展示）。`sandbox_force()` 未被任何装配读取意味着安全键 `sandbox.force` 目前只被剥离、无消费者，应确认是否有意为之。

**SC-6 剥键后残留空表骨架**
位置：`layers.rs:66-78`（`strip_into` 对被拒的安全键前置路径仍 `clean.insert(key, Value::Table(sub))`）。敌意不受信项目的 `[provider.evil] api_key="x"` 被剥后会在合并表留下空 `provider.evil` 表。今日无生产消费者（`provider_names` 死 API，见 SC-5），但一旦 provider 枚举接线，会造出「已配置但无键」的幻影条目。建议剥后清理空表（或在 `strip_into` 中仅当 `sub` 非空才 insert）。

**SC-7 样例缺新键族**
位置：`shadow.toml.example` grep 计数全为 0：`subagent_concurrency`/`max_depth`（187/188）、`additional_directories`（232）、`collapse_model`/`collapse_stage_tokens`（200）、`exec_timeout_secs`（006/CC parity）、`subagent_turn_timeout_secs`（208）、`accept_images`（181）、`sse+tls://`（161）。样例是操作者主文档，建议补齐（232 已在 `specs/shadow-232-...:102` 陈述该键面）。

**SC-8 crate doc 计数过期**
位置：`lib.rs:2695`（`hooks_from_config` doc「16-event vocabulary」）。词汇表已 23（`event.rs:99`）。建议改为「the event vocabulary (`HookEvent::all`)」不写数字。

**SC-9 本地配置与样例非镜像**
位置：`cmp shadow.toml.example shadow.toml` 不一致（自 line 7 起）；本地 `shadow.toml:7-8` 仍写旧全局路径 `~/.config/shadow/shadow.toml`，与代码的 `<HOME>/.shadow/shadow.toml`（`lib.rs:1135-1157`）及样例注释（`shadow.toml.example:7-8`）矛盾。入库的强制镜像实为 `shadow.toml.example` ↔ `SAMPLE_CONFIG`（测试 `shadow-cli/src/lib.rs:1349`）；`shadow.toml` 为 gitignore 的用户私有文件。**待核实**：本地文件是否本应镜像样例（根 AGENTS.md 有此要求），还是用户有意个性化——两者都可能，故标 P4 提示。

## 3. 性能优化建议

1. `hooks_from_config` 对每个事件都调用 `hooks_unreachable_events()`（`lib.rs:2781`），后者每次 `HookEvent::all()` + `reachable_events()` + `externally_produced_events()` 并分配 `Vec`；错误路径再构造 `hooks_reachable_event_names()` 字符串（`lib.rs:2742-2748`, `:2729-2740`）。事件数固定，建议 `OnceLock` 缓存或在 `resolve_hook_entry` 外算一次。
2. `flags_from_config`（`lib.rs:2410-2443`）在循环内对每个键 `FlagRegistry::builtin()`，未知键时再建一次并 join 目录。`FlagRegistry::builtin()` 可缓存为静态。
3. 热重载每轮把 `shadow.toml`/`.shadow.local` 文本解析多次：`config_changes(old,new)` 内部 `flatten` 两次（`reload/report.rs:341-342`），`settings_diff_summary` 又 `flatten` 两次（`reload/diff.rs:27-28`），191 watcher 与 228 watcher 各读一遍文件。建议抽出「读一次 + flatten 一次」的共享结果，或按内容哈希跳过未变侧。
4. `redact_security`（`lib.rs:1082-1092`）每次 `Config` 的 `Display`/`Debug`/`redacted_json` 都做 Table→JSON→Table 往返 + 全树遍历。仅在渲染边界调用即可（已如此）；高频调试路径（tracing）应避免对同一表重复 redact，可缓存 redacted 表于 `Config`（`data` 不可变）。
5. `lowercase_keys_at`（`lib.rs:860-886`）对每张表 `table.keys().cloned().collect::<Vec<_>>()` 再逐个 remove/insert。对深层大表可改用一次性的重建，减少中间分配；此项收益小，可选。

## 4. 易用性优化建议

1. 优先修 SC-1/SC-7/SC-8/SC-9：样例是操作者唯一权威文档，其 hooks 事件说明与多键缺漏会直接误导配置。
2. `shadow config`（`shadow-cli/src/lib.rs:1136-1150`）只输出整份 redacted JSON，缺单键查询与「仅校验」模式；建议加 `--key <dotted>` 与 `--check`，便于脚本与 doctor。
3. `ConfigError::Type`（`lib.rs:74-77`）只说「got a different type」不回显实际值/位置；建议带 offending value 与文件来源（`SecurityViolation.path` 已有的锚点可复用）。
4. CF-6：把 `permissions.mode` 纳入枚举校验（仅 `allow`/`ask`/`never`，否则启动报错），`todo.reminder_enabled` 与其它 bool 键同待遇；当前大小写/错型都可能静默降级（`approval_policy_for_mode` 未知串 → ask，`shadow-cli/src/lib.rs:667-674`）。
5. SC-4：env 白名单对安全键家族的静默丢弃应在启动时给一次可诊断警告。

## 5. 稳定性优化建议

1. CF-7/SC-6：`insert_path` 中间节点冲突应报错或先建表（键序不敏感）；`strip_into` 应避免留下空表骨架。
2. SC-2：把 reload 分类与加载器统一到「键已小写」的前提，消除大小写变体导致的分类漂移。
3. 破损 TOML：`flatten` 对不可解析文本回退空 Map（`reload/diff.rs:66-72`），于是撕裂文件在 `settings_diff_summary`（191 debug trace）会渲染成「全部键 removed/added」的长摘要。手动 `/reload` 会在应用前因 `load_config_for_dir` 报错而拒绝（良好），但 191 debug 面建议对解析失败单独提示「文件不可解析」而非伪 diff。
4. 安全键面：安全键剥离/委托单源稳固（见 §6）；建议补一条结构性守卫，断言 `ENV_SCOPE` 与安全键文档声明的层集合一致（防 SC-4 类漂移再次发生）。
5. 平台路径：`platform_global_config`/`home_dir`/`legacy_file_history_dir` 都遵守「空家目录视同未设」，无相对路径回退，本轮无发现；`file_history_dir` 已改为项目内 `.shadow/file-history`，脱离 HOME 依赖，跨平台一致。
6. watcher：`spawn_extension_reload_watcher` 的退役延迟可达 30s（`shadow-cli/src/reload.rs:589`, `wait_change(30s)`）；`/cd` 重挂根时旧 watcher 最长 30s 才停（有文档说明，可接受；若想更快可缩短 wait tick 或改 notify `unwatch`）。递归 watch 整个 cwd 在大型 `target/` 树上有 inotify 噪声成本，已由 `watcher_relevant_path` 过滤，未见功能缺陷。

## 6. 通过的检查项

- **安全键单源**：`layers.rs:37` 直接 `SecurityKeyPolicy::is_security_sensitive(&parts.join("."))`，`layers.rs` 无自建 provider 叶子清单；`lib.rs:4435-4451` 测试钉定。
- **项目层与未受信本地层剥除**：`merge_layer`（`lib.rs:690-711`）对 Project 恒剥、Local 在未受信时剥，违例进 `SecurityViolation`；`test_project_cannot_override_security_key`/`test_untrusted_project_cannot_set_mode_allow`/`test_local_layer_trusted` 覆盖。
- **redaction 三面单源**：`Config`/`ConfigLoader` 的 `Debug`、`Display`、`redacted_json` 共用 `redact_security`（`lib.rs:174-182,411-431`），底层遍历来自 `shadow-protocol`（`redact_tree`/`redact_sensitive_leaves`），并有 `mcp.env` 值形凭据二次掩码（`lib.rs:1098-1131`）。
- **`[include]` 逃逸防护**：绝对路径 / `ParentDir` / `RootDir` 读盘前拒绝（`lib.rs:966-1005`），已存在目标 canonicalize 后须 `starts_with(canonical_root)`，符号链接逃逸拒绝；未受信项目整体跳过 include（`lib.rs:966`）。测试 `test_include_traversal_rejected`/`test_include_symlink_escape_rejected`/`test_untrusted_project_include_rejected` 覆盖。
- **空家目录纪律**：`home_dir`（`lib.rs:212-219`）、`platform_global_config`（`lib.rs:1135-1157`）一致把空值视同未设。
- **`unwrap`/`todo!`/`unimplemented!`**：`crates/shadow-config/src` 零 `.unwrap()`、零 `todo!`/`unimplemented!`；生产段仅 3 处 `.expect()` 且各带不变量说明（`lib.rs:719,872,1646`）。
- **lint 放宽**：无 file 级 `#![allow]`/`#![expect]`；仅 `lib.rs:1268` 一处 item 级 `#[expect(clippy::struct_excessive_bools, reason=…)]`。
- **样例镜像（入库面）**：`shadow.toml.example` ↔ `SAMPLE_CONFIG` 由 `shadow-cli/src/lib.rs:1349` 字节相等测试守卫（本轮未跑，静态确认两者存在且测试在场）。

## 7. 建议优先级

1. SC-1 修样例 hooks 词汇表（+ SC-8 crate doc 计数）——直接误导操作者，且 228 已点名的悬挂交付。
2. CF-2 / SC-9：019 watch 参数 bullet 归真或标未实现；本地配置镜像问题与用户确认。
3. SC-2：reload 分类大小写对齐（生产可达的静默不生效）。
4. SC-4：env 白名单与安全键文档对齐（或加诊断）。
5. SC-3：`[memory]` 未知键校验（并顺带 mcp/lsp 警告）。
6. CF-6：`permissions.mode` 枚举校验 + `todo.reminder_enabled` 类型校验。
7. SC-7：样例补 232/200/188/208/181/006 等键族。
8. CF-3 / CF-4 / SC-5：删除或接线 `MERGE_SCOPE`、`outbound`/`Outbound`、`provider_names`/`sandbox_force`/`project_name` 等死面。
9. CF-5：修正 `hooks_from_config` doc（混合 form 静默择优先级，无 form 才报错）。
10. CF-7 / SC-6：`insert_path` 冲突报错、剥键后清空表骨架。
11. 性能项（§3）：缓存 `FlagRegistry::builtin`/`hooks_unreachable_events`，减少 reload 轮重复解析。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：HLD §3 首版 schema 的 `[include]` / `[features] checkpointing` / `[effort]` / `[sandbox]` / `[telemetry]` 键族均已实现且默认值对齐，合并实为**六层**（非 5 层，见 `doc/prd.md:712-715`）且安全键剥离单源；但 HLD §3.2 的 `[project] trusted` 键全仓零读取点（信任实为 `SHADOW_TRUST_PROJECT` 驱动）、HLD §3.3 白名单仍停 5 类而实现已扩 12 类、且大量已实现键族未回填 HLD——归为「设计键未实现 + 文档未回改」。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `doc/prd.md:712-715`（§9.1）；`crates/shadow-config/CLAUDE.md` | 六层合并：default → managed → global → project → local → env | `Layer` 枚举实现全 6 层，逐层 `deep_merge`，项目层恒剥安全键、未受信本地层同剥 | 一致 | `crates/shadow-config/src/layers.rs:5-26`；`crates/shadow-config/src/lib.rs:590,690-711` |
| `doc/hld.md:127,132` | 单文件 + 可选 `[include] files`（按序合并，后覆盖前） | 实现；绝对路径/`ParentDir`/`RootDir` 读盘前拒绝，已存在目标 canonicalize 后须在根内，未受信项目整体跳过 | 一致 | `crates/shadow-config/src/lib.rs:953,966-1005` |
| `doc/hld.md:157-158` | `[features] checkpointing = true`（false 关闭；合约 193） | 单键目录 `FEATURE_KEYS=["checkpointing"]`，默认 `true`，未知键报错 | 一致 | `crates/shadow-config/src/lib.rs:2447,2530,2543-2553` |
| `doc/hld.md:155-156` | `[effort] default = "medium"`（low/medium/high/max） | `resolve_effort` 读取、非法档位启动报错、装配到三家适配器 | 一致 | `crates/shadow-cli/src/run.rs:66-90,128,232,258,281` |
| `doc/hld.md:151-152` | `[sandbox] enabled = false`（Linux 沙箱开关） | 读取；实现另含 `mode`/`image`/`writable`/`readonly`（HLD 未列） | 一致 + 文档未回改 | `crates/shadow-config/src/lib.rs:367`；`shadow.toml.example:111-125` |
| `doc/hld.md:153-154` | `[telemetry] crash_reports = false`（opt-in） | 读取；实现另含 `enabled`（HLD 未列） | 一致 + 文档未回改 | `crates/shadow-config/src/lib.rs:355,361` |
| `doc/hld.md:147-149` | `[permissions] mode = "ask"` / `rules_files` | 均已读取（mode 默认 ask；rules_files 显式规则层） | 一致 | `crates/shadow-config/src/lib.rs:387`；`crates/shadow-cli/src/lib.rs:681` |
| `doc/hld.md:135-137` | `[project] name` / `[project] trusted = false`（projectTrust 门控） | `project.name` 读取；**`project.trusted` 全仓零读取点**——信任由 `SHADOW_TRUST_PROJECT` → `with_project_trust` 驱动，非配置文件键 | 设计键未实现 / 文档未回改 | `doc/hld.md:135-137`；`grep project.trusted` 无；`crates/shadow-config/src/lib.rs:189,571`；`crates/shadow-cli/src/lib.rs:739-746`；`shadow.toml.example:21-26` |
| `doc/hld.md:161-166`（§3.3）；spec 008 | 安全键白名单：provider API key / telemetry / audit / sandbox.force / permissions.autoMode | 单源 `SecurityKeyPolicy` 已从 HLD 的 5 类扩到 12 类（+permissions.mode 042、tools.bash.command_prefix 129、hooks.command/prompt 163、SensitiveLeaf 052、web.search 156、features.checkpointing 193、lsp.servers C1、workspace.additional_directories 232）；`layers.rs` 委托单源、无自建清单 | 文档未回改 | `crates/shadow-execpolicy/src/security.rs:11-77`；`crates/shadow-config/src/layers.rs:37`；`doc/hld.md:161-166` |
| `doc/hld.md:161`（§3.3「仅全局/环境/本地」）；spec 047 | 安全键经 env 层可设 | `ENV_SCOPE` 仅 6 段（permissions/provider/sandbox/telemetry/effort/model）；workspace/features/hooks/lsp/web/audit 等安全键经 `SHADOW_*` 静默丢弃，与安全键 doc 的 env 可达声明不一致（同报告 SC-4） | 偏离 / 待核实 | `crates/shadow-config/src/lib.rs:725-736`；`crates/shadow-execpolicy/src/security.rs:33,55,67,75` |
| `doc/hld.md:129-159` | schema 以本文档为准（§8 更新表） | `shadow.toml.example` 覆盖 include/effort/sandbox/telemetry/features，缺 HLD 的 `[project] trusted`，另含 memory/mcp/lsp/web/flags/compaction 等 HLD 未列键族；与 `SAMPLE_CONFIG` 由字节镜像测试守卫 | 部分一致 | `shadow.toml.example:21,28,83,111,144,272`；`crates/shadow-cli/src/lib.rs:1349` |
| `doc/hld.md:129-159`；根 `AGENTS.md`（样例镜像） | 本地 `shadow.toml` 与样例/HLD 一致 | 非字节镜像；全局路径写 `~/.config/shadow/shadow.toml`（与定案 `<HOME>/.shadow/shadow.toml` 矛盾）；含 `[model]`/`# catalog_url` 残留与 keyring 文案 | 文档未回改（私有 gitignore 文件，**待核实**是否受镜像约束） | `shadow.toml:7-8,64,112-115`；`crates/shadow-config/src/lib.rs:1135-1157` |
| `doc/hld.md:129-159`；§8「schema 以本文档为准」 | 实现期新增键族回填 HLD schema | `context_window`/`max_output_tokens`（144）、`[workspace] additional_directories`（232）、`[compaction]`（200）、`[flags]`（024）、`[lua]`（164）、`[memory]` 13 键（160/180）等均未进 HLD 首版 schema | 文档未回改（已实现未入文档） | `shadow.toml.example`（对应各段）；`doc/hld.md:129-159` |
| `specs/shadow-019-config-hot-reload.spec.md:21` | watch 参数：settings `depth:0`/1s 稳定阈值；skills/agents `depth:2`/300ms 防抖 | 从未实现；实际为单递归 `DebouncedWatcher::watch(&cwd, 300ms)` + 路径收窄（同报告 CF-2） | 未实现（已定决策未落地） | `specs/shadow-019-config-hot-reload.spec.md:21`；`crates/shadow-cli/src/reload.rs:573-600` |

**明确 deferred / excluded（非差距）**

| 项 | 设计出处 | 性质 |
| --- | --- | --- |
| `[model] catalog_url`（模型目录离线缓存） | `doc/hld.md:144` 修订；spec 004 PR-3 | 已退役（Non-gap） |
| keyring 凭据来源 | spec 008 F-10 修订；评审 PR-1 | 已退役（Non-gap） |
| JSON / YAML 作主配置格式 | `specs/shadow-008-config-layer.spec.md` 禁止做 | 硬排除 |
| `shadow.toml.example` ↔ `SAMPLE_CONFIG` 字节镜像 | `crates/shadow-cli/src/lib.rs:1349` | 入库强制面，非差距 |
| 本地 `shadow.toml` 属用户私有（gitignore） | 根 `AGENTS.md` | 待核实是否受镜像约束 |
