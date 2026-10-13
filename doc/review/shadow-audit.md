# 审核报告：shadow-audit（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码与测试 + 旧 finding 逐条复核 + 生产调用链核对；未跑 cargo） |
| crate 规模 | 1743 LOC / 3 文件（`src/lib.rs` 785 + `tests/audit.rs` 958；单源 crate，无 `src/` 子模块） |
| 依赖位置 | 运行时仅 `shadow-protocol`（+ serde/serde_json/thiserror/tracing/chrono）；被 `shadow-server`（driver 落盘）、`shadow-cli`（`shadow audit` 导出）、`shadow-rollout`（`sanitize_text`/`sanitize_value`）、`shadow-config`（配置显示 `lib.rs:4117`）、`shadow-ssh`（SSH 日志 `lib.rs:678`）消费 |
| 参照合约 | 031（审计本体）+ 046（私密纪律）+ 049（脱敏/投影集合）+ 052（值级脱敏）+ 119（形状完备）+ 141（BashExec）+ 165（生产入口）；顺带确认 217（SkillToolDenied 臂） |
| 需求追溯 | REQ-SHADOW-016（HLD §2.4）。本轮未运行 `agent-spec trace`，链路未逐字复核（待核实） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未审 `shadow-cli/src/interactive.rs` 审计派生面（`21853` 位于 `#[cfg(test)]` 内）；未逐条核对 spec lifecycle skip 详情 |

## 0. 结论摘要

