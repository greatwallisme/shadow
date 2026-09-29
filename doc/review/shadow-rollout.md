# 审核报告：shadow-rollout

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-27 |
| 审核方式 | 静态审查（逐行读生产码 + 全仓 grep 调用点/依赖 + 与合约 003/046/052/194/211/213 及 `shadow-protocol` / `shadow-audit` 对照；**未跑编译/测试**——工作树有其它 agent 在途改动（`shadow-protocol`、`shadow-mcp` 等已修改/新增），遵守只读约定） |
| 审核对象 | `crates/shadow-rollout/**`（`src/store.rs` 6,769 行 = 生产 ~2.5k + 测试 ~4.3k；`history.rs` 309；`subagent_log.rs` 269；`atomic.rs` 110；`lib.rs` 19；合计 7,476 行） |
| 依赖位置 | 依赖 `shadow-protocol`（事件词汇/wire 单源）、`shadow-contract`（迁移单变换）、`shadow-audit`（清洗单源）；被 **`shadow-cli`（run / interactive / rpc / serve 装配与 sink）**、**`shadow-core`（subagent 落盘）**、**`shadow-server`（driver 落盘）**、`shadow-tui` 生产消费 |
| 合约 | 主合约 `specs/shadow-003-session-persistence.spec.md`；关联 `046`（存储加固）、`052`（尺寸/锁/撕裂尾）、`155`（投影合并）、`187/211/213`（子代理 run log）、`192/193/194`（列表/签名/checkpoint/facts 侧车）、`196`（prompt 历史）、`049`（脱敏） |
| 审核范围 | 上述 5 个源文件的全部生产码与测试 + `CLAUDE.md` + 消费面调用点（`shadow-cli/src/lib.rs`、`run.rs`、`interactive.rs`、`shadow-server/src/driver.rs`）+ `shadow-protocol` 的 `is_audit_event`/`persists_mid_turn` + `shadow-audit::project` |

## 结论

模块**整体扎实**：append-only 纪律、flock + 进程内 Mutex 双保险的 seq 单调、撕裂尾修剪（≤256KB）、fork 链的 visited/深度双护栏、0700 会话目录、版本闸门先于迁移、facts 侧车"jsonl 为真源 + 盖章失效重扫"、子代理 run log 的内容级去重与逐子隔离——都能在代码里对上合约，且无 `unwrap`/`todo!`/`unimplemented!`/文件级 `allow`（全 crate 仅一处测试内 `panic!`）。

跨 crate 合约比对（003/046/194/211/213 的"已定决策"+46 个场景 filter）**未发现决策违约**，所有声明的测试名都真实存在（004-052 号 spec 里 052 无本模块内容，属正常）。

