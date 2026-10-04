# 审核报告：shadow-memory（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码与测试 + 旧 finding 逐条复核 + 生产调用链核对；未跑 cargo） |
| crate 规模 | shadow-memory 2 文件 1296 LOC（`lib.rs` 527 + `tests.rs` 769）；core/memory 3 文件 6722 LOC（`mod.rs` 2976 + `tests.rs` 3493 + `child_shell.rs` 253） |
| 依赖位置 | `shadow-memory` 仅依赖 `shadow-frontmatter` + `chrono` + `thiserror`（`crates/shadow-memory/Cargo.toml:16-19`）；被 `shadow-core`（memory 模块）、`shadow-cli`（run/interactive/rpc/serve）、`shadow-server`（driver）消费 |
| 参照合约 | 025（存储/索引/信任门）+ 103（名字消毒单源）+ 109（索引行跨 crate 单源）+ 160（recall 接线与注入卫生）+ 180（dream 质量与可见性），另核 033 清洗边界 |
| HEAD | 3cbe79e（`git rev-parse --short HEAD` 核实） |
| 本轮重点 | 正确性复核（逐条旧 finding）+ 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁（build/test/clippy/fmt）；未审 `shadow-memory`/`core/memory` 边界之外的会话持久化、审计导出与 TUI 渲染细节（仅核对 memory 相关调用点），未审 `shadow-config` 解析实现 |

## 0. 结论摘要

存储层与 160/180 接线的核心纪律仍然扎实：109 的索引行单源已真正跨 crate（`index_line` 提 pub、settle 消费、结构守卫扫两份源），MEM-3/4/5/7/8 全部修实，MEM-2 的层/清单/召回正文/块头 stem/诊断标签/反思摘要六面清洗到位，信任门仍是唯一解析点。本轮未发现 P1。**残留问题集中在两条旧账与八条新账**：旧 MEM-6（`topic_files` 200 文件静默截断）在 settle 重建下升级——超帽文件的索引行会在下一次 settle 时被整体丢弃且无人告警；MEM-2 的卫生面漏了「stale 提醒」这一条真正进模型上下文的通道（`park_stale_notice` 用原始文件 stem，未经 `sanitize_trusted_content`）。新账以健壮性与一致性为主：非原子写、三端召回注入失败语义不一致、选择器子代理未继承父沙箱、目录头未过卫生面、surfaced 启发式可被正文伪造、零生产调用 API、索引裁剪 O(n²)。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| MEM-6 | P3→**P2** | 旧账：`topic_files` 静默截 200 且按字母序，settle 重建据此丢超帽文件索引行 | `shadow-memory/src/lib.rs:390-406`；`core/memory/mod.rs:694,760-764` |
| MEM-2 | **P2（部分）** | 旧账：层/清单/召回/摘要已清洗，但进模型上下文的 stale 提醒用原始 stem | `core/memory/mod.rs:1111-1120`；`agent/turn.rs:409-425` |
| MEM-N1 | P2 | stale 提醒（与 `MemorySaved.topics`）绕过注入卫生面，标签形文件名直入系统提示词 | `core/memory/mod.rs:1111-1120` |
| MEM-N2 | P3 | interactive 召回注入失败后仍持久化并 apply `MemoryRecallInjected`（run/rpc 不这样做） | `interactive.rs:6891-6917` |
| MEM-N3 | P3 | 索引与主题文件用 `std::fs::write` 原地截断，无 temp+rename/fsync，崩溃即损坏 | `shadow-memory/src/lib.rs:308,371` |
| MEM-N4 | P3 | 召回选择器子代理 context 无 sandbox，沙箱会话下旁路父边界 | `core/memory/mod.rs:2640` |
| MEM-N5 | P3 | 目录头/store 路径未过卫生面（层、extraction、dream prompt 三处） | `core/memory/mod.rs:156,239,438` |
| MEM-N6 | P3 | `scan_surfaced_state` 的 block-head 启发式可被正文「`- x` + `---`」伪造，误吞真主题 | `core/memory/mod.rs:2567-2600` |
| MEM-N7 | P4 | `memory_layer_truncation_warning` 零生产调用（仅测试） | `core/memory/mod.rs:183-184` |
| MEM-N8 | P4 | `read_index` 无上界 + `write_index_capped` 用 `remove(0)` 循环裁剪 O(n²) | `shadow-memory/src/lib.rs:333-371` |

