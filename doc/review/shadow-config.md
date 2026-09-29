# 审核报告：shadow-config

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-29 |
| 审核方式 | 静态审查（逐行读 `lib.rs` 生产段 1–2948 + `layers.rs` + `reload/{mod,report,diff,watcher,tests}.rs`；全仓 grep 消费点/单源；与合约 008/019 及 047/052/125/134/156/161/163/165/191/193/200/203 对照；**未跑编译/测试**——遵守只读约定，且工作树可能有其它 agent 在途） |
| crate 规模 | 6531 LOC（`lib.rs` 5337 = 生产 1–2948 + 测试 2949–5337；`layers.rs` 87；`reload/` 4 文件共 1051，其中 `tests.rs` 256） |
| 依赖位置 | 上游：`shadow-protocol`（`REDACTED`/`redact_tree`/`redact_sensitive_leaves`/`fnv1a`/`is_provider_credential_key`/`platform::home_dir`）、`shadow-execpolicy`（`SecurityKeyPolicy` 安全键单源）、`shadow-frontmatter`（`parse_bool`）、`shadow-skills`（`parse_skill`）、`shadow-hooks`（`HookEvent`/`reachable_events`）、`shadow-flags`（`FlagRegistry::builtin`）。被 `shadow-cli`（装配、`config`/`audit` 命令、191 debug watcher、`/reload`）、`shadow-core`（`resolve_*` 消费）、`shadow-sdk`、`shadow-mcp` 消费 |
| 合约 | 主：`specs/shadow-008-config-layer.spec.md`、`specs/shadow-019-config-hot-reload.spec.md`；关联 042/047/052/086/125/129/134/156/161/163/164/165/191/193/200/203 |
| 审核范围 | `crates/shadow-config/**` 全部源码与测试、`CLAUDE.md`、`shadow-execpolicy/src/security.rs`（安全键单源）、跨 crate 生产消费点（`shadow-cli/src/{run,lib,interactive,mcp_cmd}.rs`、`shadow-core`、`shadow-sdk`、`shadow-mcp`） |

## 结论

`shadow-config` 的**静态加载路径**（六层合并、安全键白名单、信任门控、`[include]` 路径逃逸防护、redaction 单源）质量高：合并顺序与合约 008 一致，安全键剥离完整委托 `shadow-execpolicy::SecurityKeyPolicy`（无第二份叶子清单），display/debug/json 三面共用 `redact_security` 一个遍历，`[include]` 的绝对路径 / `..` / 符号链接逃逸都在读盘前拒绝。未见会掀翻「打开别人仓库泄 key」这条底线的正确性缺陷。

问题集中在**热加载面（合约 019）**与**几处死面/文档不符**：

- 019 承诺的「作用域三分（权限键即时生效 / 安全键重启 / skills 热加载）」里，分类机（`ReloadKind::{Permission,Agent,Plugin,Settings}`、`ReloadScope`、`classify_scope`、`diff_named`、`ReloadReport`）**在生产中零消费者**——生产唯一的重载入口是 `/reload` 的 `reload_skills`（只构造 `ReloadKind::Skill`）与 191 的 diff watcher（只发 debug trace、不 apply）。spec 019 的六条完成条件由**纯函数微测试**自证，与实际生产接线脱节（这正是 `shadow-execpolicy.md` EP-4 指向的 config 侧根因的完整验证）。
- 若干公开 API / 文档与实现不符：`MERGE_SCOPE` 常量零消费者且语义失真；`Config::outbound()` 仅测试消费；`hooks_from_config` 的「混合 form 报错」doc 与 F10 后的实现矛盾；`validate_types` 覆盖不全导致类型错误静默回落。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| CF-1 | **P2** | 019 作用域分类机（`ReloadKind::{Permission,Agent,Plugin,Settings}`/`ReloadScope`/`classify_scope`/`diff_named`）生产零消费者；「权限键即时生效」「子代理不打断」「缓存前缀重建」「agent/plugin 摘要」只在纯函数微测试里成立 | `reload/report.rs`、`reload/tests.rs`；生产仅 `shadow-cli/src/lib.rs:1230` `reload_skills` |
| CF-2 | **P2** | 019 声称的 watch 参数（settings `depth:0`+1s、skills/agents `depth:2`+300ms）未实现；唯一生产 watcher（191）递归 watch 整个 `cwd`、只对 `shadow.toml` 做 redacted diff 且**不重载/不 apply** | `shadow-cli/src/run.rs:3122-3176`、`crates/shadow-config/src/reload/watcher.rs` |
| CF-3 | P3 | `MERGE_SCOPE` 公开常量零消费者，且其声明（合并只覆盖 9 个 section）与实现不符：合并是通用深合并任意 section | `lib.rs:40-51` |
| CF-4 | P3 | `Config::outbound()` / `Outbound` 仅测试消费、无生产消费者；008 的「集成」场景 `test_zero_telemetry_no_outbound` 实为对该死 API 的单元断言 | `lib.rs:388-401`、`lib.rs:3769-3789` |
| CF-5 | P4 | `hooks_from_config` doc 称「同 section 混合两种 form 是分类错误」，但 F10 优先级逻辑使同层混合也被静默选中（不报错） | `lib.rs:2644-2666` vs `lib.rs:2740-2774` |
| CF-6 | P4 | `validate_types` 只覆盖 4 个 bool 键 + `sandbox.writable`；`permissions.mode` 非字符串静默回落 `"ask"`，`todo.reminder_enabled` 非 bool 静默回落 `true` | `lib.rs:1009-1050`、`lib.rs:239-244`、`lib.rs:378-386` |
| CF-7 | P4 | `evaluate_web_credential`/`env_layer` 边角：`provider.<x>` 若被 `SHADOW_*` 单段写成标量会静默吞掉后续同前缀键（`insert_path` 遇非 Table 直接丢弃） | `lib.rs:779-795`、`lib.rs:750-778` |