问题集中在**导出脱敏面**与**几处边界语义/注释与实现不符**：

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| RO-1 | **P2** | `redact_event` 落后于审计族：4 类审计事件无脱敏臂、导出原样落盘（`BashExec.output` 明文 / `HookContextInjected.content` / `PermissionRequest.text` / `HookFailed.reason`）；`shadow-protocol`、`shadow-audit` 两处注释宣称的"rollout 脱敏臂"不存在 | `store.rs:2288-2434` vs `shadow-protocol/src/event.rs:1227-1309`、`shadow-audit/src/lib.rs:261-268` |
| RO-2 | P3 | `append` / `append_batch` 对未知（合法格式）session_id 报 `Corrupt`（文档承诺 `NotFound`），且先在盘上留下一个空 `.jsonl` 孤儿文件 | `store.rs:467-509`、`550-610`、`2206-2215` |
| RO-3 | P3 | 撕裂尾 >256KB 时 `ensure_newline_terminated` 只补 `\n` 不截断，把**可恢复会话变成永久 `Corrupt`**（追加前 read 面本可修剪加载） | `store.rs:2151-2189` vs `1046-1056` |
| RO-4 | P3 | `history.jsonl` 一旦满 100 条，**每次提交**都走整文件重写（注释称"rare trim path"失真）；并发提交存在丢条窗口，而并发测试只覆盖上限之下 | `history.rs:63-85`、`240-262` |
| RO-5 | P3 | `test_concurrent_append_no_duplicate_seq` 用两个独立 store 实例断言"无重复 seq"，该保证只由 unix `flock` 提供，测试无平台门控（非 unix 有平台相关假失败风险） | `store.rs:4635-4668`、`2228-2235` |
| RO-6 | P4 | 全 live-only 早退路径在 append 互斥**之外**调 `persist_subagent_logs`，与同函数"child locks 只在持父锁时获取"的注释矛盾；非 unix 下同进程同子日志 seq 可重复 | `store.rs:586-589` vs `604-610`、`696-708` |
| RO-7 | P4 | `atomic::write_file` 的 staging 文件名只按 pid 唯一，同进程两个 store 实例（非 clone）会互相 truncate 同一 staging 文件；doc 的"two concurrent writers (this or another process) never truncate each other's staging file"过度 | `atomic.rs:48-51` |
| RO-8 | P4 | 若干测试的**名字/注释大于实际见证**：`test_session_title_read_face_and_corrupt_file_skip` 从未造出损坏文件；`test_history_trimmed_to_100` 的 `!raw.contains("p0\n")` 恒真（"最旧一条被移除"未被见证）；fsync 类测试用 page cache 回读断言；`no_full_file_read` 只断言条数；`read_run_log` roundtrip 只断言条数不验 dense seq | `store.rs:5679`、`4441`、`4699`、`4342/4741`；`history.rs:180-198`；`subagent_log.rs:173` |
| RO-9 | P4 | 列表面把"版本过新"折成 degraded `corrupt` 行（运维语义误导）；合约 194 自钉该映射，非违约，建议单列 reason | `store.rs:1875-1960`、`test_list_face_refuses_future_version_file` |

## 详细发现

### RO-1（P2）导出脱敏表落后于审计族：4 类审计事件原样导出，且有两处跨 crate 注释断言它已脱敏

`SessionStore::export`（`store.rs:1627-1656`）的投影是 `is_audit_event(&e.kind)` 过滤 + 逐个 `redact_event`。**过滤用的是共享单源**（`EventKind::is_audit_event`，`shadow-protocol/src/event.rs:1227`），但**脱敏是一张手写 match 表**（`store.rs:2288-2434`），末尾是兜底：

```rust
        other => other.clone(),          // store.rs:2434
```

对照 `is_audit_event` 的 22 个族，`redact_event` 只给了 10 个族（`ToolCall`/`UserPrompt`/`LazyInstructionInjected`/`TodoReminderInjected`/`PermissionDenied`/`Error`/`Compaction`/`MemoryRecallInjected`/`LspDiagnosticsInjected`/`DreamFinished`/`MemoryStaleReminder`），**11 个族落进兜底**。其中 4 个族携带自由文本/正文，构成真实泄漏：

| 族 | 未脱敏的载荷 | 审计面（`shadow-audit::project`）的处理 |
| --- | --- | --- |
| `BashExec` | `command`（原文）+ **`output`（捕获的 stdout/stderr 全文）** | `crates/shadow-audit/src/lib.rs:199-220`：只入 `sanitize_text(command)` 与终态，注释明写 **"the output never does"** |
| `HookContextInjected` | `content`（hook 注入进模型的对话正文） | `shadow-audit/src/lib.rs:261-268`：只入 `hook/event` 标识，正文不入摘要 |
| `PermissionRequest` | `text`（"被审批的命令/操作原文"） | `shadow-audit/src/lib.rs:83-92`：只入 `sanitize_text(decision)`，原文不入 |
| `HookFailed` | `reason` | `shadow-audit/src/lib.rs:260`：`sanitize_text(reason)` |

两处**明确的假声明**（它们把脱敏责任推给了 rollout）：

- `shadow-protocol/src/event.rs:1298-1301`（把 `HookContextInjected` 收进审计集的理由）："The body is redacted at the **export edge**, not dropped here."
- `shadow-audit/src/lib.rs:264-267`："the body reaches the export through **the rollout redaction arm** if ever, not here."