接线与脱敏匹配器本身仍是高质量的：serve 自动落盘 + `shadow audit` 导出两个入口都在跑且共用库内单源投影，`sanitize_text` 的分支前进性有界（逐条核对 `i` 严格递增）、YAML 续行/块标量/JSON 转义引号覆盖完整、词边界防误伤、键表 `OnceLock` 缓存、never-block 语义与 unlinked inode 检测均保持。**但旧报告的头号 P1（AU-1）在 232 轮修复后仍然存在**：审计投影的 ToolCall 分支只用 `sanitize_value`（键名级）而 rollout 对同形状已按 052 做值级 `sanitize_text`（`rollout/store.rs:3170`）——同一份会话数据，导出面干净、审计面把内联在非敏感键值里的密钥明文写盘/导出，直接违反 031「禁止做：不把 token / key / 口令明文写入审计日志」。AU-2（`error` 事件 summary 恒空 + `_ => String::new()` 兜底）与 AU-3（导出默认 umask 权限）同样原样存在。此外发现覆盖盲区（审计面缺 rollout 那样的「每个审计族行为见证」测试，正是 AU-2 得以长期存活的土壤）、导出路径在 async 回合内做同步 IO、ToolCall 摘要无上限等新问题；`AuditError::Io` 死变体与 spec 119 悬空测试名属文档漂移。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| AU-1（旧，仍存在） | **P1** | ToolCall 参数只做键名脱敏，值内联密钥明文进审计文件/导出，违反 031「禁止做」 | `src/lib.rs:80-84` |
| AU-2（旧，仍存在） | **P2** | 被审计的 `error` 事件 summary 恒为空；`ToolResult` 臂不可达；`_` 兜底掩盖臂表失同步 | `src/lib.rs:297`、`85-87` |
| AU-3（旧，仍存在） | **P2** | `shadow audit` 导出走 `create_dir_all`/`fs::write` → 默认 0755/0644，与 serve 的 0700/0600 不一致 | `shadow-cli/src/lib.rs:1182,1190` |
| N-1（新） | P3 | 审计面缺「每个审计族都投影出非空且脱敏摘要」的行为测试（rollout 有 `audit_family_cases`） | `tests/audit.rs`（全） |
| N-2（新） | P3 | serve 审计追加在 async 回合任务内同步写盘，慢盘阻塞 runtime worker | `shadow-server/src/driver.rs:406-416,584,610` |
| N-3（新） | P3 | ToolCall 摘要内联整段 `arguments` JSON，无长度上限，审计文件可膨胀 | `src/lib.rs:80-84` |
| AU-4（旧，部分修复） | P3 | `AuditLog::export` 仍零生产消费者；`append_raw` 仅被 `append` 内部调用 | `src/lib.rs:707`、`627` |
| AU-5（旧，仍存在） | P3 | `AuditRecord` 丢弃 `event.ts`，审计产物无法回答「何时」 | `src/lib.rs:31-40` |
| AU-6（旧，仍存在） | P3 | 0600/0700 只在创建时生效，已存在的宽松权限文件不会被收紧 | `src/lib.rs:766-770` |
| AU-7（旧，仍存在） | P3 | `with_header` + `set_path` 两步构造，漏调 `set_path` 以空路径 open 失败 | `src/lib.rs:568,580` |
| AU-8（旧，仍存在） | P3 | 单引号键形式（`'api_key': 'sk'`）不脱敏 | `src/lib.rs:344` |
| N-4（新） | P3 | `export`（字符串版）与 `export_bytes` 形状分叉：前者不补尾换行且无头行 | `src/lib.rs:707-713` vs `727-739` |
| N-5（新） | P4 | `AuditError::Io` 死变体 + `export` doc 谎报 IO（该函数不做任何 IO） | `src/lib.rs:703-706,747-748` |
| N-6（新） | P4 | spec 119 两处引用不存在的测试名 `test_audit_projection_redacts_tool_args` | `specs/shadow-119-*.spec.md:50,119` |
| N-7（新） | P4 | 序列化降级分支与头行直接字符串插值 `turn_id`/`session_id`，未做 JSON 转义 | `src/lib.rs:615-617,590-596` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据 |
| --- | --- | --- | --- |
| AU-1 | ToolCall 参数值内联密钥明文进审计；rollout 同形状已修 | **仍存在** | `src/lib.rs:80-84` 仍为 `format!("tool_call {tool_name}: {}", sanitize_value(arguments))`；`sanitize_value`（`48-50`）→ `shadow_protocol::redact_tree`（`protocol/redact.rs:26-58`）纯键名；rollout 侧值级 `redact_tool_arguments` 健在（`rollout/store.rs:3170-3181`），回归测试 `test_export_redacts_token_in_command_string`（`store.rs:6733-6762`）仍只守 rollout 面 |
| AU-2 | `error` summary 恒空；`ToolResult` 臂不可达；`_` 兜底 | **仍存在** | `src/lib.rs:297` `_ => String::new()`；`85-87` 仍有 `ToolResult` 臂；`is_audit_event` 含 `Error`（`protocol/event.rs:1319`）不含 `ToolResult`；全 crate 无 `EventKind::Error` 臂（grep 零命中，`AuditError` 属无关类型） |
| AU-3 | 导出用 `fs::write`/`create_dir_all` 默认权限，与 serve 0700/0600 不一致 | **仍存在** | `shadow-cli/src/lib.rs:1182` `std::fs::create_dir_all(parent)`、`1190` `std::fs::write(&target, &bytes)`；申请模式仍仅存在于 serve 路径 `src/lib.rs:762,769`；全仓 `0o600` 仅出现在 `src/lib.rs:769` 调用本身，仍**零模式断言测试** |
| AU-4 | `export` 与 `append_raw` 是零生产消费者 API | **部分修复** | `append_raw`（`src/lib.rs:627`）现被 `append` 内部调用（`620`），不再是零调用；`AuditLog::export`（`707`）仍仅被 `tests/audit.rs:97` 使用，crate 外零调用 |
| AU-5 | `AuditRecord` 丢弃 `event.ts` | **仍存在** | `src/lib.rs:31-40` 仍只有 `seq/kind/turn_id/summary`；测试构造 `AuditRecord`（`audit.rs:147,706,749`）均无时间字段 |
| AU-6 | 0600/0700 只在创建时生效 | **仍存在** | `src/lib.rs:766-770` 仅 `OpenOptions::mode(0o600)`（`O_CREAT` 语义），无 `set_permissions` 收紧已存在文件；全仓审计路径无 `set_permissions`（grep 仅 `core/filehistory`） |
| AU-7 | `with_header` + `set_path` 两步构造漏调风险 | **仍存在** | `src/lib.rs:568` `with_header` 先 `Self::new(PathBuf::new())`，`580` `set_path(&mut self, ...)` 独立一步；生产调用正是两步（`driver.rs:343-344`） |
| AU-8 | 单引号键形式不脱敏 | **仍存在** | `src/lib.rs:344` `if bytes.get(j) == Some(&b'"')` 只跳过双引号；`'api_key': 'sk'` 在 `j` 处遇 `'` 既非 `"`、经空白跳过后也非 `=`/`:`，整段原样输出 |

