# 审核报告：shadow-rollout（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前生产码 + 旧 finding 逐条复核 + 消费面核对；未跑 cargo） |
| crate 规模 | 9,849 LOC / 6 个 `.rs`（`store.rs` 8,855 = 生产 ~3,183 + 测试 ~5,672；`history.rs` 480；`subagent_log.rs` 274；`atomic.rs` 118；`flock.rs` 102；`lib.rs` 20）+ `CLAUDE.md` 22 |
| 依赖位置 | 依赖 `shadow-protocol`（事件词汇/wire 单源）、`shadow-contract`（迁移单变换）、`shadow-audit`（脱敏单源）+ libc/serde/serde_json/thiserror/tokio/uuid/chrono；被 `shadow-cli`（`run`/`interactive`/`rpc`/`serve`/`add_dir` 装配与 sink）、`shadow-server`（`driver` 落盘）、`shadow-core`（subagent/title 落盘助手）、`shadow-tui`（`read_run_log`）消费 |
| 参照合约 | 003/034/046/049/052/057/064/118/178；关联 155/192/193/194/196/211/213/232（已核实 spec 决策与边界条款） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未审 `shadow-tui` 渲染面、`shadow-core::filehistory` 清扫实现本体、`shadow-contract::migrate_session` 内部；测试仅抽查（RO-8 相关项，非逐条）；未跑 `agent-spec lifecycle` |

## 0. 结论摘要

