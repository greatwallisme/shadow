# 审核报告：shadow-audit

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-20 |
| 审核方式 | 静态审查（逐行读码 + 全仓调用点计数 + 跨 crate 脱敏面对照 + spec 031/049/052/165 比对；未跑编译/测试） |
| crate 规模 | 1608 LOC（`src/lib.rs` 737 + `tests/audit.rs` 871） |
| 依赖位置 | 仅依赖 `shadow-protocol`；被 `shadow-server`（serve 落盘）、`shadow-cli`（`shadow audit` 导出）、`shadow-rollout`（导出脱敏）、`shadow-config`（配置显示）、`shadow-ssh`（SSH 日志）消费 |
| 合约 | 031（审计本体）+ 046/049/052/119/141/165（脱敏、投影集合、值级脱敏、形状完备、执行面、生产入口） |
| 需求追溯 | REQ-SHADOW-016；HLD §2.4 |
| 审核范围 | 全部源码与测试、crate `CLAUDE.md`、spec 031/049/052/165、生产调用链（`server/driver.rs:303-352`、`cli/lib.rs:957-1007`、`cli/run.rs:428-455`）、以及 `shadow-rollout` 同族导出脱敏实现 |

## 结论

这个 crate 是**接线完整**的（165 修掉的 P-07「库完整但生产零入口」保持修好状态：serve 自动落盘 + `shadow audit` 导出两个入口都在跑，且都走库内单源 `project`），脱敏匹配器（`sanitize_text`）质量高——有界（我逐分支核对了 `i` 的严格递增，无历史死循环形态）、YAML 续行/块标量/JSON 转义引号都覆盖、词边界防误伤（`monkey=banana` 不误redact）、键表缓存 `OnceLock`。

**但审计投影的 ToolCall 分支只做键名脱敏，值内联的密钥会明文进审计文件**——而 `shadow-rollout` 对**完全相同的形状**已经按合约 052 修过（值级 `sanitize_text`）。也就是同一份会话数据，导出面是干净的、审计面是漏的，而 031 的「禁止做」写的是「不把 token / key / 口令明文写入审计日志」。

另外两处结构性问题：**被审计的 `error` 事件产出空 summary**（match 缺臂 + `_ => String::new()` 兜底吞掉了这个事实），以及 **`shadow audit --out` 导出的文件默认 0755/0644**，而 serve 追加路径刻意 0700/0600。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| AU-1 | **P1** | ToolCall arguments 只做键名脱敏，值内联密钥明文落盘/导出；rollout 侧同形状已修（052），两面不一致 | `lib.rs:74-84`（`sanitize_value`），对照 `rollout/store.rs:2322-2334` |
| AU-2 | **P2** | 被审计的 `error` 事件 summary 恒为空；`ToolResult` 臂不可达；`_` 兜底掩盖了臂表与谓词集的失同步 | `lib.rs:92-250` |
| AU-3 | **P2** | `shadow audit` 导出用 `fs::write`/`create_dir_all` → 默认 0755/0644，与 serve 路径的 0700/0600 不一致，违反「审计面不得比数据面更可读」 | `cli/lib.rs:984-987`，对照 `lib.rs:705-726` |
| AU-4 | P3 | `AuditLog::export` 与 `append_raw` 是零生产消费者的公开 API（仓库有「不留零调用 API」纪律） | `lib.rs:579-594,646-660` |
| AU-5 | P3 | `AuditRecord` 丢弃 `event.ts`：审计产物无法回答「何时」 | `lib.rs:34-45` |
| AU-6 | P3 | 0600/0700 只在**创建**时生效：已存在的宽松权限文件不会被收紧 | `lib.rs:705-726` |
| AU-7 | P3 | `with_header` + `set_path` 两步构造：漏调 `set_path` 会以空路径 open 失败 | `lib.rs:487-508` |
| AU-8 | P3 | 单引号键形式（`'api_key': 'sk'`）不脱敏（JSON 双引号形式覆盖） | `lib.rs:290-296` |

## 详细发现

### AU-1（P1）ToolCall 参数的值内联密钥明文进审计文件

审计投影的工具调用分支（`lib.rs:74-84`）：

```rust
EventKind::ToolCall { tool_name, arguments, .. } =>
    format!("tool_call {tool_name}: {}", sanitize_value(arguments)),
```

而 `sanitize_value` → `shadow_protocol::redact_tree(value, &sensitive_leaf)` 是**纯键名**遍历（`protocol/redact.rs:33-59`：命中敏感键名的节点替换为 `<redacted>`，**字符串值原样 clone**）。于是密钥只要出现在**非敏感键的值里**，就原样进审计摘要。

对照 `shadow-rollout` 的同族实现（`rollout/store.rs:2322-2334`），它明确补了这一层，注释与合约编号都写着：