## 1. 旧 finding 复核

旧报告（2026-09-20）共 8 条 finding（MEM-1..MEM-8）。逐条结论：

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| MEM-1 | 109 单源被核心跨 crate 绕过，`index_line` 私有、守卫只扫本 crate | **已修复** | `index_line` 提 pub 并文档写死禁手写：`shadow-memory/src/lib.rs:195-215`；settle 消费 `shadow_memory::index_line`：`core/memory/mod.rs:762`；守卫扫两 crate 生产段：`shadow-memory/src/tests.rs:396-435`；109 spec 2026-09-23 修订注记：`specs/shadow-109-m3-memory-index-name-coordinates.spec.md` |
| MEM-2 | 记忆通道无 033 清洗/中性化，索引原样进系统提示词 | **部分修复**（层/清单/召回正文/块头 stem/诊断标签/反思摘要已修；stale 提醒面仍裸） | 已修：`core/memory/mod.rs:124-129,165,213,1293,2375,2398`，测试 `tests.rs:2120,2157,2194,2315,2361`；漏点见 MEM-N1 |
| MEM-3 | 多行 `description` 无校验 → 索引伪造 + 文件不可解析 | **已修复** | 写侧折叠：`shadow-memory/src/lib.rs:97`；索引末道收口折叠：`lib.rs:199`；测试 `tests.rs:492-514` |
| MEM-4 | 严格解析 + 破坏性恢复（空行致删文件、删除静默） | **已修复** | 跳空行：`shadow-memory/src/lib.rs:120-124`；settle 保留式拒绝 + 诊断：`core/memory/mod.rs:695-731`；测试 `tests.rs:2051,2070` |
| MEM-5 | 写时裁剪静默丢最旧索引行 | **已修复** | `write_index_capped` 返回裁剪数：`shadow-memory/src/lib.rs:355-372`；`/remember` 呈现：`interactive.rs:1385-1391`；dream `diagnostics_suffix`：`core/memory/mod.rs:556-575` |
| MEM-6 | `topic_files` 静默截断到 200 个文件，无诊断 | **仍存在（并升级）** | `shadow-memory/src/lib.rs:390-406`（`files.sort(); files.truncate(SCAN_MAX_FILES);`）；settle 据此重建索引：`core/memory/mod.rs:694,760-764`。注释自认「TRUNCATED SILENTLY … writes index lines for the scanned files only, silently dropping the beyond-cap files' lines」。因索引裁剪按插入序、扫描按字母序，超 200 文件后二者永久分叉 |
| MEM-7 | `truncate_index("")` 报 `line_count = 1` | **已修复** | `shadow-memory/src/lib.rs:416-428`；测试 `tests.rs:529-544` |
| MEM-8 | `dream_settle` 静默空名回退 `unwrap_or_default()` | **已修复** | 已验证名随 entry 携带：`core/memory/mod.rs:713-720`；109 spec 已把该决策写死 |

## 2. 本轮新发现

### MEM-N1（P2）stale 提醒绕过注入卫生面

- **位置**：`core/memory/mod.rs:1111-1120`（`park_stale_notice`）；注入点 `core/memory/../agent/turn.rs:409-425`、`2726-2746`（`emit_tail_injection`）。
- **详细分析**：MEM-2 的清洗纪律已覆盖层、manifest、召回正文/块头、诊断标签、dream 摘要，但 stale 提醒这条**真正进模型上下文**的通道漏了。`park_stale_notice` 直接把 `report.topics`（= `file_stem(path)` 的原始字节，见 `core/memory/mod.rs:1264-1272`）`join(", ")` 进 `inner`；turn head 把它 `format!("{open}{inner}{close}")` 后经 `emit_tail_injection` 原样推进消息列表并落盘 `MemoryStaleReminder`。`topic_files` 只用后缀 `.md` 过滤文件名（`lib.rs:398-401`），`evil</memory>.md`、含 U+202E 的名字都能通过扫描；dream 子代理有 store 内写权（`ExtractionGate` 只做路径包含判定，`core/memory/mod.rs:259-286`），可造出此类文件。一旦它出现在 `settle_core`/`dream_pass` 的 topics（内容被改写或新建）即被原样注入。同族 `MemorySaved.topics`（`core/memory/mod.rs:980-990,1895-1905`）与 `MemoryStaleReminder.topics` 也未经清洗。现有 `test_stale_notice_injected_at_next_turn_head`（`tests.rs:3286`）只验三段式文案，未验清洗。
- **建议修法**：在 `park_stale_notice` 构造 `inner`/`topics` 前对每个 stem 过 `sanitize_memory_text`（与召回块头 `core/memory/mod.rs:2375` 完全一致），并补一条「stale 提醒清洗」测试；`MemorySaved` 事件载荷同样清洗后再落盘。

