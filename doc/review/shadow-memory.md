# 审核报告：shadow-memory

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-20 |
| 审核方式 | 静态审查（逐行读码 + 全仓调用点/格式串交叉核对 + spec 025/103/109/160/180 比对；未跑编译/测试） |
| crate 规模 | 1005 LOC（`lib.rs` 404 + `tests.rs` 601） |
| 依赖位置 | 仅依赖 `shadow-frontmatter`；被 `shadow-core`（memory 模块）、`shadow-cli`（`/remember`、装配）、`shadow-server` 消费 |
| 合约 | 025（11 场景）+ 103（名字消毒）+ 109（索引坐标单源）+ 160/180（召回与读时截断） |
| 需求追溯 | REQ-SHADOW-014；PRD §8.5 |
| 审核范围 | 全部源码与测试、crate `CLAUDE.md`、spec 025/109、生产调用链（`cli/interactive.rs:1031-1110`、`cli/run.rs:2405-2535`、`core/memory/mod.rs` 全文） |

## 结论

**存储层的核心纪律执行得好**：名字消毒单源（103）、路径拼接前校验、frontmatter 单源、读写双帽（写时硬背板 + 读时可见 WARNING）、多字节安全的字节截断、`.consolidate-lock`、以及**信任门控**（未受信项目零读零写零注入，`open_memory_store_in` 是唯一解析点且有测试）——PRD §1.3 的「无向量、无语义检索」在依赖与代码上都是真的（还有 `test_no_vector_dependency` 与死面删除守卫钉着）。

问题集中在两处：**109 的「索引行格式单源」已被跨 crate 绕过**（第二处格式串在 `shadow-core`，守卫扫不到），以及**记忆通道完全绕开了 033 的清洗与中性化纪律**——而记忆是唯一一条「外部内容 → 跨会话持久 → 系统提示词」的洗白通道。另外 `description` 是一个格式上无法表达的字段却没有校验，触发链的终点是**静默删文件**。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| MEM-1 | **P2** | 109 单源被绕过：`dream_settle` 手写第二处索引行格式串，`index_line` 私有不可调用，守卫只扫本 crate | `core/memory/mod.rs:529-535`，`shadow-memory/src/lib.rs:150` |
| MEM-2 | **P2** | 记忆通道无 033 清洗/中性化：索引原样进系统提示词，跨会话持久 = 洗白通道 | `core/memory/mod.rs:117-140`，`lib.rs` 全文 |
| MEM-3 | **P2** | 多行 `description` 无校验 → 索引伪造 + 主题文件被判 malformed → `dream_settle` 静默删除该文件 | `lib.rs:83-92,158-186`，`core/memory/mod.rs:495-498` |
| MEM-4 | **P2** | 「严格解析 + 破坏性恢复」的组合：一个空行就让用户手写的主题文件被删 | `lib.rs:103-125`，`core/memory/mod.rs:493-499` |
| MEM-5 | P3 | 写时裁剪静默丢最旧索引行（读时截断反而有 WARNING），被丢的记忆永久不可达 | `lib.rs:236-258` |
| MEM-6 | P3 | `topic_files` 静默截断到 200 个文件，无诊断 | `lib.rs:260-281` |
| MEM-7 | P3 | `truncate_index("")` 报 `line_count = 1` | `lib.rs:300-303` |
| MEM-8 | P3 | `dream_settle` 里 `safe_topic_name(...).unwrap_or_default()` 的静默空名回退 | `core/memory/mod.rs:531` |

## 详细发现

### MEM-1（P2）109 的索引行格式单源已被跨 crate 绕过

`lib.rs:150` 的私有函数与其文档：

```rust
/// Builds a topic index line from a VALIDATED name and description (contract
/// 109): the single format source shared by `append` and the dream settle,
/// so the line format and the dedup key (`({name}.md)`) can never drift apart.
fn index_line(name: &str, description: &str) -> String {
    format!("- [{name}]({name}.md) — {description}")
}
```

三个事实：

1. **它是私有的**（`fn`，非 `pub`）——`shadow-core` 拿不到，而 109 定的第二个写者已经换了人：`DreamPass::run_phases` 随 180 退役，现在的第二写者是 `core::memory::dream_settle`；
2. `dream_settle` 于是**内联手写了同一格式**（`core/memory/mod.rs:529-535`）：
   ```rust
   format!("- [{name}]({name}.md) — {}", entry.description)
   ```
   我逐字符核对过：当前两处输出**完全一致**（所以现在没有活的漂移），但这正是 109 想根治的形态——两处独立格式串，任一处改动即静默分叉；