```rust
/// Redacts a ToolCall's `arguments`: leaf-name redaction (sensitive keys) is
/// preserved, AND every string value passes through text-level sanitization —
/// a `bash` command string embedding `Authorization: Bearer sk-live-...`
/// inside its value must be scrubbed like UserPrompt / Error / PermissionDenied
/// text, not only its keys (contract 052).
fn redact_tool_arguments(arguments: &Value) -> Value { ... shadow_audit::sanitize_text(&text) ... }
```

并有测试 `test_export_redacts_token_in_command_string`（`rollout/store.rs:4455`）用**逐字相同的场景**（`{"command": "curl -H 'Authorization: Bearer sk-live-abc123' https://api"}`）断言 token 被擦除。

**同一份会话数据的两条产物路径因此不同**：

| 面 | 路径 | 该形状的结果 |
| --- | --- | --- |
| 会话导出 | `rollout::redact_tool_arguments` | token → `<redacted>` ✔（052） |
| 审计落盘（serve 自动） | `driver.rs:351` → `shadow_audit::project` | token **明文** ✗ |
| 审计导出（`shadow audit`） | `cli/run.rs:443` → `AuditLog::export_bytes` → `project` | token **明文** ✗ |

031 的「禁止做」第一条正是「不把 token / key / 口令明文写入审计日志」；crate 文档也写着「sensitive fields (`api_key` / `key` / passwords / tokens) are replaced with `<redacted>` **before anything is written or exported**」。这条红线目前对「键名形态」成立，对「值内联形态」不成立。

为什么没被测出来：`test_audit_sensitive_fields_sanitized`（`tests/audit.rs:107-136`）确实构造了「值里带 key」的用例，但用的是 `"command": "curl -H api_key"`——**没有分隔符**，所以它只验证了键名路径；同一测试里的值级断言（`assert!(!record.summary.contains("sk-secret-value"))`）依赖的是 `"api_key": "sk-secret-value"` 这个键名形态。把 command 换成 `curl -H 'Authorization: Bearer sk-live-abc123'`，该断言就会红。

**建议**：把值级文本脱敏做成**单源**，别再让两个 crate 各写一份——最小改动是 `shadow-protocol` 暴露 `redact_tree_text(value)`（键名 + 值级 `sanitize_text` 的组合，`sanitize_text` 目前在 `shadow-audit`，可上移或在 protocol 侧接收一个文本清洗回调），audit 与 rollout 都改调它；同时把 rollout 那条测试用例原样搬到 `tests/audit.rs` 作为回归钉（正是「两面同一 secret 处理一致」的机械证据）。

### AU-2（P2）`error` 事件的 summary 恒为空，`ToolResult` 臂不可达

`project`（`lib.rs:92-250`）先按 `is_audit_event` 过滤，再用一个**带 `_ => String::new()` 兜底**的 match 生成摘要。把 `shadow-protocol::EventKind::is_audit_event`（`event.rs:960-1024`）的集合与 match 的臂逐一对照：

| 被审计的 kind | match 里有臂？ |
| --- | --- |
| `ToolCall` / `PermissionRequest` / `PermissionDenied` / `UserPrompt` | ✔ |
| **`Error`** | ❌ → 落到 `_ => String::new()` |
| `SubagentStart` / `SubagentStop` / `SubagentUsage` / `SubagentCacheGuard` | ✔ |
| `BashExec` | ✔ |
| `LazyInstructionInjected` / `TodoReminderInjected` / `MemoryRecallInjected` / `LspDiagnosticsInjected` | ✔ |
| `Compaction` / `DreamStarted` / `DreamFinished` | ✔ |
| `HookFailed` / `HookContextInjected` | ✔ |
| （未审计的）`ToolResult` | ✔ 有臂，但**不可达**（`is_audit_event` 明确排除，`tests/audit.rs:256-340` 还专门断言了「不含 tool_result」） |

后果：一条 `EventKind::Error { kind: "provider", message: "boom" }` 落盘成

```json
{"seq":N,"kind":"error","turn_id":"…","summary":""}
```

审计轨迹记录了「发生过错误」却没有任何内容——而 `is_audit_event` 把 `Error` 纳入集合的注释写的是「HLD §2.4: error is audited」。`test_audit_rollout_projection_same_set` 只断言了**谓词**一致，没有断言**投影**有内容。

根因是 `_ => String::new()` 这个兜底：`EventKind` 不是 `#[non_exhaustive]`，如果 match 写全（非审计 kind 的臂返回 `None`/空串并带注释），**新增一个被审计的 kind 就会编译失败**，强制作者补臂。现在这个编译期护栏被 `_` 关掉了，`ToolResult` 那条多余臂就是臂表已经跟不上谓词集的证据。