旧报告（2026-09-27，对 36f3c71）的 9 条 finding（RO-1~RO-9）**全部已修复**，且修法与合约一致（见 §1）。本轮复审的**唯一实质缺陷**在 facts 侧车的重扫写回路径：`scan_facts_writeback` 用「扫描之后」取的 stamp 落盘（`store.rs:1978`），并发 append 落在 scan 与 stamp 之间时，会产出「内容陈旧但 stamp 匹配」的缓存，且该错误注释（`store.rs:1965-1969`）恰把安全方向说反——这是本轮集中存储热路径的收获。其余为硬化/卫生级问题（OOM 闸门绕行、暂存残留无清扫、损坏头静默消失、全文件解析的性能面）。整体架构（append-only、flock+进程内 Mutex、迁移闸门、脱敏单源、fork 双护栏、facts「jsonl 为真源」）仍然扎实。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| N-1（新） | **P2** | facts 重扫写回用「扫描后」stamp，并发 append 会产生「陈旧内容 + 匹配 stamp」的缓存并被当作权威读出 | `store.rs:1971-1984`、`read_facts_fresh:1953-1963` |
| RO-1~RO-9（旧） | — | 9 条全部已修复 | 见 §1 |
| N-2（新） | P3 | `last_workspace_dirs_snapshot` 每次 `/add-dir` 全文件逐行解析 `Event`，长会话 O(file) | `store.rs:600-641`、`add_dir.rs:238` |
| N-3（新） | P3 | 列表面在读 header 行**之后**才做 `SESSION_SIZE_LIMIT` 闸；无换行的单行超大文件绕过 OOM 保护 | `store.rs:1672` vs `1693`、`read_header_line:2527` |
| N-4（新） | P4 | `atomic::write_file` 的 `.tmp.*` 暂存崩溃残留无人清扫（sweep 只枚举 `.jsonl`） | `atomic.rs:39-76`、`store.rs:402-427,461-497` |
| N-5（新） | P4 | header 行不可解析的会话被列表面静默跳过（无 degraded 行），与「中段损坏→degraded 行」不对称 | `store.rs:1672` vs `1701-1716` |
| N-6（新） | P4 | `header_line` 用 `trim_end_matches('}')` 字符串手术拼 `fork_point`，对 header 末字段类型有隐式依赖 | `store.rs:2173-2181` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| RO-1 | P2 导出脱敏表落后审计族，4 族原样导出 + 两处跨 crate 假声明 | **已修复** | `redact_event` 编译期穷尽（无 `other` 兜底）`store.rs:2866-3080`：`BashExec.command` 过 `sanitize_text`、`output: String::new()`；`HookContextInjected.content`/`PermissionRequest.text`/`HookFailed.reason` 过 `sanitize_text`。行为守卫 `test_export_covers_every_audit_family:6197` + `test_export_audit_family_redaction_shapes:6230`；`audit_family_cases():5899` 24 族齐全。`protocol/event.rs:1298-1301`、`audit/lib.rs:288-295` 的「rollout 导出边脱敏臂」现为真 |
| RO-2 | P3 未知 id 报 `Corrupt` 且留 0 字节孤儿 `.jsonl` | **已修复** | `append` 取锁前 `if !path.exists() → NotFound`（`store.rs:852-861`）；`append_batch` 同检查在分流前（`store.rs:947-957`）；测试 `test_append_unknown_session_id_no_file_created:6331`（含 raw 目录零残留断言） |
| RO-3 | P3 >256KB 撕裂尾被补 `\n` 钉成永久 Corrupt | **已修复** | `ensure_newline_terminated:2727-2804` 超窗时 `scan_back_line_start` 定位真实行首，按**读面谓词** `serde_json::from_slice::<Event>` 分类：合法→补 `\n`，撕裂→`set_len` 截断；`line_start==0`（整文件单行=header 位）豁免。测试 `6404/6439/6467` |
| RO-4 | P3 history 满帽即全量重写 + 注释失真 + 并发丢条窗 | **已修复** | `history.rs:100-140` 每次提交持 `lock_history_best_effort`（锁打根目录 inode，rename 不失效）；注释已归真「every submission there is a locked read→rename rewrite」；unix 并发测试 `test_concurrent_full_history_appends_never_lose_entries`、`test_concurrent_mixed_history_appends_no_loss` |
| RO-5 | P3 跨实例 seq 测试无平台门控 | **已修复** | `test_concurrent_append_no_duplicate_seq:6576` 改 `store.clone()` 同实例；跨实例语义单列 `#[cfg(unix)] test_concurrent_cross_instance_append_no_duplicate_seq:6615` |
| RO-6 | P4 live-only 早退路径未持父互斥，与注释矛盾 | **已修复** | 早退分支在 `persist_subagent_logs` 前取 `_append_lock`（`store.rs:987-993`）；两条出函数路径都持互斥 |
| RO-7 | P4 atomic staging 只按 pid 唯一 | **已修复** | `staging_path` = `pid` + 进程内 `AtomicU64`（`atomic.rs:50-54`）；失败注入测试改 rename-onto-directory（`atomic.rs:95-115`） |
| RO-8 | P4 若干测试名大于实际见证 | **已修复** | 损坏文件真造夹具（`store.rs:7791-7798`）；history 修剪断言改解析条目 + 最旧移除（`history.rs:180-210`）；fsync 两测更名 `test_append_event_readable_after_write:5693`/`test_create_session_header_present_and_loadable:6687`；`test_appends_land_on_warm_count_cache:5527` 补稠密 seq；linux `rchar` 见证 `test_warm_cache_appends_do_not_reread_file:5562`；subagent roundtrip 补 dense seq（`subagent_log.rs:173-180`） |
| RO-9 | P4 列表面把「版本过新」折成 corrupt | **已修复** | `SessionDegraded::TooNew`（`store.rs:144-172`）；`session_summary` 在 typed parse 前用原始 version 门禁（`store.rs:1680-1690`）+ `degraded_summary_raw`（`1780-1812`）；CLI 拒绝文案 `interactive.rs:1909-1913`「upgrade shadow to resume it」 |

**旧 finding 仍存在：0 条。** 旧报告中列为「无问题面」的检查项（append-only/seq、迁移单源、fork 双护栏、facts 侧车、子代理 run log、脱敏单源、0700 权限）本轮抽查仍成立。

## 2. 本轮新发现