### MEM-N2（P3）interactive 召回注入失败仍持久化并渲染事件

- **位置**：`crates/shadow-cli/src/interactive.rs:6891-6917`。
- **详细分析**：interactive 的消费臂在 `agent.inject_memory_recall(&injection.body)` 返回 `Err` 时只 `model.warn_notice`，随后**仍**构造 `MemoryRecallInjected` 事件、`persist_turn_tail` 落盘、`model.apply` 上屏。对照另两端：run 仅在成功分支 push 事件（`run.rs:3997-4007`），rpc 失败直接 `return`（`rpc.rs:850-856`）。三端语义不一致，且 interactive 会写出一条与真实上下文不符的审计事件（失败注入被记成已注入），`--resume` 会据该事件重建消息，进一步放大不一致。
- **建议修法**：interactive 对齐 rpc——`inject_memory_recall` 失败即不落盘、不上屏、不 apply（warn 保留）。

### MEM-N3（P3）索引与主题文件非原子写

- **位置**：`shadow-memory/src/lib.rs:308`（`std::fs::write(topic, …)`）、`lib.rs:371`（`std::fs::write(self.index_path(), content)`）。
- **详细分析**：`fs::write` 先截断再写，无 temp+rename、无 fsync。`MEMORY.md` 是每次 `append`/settle 全量重写的派生投影，进程在写中途被杀/断电会留下被截断的索引，之后的会话静默少读若干记忆（下次 settle 才会重建），主题文件同理会半写。仓库其余持久化面（rollout JSONL 追加）不依赖原地重写，这里反而是唯一的破坏性重写点，风险敞口明显。
- **建议修法**：`write_index_capped` 与主题写改为「写同目录临时文件 → `rename` 原子替换」，必要时对索引 `fsync`；成本一次额外文件操作。

### MEM-N4（P3）召回选择器未继承父沙箱

- **位置**：`core/memory/mod.rs:2640`（`run_recall_selector` 内 `let mut context = ToolContext::new(cwd, std::env::temp_dir());`，只设 `context.timeout`）。
- **详细分析**：`ToolContext::new` 的 `sandbox` 默认 `None`（`crates/shadow-core/src/tools/mod.rs` 的 `ToolContext::new`，`sandbox: None`），抽取/dream 子代理都显式 `base.sandbox = child_sandbox_for(...)`（`core/memory/mod.rs:1181`），选择器没有。于是沙箱会话下，recall 侧查询的 `read/grep/glob` 不受父边界约束，可将边界外文件内容带进上下文。160 spec 只在选择器场景钉了「继承会话 cwd 与 ChildBoundary」（`shadow-160…spec.md:715-723`），沙箱继承条款（同 spec:163-168）文字上只点名抽取代理——**属待定夺**：若沙箱是对读面的统一约束，这是旁路；若选择器被有意排除，则应在注释与 spec 写明。
- **建议修法**：确认意图后二选一——（a）给选择器 `context.sandbox = self.child_sandbox()`（或只读版包装）；（b）在 spec/注释显式记录「选择器不继承沙箱并给出理由」。

### MEM-N5（P3）目录头/store 路径未过卫生面

- **位置**：`core/memory/mod.rs:156`（`format!("{}{}\n", MEMORY_DIR_HEADER, store.dir().display())`）；同源 `extraction_prompt`（`mod.rs:239`）、`dream_prompt`（`mod.rs:438`）。
- **详细分析**：层与两个子代理 prompt 只对「索引/manifest」内容做 `sanitize_memory_text`，目录头里的**绝对路径**未做；项目根目录若含 `<`/`>`/不可见字符（Unix 合法），会把标签形序列注入 `<memory>` 层与子代理 prompt。`test_memory_layer_sanitizes_index_injection` 的 `!layer.contains('<')` 之所以通过，只因临时目录路径恰好无括号，属隐形脆弱断言。
- **建议修法**：对 `store.dir().display().to_string()` 施加同一 `sanitize_memory_text`（或在 composer 处对整层统一清洗）；测试夹具改用含 `<` 的临时目录钉死。