**建议**：把 `EventKind::Error { kind, message }` 的臂补上（`format!("error {kind}: {}", sanitize_text(message))`），并把 `_` 换成穷尽臂（非审计 kind → `String::new()` 并注明「不可达，谓词已滤」），让编译器守住后续新增；顺带删掉不可达的 `ToolResult` 臂。

### AU-3（P2）导出入口的文件权限比追加入口宽松一档

serve 追加路径刻意收紧（`lib.rs:705-726`，注释引用 contract 046 review fix：「the audit face must not be more readable than the data face it projects」）：父目录 `DirBuilder::mode(0o700)`、文件 `OpenOptions::mode(0o600)`。

而 `shadow audit` 导出路径（`cli/lib.rs:984-987`）：

```rust
if let Some(parent) = target.parent() ... let Err(e) = std::fs::create_dir_all(parent)
match std::fs::write(&target, &bytes) {
```

`create_dir_all` + `fs::write` 用进程 umask → 典型 0755 目录 / 0644 文件。导出的审计文件含用户提示全文、工具参数、bash 命令（密钥已脱敏，但业务内容不脱敏），**默认对同机其他用户可读**；而它投影的数据面（会话目录）是 0700（`rollout/store.rs:1606`）。

165 声称两个入口产出的文件「字节形状相同、可比较相等」——字节形状确实对齐了，但**隐私姿态没对齐**，而 046 的规则说的是可读性。

顺带：`0o600` 只对**创建**生效（AU-6），且仓库里**没有任何测试**断言审计文件的模式（全仓 `0o600` 只出现在 `lib.rs:721` 的 `mode()` 调用本身与 `core/filehistory/tests.rs` 的另一个场景）——这条纪律目前无测试守卫。

**建议**：让导出路径复用 `shadow_audit::open_audit_file`（把它提为 `pub`，或在 crate 内提供 `write_export(path, bytes)` 封装 0700/0600 纪律），并补一条断言模式（`PermissionsExt::mode()`）的测试；顺带决定是否对已存在文件做收紧（AU-6）。

### AU-4（P3）两个零调用的公开 API

| 符号 | crate 外调用点 | 说明 |
| --- | --- | --- |
| `AuditLog::export`（`lib.rs:646-660`，字符串拼接版） | **0**（唯一使用是自身测试 `tests/audit.rs:97`） | 165 的 `export_bytes` 已是「single line-assembly face」，字符串版留着两套行组装（一个补尾换行、一个不补） |
| `append_raw`（`lib.rs:579-594`） | **0** | 165 想让头行走同一写路径，但 driver 实际用 `with_header`（头行在 `write_once` 内写），`append_raw` 无人调用 |

仓库对这类残留有明确纪律（025 spec 的「死面随退役删除，不留零调用 API」，且 shadow-memory 有结构守卫钉死 `grep_recall`/`DreamPass` 不得复活）。建议删除，或把 `export` 改为内部 helper。

### AU-5（P3）审计记录不含时间戳

`AuditRecord`（`lib.rs:34-45`）只有 `seq` / `kind` / `turn_id` / `summary`，源事件的 `event.ts`（`chrono::DateTime<Utc>`，会话 JSONL 每行都有）被丢弃；文件头只有 `generated_at`（导出/建文件时刻）。合规审计的基本问题「这条动作发生在什么时候」只能靠 `seq` 与会话文件对表。注意这是**文件形状变更**（165 冻结了 format/version + 记录形状），要动就得走 034 的版本化迁移纪律（`AuditLog::VERSION` bump + `shadow-contract` 登记）。建议至少在 spec 里记一笔「时间戳经 seq 回溯会话文件」的既定取舍。

### AU-6（P3）权限只在创建时生效

`OpenOptions::mode(0o600)` 是 `O_CREAT` 时的模式；一个已存在且为 0644 的审计文件（旧版本创建、被 `chmod` 过、或由 AU-3 的导出路径创建后再被 serve 追加）不会被收紧。文档措辞「the file 0600」没有区分「新建」。若要保证不变式，需要在打开后校验/收紧（`set_permissions`），或至少在文档里写清边界。

### AU-7（P3）两步构造的漏调风险

`with_header` 先 `Self::new(PathBuf::new())` 建一个空路径日志，必须再调 `set_path`（`driver.rs:303-304` 正是两步）。漏调时行为是「打开空路径失败」→ `AppendOutcome::Failed("audit write failed: …")`，不会 panic 但错误信息指向一个空路径。建议合并为一个构造器（`with_header_at(path, session_id, ts)`），或让 `set_path` 返回 `Self` 以链式收尾。

### AU-8（P3）单引号键形式未覆盖