### N-1（P2）facts 重扫写回：stamp 取在扫描之后，产出「陈旧内容 + 匹配 stamp」的缓存

- 位置：`crates/shadow-rollout/src/store.rs:1971-1984`（`scan_facts_writeback`），判定点在 `read_facts_fresh:1953-1963`。
- 详细分析：重扫路径先用 `read_list_facts` 读整个文件（得到 T0 时刻的 N 条事件），**之后**才 `Self::file_stamp(path)`（`store.rs:1978`）取 post-scan 的 `(len, mtime)` 并据此落盘。读路径（`session_summaries`/`strict_facts`）全程**不持** `append_lock` 或 flock，因此并发 append 可落在「读文件」与「取 stamp」之间：缓存内 `event_count=N`，但 `stamp` 指向已含第 N+1 条的当前文件。下一次 `read_facts_fresh` 的 `facts.stamp == stamp.to_facts()` 命中（append-only 下 len 必变，恰好相等即命中），于是把陈旧 facts 当权威返回。
- 后果：列表面 event_count 少计一；`first_prompt`/`title`/`closed` 可能漏一条（若并发 append 恰是最后一条写入则**永不自愈**，因为此后无写入再推动 stamp）。极端可达面：扫描时 N=0、并发 append 首条事件 → 缓存 `event_count=0` 且 stamp 命中 → `session_summary` 走「header-only 无 fork 则跳过」（`store.rs:1725-1735`）→ **有内容的会话从选择器消失**。`maybe_auto_title`（`run.rs:4158`）在回合后调 `session_title`（→`strict_facts`），与 memory sink 的 `append_batch` 后台落盘存在真实并发窗口。
- 根因判定纠偏：该处注释 `store.rs:1965-1969` 声称「stamping it with a stat taken AFTER the scan — a concurrent append during the scan must never leave the writeback born stale（a stale-born stamp would miss …）」。实际上「戳早于文件」只会导致一次**安全的重扫**；「戳晚于已读内容」才会产生**不安全的命中**。注释把安全方向说反，代码照此实现。
- 建议修法：三选一——(a) 在扫描前先取 stamp、扫描后再取一次，两次相等才回写，否则放弃回写让下次重扫；(b) 读路径在重扫+写回期间持 `_append_lock`（跨进程仍需 flock，可在文件上取 flock）；(c) 将 `read_list_facts` 改为返回「所读字节对应的 stamp」（读前 stat），写回用该 stamp。并补一条「并发 append 落在扫描窗内，下一次列出必须看到新事件」的测试。

### N-2（P3）`last_workspace_dirs_snapshot` 每次 `/add-dir` 全文件逐行解析

- 位置：`store.rs:600-617`（`last_workspace_dirs_snapshot`）、`619-641`（`scan_file_for_workspace_dirs`）；消费点 `crates/shadow-cli/src/add_dir.rs:238`（`persist_workspace_dirs_snapshot`）与 `interactive.rs:6143`。
- 详细分析：为判断「新集合是否与已记录快照相同」，每次 `/add-dir`/seed 都对链上每个文件从头 `BufReader::lines()` 读到尾，并对**每一行**做 `serde_json::from_str::<Event>` 全量解析，只为取最后一条 `WorkspaceDirsChanged`。文件无 size gate、无尾窗优化；对一条恢复来的数百 MB 会话，一次 `/add-dir` 即一次全文件解析。
- 建议修法：快照事件是稀疏写（每次成功 add-dir 一次），可像 `child_log_last_ts` 那样从文件尾向前找最后一行（`store.rs:1156-1186` 已有尾窗范式），或维护一个 O(1) 的「最后快照」指针（facts 侧车可扩字段）。至少加 `SESSION_SIZE_LIMIT` gate，避免对巨文件做无谓解析。

### N-3（P3）列表面 header 读取先于尺寸闸，单行超大文件绕过 OOM 保护