### MEM-N6（P3）surfaced 启发式可被记忆正文伪造

- **位置**：`core/memory/mod.rs:2567-2600`。
- **详细分析**：`scan_surfaced_state` 把「以 `- ` 开头且**下一行 trim 后为 `---`**」的行判为块头 stem。注入块形如 `- <stem>\n---\n<正文>`，但正文（含 frontmatter 的 `---` 之后）若出现「`- deploy-steps` 紧跟一行 `---`」（markdown 横线），也会被插进 `surfaced`，从而永久抑制真主题 `deploy-steps` 的后续召回，并虚增 `recall_bytes`（会话帽）。注释「Ordinary '- bullet' text … never satisfies that shape」是过度声明。
- **建议修法**：解析时以「块」为单位（按注入时写入的顺序：`- ` 行 + `---` 行 + 直到下一个块头或结尾），或让注入块头带一个不可能出现在正文中的定界前缀（如序列号），把正文与结构解耦。

### MEM-N7（P4）零生产调用的公共 API

- **位置**：`core/memory/mod.rs:183-184`（`pub fn memory_layer_truncation_warning`）。
- **详细分析**：生产 face 一律消费 `MemoryLayerAssembly.warning`（`run.rs:2863-2888`），该独立 helper 仅被 `shadow-core`/`shadow-cli` 测试引用（`core/memory/tests.rs:15,1362,1382`；`interactive.rs:18754` 在测试模块内）。属零调用导出面。
- **建议修法**：删除该 helper，测试改用 `memory_layer_with_truncation(..).warning`；或在 doc 注明其仅供测试并考虑 `#[cfg(test)]`。

### MEM-N8（P4）索引读取无上界 + 裁剪 O(n²)

- **位置**：`shadow-memory/src/lib.rs:333-345`（`read_index` 全量读入）、`lib.rs:355-367`（`while … { lines.remove(0); }`）。
- **详细分析**：`read_index` 把 `MEMORY.md` 全量载入内存；`write_index_capped` 每裁一行从头部 `remove(0)`（O(n) 搬移，前缀裁剪 O(n²)）。正常路径索引被硬帽 200 行，代价可忽略；但手工编辑/损坏的索引若行数巨大（例如 10^5+ 行），每次 `append` 都会触发大量搬移与分配，构成可观的卡顿/内存放大。
- **建议修法**：裁剪改为计算需丢弃的前缀长度后一次 `drain(0..k)`；`read_index` 读取时按行增量上限截断（或先按 `INDEX_MAX_BYTES` 限读），并在超限时给出诊断（与 MEM-6 的可见性一起处理）。

## 3. 性能优化建议

1. **`topic_files()` 高频全目录扫描**：`start_recall_prefetch` 每个多词用户 prompt 都先调一次 `topic_files().is_empty()`（`mod.rs:2288`），随后 selector 又调 `manifest()`（内部再扫）+ 解析回复后再扫 `topic_files()` 取正文（`mod.rs:2695-2716`），一次 prompt 至少 3 次 `read_dir` + 全量 `sort`。建议在 recaller 内缓存 stem 列表（按索引 mtime 失效），或让 selector 复用传入的列表。
2. **dream 一次 pass 三次全量读盘**：`dream_pass` 先 `snapshot_topic_files`（`mod.rs:1176`），`settle_core` 内部再 `snapshot_topic_files`（`mod.rs:694`），结束后又 `snapshot_topic_files`（`mod.rs:1264`）。建议把 `before` 快照作为参数传入 settle，复用同一份内容，省一次「读全部文件内容」。
3. **`manifest()` 全量读正文只为 frontmatter**：`manifest` 对每个主题文件 `read_to_string` 全文再取 frontmatter（`mod.rs:202-217`）；选择器每次触发即对多达 200 个文件做全量读。建议只读文件头若干字节，或对 manifest 做按 mtime 的缓存。
4. **索引裁剪与读取**：见 MEM-N8（`drain(0..k)` + 限读）。
5. **`path_within` 每次调用 canonicalize 根目录并取 `current_dir`**（`mod.rs:374-409`）：`segment_wrote_memory` 对每回合每个 `write/edit` 事件都会调用，`ExtractionGate` 每次评估也调用。建议把 store 的 canonical 根缓存到 gate/recaller（构建期算一次），相对路径分支与写工具共享同一 cwd 常量，避免每事件 syscall。
6. **`count_recent_sessions` 的目录列举**：已有 scan throttle 兜底（默认 600s），可接受；如会话文件很多，可改为按 mtime「早于 since 即跳过」的快速路径（已是 `mtime > since` 计数，无需额外）。