rollout 侧并不存在这个臂。同类漂移的判例是既有的 97afaf5 review F14（新增 `MemoryStaleReminder` 漏臂，让新 kind 绕过脱敏）。

**可达性（如实标注）**：`SessionStore::export` 目前**全仓只有测试调用**（`grep -rn "\.export(" crates/` 命中全部在 `store.rs` 测试内）；生产 audit 导出走 `shadow_audit::AuditLog::export_bytes`（`shadow-cli/src/run.rs:423-441`，路径安全）。所以这是**契约面 + 公开 API 的潜在泄漏**，今天没有生产触发路径——但合约 003 的完成条件明确有"事件导出供审计"场景，且模块 `CLAUDE.md` 边界写死"会话导出必须过敏感键 redaction"，两条声明当前为假。

**建议**（不在本次改动）：
1. 给 `redact_event` 补齐 4 个文本族（`BashExec`：`command` 过 `sanitize_text`、**`output` 清空或脱敏**；`HookContextInjected.content`、`PermissionRequest.text`、`HookFailed.reason` 过 `sanitize_text`），其余 7 族（纯标识/数值）显式列臂并注明"无自由文本"。
2. 加一道**表对齐守卫**：审计族集合 ⊆ 脱敏臂集合（用 `is_audit_event` 与一份显式族清单双向比对），否则下次新增审计 kind 又静默落兜底。
3. 把兜底 `other => other.clone()` 收窄为"显式枚举 + 编译期穷尽"，让漏臂变成编译错误而非静默。

### RO-2（P3）未知 session_id：报错类型不符文档，且留下空 jsonl 孤儿文件

`append`（`store.rs:467-509`）的文档承诺：

```rust
    /// Returns an error when the session is unknown or the write fails.
```

实际顺序是 `session_path`（只校验字符集）→ `lock_file(&path)` → `ensure_newline_terminated` → `cached_count` → `fork_point`。而 `lock_file`（`store.rs:2206-2215`）用的是

```rust
    OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path)?
```

**会把不存在的文件创建出来**。于是对未知 id：

1. 盘上留下一个 0 字节 `sessions/<id>.jsonl`（孤儿，无人清理）；
2. `cached_count` 把空文件数成 0（不报 NotFound）；
3. 真正报错的是 `fork_point` → `read_header_json` → 空首行解析失败 → `SessionError::Corrupt`。

`append_batch`（`store.rs:550-610`）同型：`lock_file` 建空文件后 `header_version(&path)` 因文件已存在而走 `read_header_json` → `Corrupt`。

后果：一个"会话不存在"的调用被报成"文件损坏"，且**被拒绝的操作产生了磁盘副作用**；空文件随后会被 `session_ids()` 列出（`session_summary` 因 `read_header_json` 失败而静默跳过，所以永远看不见、也永远不消失）。

顺带，同一模块对"未知 id"的词汇并不统一：`load/resume/session_title/session_event_count/session_last_seq` → `NotFound`（`store.rs:978,1394,1425,1443`），`header()` → `Io`（`store.rs:6705-6730` 的测试自己承认"a missing file fails the open, not the resume-face NotFound"），`append/append_batch` → `Corrupt`。

**建议**：两个写入口在取锁前 `if !path.exists() { return Err(SessionError::NotFound { .. }) }`；补一条"未知 id 不产生任何文件"的测试（现有 `test_invalid_session_id_no_filesystem_side_effect` 只覆盖非法字符集）。

### RO-3（P3）>256KB 撕裂尾：把可恢复会话改成永久损坏

`ensure_newline_terminated`（`store.rs:2151-2189`）在文件尾部（256KB 窗口，`TAIL_WINDOW`）找不到换行时走：

```rust
    let Some(tail_start) = buf.iter().rposition(|&b| b == b'\n') else {
        // No newline in the whole window: the file is one oversized line that
        // we cannot safely classify — just terminate it ...
        file.seek(SeekFrom::End(0))?;
        return file.write_all(b"\n");
    };
```