- 位置：`store.rs:1672` `let raw = read_header_json(path).ok()?;` 在 `1693` 的 `if stamp.len > SESSION_SIZE_LIMIT` 之前；底层 `read_header_line:2527-2545` 用 `BufReader::read_line` 无上限读一行。
- 详细分析：`read_session`/`count_events`/`read_list_facts` 都在读文件前做 `SESSION_SIZE_LIMIT`（512MB）闸以「不让失控/损坏会话 OOM 进程」（`store.rs:64` 注释、合约 052）。但 `session_summary` 先读 header 行；正常文件首行即 header（遇 `\n` 即停），代价极小；**唯无任何换行的单行文件**会令 `read_line` 把整文件读进 `String`——恰好绕过该闸。构造需 `sessions/<id>.jsonl` 为单行且 >512MB（本地可写即可造），故为硬化缺口而非直接可达的 P1。
- 建议修法：`read_header_line` 加读上限（如读到 `\n` 或 64KB 上限即停，超出即判 corrupt），或把尺寸闸提到 header 读取之前。

### N-4（P4）`atomic::write_file` 的 `.tmp.*` 崩溃残留无清扫

- 位置：`atomic.rs:39-76`（staging 创建→写→sync→rename，仅失败时清 staging）；清扫面 `store.rs:402-427`（sweep 只认 `.jsonl` 后缀）、`461-497`（`reap_session_artifacts` 只删 `.facts.json` 与子代理树）。
- 详细分析：在 create 与 rename 之间崩溃会留下 `<id>.facts.tmp.<pid>-<n>`（或在 `.shadow/` 下 `history.tmp.<pid>-<n>`）。`session_ids()`（`store.rs:673-692`）按 `.jsonl` 后缀过滤、`sweep_expired_sessions` 按 `.jsonl` 枚举，二者都不看 `.tmp.*`，`shadow gc` 也不覆盖。`write_facts` 在**每次 append** 后调用（`refresh_facts_after_append:2020`），残留概率非可忽略。
- 建议修法：sweep 增加一个「陈旧 `.tmp.*` 暂存清理」臂（按 mtime 宽限，如 24h），或让 `atomic` 记录并在下次写同目标前清理。

### N-5（P4）header 不可解析的会话被静默跳过，与中段损坏的降级行处理不对称

- 位置：`store.rs:1672` `read_header_json(path).ok()?` 返回 `None` 即整行跳过；对照 `1701-1716`（中段损坏 → `SessionDegraded::Corrupt` 行）与 `1656-1663` 文档「the silent-skip face this replaces let a runaway session vanish」。
- 详细分析：首行非 JSON（如 create 中途崩溃留下的残缺 header）或 JSON 合法但字段类型不符导致 `serde_json::from_value::<SessionHeader>(raw).ok()?`（`store.rs:1691`）失败时，该会话从选择器**彻底消失**，无任何 degraded 标记——这正是合约 194 想消除的「静默消失」形态，只是换到了 header 损坏这一子类。`session_ids()` 仍会列出该 `.jsonl`，故文件存在但用户不可见。
- 建议修法：header 无法 type-parse 时也产出 degraded 行（可新增 `SessionDegraded::Unreadable`，或复用 `Corrupt` 并用 `degraded_summary_raw` 的宽容字段提取），使「存在即可见」。

### N-6（P4）`header_line` 用字符串手术拼 `fork_point`

- 位置：`store.rs:2173-2181`：`let trimmed = line.trim_end_matches('}'); format!("{trimmed},\"fork_point\":{seq}}}")`。
- 详细分析：该拼接依赖「序列化后的 header 末尾恰有一个 `}`」。当前 `SessionHeader` 末字段是 `startup_profile`（字符串，`protocol/session.rs:87-91`），故暂时正确；但若未来在末尾追加一个序列化为对象/数组的字段，`trim_end_matches('}')` 会（对象尾 `}}`）多删或（数组尾 `]`）不删，产出非法/丢字段的 header。属隐式脆弱契约。
- 建议修法：用 `#[serde(skip_serializing_if)]` 的包装结构或 `serde_json::Map` 插入 `fork_point` 字段，不要做字符串裁剪。