3. `dream_settle` 自己的文档注释（`core/memory/mod.rs:466`）还写着「then the index rebuilt from the surviving entries (**`index_line` single source**) under the write-time caps」——**注释声称用单源，代码没用**。

守卫为什么没拦住：`shadow-memory/src/tests.rs:391` 的 `test_index_line_single_source` 只读 `include_str!("lib.rs")` 的生产段——**扫描范围限于本 crate**；而且它的断言「append 与 run_phases 均调用之」在 180 退役 DreamPass 后已失去对象。core 侧唯一的索引守卫 `test_index_lines_point_to_readable_files`（`core/memory/tests.rs:490`）只验证「链接目标文件存在」，格式漂移检测不到。

**影响**：109 的「坐标分叉」缺陷（索引行格式与去重键不一致 → 同名重复行混存）会以新形态回归——`append` 的去重搜索是 `contains("({name}.md)")`，它对格式变化**部分免疫**，所以漂移后不会报错，而是产生两种形态的行混存。

**建议**：把 `index_line` 提为 `pub`（或提供 `MemoryStore::rebuild_index(entries: &[MemoryEntry])`，让 core 不碰格式串），并把 `test_index_line_single_source` 的扫描面扩到 `shadow-core/src/memory/**`（跨 crate 断言「不存在第二处 `- [` + `](` + `.md) —` 格式串」）。

### MEM-2（P2）记忆通道绕开 033 的清洗与中性化，且是跨会话持久通道

`memory_layer_with_truncation`（`core/memory/mod.rs:117-140`）把 `MEMORY.md` 的行**原样**拼进 `<memory>` 层：

```rust
let truncation = shadow_memory::truncate_index(&index.join("\n"));
layer.push_str(&truncation.content);
```

对照仓库其它两个清单渲染点，两者都对内容做了**中性化**：

- skills 清单：`neutralize_angle_brackets(name/description)`（`core/prompt/mod.rs:353-355`）；
- agents 清单：同样（`core/prompt/mod.rs:386-388`）。

memory 层没有。而记忆内容的两条写入路径都不清洗：

- `MemoryStore::append` 直接 `to_markdown` 写盘，`description` / `body` 无 `strip_invisible`、无角度括号处理；
- 更关键的是，系统提示词的 literacy 段**指示模型自己写主题文件与索引行**（`core/prompt/texts.rs:138-143`：「write the topic file … then add ONE index line to `MEMORY.md`」）——也就是说索引行是模型自由撰写的文本。

因此存在一条完整链路：**外部内容（网页/文件/MCP 结果，033 已把它包成数据块）→ 提取 fork 把它写成记忆 → 下个会话该文本作为 `<memory>` 层进入系统提示词，且带系统级信任**。数据边界的「这只是一段数据」语义在跨越会话时消失了。典型载荷：描述里的 `</memory>` / `<available_skills>` 伪造结构、不可见字符（U+2066..U+2069 之类，见 sanitize 报告 SN-4）夹带指令、多行描述伪造额外索引条目（见 MEM-3）。

**建议**：在层渲染处（而非只在一处写入处）做一次 `strip_invisible` + 角度括号中性化，成本一次线性扫描；或者在 `append` 与 `dream_settle` 的写路径上统一过 `sanitize_for_model_context` 的清洗段（不要包裹，记忆不该是「外部数据块」）。这条与 033 的边界声明需要一起定：记忆属于「内部内容」，但它由外部内容派生，规格里目前没有覆盖这个跨越。

### MEM-3（P2）多行 `description`：索引伪造 → 解析失败 → 文件被删

`description` 在 `to_markdown` 里被原样插值（`lib.rs:83-92`）：

```rust
format!("---\nname: {}\ndescription: {}\ntype: {}\n---\n{}", ...)
```

而 `from_markdown`（`lib.rs:103-125`）**要求 frontmatter 每一行都含 `:`**，否则 `MalformedLine`。于是描述里只要有一个换行：

