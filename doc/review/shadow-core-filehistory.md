# 审核报告：shadow-core / filehistory 面（2026-10-04 首次复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态首次复审（逐行读当前生产代码 + 跨面接口核对；未跑 cargo） |
| 规模 | ~2,231 LOC / 5 文件（`mod.rs` 523、`fs.rs` 312、`restore.rs` 201、`sweep.rs` 149 生产约 1,185；`tests.rs` 1,046） |
| 参照合约 | 193（checkpoint/rewind + blob 池 + 双清理面）、179（post-compact file restore）、201（post-compact 隔离审计）、232（附加工作目录）；已核对 `protocol::SESSION_VERSION_FILE_CHECKPOINT=15`/`CURRENT_SESSION_VERSION=28` 与 `shadow-contract::migration` v14→v15 步骤 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性 + 性能 / 易用性 / 稳定性优化建议 |
| 说明 | 无旧报告（本轮补覆盖缺口）；filehistory 为 193 引擎本体，179 恢复面（`compaction/restore.rs`）是 `FileState` 驱动，与 193 无接口耦合 |
| 未做 | 未跑 cargo 全量门禁；未做真机 rewind/gc 冒烟；未审 `shadow-tui` rewind picker 渲染、`shadow-contract::migrate_session` 内部、`compaction/restore.rs` 内部 |

## 0. 结论摘要