## 4. 易用性优化建议

1. **超帽静默（MEM-6）**：`topic_files` 截断与 settle 丢行对操作者完全不可见。建议在 `settle_core`/dream 报告里加一条「store 文件数超过扫描上限 200，N 个文件未被索引」诊断，复用 `diagnostics_suffix` 通道；`/remember`/`/dream` 与退出臂已就绪，接入成本小。
2. **`/remember` slug 冲突静默覆盖**：`remember_slug` 取前三词投影，两段不同记忆若前三词相同即互相覆盖（注释 `interactive.rs:1376-1378` 承认为刻意行为）。建议覆盖发生时在返回文案里提示「已覆盖同名主题 <name>」，或对与已有文件 slug 相同但正文不同者加 `-2` 后缀。
3. **`/remember` 描述静默截断**：`chars().take(80)`（`interactive.rs:1357-1362`）截断无提示，长首行信息丢失；可在超长时于文案末尾附「description truncated at 80 chars」。
4. **`/dream` 规范化丢未知 frontmatter 键**：`settle_core` 在 `normalize_files=true` 时用 `to_markdown` 重写，只保留 name/description/type/body（`mod.rs:736-746`），用户自加键（如 `priority:`）被静默移除；抽取面已刻意不重写（`mod.rs:645-651`）。建议在诊断里对「被规范化改写」的文件记一行（当前只在写失败时诊断），让用户知道字节被动了。
5. **截断告警可读性**：`IndexTruncation::warning` 与召回正文的「4096 byte limit / first 200 lines」注解均为英文，建议与仓库其余操作者文案保持一致的本地化策略（如已决定统一英文则忽略）。

## 5. 稳定性优化建议

1. **原子写**：见 MEM-N3——索引与主题文件改 temp+rename。
2. **锁文件的半写窗口**：`acquire_consolidate_lock` 的 `create_exclusive` 在同一次 `open→write_all` 中写时间戳（`mod.rs:1029-1036`），若 `write_all` 失败会留下空锁文件且不构造 RAII guard；当前靠「空内容解析失败→按 stale 破坏」自愈，但若系统时间/权限导致持续半写，会反复走「破坏-重试」。建议构造 guard 覆盖「文件已创建但写失败」的删除，或写临时名后 rename。
3. **`Mutex` 中毒面**：全仓已统一 `into_inner` 容错（如 `mod.rs:1143-1146`、`denials`/`pending_stale`），保持即可。
4. **`settle_core` 部分写**：规范化逐文件写、失败仅移除 dedup 名（`mod.rs:741-748`），随后索引重建基于「读到并校验过的 entries」；崩溃可能留下「部分文件已规范化、索引未更新」。temp+rename 能显著缩小窗口；若不做，至少保证索引重建在文件写完成之后（当前顺序已如此）。
5. **`drain` 孤儿收口**：`drain` 对 extract/dream 两段分别 abort + 补 `DreamFinished`（`mod.rs:2140-2190`），逻辑完整；建议补一条「abort 后任务确实终止」的断言测试以防未来回归（现有 `test_drain_close_out_pairs_an_abandoned_started` 覆盖事件配对，未覆盖任务终止）。
6. **信任门**：保持 `open_memory_store_in` 单点（`run.rs:2764-2794`）；本轮未发现第二解析点。

## 6. 通过的检查项