该分支对"合法但超长的无换行尾行"是正确的，但对"撕裂的非法超长尾行"会造成不可逆后果：补上 `\n` 之后，该残缺行成了**以换行结尾的非法行**，而 read 面只对"无换行结尾的非法行"做修剪（`store.rs:1046-1056`）：

```rust
        if !ends_with_newline
            && event_lines.last().is_some_and(|line| serde_json::from_str::<Event>(line).is_err())
        { event_lines.pop(); }
```

→ 变成 `Corrupt`，整个会话再也不能 resume/load。**追加之前**这个文件是可加载的（尾部被当作撕裂行修剪掉）。即"一次 append 把可恢复会话写成永久损坏"。

触发条件：单条事件行 >256KB（大体量 `ToolResult` / `UserPrompt` / 注入块，均在既有预算内可达到）× 写该行途中崩溃留下撕裂尾。现有撕裂尾测试（`test_append_after_torn_tail_seq_continuous`、`test_torn_multibyte_tail_recoverable`、`test_count_events_skips_torn_tail`）全部使用小尾行，**该分支零覆盖**。

**建议**：`rposition` 落空时按尾部文本是否合法 JSON 分流——非法则 `set_len(len - window + tail_start)`？窗口内无换行即无法定位行首，此时应保守地把"无换行结尾的非法尾"保持原样（不补换行，让 read 面继续修剪），或直接报错拒绝本次 append，而不是补一个把会话钉死的换行。补一条 >256KB 撕裂尾的测试。

### RO-4（P3）history.jsonl 满员后每次提交都整文件重写；并发丢条窗口无测试

`HistoryLog::append`（`history.rs:63-85`）：

```rust
        let entries = self.read_all();
        if entries.len() < HISTORY_MAX_ENTRIES {
            return self.append_line(&entry);
        }
        ...
        entries.push(entry);
        entries.drain(..drop);
        self.write_all(&entries)
```

`entries.len()` 一旦达到 100 就**永不再下降**，所以上限之上的每一次提交都进入 read-modify-write 全量重写分支。而 doc 写的是：

> the whole-file rewrite (temp + rename, the 194 facts shape) **stays on the rare trim path**, the only one where read-modify-write is unavoidable

"rare" 与实际（稳态常态）不符；更重要，"concurrent sessions never rewrite each other's entries"只在上限之下成立：两个会话在 `read_all → rename` 窗口内交错时，后写者会把先写者的新条目覆盖掉（`test_concurrent_sessions_appends_never_lose_entries` 只跑 20 条，恰在安全侧，无法发现）。

合约 196 只钉"追加后超 100 修剪最旧"（该行为正确），并**没有**承诺并发安全，所以这是**注释过度声明 + 覆盖盲区**（不是合约违约）。影响：同项目双 TUI 同时提交时可丢一条历史（低概率、可恢复性代价为零）。

**建议**：注释归真（"上限之下 O_APPEND；上限之上每次提交都是全量重写"）；若要真并发安全，重写前 re-read 并按 (ts, session) 合并；补一条上限之上的并发用例（或明确记为已知限制）。

### RO-5（P3）跨实例 seq 测试依赖 flock，缺平台门控

`test_concurrent_append_no_duplicate_seq`（`store.rs:4635-4668`）用**两个各自 `SessionStore::new` 的实例**（`append_lock` 互不相干）在两线程里各 append 25 次，断言 50 个 seq 无重复。这依赖 `lock_file` 的 `flock`。而 `store.rs:2228-2235`：

```rust
#[cfg(not(unix))]
fn lock_file(_path: &Path) -> std::io::Result<FileLock> { Ok(FileLock) }
```

非 unix 是 no-op；合约 003 的进程内互斥明文只覆盖"**同一 store 实例**"（生产 sink 正是 `store.clone()` 共享 `Arc<Mutex>`，`shadow-cli/src/lib.rs:48`），跨实例只由 flock 兜。所以该测试在 Windows 上断言的是**契约不提供的保证**，属平台相关假失败（AGENTS.md 三平台同源纪律）。测试也未标 `#[cfg(unix)]`。