1. 索引行（`index_line`）里出现第二个「看起来像条目」的行 → 模型看到的索引被污染；
2. 主题文件写出来即**无法被自己的 reader 解析**；
3. `dream_settle` 对解析失败文件的处置是 **删除**（`core/memory/mod.rs:493-499`）：
   ```rust
   let Ok(parsed) = shadow_memory::MemoryEntry::from_markdown(content) else {
       let _ = std::fs::remove_file(path);   // 「A malformed file is never legal store content」
       continue;
   };
   ```
   → 一条合法的用户记忆被静默抹掉，索引行在重建时一并消失。

可达性核对（避免夸大）：`/remember` 生产路径**安全**——它取 `trimmed.lines().next()` 并 `take(80)`（`cli/interactive.rs:1054-1058`），描述里不可能有换行。风险来自另外两条：

- `MemoryStore::append` 的公开 API：文档没说「description 必须单行」，字段类型是 `String`，任何调用方传多行都合法（当前生产只有 `/remember` 一处，属**潜在**）；
- **模型按 literacy 段自己写文件**：这是设计上的主路径（不是 `append`），模型写 frontmatter 时把描述换行/多行（比如「one-line hook」被理解为可以折行）完全可能，而结果不是报错而是**下次 dream 时文件消失**。

**建议**：`MemoryEntry::to_markdown` 或 `append` 对 `description` 做单行化（折叠换行 → 空格）并在文档里写死「单行」；`dream_settle` 的处置从「删除」改为「跳过 + 诊断」（见 MEM-4）。

### MEM-4（P2）严格解析 + 破坏性恢复的组合

`from_markdown` 的注释（`lib.rs:109-113`）解释了严格性：

> Malformed lines (no `key: value` colon) error instead of being skipped: a user's typo must surface, not silently drop the field.

意图正确，但**唯一的消费者把「浮现」实现成了「删文件」**。两点放大风险：

1. `from_markdown` **不跳过空行**（`for line in frontmatter.lines()` 无 `is_empty` 分支），而 skills / agents 的同族解析器都跳过空行（`skills/skill.rs:163-166`、`agents/agent.rs:132-135`）。用户手写 frontmatter 时字段间留一个空行 → `MalformedLine` → 文件被删。三处消费者的空行语义不一致本身也是缺陷（同一份 frontmatter 方言，三种行为）。
2. 删除是**静默**的：没有诊断进任何 warning 面，用户只会发现记忆「不见了」。

**建议**：空行与其它三处对齐（跳过）；`dream_settle` 对解析失败改为「保留文件 + 上报诊断」（比如收集成 warnings 返回，或写进一个 `.memory-errors` 面），把「不合法」与「该删除」分开——「部分写入的垃圾文件」与「用户手写的语法小错」需要不同的处置。

### MEM-5（P3）写时裁剪静默，读时截断可见——两条路径的可观测性不对称

`write_index_capped`（`lib.rs:236-258`）在超帽时**丢弃最旧的行**（注释说明「its topic file stays on disk」），无任何诊断或事件；而 `truncate_index`（读时）会产出 model-visible 的 WARNING（`IndexTruncation::warning`，设计得不错）。于是：

- 经 `append` 写入的第 201 条记忆：索引行被挤掉，主题文件还在但**召回永远看不到它**（召回靠索引），用户与模型都没有任何提示；
- 180 引入读时截断是为了让「帽触发」可见，但写时裁剪这条更早、更隐蔽的丢失路径没被覆盖。

**建议**：写时裁剪也产出诊断（返回被裁剪的行数，或发一条会话事件/时间线提示），与读时 WARNING 形成一致的可见性环。

### MEM-6（P3）`topic_files` 静默截断到 200

`SCAN_MAX_FILES = 200` 是 spec 定的（召回扫描上限），但截断是静默的：`files.truncate(SCAN_MAX_FILES)`。与索引帽一致（200 行）所以影响有限，但一旦索引行被手工删减而主题文件很多，扫描上限会静默吞掉后面的文件。建议与 MEM-5 一起纳入诊断面。

### MEM-7（P3）空索引的行数报错

`truncate_index("")` → `trimmed = ""` → `"".split('\n')` 产出 `[""]` → `line_count = 1`。`content` 仍为空串（无行为影响），但 `line_count` 这个对外字段在空输入时报 1。`memory_layer_with_truncation` 在 `index.is_empty()` 时提前返回，所以生产看不到；属 API 精度问题。