## 详细发现

### CF-1（P2）019 的作用域分类机在生产中零消费者

全仓（排除 `crates/shadow-config/src/reload`）grep `ReloadKind::` / `ReloadScope::` / `classify_scope` / `diff_named` / `compute_changes` / `ReloadReport` → **0 命中**。生产的重载入口只有两处：

1. `/reload` 命令（`shadow-cli/src/lib.rs:1230`）调用 `shadow_config::reload::reload_skills`——它内部只 `compute_changes(ReloadKind::Skill, …)`，即**只处理 Skill 一类**。
2. 191 的 config debug watcher（`shadow-cli/src/run.rs:3122`）只调 `settings_diff_summary`，发一条 `config_reload` debug trace，**不重合并、不 apply**。

于是 `ReloadKind::{Permission,Agent,Plugin,Settings}`、`ReloadScope::{Immediate,Restart}`、`classify_scope`、`diff_named` 是**纯 API 死面**：没有任何生产路径构造 `Permission`/`Agent`/`Plugin`/`Settings` 变更，也就没有「权限键即时生效」「安全键重启」的运行时判定。

对照 spec 019 完成条件（`specs/shadow-019-config-hot-reload.spec.md`）：

| 019 场景 | 绑定测试 | 实际断言 | 生产是否成立 |
| --- | --- | --- | --- |
| 权限键即时生效 | `test_permission_keys_apply_immediately` | 仅 `assert_eq!(classify_scope(ReloadKind::Permission, …), Immediate)` | **否**：无生产构造 `ReloadKind::Permission` |
| 进行中子代理不打断 | `test_running_subagent_not_interrupted` | 只比对两个 fingerprint，未涉及子代理 | **间接**（核心 subagent 自持定义，见 `shadow-core-subagent.md`），非本测试证明 |
| 缓存前缀重建 | `test_cache_prefix_rebuild_on_reload` | 仅 `report.prefix_rebuild()` 纯函数为真 | 部分：`/reload` 会打印 stderr 提示，但**不驱动**下一轮请求 |
| /reload 手动重载 | `test_manual_reload` | 仅 `compute_changes(ReloadKind::Skill,…)`+`summary_text` | 仅 Skill；agent/plugin 计数无生产 |
| 变更摘要输出 | `test_reload_change_summary` | 纯函数拼 Skill+Agent 变更 | 生产只出 Skill |
| 无效变更被拒绝 | `test_invalid_change_rejected` | `reload_skills` 对非法 SKILL.md 返错 | **是**（此项真实） |

即 019 的「作用域/report」一族是**纯函数自证**：测试证明了分类函数本身正确，未证明生产会调用它。这与 `shadow-execpolicy.md` EP-4（spec 007「规则文件热加载」无实现、`ReloadKind::Permission`/`ReloadScope::Immediate` 生产零构造）互为印证——**根因在 config 侧：提供了分类 API，但没有任何重载驱动器消费它**。

**建议**：二选一——(a) 落一个真实的重载驱动器（watch `shadow.toml` + `.rules`，变化时重合并、按 `classify_scope` 分派：Immediate 立即换权限表、Restart 提示重启、HotReload 更新技能/agents），把 019 的场景接到该驱动器上；(b) 若判定 v1 不做热加载，则把 spec 019 的作用域完成条件与 `reload/report.rs` 的分类机一并降级为「未实现/预留」，documented 归真，不留「MUST 停在纸面」。