**建议**：改用 `store.clone()` 的同实例拓扑（与生产一致），或 `#[cfg(unix)]` 门控并注明跨实例在非 unix 属未定义。

### RO-6（P4）全 live-only 早退路径与"子锁只在父锁下获取"的注释矛盾

`append_batch` 在 `store.rs:696` 前写明：

> Child locks are taken only while this session's parent lock is held exclusively, so at most one writer can sit in a child-log section for this session — no lock-order cycle exists.

但同一函数的早退分支（`store.rs:583-589`，`summary.is_empty()`，即整批都是 live-only 的子代理增量）在 `_append_lock`（`store.rs:606`）**之前**就调了 `persist_subagent_logs`：

```rust
        if summary.is_empty() {
            self.persist_subagent_logs(session_id, events);
            return Ok(());
        }
```

该路径下子日志写入只靠 `append_child_log` 自己的 `flock`；非 unix 上 flock 为 no-op、进程内互斥又未持，于是同一子日志的 count→write 临界区可被并发交叠（同一 store 实例的两写方）。合约 211 只钉顺序/跨实例密度，未承诺该路径的并发安全，故属**注释不实 + 一条窄并发洞**，非合约违约。

**建议**：要么在早退分支也取 `_append_lock`，要么把注释限定到"父面落盘路径"。

### RO-7（P4）atomic staging 唯一性只到 pid

`atomic.rs:48-51`：

```rust
fn staging_path(path: &Path) -> PathBuf {
    path.with_extension(format!("tmp.{}", std::process::id()))
}
```

同进程内两个不同 `SessionStore` 实例（`SessionStore::new` 而非 `clone`）写同一 `<id>.facts.json` / `history.jsonl` 时共享同一 staging 路径，`File::create` 会互相 truncate；doc 的"two concurrent writers (this or another process) never truncate each other's staging file"只对跨进程成立。生产 sink 用 `clone` 共享互斥（`shadow-cli/src/lib.rs:48`）故当前无此并发形态，影响面是 facts 缓存（可重建）与 history（可能丢条，同 RO-4）。

**建议**：staging 名加入进程内唯一序号（或 `O_EXCL` 重试），doc 归真。

### RO-8（P4）测试名/注释大于实际见证（覆盖假象）

只列真实发现的，均为"把该行为删掉测试仍绿"：

1. `store.rs:5679 test_session_title_read_face_and_corrupt_file_skip`——注释称"a **corrupt file** is an Err (the picker skips…)"，但测试从未写出损坏文件，唯一错误断言是未知 id 的 `NotFound`（`store.rs:5703-5709`）。损坏文件面零见证。
2. `history.rs:196`（`test_history_trimmed_to_100`）——`assert!(!raw.contains("p0\n"))` 恒真：条目序列化成 `{"ts":…,"display":"p0","session":"s1"}`，`p0` 后紧跟 `"` 而非 `\n`。合约 196 场景明写"最旧一条被移除"，实际只有行数断言在起效（错删最新一条也会通过）。
3. `store.rs:4441 test_append_syncs_to_disk`、`4699 test_create_session_header_fsynced`——用读回内容断言 fsync 与"父目录 fsync"，回读走 page cache，删掉 `sync_all`/`fsync_dir` 仍绿。
4. `store.rs:4342 test_consecutive_appends_no_full_file_read`、`4741 test_single_append_no_full_reread`——名字称"避免整文件重读"，只断言事件条数（性能属性未被见证，且两者近乎重复）。
5. `subagent_log.rs:173 test_read_run_log_roundtrip_and_absent_file`——注释称读回"the typed header plus the **dense-seq** events"，只断言 `events.len()`，未断言 `seq`。

**建议**：1、2 改成真造夹具并断言可失败的方向（损坏文件 → `Corrupt`；断言最旧条目的 display 不在、最新条目在尾）；3、4、5 改名/加注，或引入可观测的替换点（如 fsync 计数）后再断言。

### RO-9（P4）列表面把"版本过新"显示为 corrupt