### MEM-8（P3）静默空名回退

`core/memory/mod.rs:531`：

```rust
let name = shadow_memory::safe_topic_name(&entry.name).unwrap_or_default();
```

若 `safe_topic_name` 返回 `None`，`name` 变成 `""`，索引行成 `- [](.md) — …`。当前不可达（同一函数的前半段已经用 `safe_topic_name` + `name != file_stem` 校验过每个 entry），但 `unwrap_or_default()` 是「静默降级到空」的形状，与 103 的「拒绝而不改写」纪律相反。建议改成 `expect("validated above")` 或重构掉这次重复校验（entry 里直接存 sanitized 名）。

## 通过的检查项

- **红线核对**：无向量 / embedding / 语义检索（`Cargo.toml` 仅 `shadow-frontmatter` + `thiserror`；`test_no_vector_dependency` 守卫；`grep_recall` / `DreamPass` 死面有结构守卫钉死「不得复活」）；无 SQLite；无 `unwrap()`/`todo!()`/`unimplemented!()`（`lib.rs` 生产段零 `unwrap`，`read_index` 用 `unwrap_or_default` 属容错语义且有注释）；无 `unsafe`；无 `#![allow]`；未放宽 lint。
- **信任门控（最关键的一条）**：记忆随项目走（`<project_root>/.shadow/memory/`）意味着索引是**项目内容**——`open_memory_store_in`（`cli/run.rs:2444-2460`）对未受信项目返回 `None`：零读、零索引注入、零提取写入；且注释点明这是「唯一解析点，任何入口都无法绕过」；有 `test_untrusted_project_memory_store_not_opened` / `test_trusted_project_memory_store_opens_in_project` 双向覆盖。这条挡掉了「不受信仓库预置 MEMORY.md 注入系统提示词」这个最危险的形态。
- **名字消毒单源（103）**：`safe_topic_name` 是唯一消毒点，`append` 在 join 路径**之前**校验、拒绝而非改写；`dream_settle` 对「名字合法但与文件名不一致」同样拒绝并删除（明确的拒绝语义）；有 `test_memory_name_rejects_path_traversal` / `test_memory_legal_name_passthrough` / `test_memory_sanitize_single_source` 结构守卫。
- **frontmatter 单源**：`from_markdown` 走 `shadow_frontmatter::split`，未旁路；`core::memory::manifest` 也走同一单源。
- **读时双帽截断**：先按行截（自然边界）再按字节截，且**字节截断前回退到 UTF-8 字符边界**（注释说明 CJK 场景，`test_truncate_index_multibyte_safe` 覆盖）——这是易错点的正确处理；`was_byte_truncated` 用**原始**字节数判定（注释说明为何不用截断后的大小），逻辑正确。
- **validate-before-write（103/118）**：`dream_settle` 先把所有 entry 校验、再重建索引；`baseline` 快照在反思 pass 之前取（180 修订，修掉了「added 恒为 0」的缺陷），注释把理由写清了。
- **锁语义**：`.consolidate-lock` 独占创建 + 1h 陈旧锁可破（`test_consolidate_lock`）。
- **`/remember` 的 CJK 退化处理**：`remember_slug` 对「无可投影词」（纯 CJK）回退到 `manual-<N>` 独立文件，注释说明旧行为会「静默销毁更早的 CJK 记忆」——这是一个已被修掉的真实数据丢失缺陷，修法与注释都留痕了。
- **spec 过滤名**：025 的 11 个场景、109 的 3 个场景过滤名全部能解析到实现中的测试，无悬空。

## 建议优先级

1. **MEM-1**：109 是「单源」类合约的样板，现在样板自己破了；修法很小（提 `pub` + 扩守卫扫描面），但拖久了格式真的会分叉。
2. **MEM-2 / MEM-3 / MEM-4**：三条都与「记忆通道的输入卫生」有关，建议一次性定案——在层渲染或写路径上加清洗与中性化（MEM-2）、把 description 单行化（MEM-3）、把 malformed 的处置从删除改为跳过 + 诊断（MEM-4，同时把空行语义与 skills/agents 对齐）。
3. **MEM-5 / MEM-6**：把写时裁剪与扫描上限纳入可见性环，与 180 的读时 WARNING 一致。
4. MEM-7 / MEM-8：收尾。