- **红线（禁向量/embedding/语义检索）**：`shadow-memory/Cargo.toml:16-19` 仅 `shadow-frontmatter`/`chrono`/`thiserror`；`test_no_vector_dependency`（`tests.rs:83-90`）在；无 SQLite；记忆=结构化 markdown 与 `MEMORY.md` 索引，召回为索引常驻 + LLM 选择（160），无相似度/嵌入。
- **禁 `unwrap()`/`todo!()`/`unimplemented!()`**：`shadow-memory/src/lib.rs` 与 `core/memory/{mod,child_shell}.rs` 生产段零命中（`awk` 截到 `#[cfg(test)]` 前扫描）；`read_index` 用 `unwrap_or_default` 属容错语义。
- **无 `unsafe`、无 file 级 `#![allow]`/`#![expect]`**：两 crate 源码零命中；`[lints] workspace = true` 未放宽。
- **单源纪律**：frontmatter 切分走 `shadow_frontmatter::split`（`lib.rs:111`、`mod.rs:210`）；名字消毒单源 `safe_topic_name`（`lib.rs:225`，settle/append 共用）；索引行单源 `index_line`（`lib.rs:195`，core settle 消费）；注入卫生单源 `shadow_sanitize::sanitize_trusted_content`（`mod.rs:129`），未旁路自建（MEM-N1/N5 的反例除外）。
- **信任门**：未受信项目 `open_memory_store_in` 返回 `None`（`run.rs:2776-2779`），零读零注入零写；单点解析，测试双向覆盖（`run.rs:9382,9417,9453`）。
- **测试对齐**：025/103/109/160/180 spec 中全部 `过滤:` 测试名在仓库内可解析（逐条 grep 核实，无悬空）；prompt 资产两副本守卫在（`tests.rs:685,711`）。
- **锁与超时**：consolidate 锁 RAII（`mod.rs:773-786`）、1h stale（`mod.rs:1301`）、dream 协作截止 + 外层兜底（`mod.rs:930-953`）、stamp 只在收场 attempt 前移（`mod.rs:1057-1075`）均按要求落实。

## 7. 建议优先级