## 2. 本轮新发现

### N-1（P3）审计面缺「每个审计族行为见证」测试，覆盖盲区正是 AU-2 的温床

- 位置：`crates/shadow-audit/tests/audit.rs`（全文件）。
- 分析：rollout 侧按 spec 049 修订（bff91a2 复审 F-2）建立了 `audit_family_cases`（`rollout/store.rs:5899-`）并配 `test_export_covers_every_audit_family`（`6197`）、`test_export_audit_family_redaction_shapes`（`6230`），逐族跑真实导出并断言凭据指纹消失。审计面只有一个 `test_audit_rollout_projection_same_set`（`audit.rs:280`），且它只比对**谓词**，从不断言投影**有内容/已脱敏**。于是 `Error` 被单源谓词收录却落进 `_` 兜底产空 summary，长期无测试可挡。
- 建议：在 `audit.rs` 复刻一份审计族行为表（可复用 rollout 的用例形状），逐族 `project()` 后断言总结非空且内嵌凭据指纹不外泄；`Error` 一入表即红，与 AU-2 同批修。

### N-2（P3）serve 审计追加是 async 回合任务内的同步写盘

- 位置：`crates/shadow-server/src/driver.rs:406-416`（`append_audit_logged`）、调用点 `584`、`610`。
- 分析：`submit` 的 async 体里直接调用 `append_audit_logged`，后者逐条 `audit.append()` → `write_line` → `std::fs::writeln!`（阻塞）。同一路径的 `persist_logged`（`382-397`）也是同步 `store.append_batch`。慢盘/网络盘上，审计写会把 tokio worker 卡住，等同阻塞其他会话的推进。
- 建议：将批次写盘搬入 `tokio::task::spawn_blocking`（或提供 async 写封装），与 ASYNC 执行模型对齐；至少给审计写入一个可观测的耗时暴露点。

### N-3（P3）ToolCall 摘要内联整段 arguments，无上限

- 位置：`crates/shadow-audit/src/lib.rs:80-84`。
- 分析：`sanitize_value(arguments)` 的 Display 会把整棵参数树（含 write/edit 的全文内容）落进 `summary`。对大文件写入，单条审计记录可达 MB 级，审计文件与 `export_bytes` 内存都会随之膨胀，且每回合重复。
- 建议：对 `arguments` 的 JSON 序列化加字节上限（超出截断并标注，如 `<truncated N bytes>`），与 `bash_exec` 只记命令不记输出的既有取向一致。

### N-4（P3）`export` 与 `export_bytes` 形状分叉

- 位置：`crates/shadow-audit/src/lib.rs:707-713`（`export`，`join("\n")`，无尾换行、无头行） vs `727-739`（`export_bytes`，每行换行终结）。
- 分析：165 要求两入口「字节形状一致、逐行换行终结」，`export` 是公开 API 且语义相近却形状不同，容易被误用；它当前唯一调用点是测试（见 AU-4）。
- 建议：`export` 退役（或改成返回与 `export_bytes` 同形的字节），消掉第二个行组装面。

### N-5（P4）`AuditError::Io` 死变体 + `export` 文档谎报 IO

- 位置：`crates/shadow-audit/src/lib.rs:703-706`（doc 称返回 `AuditError::Io`「when the audit file cannot be read」）、`747-748`（`Io(#[from] std::io::Error)`）。
- 分析：`export` 全程无任何 IO（只对 `&[Event]` 序列化）；全仓无 `AuditError::Io` 构造点。文档描述与实现不符，变体是死面。
- 建议：修正 doc；若确认无消费者，删除 `Io` 变体。

### N-6（P4）spec 119 引用不存在的测试名