## 3. 性能优化建议

1. **N-2**：`scan_file_for_workspace_dirs` 全文件逐行 `Event` 解析（`store.rs:619-641`）——改尾窗扫最后一行，或 facts 侧车记录最后快照。
2. **重扫写回的写放大**：`scan_facts_writeback` 每次缓存未命中都 `write_facts`→`atomic::write_file`（temp+fsync+rename，`store.rs:1971-1984`）。首次打开含 N 条未打戳会话的项目会付 N 次 fsync；可考虑批量/延迟（但需先解决 N-1）。
3. **`checkpoint_referenced_hashes`**（`store.rs:500-519`）对每个会话 `fs::read` 整文件 + `migrate_session` + 逐行 parse（`collect_own_checkpoint_hashes:521-563`）。startup 已用 `has_sweep_candidates` 门控（`cli/lib.rs:609`）避免无条件全扫，但真跑时仍是 O(总字节)。可在 FileCheckpoint 稀疏性上考虑尾扫或索引侧车。
4. **`append_batch` 对 `summary` 与 `consolidated` 各分配一份 Vec<Event>**（`store.rs:971-980`、`1035`），`export` 里 `redact_event` 先 `event.clone()` 再对透传族 `event.kind.clone()`（`store.rs:2867-2871`，双重分配，仅审计族受影响）。属可接受的常量级开销，长会话下 `consolidated` 的克隆值得留意。
5. `history.jsonl` 满帽后每次提交仍整文件重写（`history.rs:113-120`），这是 196 合约固有的 read-modify-write；小文件（≤100 条）可接受，无需改。

## 4. 易用性优化建议

1. **`SessionDegraded::TooNew` 的 `reason()` 返回字符串 `"too-new"`**（`store.rs:166`），CLI 拒绝文案把它原样嵌进括号（`interactive.rs:1909-1913`）：「newer shadow (too-new)」语义重复；建议该分支直接写 operator 文案（如「wire v29」），或让 `degraded` 携原 version 值（当前 `SessionDegraded` 无载荷，`store.rs:144-156`）。
2. **N-5**：header 损坏的会话无提示地不进列表；补 degraded 行可让用户知道「有个文件坏了」。
3. **`shadow gc` 报告**只给总数/字节/跳过数（`cli/lib.rs:562-578`），未按原因分桶；清扫失败（`skipped`）无逐条线索，诊断困难。可加 `-v` 明细或把失败 id 写入 stderr。
4. **unclean-exit 候选**在 `interactive.rs:239` 取「最新非 degraded 行」再判 `is_unclean_candidate()`；若最新会话已干净关闭，则更早的崩溃会话不再提示。注释（`interactive.rs:236-238`）写的是「newest session with content and no clean-close record」，措辞与实现略有落差；若产品意图是「只提示最近一次崩溃」则仅需归真注释，否则应改为在列表中 `find(is_unclean_candidate)`。

## 5. 稳定性优化建议

1. **N-1** 的 facts TOCTOU 是稳定性/正确性主项，优先修（见 §2）。
2. **N-3** 的 header 读取无上限与尺寸闸顺序。
3. **N-4** 的 `.tmp.*` 崩溃残留无清扫，长期运行会在 sessions 目录与 `.shadow/` 积累。
4. **`fsync_dir` 硬失败不对称**：`write_header` 对目录 fsync 失败返回硬错误（`store.rs:806-810`），而 `append_child_log` 对同操作 `let _ = fsync_dir(...)` 容忍（`store.rs:1300-1312`）。在不支持目录 fsync 的文件系统（部分网络挂载）上，会话创建会失败而子日志会成功，行为不一致；建议统一为「目录 fsync 失败降级告警」或都硬失败。
5. **非 unix 的 `FlockGuard` 为 no-op**（`flock.rs:76-102`）与 history 的锁降级（`history.rs:63-69`）均已如实记档；Windows 上跨进程并发写同一会话/子日志的 seq 唯一性、history 的丢条窗无契约保证——属已知限制，建议在 spec 边界再显式列一条。
6. **N-6** 的 `header_line` 字符串手术，未来加字段时易静默破坏 fork header。
7. `touch_session`（`store.rs:643-671`）仅对已达保留期的文件 set_times，且不回 fsync/目录 sync；若进程随后崩溃，touch 可能未落盘而 sweep 仍删链。概率极低，可记为已知边界。