### CF-2（P2）019 的 watch 参数未实现，唯一生产 watcher 只 diff 不 apply

spec 019 已定决策写：watch 参数 `settings depth:0`+1s 稳定阈值、`skills/agents depth:2`+300ms 防抖。实际：

- 唯一生产 watcher 是 191 的 `spawn_config_reload_debug_watcher`（`shadow-cli/src/run.rs:3139-3176`）：`DebouncedWatcher::watch(&cwd, 300ms)` 递归 watch **整个项目目录**，收到变更后**只关心 `cwd/shadow.toml`**（其余路径 `continue`），读文→`settings_diff_summary`→发 `config_reload` debug trace。它既不重合并也不 apply，与 019 的「settings depth:0」无关。
- `DebouncedWatcher` 本身（`reload/watcher.rs`）只提供目录 watch + 防抖，**没有 depth 参数**；019 的 `depth:0`/`depth:2` 分化在实现里不存在。

即 019 的 watch 参数面整体未落地；`reload/watcher.rs` 的 `DebounceCore` 纯核 + 注入时钟硬化（2026-09-11 flake 修复）本身是干净可测的，但服务的是 191 的 debug 面，不是 019 的自动重载。

### CF-3（P3）`MERGE_SCOPE` 零消费者且语义失真

`pub const MERGE_SCOPE: [&str; 9]`（`lib.rs:40-51`）注释自称「Top-level sections covered by the layered merge (contract 008)」，但全仓 grep **只有定义、无消费者**。更关键的是实现并不按它收窄：`load()` 对每一层做通用 `deep_merge`，任何 section（`[flags]`/`[features]`/`[memory]`/`[lsp]`/`[mcp]`/`[web]`/`[compaction]`/`[serve]`/`[todo]`/`[agent]`/`[tools]`/`[effort]`/`[project]`…）都会被合并。所以该常量既非执行边界、又**反向误导**读者以为合并范围受限。

**建议**：删除该常量，或把注释改为「合约 008 声明覆盖范围，非执行白名单（合并对所有 section 通用）」。

### CF-4（P3）`Config::outbound()` / `Outbound` 仅测试消费

`Config::outbound()` 与 `Outbound` 枚举（`lib.rs:388-401`）除 `config` 内两个测试外，全仓无消费者（`rg 'outbound'` 在其它 crate 只命中无关的「outbound lane」）。spec 008 的 Rule `config-privacy` 里「默认零遥测无外发」被标为**集成**场景，绑定的 `test_zero_telemetry_no_outbound`（`lib.rs:3769`）却只断言 `config.outbound().is_empty()`——即断言「配置会报告无外发」，**不验证**会话启动时真的没有网络请求。名实不符：一个死 API 的单元断言顶着「集成」标签。

**建议**：要么把 `outbound()` 接到一个真实的诊断/审计面（例如 `shadow doctor`/`config --show-outbound`），要么把 008 该场景的层级如实降为「单元」并改断言措辞。

### CF-5（P4）`hooks_from_config` 的「混合 form 报错」doc 与实现矛盾

`hooks_from_config` 的 doc（`lib.rs:2644-2666`）仍写「mixing two forms is a classified error naming the event and both keys」。但 `resolve_hook_entry`（`lib.rs:2740-2774`）在 F10 之后，`present.len() > 1` 一律走「跨层合并优先级」路径静默择一（`command/prompt/http/agent`），**从不报错**——包括同一文件里同时写 `command` 与 `http` 的情形。测试 `test_hook_cross_layer_multi_form_priority` 也只覆盖「跨层合并按优先级」与「无 form 报错」，没有「同层混合报错」用例（因为已不报错）。

**建议**：把 doc 改为如实（「混合 form 择可执行者优先，不报错；无 form 才报错」），或引入「能否区分同层/跨层」的信息以恢复同层报错。当前状态是「注释承诺报错、代码静默择优」，会让据此配 hooks 的操作者误判。

### CF-6（P4）`validate_types` 覆盖不全，类型错误静默回落默认

合约 052 的纪律是「配置类型错误必须启动失败，不得静默回落」。`validate_types`（`lib.rs:1009-1050`）只覆盖 `sandbox.enabled`/`sandbox.force`/`telemetry.enabled`/`telemetry.crash_reports`/`sandbox.writable`。其余键靠各自 resolver 自校验（多数做到了），但两处漏网：