- 位置：`specs/shadow-119-m4-redaction-shape-completeness.spec.md:50` 与 `:119`。
- 分析：两处把 `test_audit_projection_redacts_tool_args` 列为「既有场景」，但全仓（含 `audit.rs`）无此测试。该名出现在决策 bullet 与场景描述正文（非 lifecycle 选择器位置，故不直接 skip），属文档漂移；它恰恰是「ToolCall 投影脱敏」应有的回归钉，与 AU-1 同源。
- 建议：补上该测试（ToolCall arguments 内联 `Authorization: Bearer <token>` 的值级断言），或把 spec 引用改为真实测试名。

### N-7（P4）降级分支与头行直接插值，未做 JSON 转义

- 位置：`crates/shadow-audit/src/lib.rs:615-617`（`append` 序列化降级 `format!` 直接插 `record.turn_id`）、`590-596`（`header_line` 直接插 `session_id`）。
- 分析：正常路径经 serde 转义；降级分支与头行是裸插值，`turn_id`/`session_id` 含 `"`/`\` 时会产出非法 JSON。降级分支「实际不可达」，`session_id` 由 store 生成 UUID、导出前先 `SessionStore::load` 校验存在——正常路径不可达；但若把非法名文件手工放进 `.shadow/sessions`，`shadow audit` 仍可能触达（**待核实**）。
- 建议：两处改用 `serde_json::json!`/`to_string` 组装，或至少对插入值做转义。

## 3. 性能优化建议（投影遍历、分配、IO）

- `sanitize_text` 每字节位都调 `sensitive_key_at`，后者对 18 个键线性扫描（`src/lib.rs:331-341`、`358-372`），大文本（用户提示、bash 命令）为 O(n·18)。可先用一次 `memchr`/预筛首字节，或换 Aho-Corasick 多模式匹配；键表本已是 `OnceLock`，无需再动。
- `project` 的 ToolCall 分支对整棵参数树 `redact_tree` clone 后再 `to_string`（`src/lib.rs:80-84`），两次全量分配。可考虑直接在原 `Value` 上序列化并经 `sanitize_text` 清洗，或如上加长度帽，避免大参数的全树 clone。
- `export_bytes` 先 `collect::<Vec<_>>` 再逐条序列化（`src/lib.rs:728-738`），多一次中间 Vec。可直接迭代 `filter_map(project)` 边序列化边 `extend`。
- 审计追加 `writeln!` 每行一次系统调用（`write_once`，`src/lib.rs:682`）。高工具调用率下可聚批写；当前单 handle + `Arc<Mutex>` 已避免重开，属可接受的次优。

## 4. 易用性优化建议（导出命令、报告可读性、错误信息）

- `shadow audit` 无 stdout 输出通道，且目标已存在时只报「refusing to overwrite」（`shadow-cli/src/lib.rs:1166-1171`）；建议允许 `--out -` 写 stdout，并在拒绝信息里提示改用新路径/删旧文件。
- 审计记录缺 `ts`（AU-5）使报告无法回答「何时」，只能靠 `seq` 回表会话文件；至少应在 spec 明确记录该取舍，或加一个可选时间字段走 034 版本化。
- `Error` 空 summary（AU-2）直接损害可读性：审计轨迹只剩 `"kind":"error"`。
- `AuditRecord.summary` 对 ToolCall 直接摊开 JSON（`src/lib.rs:84`），人工阅读差；可考虑「命令/路径等关键字段抽取 + 原始 JSON 附后」的形态。

## 5. 稳定性优化建议（never-block、写路径、权限、损坏行）

- never-block 语义保持（`append`/`append_raw` 返回 `AppendOutcome` + `#[must_use]`，失败只 warn，`src/lib.rs:606-640`）；`append_audit_logged` 逐条尝试、单条失败不缩短整批（`driver.rs:411-415`）符合 165 评审修复。
- 写路径：unlinked-inode 检测（`nlink()==0` 回退重开，`src/lib.rs:663-673`）与外部删除后头行自愈（`test_header_re_armed_after_external_removal`）保持。
- 权限：导出面未复用 `open_audit_file` 的 0700/0600（AU-3）；且权限只在创建生效（AU-6）——建议导出改走审计 crate 的封装写路径，创建后再 `set_permissions` 收紧已存在文件，并补 unix 模式断言测试（当前零覆盖）。
- 同步 IO 阻塞 async worker（N-2）是稳定性主要新隐患。
- 损坏行：crate 无读取/校验面（`export`/`export_bytes` 只写不读），不涉及；但 CLI 导出用 `SessionStore::load` 整表载入，超大会话的内存占用由 rollout 侧 `SESSION_SIZE_LIMIT` 兜底（`store.rs:6650` 附近测试），可接受。