## 6. 通过的检查项

- **禁 SQLite / 嵌入式库**：`Cargo.toml` 依赖表无相关项；`test_no_db_dependency`（`store.rs:5160`）扫描禁用词仍绿；存储纯文件（`lib.rs:1-8`）。
- **append-only JSONL**：写入口用 `OpenOptions::append(true)`（`store.rs:979`、`1073`），唯一截断点是撕裂尾修复（`ensure_newline_terminated`）与 atomic rename（facts/history），均不与事件日志的追加语义冲突；`test_append_only_write`（`store.rs:4382`）。
- **脱敏单源**：`redact_value`→`shadow_audit::sanitize_value`（`store.rs:3159-3165`）、`redact_tool_arguments` 值级 `sanitize_text`（`3170-3181`）；`redact_event` 编译期穷尽（无兜底），4 个自由文本审计族已补臂（RO-1 已闭合）。
- **wire 版本迁移**：`gate_version_value`/`gate_version` 单源（`store.rs:2565-2594`），`read_session` 先门禁后 `migrate_session`（`1430-1447`）；`CURRENT_SESSION_VERSION=28`（`protocol/lib.rs:221`）；`test_version_auto_migration`（`store.rs:4906`）、`test_future_version_error_not_corrupt`（`5711`）。
- **unwrap / todo! / unimplemented!**：生产码零命中（`store.rs` 仅测试内 `panic!`）；`expect` 仅用于 serde 不可失败点。
- **lint 不放宽**：无 file 级 `#![allow]`/`#![expect]`；唯一生产码 item 级为 `#[expect(clippy::too_many_lines, reason=...)]`（`store.rs:2862`，脱敏表）；`#[allow(...)]` 只出现在 CLI 消费面且带 reason。

## 7. 建议优先级

1. **N-1**（P2）facts 重扫写回 TOCTOU——修注释 + 改 stamp 时序/加锁，补并发测试。
2. **N-3**（P3）header 读取先于尺寸闸——加读上限或前移闸门。
3. **N-2**（P3）workspace-dirs 全文件解析——尾窗/缓存化。
4. **N-5**（P4）header 损坏静默跳过——补 degraded 行。
5. **N-4**（P4）`.tmp.*` 残留——sweep 增清理臂。
6. **N-6**（P4）`header_line` 字符串手术——改结构化插入。
7. §4 易用性 / §5 稳定性中的文案与一致性项（`TooNew` 文案、`fsync_dir` 硬/软失败对称、Windows 限制显式入 spec）。

## 8. 设计与实现差距（2026-10-04 补审）