引擎整体扎实：内容寻址去重、内容比对（拒绝 stat/mtime 捷径）、witnessed-birth 删除规则、fail-open 备份、项目级 blob 池 + 旧池只读回退、sessions 老化 / blob 孤儿宽限 / 软帽三段清扫、fork 祖先闭包保护、dry-run 同候选集，均与 193 决策一致，且每条都有真实落点。本轮发现的**唯一 P2** 是读侧 blob 路径未校验哈希形状：事件里的 `hash` 直接进 `dir.join(hash)`，`is_blob_name` 只在清扫面使用，构成可经被篡改/损坏会话文件触达的路径穿越（读任意文件写到任意目标）。其余为性能与鲁棒性级缺陷（多平台反斜杠文件名破坏、备份去重未验 blob 存在、blob 无 fsync/完整性校验、启动全量扫描 mark、pre-v15 picker 空态误示、删除臂漏套 non-regular 跳过规则）与卫生项（tmp 残留、逐条加锁、报告口径）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| FH-1 | **P2** | restore 读侧不校验 `hash` 即拼 blob 路径，`is_blob_name` 只用于清扫，绝对路径/`..` 造成路径穿越 | `restore.rs:150,161`、`fs.rs:222`、`mod.rs:170-181` |
| FH-2 | P3 | `storage_path` 无条件把 `\` 替换为 `/`，unix 合法反斜杠文件名被破坏、可生成伪路径 | `mod.rs:216` |
| FH-3 | P3 | 写前备份「内容相同」分支不校验 blob 是否仍在，软帽淘汰后备份静默空转、写前内容不可恢复 | `mod.rs:261-270` |
| FH-4 | P3 | `snapshot_existing` 忽略 `write_blob` 失败仍记录 hash，与文档「每个记录哈希保证 blob 在盘」矛盾 | `mod.rs:284-292,436-441` |
| FH-5 | P3 | blob 写无 fsync、无完整性校验，去重快路径 `dest.exists()` 无条件信任已存在文件 | `fs.rs:146-170,178-180` |
| FH-6 | P3 | 三装配面启动自动清扫每次都全量读+解析所有会话以构建 mark（O(总会话字节)） | `lib.rs:610-616`、`store.rs:500-515` |
| FH-7 | P3 | `/rewind` 打开只查 engine 是否存在、不查 `is_enabled`，pre-v15 会话开空 picker 而非不可用提示 | `interactive.rs:2262-2268` |
| FH-8 | P3 | 缺席路径删除臂未套 non-regular 跳过规则，witnessed 的 symlink/hardlink 被直删 | `restore.rs:172-199` |
| FH-9 | P4 | `write_blob` 的 `.tmp-*` 崩溃残留不在任何清扫面（sweep 只认 64-hex） | `fs.rs:152-156`、`sweep.rs:111` |
| FH-10 | P4 | `adopt_stream` 每 entry 取一次互斥锁，长会话 O(events×files) 次加解锁 | `mod.rs:354-369` |
| FH-11 | P4 | gc 报告把两阶段 skipped 合并为一个数；dry-run 对非文件 `.jsonl` 的计数与湿跑不一致 | `lib.rs:565-574`、`store.rs:362-380` |
| FH-12 | P4 | 坏 symlink 落入 `stat` 的 NotFound 分支被记为「缺席」而非不可跟踪 | `mod.rs:248-253` |

## 1. 现状与关键机制

- **写前备份**（`tooling/mod.rs:1937` `tracked_write`）：edit/write/apply_patch 落盘前单点调用 `FileHistory::backup_before_write`（`mod.rs:241`），内容比对决定是否落 blob，IO 失败 `warn` 后照常写（fail-open）。写点三处：`2056`（edit）、`2164`（write）、`2243`（apply_patch）。
- **每回合快照**：宿主在 `UserPrompt` 批次前置一条 `FileCheckpoint{source:"turn"}`，经 `checkpoint_prompt_batch`（`mod.rs:516`）走 `append_batch`（v15 降级纪律）。写点实际在 `shadow-cli`（`run.rs:3956`、`interactive.rs:2838`）与 `shadow-server`（`driver.rs:500/579/606`，回合末整批持久化时把预捕获的 checkpoint 放批首）——**`agent/turn.rs` 不含检查点写点**（全 crate 无 `file_history`/`snapshot_event` 引用），任务描述中的该跨面项与实际不符，已记档。
- **恢复**（`restore.rs:75`）：`rewind_plan_from_facts`（`mod.rs:381`）按 `seq` 取目标项 + 由更晚快照的 `hash:Some` 构造 witnessed 集；`restore` 逐路径分 restored/deleted/skipped 三桶，恢复前先落 `source:"restore"` 安全快照（`interactive.rs:2422`）。
- **清扫**（`sweep.rs:99` + `store.rs:346/500` + `lib.rs:581`）：`run_gc_pass` 先 sessions 老化（30 天 + 活动/祖先闭包保护 + mtime 存活线），后 blob 清扫（mark 引用集外超 24h 宽限删 + 超 1GB 软帽最老先删，引用内可删）；项目池 `file_history_dir`，旧全局池只读回退（`mod.rs:170` `source_dir`）；三装配面启动闭门清扫，rpc 不装配（`rpc.rs:327`）。

## 2. 发现

### FH-1（P2）restore 读侧不校验 `hash`，路径穿越

- 位置：`restore.rs:150,161`、`mod.rs:170-181`（`source_dir`）、`fs.rs:222`（`blob_path`）。
- 详细分析：`FileCheckpointEntry.hash` 是裸 `Option<String>`（`protocol/event.rs:215-225`，无形状校验）。`restore_copy` 直接 `let dir = self.source_dir(hash)` 再 `self.fs.copy_blob(&dir, hash, abs)`，而 `blob_path(dir, hash) = dir.join(hash)`。`hash` 为绝对路径时 `join` 丢弃基址（`"/etc/passwd"` → 直接读 `/etc/passwd`）；含 `..` 时越出池目录。目的 `abs` 来自 `entry.path`（可为绝对、可含 `..`），于是「读任意可读文件 → 写到任意位置」。`is_blob_name`（`fs.rs:233`）只在 `has_sweep_candidates`/`sweep` 使用（`sweep.rs:84,111`），读侧完全缺席，与 193 F-16「命名语法单源」的意图相悖。
- 可达性：需活动会话的 `FileCheckpoint` 行含畸形 `hash`——即被篡改或损坏的会话文件（本地 `.shadow/sessions/*.jsonl`）。属本地信任面，故列 P2 而非 P1。
- 建议修法：`restore_copy`/`source_dir` 入口先 `if !is_blob_name(hash) { skipped(MISSING_BLOB); return }`；`blob_path` 亦断言 `Path::new(hash).components().count()==1`。补一条「畸形 hash 的 target 被跳过并计数」的测试。

### FH-2（P3）`storage_path` 无条件做 `\`→`/`，unix 反斜杠文件名被破坏

- 位置：`mod.rs:214-219`（第 216 行 `relative.to_string_lossy().replace('\\', "/")`）。
- 详细分析：193 要求 wire 上「分隔符统一正斜杠」，但该替换在 unix 上也是活动的。unix 下 `\` 是合法文件名字符：工作区内 `a\b.txt` 存为 `a/b.txt`，`resolve_path`（`mod.rs:223`）还原成 `cwd/a/b.txt` 而指向不存在的路径；restore 会 `create_dir_all` 后把内容写到一个**新建的伪路径**，而真文件未被恢复。
- 建议修法：把替换 `#[cfg(windows)]` 门控（unix 原样 `to_string_lossy()`）。补 unix 反斜杠文件名往返测试。

### FH-3（P3）写前备份去重分支不校验 blob 存在，帽淘汰后静默空转

- 位置：`mod.rs:261-270`。
- 详细分析：当 `recorded == hash` 时直接 `track(...)` 返回 `Unchanged`（注释「Same content as the recorded observation: no second blob」）。该推断假设 blob 仍在盘上，但 193 明确允许软帽淘汰引用内 blob（`sweep.rs:131-133`）。blob 被帽删后，同一内容的下一次写前备份判为 `Unchanged`、不重落 blob → 这次覆盖写**失去可恢复性**（后续 rewind 该路径 MISSING_BLOB 跳过）。对比 `snapshot_existing` 会 `blob_exists` 后补写（`mod.rs:436-439`），备份面缺这一补写。
- 建议修法：`unchanged` 分支加 `if !self.fs.blob_exists(&self.root, &hash) { self.fs.write_blob(...)? }`；补「帽删 blob 后再备份同内容必须重落」测试。

### FH-4（P3）`snapshot_existing` 忽略写 blob 失败仍记录哈希，文档保证失真

- 位置：`mod.rs:284-292`（注释「Every recorded hash is guaranteed to have its blob on disk by the time the mapping is returned — the picker's restore depends on it」）与 `436-441`（`let _unused = self.fs.write_blob(...)` 后无条件返回 `hash: Some`）。
- 详细分析：`snapshot_existing` 在 `blob_exists` 为假时写 blob 但吞掉错误，随后仍把该 hash 写进 `FileCheckpointEntry`。磁盘满 / 只读 / 并发写竞态下，快照会记录一个无 blob 的哈希，picker 的 restore 只能 MISSING_BLOB 跳过——与注释承诺相反。属可观测的契约-注释漂移。
- 建议修法：写失败则该路径回退 `previous_entry`（或不记录新 hash），并同步注释；或保留 fail-open 但把注释改为「best-effort, restore tolerates MISSING_BLOB」。

### FH-5（P3）blob 无 fsync / 完整性校验，去重快路径信任已存在文件

- 位置：`fs.rs:144-171`（`write_blob`）；快路径 `149` 行 `if dest.exists() { return Ok(()); }`；`copy_blob` `178-180`。
- 详细分析：`write_blob` 用 `std::fs::write(tmp)` + `rename`，全程无 fsync；崩溃/掉电后 `{hash}` 名下的内容可能是截断/零长。此后 `dest.exists()` 快路径把任何同名文件当作「该内容已存在」，`blob_exists` 与 `copy_blob` 也不校验内容，restore 会把损坏字节原样写回用户文件。池内任一损坏条目会永久污染该哈希的所有恢复。相对 `store` 侧 `write_append_synced`（fsync 文件+目录）的纪律，blob 面明显偏松。
- 建议修法：至少对 blob 落盘做 fsync（写 tmp 后 sync，rename 后 sync 目录）；或在 `copy_blob`/`blob_exists` 命中时校验长度（`metadata.len()` 与内容哈希二次校验成本高，可选）。

### FH-6（P3）启动自动清扫每次都全量扫描会话构建 mark

- 位置：`lib.rs:610-616`（`has_sweep_candidates` 命中即 `store.checkpoint_referenced_hashes(&skip)`）、`store.rs:500-515`（`checkpoint_referenced_hashes` 遍历 `session_ids` 全量读+迁移变换）。
- 详细分析：一旦项目池存在任一 blob（首次备份后恒真），run/interactive/serve **每次启动**都会对所有会话文件做一次全量读 + 逐行解析（≤512MB 走 `migrate_session`，超大走裸流扫）。项目里有多少会话字节，每次启动就付多少 IO/解析，与「启动自动清扫」的轻量期望不符。
- 建议修法：把 mark 缓存进 `.shadow` 侧车并用「会话目录 mtime+size 汇总」失效；或仅在需要时（有孤儿候选，即存在超宽限 blob）才全量建 mark——当前 `has_sweep_candidates` 只判「有 blob 形条目」，粒度太粗。

### FH-7（P3）`/rewind` picker 不检查 `is_enabled`，pre-v15 会话开空态

- 位置：`interactive.rs:2262-2268`（仅 `file_history.is_none()` 才提示不可用）；对照 `execute_rewind` 的 `is_enabled` 拒绝（`2395-2410`）。
- 详细分析：pre-v15 会话的 engine 存在但 `set_enabled(false)`（`run.rs:534`），picker 仍会打开并列空（`checkpoint_facts` 无行），用户看到的是「no checkpoints yet」而非「该会话早于 checkpointing，无法回退」的明确提示；仅在真正执行 code 臂时才被拒。
- 建议修法：picker 打开处补 `|| !engine.is_enabled()` 分支，复用 code 臂的 pre-v15 文案。

### FH-8（P3）缺席路径删除臂未套 non-regular 跳过规则

- 位置：`restore.rs:172-199`（`restore_absent`）；对照 `restore_existing` 的 `is_trackable_file` 跳过（`104-107`）。
- 详细分析：193「恢复安全」要求 symlink/hardlink/非常规文件跳过并计数，但该规则只实装在 `hash:Some` 分支；witnessed 缺席路径若当前是 symlink，`stat` 跟随成功 → 直接 `remove_file` 删链接。删除链接本身比改写别名温和（不至于损坏目标文件），但与合约措辞的对称性不符，且无测试覆盖（场景「symlink 路径跳过」用的是 `hash:Some`）。
- 建议修法：在 `Ok(_)` 分支先 `is_trackable_file`，非规则文件计 `NON_REGULAR` 跳过；或修订合约明确删除臂允许删链接。

### FH-9（P4）`.tmp-*` 崩溃残留无清扫

- 位置：`fs.rs:152-156`（tmp 名 `.tmp-{pid}-{hash16}`）、`sweep.rs:111`（`is_blob_name` 过滤）。
- 详细分析：`write_blob` 在 `write(tmp)` 与 `rename` 之间崩溃会留下 `.tmp-*`；它不是 64-hex，`has_sweep_candidates`/`sweep` 都不认，永久残留。每次备份都是潜在产生点。
- 建议修法：sweep 增设「陈旧 `.tmp-*`（按 mtime 宽限）清理」臂，或在写同 hash 前顺带清理。

### FH-10（P4）`adopt_stream` 逐 entry 加锁

- 位置：`mod.rs:354-369`。
- 详细分析：外层 `clear` 一次加锁，内层对每个 entry 再 `lock().insert`，长会话（数千 checkpoint × 每 checkpoint 数十 path）产生数万次加解锁；虽为短临界区，仍是可观的重复开销。
- 建议修法：外层持锁遍历事件流一次完成 fold。

### FH-11（P4）gc 报告口径：两阶段 skipped 合并 + dry-run 对病理条目计数偏差

- 位置：`lib.rs:565-574`（`self.sessions.skipped + self.blobs.skipped`）；`store.rs:362-380`（sweep 枚举 RAW `.jsonl`，含同名目录）。
- 详细分析：(a) 单行报告把 sessions 与 blobs 的失败数相加，用户无法判断哪一面出错。(b) sessions 清扫按原始 `.jsonl` 名枚举（含目录），而 `session_ids()` 过滤 `is_file`；一个名为 `x.jsonl` 的目录在 dry-run 里按 `metadata.len()`+工件计入「would prune」，湿跑 `remove_file` 失败计 skipped——dry/wet 计数不一致（F-3 的「同候选集」在报告数字层面被打破）。
- 建议修法：报告分列 `sessions skipped` / `blobs skipped`；dry-run 对非文件候选按删除失败预测（计 skipped 不计 deleted）。

### FH-12（P4）坏 symlink 被记为「缺席」

- 位置：`mod.rs:248-253`（`stat` `NotFound` → `track_absent`）。
- 详细分析：`RealFs::stat` 用 `std::fs::metadata`（跟随链接）；悬空 symlink 返回 `NotFound`，于是被当成「路径不存在」的缺席标记，而实际磁盘上存在一个非规则条目。风险低（后续 snapshot 同样 NotFound，不会触发删除），但语义不精确。
- 建议修法：`NotFound` 后补 `symlink_metadata` 探测，存在则归 `NotTrackable`。

## 3. 性能优化建议（哈希/IO、池扫描、checkpoint 写、分配）

1. **mark 缓存**（见 FH-6）：目前每次启动 O(全会话字节)，是本面最大的性能项；建议侧车 + 目录章失效，或把 `has_sweep_candidates` 收紧为「存在超宽限 blob」。
2. **`snapshot_files` 全量读哈希**（`mod.rs:287-310`）：每回合对**所有**已跟踪路径重读整文件并 SHA-256。合约明确禁止 stat 捷径（合理），但可对「本轮未被任何写工具触碰、且记录哈希与上轮一致」的路径做**惰性复算**：仅当路径在会话语义上不可能被外部改动时才跳过——需先与合约确认，此条列为「待核实」的建议，不得擅改比对语义。
3. **`content_hash`**（`mod.rs:68`）：逐字节 `write!` 拼 hex，可换 `sha2` digest 直接映射为 `[u8;64]` 或用 `hex` 常量表；每写一份文件一次，收益有限但零风险。
4. **双重池枚举**（`sweep.rs:83-88` 与 `108-113`）：`has_sweep_candidates` 与 `sweep` 各 `list_pool` 一次，可合并为一次列举后分派。
5. **`adopt_stream` 加锁**（FH-10）。
6. **`source_dir`/`restore_copy` 多次 stat**（`mod.rs:170-181` + `restore.rs:150-151`）：一次 restore 每路径可能 3 次 `blob_exists`；可把选中的 dir 一次性传入，减少重复 stat。

## 4. 易用性优化建议（gc 命令、rewind 交互、错误信息、文档）

1. **`shadow gc --verbose`**：当前只有单行汇总（`report_line`），排障时看不到具体删了哪些会话/blob 或跳过原因。建议加明细输出（含 skip reason 分布）。
2. **分列 skipped**（FH-11a）：`sessions skipped` / `blobs skipped` 分开，别相加。
3. **pre-v15 picker 文案**（FH-7）：早于 checkpointing 的会话给出明确不可用提示。
4. **rewind 三选门槛提示**：`execute_rewind` code 臂在 blob 缺失时只给汇总计数；可在 notice 中列出被 skip 的路径前若干条，便于用户判断哪次回退不完整。
5. **文档**：`doc/reference/post-compact-isolation-audit.md` 的 `## filehistory(193)` 小节证据主体讲的是 `file_state`（179 的 `FileState`），并非 193 的 `FileHistory`（`Arc` 共享于 `ToolContext`）；标题与证据对象错位，建议改名或补 193 引擎自身的证据行（子代理 clone Arc 但无 `adopt_stream`/压缩写点，故仍 immune）。

## 5. 稳定性优化建议（损坏 blob、并发写、清理竞态、磁盘上限、平台差异）

1. **哈希形状校验**（FH-1）：读侧对称使用 `is_blob_name`，堵住穿越与「以任意文件冒充 blob」。
2. **blob fsync + 损坏容忍**（FH-5）：落盘同步，命中时不盲信 `exists`。
3. **去重补写**（FH-3/4）：`unchanged` 与 `snapshot_existing` 都以 `blob_exists` 兜底，保证「记录哈希 ⟺ blob 在盘」在单进程内成立。
4. **清理竞态**：软帽阶段可删引用内 blob（合约允许），并发 restore 可能读到被删条目 → `copy_blob` 失败计 skipped，已属设计容忍；建议在 gc 报告里对「删除的 blob 中仍被当前活动会话引用」的条数单独标注，避免用户误以为回退仍完整。
5. **磁盘上限**：软帽在删除持续失败时无法收敛（F-10 只把它计入容量账，不设硬停）。建议对「连续删除失败且仍超帽」出显式警告行（stderr/notice），而非仅计入 skipped。
6. **平台差异**：FH-2 的 `\`→`/` 门控；确认 `mode_of`/`apply_mode`（`fs.rs:233-280`）在三平台的行为已由既有测试覆盖（unix 完整位、windows 只读位）。
7. **`.tmp-*` 残留**（FH-9）：纳入清扫，避免池目录随时间被崩溃残留膨胀（不计入软帽，进一步放大偏差）。

## 6. 通过的检查项

- **禁 SQLite / 嵌入式数据库**：filehistory 全模块纯 `std::fs` + `sha2`，无任何 DB 依赖（`fs.rs` / `mod.rs` 全文）。
- **blob 池项目级 + 旧池只读回退**：写路径只落 `file_history_dir`（`run.rs:1650`）、`source_dir` 未命中回退 legacy（`mod.rs:170-181`）、`run_gc_pass` 构造 engine 不带 legacy root（`lib.rs:598-601`）；旧池无写/删调用点。
- **fork 祖先闭包保护 / 活动会话豁免**：`sweep_expired_sessions` 预插 active 后走祖先链（`store.rs:395-420`）；mark 逐会话自有行扫容忍断链（`store.rs:485-515`，测试 `test_checkpoint_referenced_hashes_reads_own_lines_past_broken_chain`）。
- **双清理面常数与 dry-run**：`SESSION_RETENTION_SECS` / `BLOB_ORPHAN_GRACE_SECS` / `BLOB_POOL_SOFT_CAP_BYTES` 均在母常数同栖派生（`store.rs:58-79`、`sweep.rs:11-28`）；`record_removal` 单实现（`sweep.rs:52-71`）；F-9 报告唯一入口 `GcOutcome::report_line`。
- **无 `unwrap()` / `todo!()` / `unimplemented!()` / 占位 mock**：生产四文件仅 `unwrap_or_default`（`mod.rs:295`）与 `unwrap_or`（`fs.rs:155`），无裸 `unwrap`；无测试专用生产分支（seam 注入）。
- **无 lint 放宽**：filehistory 生产文件无 `#![allow]`/`#[allow]`；`clippy` 放宽面为零。
- **接口对称**：`snapshot_event` 用 `FileCheckpointSource` 构造枚举而非裸字符串；v15 降级经 `append_batch`（`mod.rs:508-522`）。

## 7. 建议优先级

1. **FH-1**（P2）：读侧 `is_blob_name` 校验 + 畸形 hash 跳过测试——安全，改动小。
2. **FH-5 + FH-3/4**（P3）：blob fsync/完整性 + 去重与快照的 blob 存在兜底——「备份是安全网」的根基。
3. **FH-6**（P3）：mark 缓存/收紧候选门——启动路径性能。
4. **FH-2**（P3）：反斜杠门控——跨平台数据正确性，改动一行。
5. **FH-7**（P3）：picker `is_enabled` 提示——易用性。
6. **FH-8**（P3）：删除臂 non-regular 对称——先与合约确认语义再改。
7. **FH-9 / FH-10 / FH-11 / FH-12**（P4）：tmp 清扫、单次锁 fold、报告分列、坏 symlink 归类——卫生收尾。

*状态：待处置（本报告仅记录，未改任何源码/测试/配置）。*

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：193 引擎骨架（项目级 blob 池 + 旧池只读回退 + 会话老化/blob 孤儿/软帽三段清扫 + 三常数同栖派生 + `shadow gc` + 会话删除连带 facts sidecar/subagents 树回收）与 179 恢复臂的场景测试全部落地，差距集中在「193 命名语法单源未贯彻到读侧」「恢复安全/编码/去重的若干设计承诺在实现分支上未被对称执行」「179 恢复因 file_state 生产不刷新而能力事实失效」以及「201 审计报告 filehistory 节证据对象错位」四类。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| 193 修订注 | blob 池项目级 + 旧全局池只读回退 | 实现（写路径只落项目池，`source_dir` 回退 legacy） | 一致 | `crates/shadow-core/src/filehistory/mod.rs:170-181`；`crates/shadow-core/src/filehistory/sweep.rs` |
| hld §7.9 / 193 | 三清理常数记档 + 派生常数同栖 | 实现（30天/24h/1024MB 与 secs/bytes 派生） | 一致 | `crates/shadow-rollout/src/store.rs:70-75`；`crates/shadow-core/src/filehistory/sweep.rs:15-30` |
| hld §7.9 / 193 | `shadow gc [--dry-run]` 手动命令（CLI v6） | 实现（含 cli 冻结快照） | 一致 | `crates/shadow-cli/src/lib.rs:187,519-523,581-637`；`crates/shadow-contract/src/cli.rs:76` |
| 193 | 启动自动清扫 run/interactive/serve，rpc 豁免 | 实现 | 一致 | `crates/shadow-cli/src/lib.rs:610-627` |
| hld §7.9 | 会话删除连带回收 `.facts.json` sidecar 与 `<id>/subagents/` 树 | 实现 | 一致 | `crates/shadow-rollout/src/store.rs:456-476` |
| 193 F-16 | `is_blob_name` 与 `blob_path` 同栖为命名语法单源 | `is_blob_name` 仅在清扫面使用；restore 读侧直接 `dir.join(hash)`，单源未贯彻（FH-1） | 偏离 | `crates/shadow-core/src/filehistory/fs.rs:233`；`crates/shadow-core/src/filehistory/sweep.rs:84,111`；`crates/shadow-core/src/filehistory/restore.rs:150,161` |
| 193 | wire 上分隔符统一正斜杠 | `storage_path` 在 unix 也无条件做 `\`→`/`，破坏合法反斜杠文件名（FH-2） | 偏离 | `crates/shadow-core/src/filehistory/mod.rs:216` |
| 193 写前备份/快照 | 每个记录哈希保证 blob 在盘；内容相同免落新 blob | `unchanged` 分支不补写、`snapshot_existing` 吞写失败仍记哈希（FH-3/FH-4） | 偏离 | `crates/shadow-core/src/filehistory/mod.rs:261-270,284-292,436-441` |
| 193 恢复安全 | symlink/hardlink/非常规文件跳过并计数 | 规则只在 `hash:Some` 分支实装，缺席删除臂未套（FH-8） | 偏离 | `crates/shadow-core/src/filehistory/restore.rs:172-199` vs `:104-107` |
| 193 交互面 | `features.checkpointing=false` 时 `/rewind` 输出不可用 notice | picker 只查 engine 是否存在，pre-v15 会话开空 picker（FH-7） | 偏离 | `crates/shadow-cli/src/interactive.rs:2262-2268` vs `:2395-2410` |
| 179 已定决策 | 全量/session-memory 轮后按 `FileState.read/modified` 恢复文件 | 恢复臂实现且 6 场景测试全在，但 `file_state` 生产仅在 resume 装配，live 期间从不刷新 → 新会话恒空、长会话陈旧（C-5） | 部分实现 | `crates/shadow-core/src/agent/compaction.rs:187-207,1270-1271`；`crates/shadow-cli/src/interactive.rs:771`；`crates/shadow-cli/src/run.rs:2474` |
| 179 修订 | 恢复读取经 `file_url_path` 解码 | 实现（专测在） | 一致 | `test_post_compact_restore_resolves_file_urls`；`crates/shadow-core/src/compaction/restore.rs` |
| 201 交付物 | 审计报告 `## filehistory(193)` 节证据=193 `FileHistory` | 该节证据主体讲 179 `FileState`，标题与对象错位 | 文档未回改 | `doc/reference/post-compact-isolation-audit.md:69-80` |
| 193 清理报告 | 报告删除数与字节，唯一人脸 `GcOutcome::report_line` | 实现，但两阶段 skipped 合并为一个数、dry/wet 对病理条目计数偏差（FH-11） | 部分实现 | `crates/shadow-cli/src/lib.rs:565-574`；`crates/shadow-rollout/src/store.rs:362-380` |
| 193 blob 落盘 | 同 hash 并发写 tmp+rename 原子落盘幂等 | 实现（无 fsync/完整性校验，FH-5 归稳定性而非设计明示项） | 一致 | `crates/shadow-core/src/filehistory/fs.rs:144-171` |

**明确 deferred / excluded（非差距）**

| 项 | 出处 | 性质 |
| --- | --- | --- |
| 文件恢复的 timeline 卡片呈现 | 179 排除范围 | 明示排除 |
| CC skill 重注入与 transcript 路径指针 | 179 排除范围 | 明示排除 |
| 跨会话持久化的恢复状态 | 179 排除范围 | 明示排除 |
| 三清理常数配置化 | 193 决定（记档常数，未来另议） | 明示延后 |
| picker 预览（Ctrl+V）与过滤 matcher 变更 | 194 排除范围 | 明示排除 |
| serve/webui/rpc 侧 resume 面 | 194 排除范围 | 明示排除 |