`read_list_facts`（`store.rs:1875-1960`）把 `migrate_session` 的版本拒绝折成 `SessionError::Corrupt`，`session_summary` 再映射为 `SessionDegraded::Corrupt` 行；`test_list_face_refuses_future_version_file` 明确钉住这一映射。合约 194 自钉该行为，**非违约**，但运维语义上"文件比本二进制新"被呈现为"损坏"，容易误导（load 面同一文件给的是 `VersionTooNew`，两侧 reason 不同）。**建议**：`SessionDegraded` 增一个 `TooNew` reason（或行内附原 version），供 picker 提示"升级 shadow"。

## 无问题面（已核对，无需动作）

- append-only 与 seq 分配：`count_events` 与 `read_session` 的空白行/撕裂尾口径一致（`store.rs:2052-2131` vs `1046`），单写路径 seq = inherited + own + 1，`bump_count` 在成功后刷新 stamp，O(1) 热路径成立；`test_external_writer_appended_seq_no_collision` 真造外部写入见证重扫。
- 锁与崩溃安全：`flock` + 进程内 Mutex + `ensure_newline_terminated`（≤256KB 面）+ header 后 `fsync_dir`；0700 目录 `test_sessions_dir_permissions_0700`。
- 迁移单源：`load`/`resume`/fork 前缀/列表事实扫描全部经 `shadow_contract::migrate_session`（`store.rs:1075`、`1912`），`VersionTooNew` 先于迁移且 `version: u64` 不截断（合约 034/046）。
- fork 树：`resume` 的 visited + `MAX_FORK_DEPTH=32` 双护栏、`inherited_upto` 取 `min` 防曾孙越权包含；`checkpoint_facts` 逆序遍历取"checkpoint 之后第一条 UserPrompt"语义正确。
- facts 侧车（194）：jsonl 为真源、盖章不匹配即重扫并**扫描后**再取 stamp、写回走共享原子面、`.facts.json` 后缀天然不被 `session_ids` 枚举、超限文件不走缓存（`read_facts_fresh` 的尺寸闸）。
- 子代理 run log（211/213）：按 `origin.subagent_id` 分组、DebugTrace 双面排除、`child_id_is_path_safe`（含 Windows 保留设备名、非 ASCII 大小写）、fresheness 按"长度而非存在"判、一次 append 写 header+事件、逐子 best-effort 隔离、`read_run_log` 用 `SUBAGENT_LOG_FORMAT_ID` 做格式闸（"永不读成一个 fork 会话"由格式 id 而非字段形状保证）。
- 脱敏单源：`redact_value`/`redact_tool_arguments` 全部委托 `shadow_audit::sanitize_value`/`sanitize_text`（`shadow-protocol::redact_tree` + `SENSITIVE_KEYS`），`ToolCall.arguments` 的**值内**凭据串（如 bash 命令内 `Authorization: Bearer …`）有专门递归清洗与测试。
- 代码纪律：全 crate 无 `unwrap()`/`todo!()`/`unimplemented!()`/文件级 `allow`/`expect`；`expect` 仅用于 serde 序列化不可失败点；跨平台分支（`flock`/`fsync_dir`/`DirBuilder::mode`）均有 `cfg` 门控。

## 未验证事项

- **未编译、未跑测试、未跑 clippy**：工作树存在其它 agent 的在途改动（`crates/shadow-protocol/src/lib.rs`、新增 `platform.rs`、`shadow-mcp/**`、多个 spec），跑 cargo 会与并发任务争锁并可能因他人在途代码而失败，故本轮全部结论为静态审读所得。RO-1~RO-9 的代码引用均已逐行核对，但"测试是否绿/是否平台相关失败"（尤其 RO-5）需在干净工作树上复验。
- RO-1 的泄漏**未做端到端复现**（`SessionStore::export` 无生产入口，未构造含 `BashExec`/`HookContextInjected` 的会话实跑导出）。
- 未审计 `shadow-rollout` 的下游消费语义（如 TUI 如何渲染 degraded 行、`shadow-cli` 的 resume 错误文案）——超出本模块边界。