## 6. 通过的检查项

- **红线核对**：无 SQLite / 向量 / Responses API；`src/lib.rs` 生产段零 `unwrap()`/`todo!()`/`unimplemented!()`/`unsafe`（`expect("char boundary")` 有不变式支撑）；无 `#![allow]`，唯一 `#[allow(clippy::too_many_lines, reason=…)]` 带理由（`71-74`）；未放宽 lint。
- **单源纪律**：敏感键清单 re-export 自 `shadow_protocol::SENSITIVE_KEYS`（`26`），未自建；键名递归遍历走 `shadow_protocol::redact_tree`（`48-50`，041）；投影谓词走 `EventKind::is_audit_event`（`57-63`，049，含 `error` 不含 `tool_result`）；`shadow-rollout`/`shadow-config`/`shadow-ssh` 均复用本 crate 的 `sanitize_text`/`sanitize_value`（`rollout/store.rs:3160-3181`、`config/lib.rs:4117`、`ssh/lib.rs:678`）——除 AU-1 的值级缺口外，脱敏规则单源成立。
- **脱敏匹配器有界性**：`sanitize_text` 每分支 `i` 严格递增；`yaml_continuation_end` 每次循环至少前进 1 字节；词边界双向检查防 `monkey=/turnkey=/hockey=` 误伤（`test_sanitize_no_false_positive_on_substring`）；`OnceLock` 键表 + `test_sensitive_keys_cached_once` 结构守卫；转义引号/截断引号不 panic（`test_sanitize_truncated_quote_no_panic`）。
- **投影内容纪律**：多个臂明确「只记事实、不落正文」（`LazyInstructionInjected`/`TodoReminderInjected`/`MemoryRecallInjected`/`LspDiagnosticsInjected`/`FileChangeNotice`/`HookContextInjected`/`DreamFinished`/`LuaRunReport` 均只记标识与代价形状），`BashExec` 记命令与终态但绝不记输出——与 141/172/174/204/225/227 取向一致，且有对应测试。
- **新增审计族臂**：`SkillToolDenied`（`108-114`，217）、`MemorySaved`/`MemoryStaleReminder`（`138-148`，180）、`FileChangeNotice`（`156-159`，225）、`LuaRunReport`（`162-180`，227）、`SubagentUsage`/`SubagentCacheGuard`（`199-225`，187）均已补臂，较旧报告有实质进展。
- **never-block 与写路径**：见 §5；`test_audit_failure_non_blocking`、`test_with_header_writes_header_before_first_record`、`test_header_re_armed_after_external_removal`、`test_export_bytes_newline_terminated` 均在。
- **spec 过滤名**：031 审计侧 `test_tool_call_audited`/`test_audit_export`/`test_audit_sensitive_fields_sanitized`/`test_audit_failure_non_blocking`/`test_dream_events_in_audit_projection` 全部存在；165 的守卫 `test_serve_turn_appends_audit_records`（`shadow-server/tests/serve.rs:2086`）、`test_audit_write_failure_warns_only`（`2172`）、`test_audit_disabled_zero_files`（`2209`）、`test_audit_log_has_production_consumer_structural`（`2244`）、`test_two_entries_share_single_projection_structural`（`2277`）与 CLI `test_audit_export_*`（`shadow-cli/tests/cli.rs:1316,1359,1405`）存在。

## 7. 建议优先级