一句话结论：facts sidecar（D1/D2/D5）与 003 的 JSONL / 会话树 / 迁移链均已按设计落地；差距为 D3「损坏文件保留呈现」未覆盖 header 不可解析子类、「对账戳」写回时序偏离「戳证明所读内容」的设计意图，以及调研文档状态行未回改。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `doc/session-list-redesign.md:139`（D1）；`specs/shadow-194*.spec.md` 已定决策 | 每会话 `<id>.facts.json` 派生投影 + stamp 对账 + 缺失/不一致全扫描重建 | 已实现 | 一致 | `crates/shadow-rollout/src/store.rs:451,1953-1984,2042` |
| `doc/session-list-redesign.md:140`（D2） | 条数无上限，mtime 降序 + UUIDv7 平手裁决 | 已实现（无扫描帽/分页） | 一致 | `crates/shadow-rollout/src/store.rs:1640-1661` |
| `doc/session-list-redesign.md:141`（D3） | 超限（>512MB）/损坏文件保留为降级行并注记原因 | oversized / mid-file corrupt / too-new 已降级；header 不可解析（`read_header_json().ok()?` 或 typed 解析失败）仍静默剔除 | 部分实现 | `crates/shadow-rollout/src/store.rs:1672,1691`（静默 `?`）vs `:1698-1730,1766-1812`（降级臂）；复审 N-5 |
| `doc/session-list-redesign.md:143`（D5） | 存量会话惰性重建：首次全扫描并写回 facts | 已实现（`scan_facts_writeback`） | 一致 | `crates/shadow-rollout/src/store.rs:1971-1984` |
| `doc/session-list-redesign.md:139`；`specs/shadow-194*.spec.md` | 对账戳必须与「所读内容」一致，一致才可采信 facts | 写回用「扫描之后」的 stamp；并发 append 落在读与取戳之间会产出「陈旧内容 + 匹配 stamp」并被采信 | 偏离 | `crates/shadow-rollout/src/store.rs:1971-1984,1953-1963`；复审 N-1 |
| `doc/session-list-redesign.md`（根治 P2）；`specs/shadow-194*.spec.md` | fork 子会话列表读 `inherited_count`，零事件 fork 不再全链 `resume()` | 已实现 | 一致 | `crates/shadow-rollout/src/store.rs:821,1739` |
| `specs/shadow-003-session-persistence.spec.md:14-31` | JSONL append-only + 会话树 fork + resume + UUIDv7 + 版本迁移 | 已实现 | 一致 | `crates/shadow-rollout/src/store.rs:852-861,947-957,1430-1447,2565-2594` |
| `doc/hld.md:100-116`（§2.3 schema v1，12 事件类型；§2.5 逐级迁移） | 会话 schema 定首版，实现期演进后回填（§9 开放项） | 实现词汇表远超 12 类（`CURRENT_SESSION_VERSION=28`），HLD §2 未回填 | 文档未回改 | `doc/hld.md:100-116` vs `crates/shadow-protocol/src/lib.rs:221` |
| `doc/hld.md:118`（§2.5 破坏性变更必须配迁移函数，禁静默替换） | fork header 的 `fork_point` 注入应结构化 | `header_line` 用 `trim_end_matches('}')` 字符串手术，对 header 末字段类型有隐式依赖 | 部分实现/待定夺 | `crates/shadow-rollout/src/store.rs:2173-2181`；复审 N-6 |
| `doc/session-list-redesign.md:3` | 文档状态反映立约/实现进度 | 状态行仍写「未立约、未改码」，但 194 已立约并实现 | 文档未回改 | `doc/session-list-redesign.md:3` vs `specs/shadow-194-session-list-facts-cache.spec.md:1` |

明确 deferred / excluded（非差距）：

| 设计项 | 出处 | 状态 |
| --- | --- | --- |
| 渐进装载（D4） | `doc/session-list-redesign.md:142`；`specs/shadow-194*.spec.md` 排除范围 | 不随首轮立项 |
| 跨项目会话列举、会话删除/归档 | `specs/shadow-194*.spec.md` 排除范围 | 排除范围 |
| serve/webui/rpc 侧 resume 面 | `specs/shadow-194*.spec.md` 排除范围 | 排除范围 |
| 超限阈值调整（`SESSION_SIZE_LIMIT` 维持 512MB） | `specs/shadow-194*.spec.md` 排除范围 | 排除范围 |
| 全局 blob 池写路径（旧池只读回退） | `doc/hld.md:130-146`（§7.9）；`specs/shadow-193*.spec.md` 修订注 | 193 已迁移为项目级，旧池只读 |