`sanitize_text` 的键后跳过只处理双引号（`lib.rs:290-296` 的 `bytes.get(j) == Some(&b'"')`），所以 JSON 形态 `{"api_key": "sk"}` 与 `api_key = 'sk'`（分隔符形态）都覆盖，但 **`'api_key': 'sk'`**（单引号键）不脱敏：跳过引号失败后 j 停在 `'`，既不是 `=` 也不是 `:`，于是整段原样输出。属低频形态，建议顺手支持（或把跳过集扩为 `"`/`'`）。

## 通过的检查项

- **红线核对**：无 SQLite/向量/Responses API；无 `unwrap()`/`todo!()`/`unimplemented!()`（`lib.rs` 生产段零 `unwrap`，`expect("char boundary")` 有不变式支撑，`serde_json::to_string` 失败走显式降级而非 `unwrap`）；无 `unsafe`；`#[allow(clippy::too_many_lines)]` 带 reason（`lib.rs:87-90`），符合仓库纪律；未放宽 lint。
- **单源纪律（脱敏侧）**：敏感键清单 re-export 自 `shadow-protocol::SENSITIVE_KEYS`（`lib.rs:24`），未自建；递归键名遍历走 `shadow_protocol::redact_tree`（041 收敛，注释说明「结构不能在各副本间漂移」）；投影谓词走 `EventKind::is_audit_event`（049 单源，且有跨 crate 断言测试）；`shadow-rollout`、`shadow-config`、`shadow-ssh` 全部复用本 crate 的 `sanitize_text` / `sanitize_value`——除 AU-1 的值级缺口外，脱敏规则确实是单源的。
- **脱敏匹配器质量**：`sanitize_text` 的每个循环分支我都核对了前进性（`i = value_end > i` 或按字符推进），**无死循环可能**（CLAUDE.md 提到的历史教训已修）；词边界双向检查（前一个字节非字母数字/下划线、键后一字节同理）避免 `monkey=banana` / `turnkey=value` 误伤（有测试）；键表按长度降序缓存于 `OnceLock`（`api_key` 先于 `key` 匹配，且不会在已替换的标记里二次扫描）；YAML 续行/折叠/空行续行/块标量都覆盖（4 条测试）；JSON 转义引号 `"sk-a\"b"` 整体脱敏、截断引号不 panic（有测试）。
- **never-block 语义**：`append` / `append_raw` 返回 `AppendOutcome` 并带 `#[must_use = "…dropping it hides an audit outage"]`，失败只 `tracing::warn` + 返回诊断文本，不传播错误；`test_audit_failure_non_blocking` 覆盖（用「文件当目录」构造不可创建路径）。这条与 031 的「不因审计失败中断会话」一致。
- **写路径健壮性**：`Clone` 共享 `Arc<Mutex<SharedState>>`（serve 每回合克隆日志，避免每任务重开与头行重复）；头行在 `write_once` 内、重开判定**之后**写，所以文件被外部删除后重新打开会**重新写头**（`test_header_re_armed_after_external_removal`）；unix 下用 `nlink() == 0` 检测「写进已 unlink 的 inode」并走重开路径——这是个容易漏的真实缺陷，修法与注释都留痕了。
- **投影内容纪律**：多个臂明确「只记事实、不落正文」——`LazyInstructionInjected` 只记 path、`TodoReminderInjected` 只记「已投递」、`MemoryRecallInjected` 只记 topic 名、`LspDiagnosticsInjected` 只记 server、`Compaction` 只记 token 增量与 partial/pivot（且 partial 无 pivot 时不伪造 `@0`）、`BashExec` 记命令与终态但**绝不记输出**。这些都有对应测试（172/174/160/204/027/141 各一条），审计面「可审计而不泄漏会话正文」的取向是对的。
- **权限收紧（append 路径）**：0700 目录 + 0600 文件（046 review fix），unix/非 unix 分支分明（非 unix 靠 umask，注释说明）。
- **spec 过滤名**：031/165 涉及的 `test_tool_call_audited` / `test_audit_export` / `test_audit_sensitive_fields_sanitized` / `test_audit_failure_non_blocking` / `test_audit_rollout_projection_same_set` 全部存在。

## 建议优先级

1. **AU-1**：唯一的 P1，且是明文的「禁止做」红线（token 进审计文件）。修法与 rollout 侧的 052 同源，建议把值级脱敏提到单源，别再让第三个面各写一份。
2. **AU-2**：把 `Error` 臂补上并把 `_` 换成穷尽臂——这是「审计轨迹有记录但无内容」的静默缺口，而且穷尽 match 能让后续新增 kind 由编译器兜住。
3. **AU-3**：导出面复用追加面的权限纪律 + 补模式断言测试（目前这条纪律零测试覆盖）。
4. **AU-4 / AU-5 / AU-6 / AU-7 / AU-8**：收尾；其中 AU-5 若要动形状需走 034 版本纪律，建议先只记一笔取舍。