1. **AU-1（P1）**：唯一红线违反。把值级脱敏做成单源（`shadow-protocol` 提供键名+值级组合，或让 audit 调 rollout 同款 `redact_tool_arguments`），audit 与 rollout 都改调它；把 rollout 的 `test_export_redacts_token_in_command_string` 场景原样搬进 `tests/audit.rs`，并补 N-6 缺失的测试名。
2. **AU-2（P2）**：补 `EventKind::Error { kind, message }` 臂（`sanitize_text(message)`），把 `_ => String::new()` 换成穷尽臂（非审计 kind 返回空串并注明「谓词已滤，不可达」），删掉不可达的 `ToolResult` 臂，让编译器守住后续新增 kind。同批落 N-1 的审计族行为表。
3. **AU-3（P2）**：导出面复用审计 crate 的私密写封装（0700/0600），补 unix 模式断言测试；顺带决断 AU-6 是否对已存在文件收紧。
4. **N-2 / N-3（P3）**：审计写盘移出 async worker；给 ToolCall 摘要加长度帽。
5. **AU-4 / N-4 / N-5（P3/P4）**：退役或收编 `export`/`append_raw` 的公开面，消除 `export`/`export_bytes` 形状分叉，清 `AuditError::Io` 与错 doc。
6. **AU-5 / AU-7 / AU-8（P3）**：收尾。AU-5 若动记录形状需走 034 版本化（`VERSION` bump + `shadow-contract` 登记）与 165 快照同步，建议先在 spec 记一笔既定取舍；AU-7 合并为单构造器；AU-8 把跳过集扩为 `"`/`'`。
7. **N-6 / N-7（P4）**：修 spec 119 悬空测试名；两处裸插值改 JSON 安全组装。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：031/165 的两个生产入口（serve 自动落盘、`shadow audit` 导出）与单源投影均已落地，但存在三处设计/实现差距：ToolCall 参数只做键名级脱敏（值内联凭据明文进审计文件，直接违反 031 禁止做）；CLI 导出绕过 165 要求的 0700/0600 私密写路径；HLD §2.4 要求的 CSV 摘要导出面未实现（仅 JSONL，且命令形态与文档 `--audit-export … --format` 不同）；此外投影丢弃 `Event.ts`，产物无法回答「何时」。

### 2) 设计要求 vs 现状

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `specs/shadow-031-auth-audit.spec.md:28`（禁止做） | 不把 token / key / 口令**明文**写入审计日志 | ToolCall 参数经 `sanitize_value`（纯键名 `redact_tree`）；值内联的 `Authorization: Bearer sk-…` 明文落入 summary/审计文件，与 rollout 导出面的值级清洗不一致 | 未实现（红线违反） | `specs/shadow-031-auth-audit.spec.md:28`；`crates/shadow-audit/src/lib.rs:80-84,48-50`；对照 `crates/shadow-rollout/src/store.rs:3170-3181` |
| `specs/shadow-165-m4-audit-production-entry.spec.md:60,106` | 审计目录 0700 / 文件 0600（unix），与会话存储 046 同族 | serve 路径 `open_audit_file` 已落地私密模式；`shadow audit` 导出用 `create_dir_all` + `fs::write`，按默认 umask（0755/0644）落盘 | 部分实现/偏离 | `specs/shadow-165-...spec.md:60,106`；`crates/shadow-audit/src/lib.rs:762-770`；`crates/shadow-cli/src/lib.rs:1182,1190` |
| `doc/hld.md:116`（§2.4） | 审计导出格式：JSONL 或 CSV 摘要，`--audit-export <session_id> [--format jsonl|csv]` | `shadow audit <session-id> [--out]` 仅产 JSONL，无 `--format` 与 CSV 通路（rollout 的 `ExportFormat::Csv` 是会话导出，非审计投影） | 未实现/偏离 | `doc/hld.md:116`；`crates/shadow-cli/src/lib.rs:193-200,1160-1200`；`crates/shadow-rollout/src/store.rs:5218-5220` |
| `doc/hld.md:114-116`（§2.4 审计=JSONL 投影） | 审计是会话事件的投影视图（事件含时间戳，§2.3） | `AuditRecord` 仅 `seq/kind/turn_id/summary`，丢弃 `Event.ts`；产物无法回答「何时」 | 部分实现/文档未明确 | `doc/hld.md:114-116`；`crates/shadow-audit/src/lib.rs:31-40`；`crates/shadow-protocol/src/event.rs:34` |
| `specs/shadow-031-auth-audit.spec.md:18` | 审计可导出；敏感字段清洗后记录 | 导出命令与单源投影落地 | 一致 | `specs/shadow-031-auth-audit.spec.md:18`；`crates/shadow-audit/src/lib.rs:727-739` |
| `specs/shadow-165-...spec.md:48,203` | 导出/落盘逐行换行终结（`export_bytes` 单面） | 已落地 | 一致 | `crates/shadow-audit/src/lib.rs:735-739` |
| `specs/shadow-165-...spec.md:46,55` | 两入口只调 shadow-audit 公开投影 API，不复制脱敏规则 | 已落地（双入口同源守卫） | 一致 | `crates/shadow-audit/src/lib.rs:57-63` |
| `specs/shadow-031-auth-audit.spec.md:20`（审计含 error 事件） | `error` 事件进审计投影并产记录 | 谓词收录 `error`，但 `project()` 的 `_ => String::new()` 兜底使被审计的 `error` summary 恒空 | 偏离 | `specs/shadow-031-auth-audit.spec.md:20`；`crates/shadow-audit/src/lib.rs:297`（`is_audit_event` 含 Error、无 `EventKind::Error` 臂） |