1. **MEM-N1**：P2 且是唯一「外部派生文本→系统提示词」的剩余裸通道，修法与既有清洗一致的只需一处调用 + 一条测试。
2. **MEM-6（升级）**：数据可见性永久丢失且已有可复用诊断通道，建议与 `topic_files` 上限诊断一并处理。
3. **MEM-N3**：非原子写是崩溃面最广的稳定性缺口，temp+rename 改动局部。
4. **MEM-N2**：三端语义不一致会产出假审计事件，对齐 rpc 即可。
5. **MEM-N5 / MEM-N6**：卫生面与解析启发式，各自小改但影响注入安全/召回正确。
6. **MEM-N4**：先定夺选择器是否继承沙箱，再决定改代码还是改文档。
7. **MEM-N7 / MEM-N8**：零调用 API 与索引读取/裁剪的健壮性收尾。
8. **第 3/4/5 节**：性能缓存、超帽诊断、`/remember` 冲突与截断提示，可按迭代排入。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：025/180 的设计面（MEMORY.md 索引 + 主题文件、LLM 四阶段 dream、手动/退出/回合末三触发臂及其门链、索引/召回设计常数、可见性事件与黄色 `dreaming...`）均已落地且 spec 场景测试全部可解析；差距集中在「进模型上下文的 stale 提醒 / 目录头等通道未过 033 清洗单源」「三端召回注入失败语义不一致」「选择器沙箱继承待定夺」与「设计常数 2048 无对应物（待核实）」。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| 025 已定决策 | `MEMORY.md` 索引 ≤200 行 / 25KB | 实现 | 一致 | `crates/shadow-memory/src/lib.rs:20-21,446-509` |
| 025 已定决策 | 主题文件 frontmatter + description 单行化 + 空行跳过 | 实现 | 一致 | `crates/shadow-memory/src/lib.rs:97,120-124,199` |
| 025 MEM-6 决定 | `topic_files` 扫描帽 200「仅文档写明」 | 实现且函数文档写明（无诊断面，按决定） | 一致 | `crates/shadow-memory/src/lib.rs:377-411` |
| 025 / 160 | LLM 查询选择召回，每轮 ≤5 主题、扫描上限 200 | 实现 | 一致 | `crates/shadow-core/src/memory/mod.rs:91-94,2288,2723` |
| 160 已定决策 | 注入帽 200 行 / 4KiB / 会话 60KiB（CC 同值） | 实现 | 一致 | `crates/shadow-core/src/memory/mod.rs:78,85,91` |
| 025 修订 | dream 为 LLM 反思代理四阶段（Orient/Gather/Consolidate/Prune） | 实现 | 一致 | `test_dream_four_phases`；`crates/shadow-core/src/memory/mod.rs` |
| 180 已定决策 | dream 三触发臂：手动 `/dream` + 退出臂 + 回合末臂 | 实现（手动 `run_dream_command`、退出臂 `auto_dream_on_exit`、回合末 `dream_arm`） | 一致 | `crates/shadow-cli/src/interactive.rs:1259`；`crates/shadow-cli/src/run.rs:4144`；`crates/shadow-core/src/memory/mod.rs:1928-2040` |
| 180 回合末臂 | 门链：非交互门→开关→时长门→节流门→新会话数门 | 实现且顺序与 spec 一致 | 一致 | `crates/shadow-core/src/memory/mod.rs:1782,1928-2010` |
| 180 已定决策 | `DreamTrigger` wire 词含 `turn_end`，三键默认 4/2/600 | 实现 | 一致 | `crates/shadow-core/src/memory/mod.rs:448-465`；`crates/shadow-config/src/lib.rs:1339-1342` |
| 180 可见性 | `MemorySaved`（saved/improved）横幅 + `MemoryStaleReminder` + TUI 黄色 `dreaming...` | 实现 | 一致 | `crates/shadow-protocol/src/event.rs:584-615`；`crates/shadow-tui/src/render/mod.rs:3104-3110,6663-6667` |
| 033 清洗单源 / MEM-2 | 进模型上下文文本统一过 `sanitize_trusted_content` | stale 提醒用原始 `file_stem`，未清洗即注入下回合头（MEM-N1） | 偏离 | `crates/shadow-core/src/memory/mod.rs:1111-1120`；`crates/shadow-core/src/agent/turn.rs:409-425` |
| 160 / 033 | 目录头与子代理 prompt 的 store 路径经清洗 | 层头 `store.dir().display()` 与 extraction/dream prompt 未清洗绝对路径（MEM-N5） | 偏离 | `crates/shadow-core/src/memory/mod.rs:156,239,438` |
| 160 召回注入 | 注入失败不产生假审计事件 | interactive 失败后仍落盘并 apply `MemoryRecallInjected`；run 仅成功分支、rpc 直接 return（MEM-N2） | 偏离 | `crates/shadow-cli/src/interactive.rs:6891-6917`；`crates/shadow-cli/src/run.rs:3997-4007`；`crates/shadow-cli/src/rpc.rs:850-856` |
| 160 沙箱继承 | 抽取子代理继承父沙箱（store.dir 豁免） | 抽取/dream 已继承；召回选择器 `ToolContext::new` 沙箱为 None（MEM-N4） | 待定夺 | `crates/shadow-core/src/memory/mod.rs:2640`（对照 `:1181`） |
| 160 surfaced 扫描 | 仅认注入体块头 stem 清单区 | 实现但启发式可被正文「`- x` + `---`」伪造（MEM-N6） | 部分实现 | `crates/shadow-core/src/memory/mod.rs:2567-2600` |
| 025 存储 | 记忆=结构化 markdown（未明示原子性） | 索引与主题文件用 `std::fs::write` 原地截断，无 temp+rename/fsync（MEM-N3） | 部分实现 | `crates/shadow-memory/src/lib.rs:308,371` |
| — | 公共 API 无零调用死面 | `memory_layer_truncation_warning` 生产零调用，仅测试引用（MEM-N7） | 死面 | `crates/shadow-core/src/memory/mod.rs:183-184` |
| 任务提示的设计常数 | 「2048」 | 025/160/180 spec、`crates/shadow-memory` 与 `core/memory` 生产段均无 2048 对应常数；索引/召回帽为 200 行 / 25KB / 4KiB / 60KiB | 待核实 | 无（`crates/shadow-memory/src/lib.rs:20-21,411`；`crates/shadow-core/src/memory/mod.rs:78-94`） |

**明确 deferred / excluded（非差距）**

| 项 | 出处 | 性质 |
| --- | --- | --- |
| 向量记忆召回（embedding/语义检索） | 025 禁止做 / PRD §1.3 | 硬约束排除 |
| cron 式夜间调度（CC nightly dream） | 025 排除范围 | 明示排除 |
| dream 反思的增量/断点续跑 | 180 排除范围 | 明示排除 |
| 嵌套子代理运行时 | 025 排除范围 | 明示排除 |
| 渐进装载（首屏 stat + 后台补 facts） | 194 D4 决定 | 明示延后 |