- `permissions.mode`：`permission_mode()` 用 `get_str(...).unwrap_or("ask")`（`lib.rs:378-386`），非字符串值（如 `mode = 1`）静默变 `"ask"`；且它是安全键（项目层剥离），错误只可能来自 global/local/env 层，静默回落的后果是「操作者以为设成了 allow，其实仍是 ask」。
- `todo.reminder_enabled`：`get_bool(...).unwrap_or(true)`（`lib.rs:239-244`），非 bool/非可解析字符串静默回落 `true`。

**建议**：把 `permissions.mode` 纳入枚举校验（仅 `allow`/`ask`/`never`，否则启动报错），并把 `todo.reminder_enabled` 的错型与其它 boolean 键一视同仁。

### CF-7（P4）env 层的 `insert_path` 遇非 Table 静默丢弃后续键

`env_layer` 对 `SHADOW_*` 构建表，`insert_path`（`lib.rs:779-795`）在中间节点已是标量时（如 `SHADOW_PROVIDER__DEEPSEEK=foo` 先写入 `provider.deepseek="foo"`，随后 `SHADOW_PROVIDER__DEEPSEEK__MODEL=x`）走 `if let Value::Table(sub) = entry` 失败 → **静默丢弃**后一个变量，无任何诊断。属边角输入，但符合「静默吞键」形态，与 042 的「新键不得被静默忽略」精神相悖。

**建议**：中间节点冲突（标量 vs 表）时报分类错误，或至少让键序不敏感（先建表）。

## 无问题面（审读确认）

- **安全键单源**：`layers::is_security_key` 直接委托 `SecurityKeyPolicy::is_security_sensitive`（`layers.rs:37`），无第二份 provider 叶子清单；`shadow-execpolicy.md` EP-1（`provider.<x>.base_url` 未列安全键）是**共享白名单**本身的缺口，config 侧无独立病灶（该项目层改 provider 端点的问题按 EP-1 归 execpolicy）。
- **redaction 单源**：`Config`/`ConfigLoader` 的 `Debug`、`Display`、`redacted_json` 三面共用 `redact_security`（`lib.rs:174-182,409-417,403-407`）；`redact_tree`/`redact_sensitive_leaves` 来自 `shadow-protocol`，config 未自建遍历（`lib.rs:1061-1112`）。
- **信任门控**：未受信项目 → 不读 `[include]`、剥离 `project.instructions`、`project_instructions()` 返空、安全键剥离并记 `SecurityViolation`（`test_untrusted_project_skips_sensitive`/`test_untrusted_project_cannot_set_mode_allow` 印证）。
- **`[include]` 逃逸防护**：绝对路径 / `..` / `RootDir` 在读盘前拒绝，已存在目标 `canonicalize` 后校验 `starts_with(project_root)`，符号链接逃逸被拒（`lib.rs:953-991`）。
- **空 HOME 纪律**：`platform_global_config`/`home_dir`/`platform_global_config_path`/`file_history_dir` 一致地把空家目录视同未设，绝不回退 CWD 相对路径。
- **LSP 逐字透传**：`settings`/`initialization_options` 子树跳过 047 小写化（`is_lsp_passthrough_path`），server 设置（如 rust-analyzer 的 camelCase）不被破坏；LSP server 子树整体是安全键（`SecurityKey::LspServer`），项目层不可声明。
- **`fnv1a` 单源已收敛**：`reload/report.rs::fingerprint` 现委托 `shadow_protocol::fnv1a`（`report.rs:170`）；`shadow-protocol.md` 早前记录的「config 内私有 FNV-1a 副本」在本次 HEAD 已不存在（属已修复项）。
- **`DebounceCore` 纯核**：合并语义（窗内一次上报、长写者不中途上报、分裂双窗各一次、批内去重/再武装）由注入时钟确定性钉定，集成面只证接线，硬化有据。

## 未验证事项（诚实声明）

- 本次**只读静态审查**：未执行 `cargo build/test/clippy`，未运行 `/reload` 或 config watcher 做实测。CF-1/CF-2 的「生产零消费」由全仓 grep 交叉确认（`ReloadKind::`/`ReloadScope::`/`classify_scope`/`compute_changes` 在 `crates/shadow-config/src/reload` 之外零命中），非运行期断言。
- CF-5 的「同层混合不报错」为逐行读码 + 测试覆盖缺口推断；若存在未见的同层校验分支需在干净工作树复验。
- 工作树 `doc/review/status.md` 有他人改动、`doc/review/{shadow-rollout,spec}.md` 未跟踪——本次未触碰，未把并发状态计为缺陷。