### 3) 明确 deferred / excluded（非差距）

| 项 | 设计出处 | 性质 |
| --- | --- | --- |
| SSO / RBAC / 集中策略 / 审计 dashboard | `doc/prd-non-v1-inventory.md:21` | PRD roadmap；v1 覆盖=本地 token + 基础审计 |
| 审计查询/检索界面与轮转清理策略 | `specs/shadow-165-...spec.md`（排除范围） | 显式排除 |
| 远程审计上报 / WebUI 审计视图 | `specs/shadow-165-...spec.md`（排除范围） | 显式排除 |
| 会话 JSONL 文件本身的明文存储 | `specs/shadow-049-...spec.md`（排除范围） | 脱敏仅在导出/审计表面，非差距 |
| `AuditRecord` 无时间字段 | `specs/shadow-031-...spec.md` / HLD §2.4 未显式列 ts 字段 | 设计未点名（设计缺口而非既定排除），已在第 2 表标注「文档未明确」 |

<!-- 清偿批注 2026-10-05（第三方复审修复战役批1）：AU-1 已修复：sanitize_value 升级为键级+值级双遍（值级经 sanitize_text 递归，与 rollout redact_tool_arguments 同源语义），判别测试 test_audit_inline_credentials_in_values_redacted（红验实弹）。AU-2 已修复：project 补 Error 臂（summary={kind}: {message} 经 sanitize_text），判别测试 test_audit_error_event_summary_carries_kind_and_message；本文件「仍存在」状态自此失效。 -->

<!-- 清偿批注 2026-10-13（第三方复审修复战役批6-#4，HLD §2.4 CSV 导出面）：已接线。`shadow audit <sid> [--format jsonl|csv] [--out <path>]`（contract 165 子命令面保持；HLD 原写的全局旗标式 `--audit-export` 不采纳=零消费者面膨胀，HLD §2.4 命令形态已归真）：`--format csv` 出 rollout 事件投影 `seq,type,turn_id` 摘要（store.rs `export_projection` 单源序列化，`SessionStore::export`（resume 读域）与 CLI 导出（load 读域）两读者共享同一序列化器）；`--format jsonl` 为缺省=shadow-audit 记录投影不变；未知格式值响亮拒不落盘；CSV 面同走 0700/0600 私密写路径与拒覆盖语义。本表「rollout 的 ExportFormat::Csv 是会话导出，非审计投影」为假命题归真：store.rs export 的投影即 is_audit_event 过滤+redact_event 清洗（审计投影），此前只是零生产接线。测试=test_audit_export_csv_format_writes_summary / _csv_default_path_extension / _unknown_format_rejected（红验实拍：实现前 clap 未识别 --format 时 3 测试 FAILED）+rollout test_export_projection_serializer_shape_and_read_scopes（评审清偿后终名：分叉会话上 load 单文件域与 resume 链域合法不同——前者只见子文件审计事件、后者含继承前缀——钉的是同一序列化器在两域各自的字节形而非两域恒等；评审指认初版「两读域字节恒等」测试与批注均为假命题，已归真）。契约面=cli snapshot v12+Surface::Cli v10（additive flag, no data migration）+doctor 期望行+双钉同步；守卫红验实拍（改 cli 未同步快照时 regression_report 报 flags changed for audit）。 -->
