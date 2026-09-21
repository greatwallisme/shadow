# 审核报告：shadow-instructions

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-20 |
| 审核方式 | 静态审查（逐行读码 + 全仓调用点计数 + spec 023/159/172 与 PRD §8.2 交叉核对；未跑编译/测试） |
| crate 规模 | 1889 LOC（`tests.rs` 768 + `loader.rs` 642 + `lazy.rs` 271 + `tests/discovery.rs` 187 + `lib.rs` 21） |
| 依赖位置 | 依赖 `shadow-frontmatter` + `shadow-protocol`；被 `shadow-core`（eager 前缀 + lazy 通道）与 `shadow-cli`（装配）消费 |
| 合约 | 023（8 场景）+ 159（互斥/上限/escape 修订）+ 172（lazy 通道）+ 173（keep-region 识别） |
| 需求追溯 | REQ-SHADOW-024；PRD §8.2 |
| 审核范围 | 全部源码与测试、crate `CLAUDE.md`、spec 023、生产调用链（`cli/run.rs:2377,2512-2543,2724-2731`、`core/agent/turn.rs:1618-1690`、`core/agent/mod.rs:6163`）、`shadow-protocol::git_repository_root` |

## 结论

这是本次审核里**防御性设计最扎实**的 crate：信任门控、canonicalize 后的包含性检查（文档自身与 `@import` 目标两侧都查）、预读尺寸守卫（读之前拒绝，而不是读完再判）、聚合上限、fence 感知的导入展开、大小写敏感的选择器、跨机器稳定的指纹、lazy 通道的「非逐出」去重与特殊文件守卫——几乎每一条都配了对应测试，且注释里带着历史评审编号（159 review fix / F2 / F3 / F6 / 052 教训）。

问题集中在**一处纸面能力**（`paths` 路径限定：PRD §8.2 与 spec 023 都已定决策，但 `matches_scope` 全仓零调用）与**一处注入块定界符未做中性化**（同族问题在 skills/agents 清单里有 `neutralize_angle_brackets`，这里没有）。另有 5 项低severity问题，其中「空 `topic:` 导致文档互相吞并」是本 crate 唯一能静默丢内容的缺陷。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| IN-1 | **P2** | `paths` 路径限定是纸面字段：解析了、`matches_scope` 零生产消费者，带 `paths:` 的文档照样无条件注入 | `loader.rs:107-135`，PRD §8.2:267，spec 023 已定决策 |
| IN-2 | P2 | 空 `topic:`（`topic:` 或 `topic:   `）让多个文档塌成一条，同级下静默丢文档 | `loader.rs:452-462`，`loader.rs:388-400` |
| IN-3 | P3 | 注入块定界符可被内容伪造（`</workspace.md>`），内容未中性化 | `loader.rs:172-186` |
| IN-4 | P3 | 列表方言第三份：`paths` 只按逗号切分（skills 有空白回退、agents 只逗号） | `loader.rs:459-468` |
| IN-5 | P3 | 被 `@import` 的文件其 frontmatter 原样内联进提示词（未解析、未剥离），文档未说明 | `loader.rs:497-540` |
| IN-6 | P3 | `git_repository_root` 调两次（containment root 与 walk 边界各一次，后者未 canonicalize） | `loader.rs:302-315`，`loader.rs:337-341` |
| IN-7 | P3 | lazy 通道的洗白面（observation）：模型自己写的文件也能触发，被注入内容以 `<system-reminder>` 框架（高于 `<external-data>`）重新进入对话 | `lazy.rs:88-99`，`core/agent/turn.rs:1618` |
| IN-8 | P3 | lazy 通道的信任纪律靠「构造期不装 tracker」承载，`lazy.rs` 自身无 trust 参数 | `cli/run.rs:2724-2731`，`lazy.rs` |

## 详细发现

### IN-1（P2）`paths` 路径限定未接线

PRD §8.2:267：

> **优先级**：`全局 < 项目 < 工作区`（越靠近 cwd 越高）；支持传递性文件包含（`@import`）与**路径范围限定（仅作用于匹配路径的工具调用）**。

spec 023 已定决策同样写着「传递包含：`@import` 引用文件递归展开；路径范围限定仅作用于匹配路径的工具调用」。

实现侧：`parse_frontmatter` 解析 `paths:`（`loader.rs:459-468`）→ 存入 `InstructionDoc.paths` → 暴露 `matches_scope`（`loader.rs:107-135`，语义与 `shadow-skills` 一致）。但：

- `InstructionDoc` 在 crate 外**零引用**（全仓 grep）；
- `.matches_scope(` 全仓 **0** 次调用；
- 生产注入路径 `prefix_inject()`（`cli/run.rs:2377`）遍历 `self.docs`，**不看 `paths`**。

所以一个声明 `paths: [src/**]` 的 AGENTS.md 会被**无条件**注入到每一次会话的系统提示词里——用户按文档写路径限定，得到的是全量注入（比承诺更宽）。这与 `shadow-skills` 的 `active_for`（见 skills 报告 SK-3）是同一族的第二例，说明「解析了但没接线」在本仓库是系统性模式而非孤例。

**建议**：要么接线（在装配前缀时按会话 cwd/工具调用面做一次筛选——注意前缀稳定性：`paths` 筛选会让前缀随工具调用变化，与 005 纪律冲突，所以更可能的设计是「不进快照、由 lazy 通道承载条件注入」），要么把 `paths` 从 PRD/spec 的字段表里摘掉。这一条与 SK-3 应当一并定案，别让两个 crate 继续各自挂着同一个未接线的字段。

### IN-2（P2）空 `topic:` 让文档互相吞并

`parse_frontmatter`（`loader.rs:452-462`）：

```rust
if let Some(value) = line.strip_prefix("topic:") {
    topic = Some(value.trim().to_owned());
}
```

`topic:`（无值）或 `topic:   `（只有空白）→ `Some(String::new())`——**空字符串被当成一个合法 topic**。而 `build_set`（`loader.rs:388-400`）按 topic 去重：

```rust
if let Some(topic) = doc.topic.clone() {
    let winner = by_topic.entry(topic).or_insert_with(|| doc.clone());
    if doc.tier > winner.tier { *winner = doc; }
}
```

于是两个都写了空 `topic:` 的文档（例如同一目录的 `AGENTS.md` 与 `.shadow/AGENTS.md`，或链上两级各一个）会塌成一条，**低优先级那份静默消失**，既不报错也没有诊断。用户看到的是「我的指令文件没生效」而没有任何线索。

对比：`topic: x` 的语义（同 topic 高优先级胜）是有意设计且有测试（`test_instruction_precedence`），问题只在于空值被误当作 topic。**建议**：空值视同未声明（`!value.trim().is_empty()` 才 `Some`），或对空 topic 直接报 `InstructionError`（更符合仓库「typo 必须浮现」的一贯取向）。

### IN-3（P3）注入块定界符可被内容伪造

`prefix_inject`（`loader.rs:172-186`）直接拼接：

```rust
format!("<{}.md from {}>\n", doc.tier, doc.source_path.display())
… doc.content …
format!("</{}.md>\n", doc.tier)
```

`doc.content` 是文件原文（经 `@import` 展开），**未做任何中性化**——而 skills/agents 清单渲染都过 `neutralize_angle_brackets`（`core/prompt/mod.rs:353-355,386-388`），sanitize 的 `boundary.rs` 更做了「前缀自由编码」以防伪造真实产物。这里一个 AGENTS.md 正文里的 `</workspace.md>` 就能提前闭合自己的块（其后内容在模型看来落到了块外）。

影响面有限：指令文件是受信任门控的内容（未受信项目零读取），所以这是「自己伪造自己」而非越权。但同一份文件里若含从外部粘来的片段（比如把网页内容贴进 AGENTS.md），伪造面就实际存在。**建议**：对内容里出现的定界符做转义（或把定界符拼写改成内容不可能偶然产生的形态），与 sanitize 的边界纪律对齐。

### IN-4（P3）列表方言第三份

`paths` 的解析（`loader.rs:459-468`）只按逗号切分：`paths: [src lib]` → 单条目 `"src lib"` → 永不匹配任何路径（与 agents 的 `tools: [read write]` 同一失效形态，见 agents 报告 AG-3）；而 `shadow-skills::parse_list` 在没有逗号时会回退到空白切分（`skills/skill.rs:203-228`）。同一份「方括号列表」frontmatter 方言现在有三个消费者、两套语义（skills 空白+逗号 / agents 逗号 / instructions 逗号）。

**建议**：与 skills/agents 的报告合并处理——抽一个共享列表解析器（放 `shadow-frontmatter` 或 `shadow-protocol`），三处共用，并让无法解析的条目产生诊断。

### IN-5（P3）导入文件的 frontmatter 原样内联

`expand_imports`（`loader.rs:497-540`）对导入目标只做「按行拼接」，**不解析其 frontmatter**。因此被导入文件的 `---\ntopic: x\npaths: [...]\n---` 块会作为正文文本进入系统提示词（既不是有效指令，也不是被剥离的元数据）。`load_doc` 只对根文档调 `parse_frontmatter`。文档未说明这一行为。**建议**：要么对导入文件也剥离/解析 frontmatter，要么在模块文档里写明「导入内容按原文内联，含其 frontmatter」。

### IN-6（P3）root 计算重复

`discover`（`loader.rs:302-315`）先算 `project_root`（canonicalize 后用于包含性检查），`collect_project`（`loader.rs:337-341`）又调一次 `git_repository_root(&self.cwd).unwrap_or_else(filesystem_root)` 作为 walk 边界，且这次**未 canonicalize**。两次调用在正常情况下一致（`git_repository_root` 是纯词法探测，见 `protocol/gitprobe.rs:22-42`），但属于可避免的重复与潜在不一致（两次之间 `.git` 出现/消失会让 containment root 与 walk root 分属不同树）。建议把已算出的 root 传参下去。

### IN-7（P3，observation）lazy 通道的洗白面

触发条件是「`read` 工具成功读取了 cwd **严格**子目录下的文件」（`lazy.rs:88-99` 的 `should_trigger`，调用方 canonicalize 后传入），随后该文件所在目录链上的 `AGENTS.md`/`CLAUDE.md` 以 `<system-reminder>` 消息追加到对话尾部。注意**触发文件可以是模型自己刚写下的**（`write` 一个新目录下的文件 → `read` 同目录另一文件 → 该目录的 AGENTS.md 被注入），而被注入的 AGENTS.md 也可能正是模型自己写的内容，或它从外部内容派生后落盘的内容。

于是存在一条框架升级链：外部内容（033 会把它包成 `<external-data>` 数据块）→ 模型落盘 → `read` 触发 → 以 `<system-reminder>`（**高于**数据块的可信框架）重新进入对话。与 memory 报告的 MEM-2 同族（外部→持久化→高信任面）。

影响有限（受信项目内，且需要模型主动写盘+读盘），但这是设计上的既有面，规格里没有讨论。**建议**：在 172 的 spec 里记一笔取舍；若想收紧，可对「本回合内被 `write`/`edit` 过的目录」跳过 lazy 注入（一行判定，成本极低）。

### IN-8（P3）lazy 通道的信任纪律靠外部承载

`CLAUDE.md` 写「项目未受信（`projectTrust`）前不读取项目 instructions——lazy 通道零读取零注入，**绝对规则**」。实现上这条由 CLI 侧保证：只在 `trusted` 时 `enable_lazy_instructions(Arc::new(Mutex::new(LazyTracker::default())))`（`cli/run.rs:2724-2731`），未受信项目根本不装 tracker。这是「零成本」的正确形态（没有 tracker 就没有读），但 `lazy.rs` 自身没有 trust 参数，`should_trigger` 只判路径——如果将来有第二个入口无条件装上 tracker，绝对规则就破了。**建议**：加一条结构守卫（例如断言 `enable_lazy_instructions` 的调用点全部在 `if trusted` 块内，仓库里已有同类文本守卫的先例），或让 `LazyTracker` 构造时带上 trust 标记。

## 通过的检查项

- **红线核对**：无 SQLite/向量检索/Responses API；无 `unwrap()`/`todo!()`/`unimplemented!()`（生产段零 `unwrap`，`unwrap_or_else`/`unwrap_or` 都是容错语义）；无 `unsafe`；无 `#![allow]`；未放宽 lint。
- **信任门控（绝对规则）**：`discover` 里项目链仅在 `self.trusted` 时收集（`loader.rs:305-312`），未受信项目零读取；全局目录按设计不受项目信任门控（操作者自有域），`without_global` 提供「无全局目录」的诚实形态且注释说明**绝不回退 CWD 相对路径**（159 的冒充缺陷）；有 `test_untrusted_project_not_loaded` / `test_without_global_discovery_skips_only_global` 覆盖。
- **包含性检查（两侧都做）**：文档自身（`load_doc` 的 `DocEscape`，非 Global tier）与 `@import` 目标（`ImportEscape`）都在 **canonicalize 之后**做 `starts_with(root)`，所以 `..` 与 symlink 都无法越界；有 `test_import_escape_rejected` 与 `test_symlinked_doc_escape_rejected`。Global tier 豁免有明确理由（dotfile 风格链接合法，写入全局目录本身已意味着本地代码执行）。
- **尺寸守卫（读之前拒绝）**：`load_doc` 与 `expand_imports` 都先看 `metadata().len()` 再决定是否读取——注释点明「rejection happens before the allocation」；展开后还有一次权威检查；链级聚合上限在**优先级解析之后**检查（注释解释为何不能提前：要约束真正进提示词的部分）。三条都有测试（`test_oversized_instruction_doc_rejected`、`test_raw_oversize_rejected_before_read`、`test_chain_aggregate_cap_rejected`）。
- **`@import` 展开**：fence 感知（``` 与 ~~~ 都识别，`test_import_inside_code_block_not_expanded`）、深度上限、canonicalize 后的环检测（`./a.md` 与 `a.md` 视为同一环，注释说明了理由）、缺失引用报 `MissingImport` 而非静默跳过（对齐 spec 禁止做「不展开不存在的 `@import` 引用而不报错」）、有 `test_at_import_transitive` / `test_missing_import_errors`。
- **选择器的大小写纪律**：`exact_named_file` 用 `read_dir` 的**字节名**精确匹配（而非 `exists()`），所以大小写不敏感 FS（macOS APFS / Windows NTFS）上的 `agents.md` 不会应答 `AGENTS.md` 探测；有 `test_lowercase_sibling_never_matches_selector`。这是跨平台同源纪律的一个好样板。
- **159 互斥语义**：同目录并存时只取 `AGENTS.md`（`directory_docs`），`.shadow/AGENTS.md` 独立收集；eager 与 lazy **共用同一个选择器**（`pub(crate) directory_docs`），注释点明「the two layers can never disagree」；有 `test_agents_md_supersedes_sibling_claude_md`、lazy 侧 `test_lazy_same_dir_agents_md_preferred`。
- **指纹的跨机器稳定性**：只哈希 tier 标签 + **文件基名** + 内容，不哈希绝对路径（注释说明平台分隔符与绝对前缀会让同一逻辑 checkout 在不同机器上哈希不同）；有 `test_fingerprint_stable_across_checkout_locations`。`fnv1a` 走 `shadow_protocol` 单源。
- **注入顺序**：tier 升序 + 同 tier 内按路径深度升序（stable sort），所以「越靠近 cwd 的文档越靠后、显著性越高」，与 spec 159 的注入顺序一致；`test_hierarchical_discovery` / `test_instruction_precedence` / `test_stable_prefix_injection` 覆盖。
- **lazy 通道（172）**：非逐出去重集（注释写明「an evicting dedup re-injects duplicates, the CC regression」）、compaction 后清空（`clear_injected`）、resume 时从持久化事件重新播种（`seed_injected`，review fix F3）、每回合聚合上限、非普通文件守卫（FIFO 会让收集读挂死——052 教训）、跳过诊断经 `take_denials` 在生产被消费（`core/agent/turn.rs:1654`）并变成 `LazyInstructionSkipped` 事件。测试覆盖齐全（`test_non_regular_file_skipped`、`test_chain_aggregate_cap_bounds_one_turn`、`test_dotslash_and_dots_trigger_paths_normalize_to_one_dedup_key`、`test_chain_levels_above_cwd_contribute_nothing`、`test_seed_injected_restores_dedup_set` 等）。
- **`should_trigger` 的严格子目录判定**：`resolved.starts_with(cwd) && parent != cwd`，把 cwd 本身及其以上留给 eager 链（避免双通道重复注入），有 `test_should_trigger_strict_subdirectory_only`。
- **spec 过滤名**：023 的 8 个场景过滤名全部可解析（含跨 crate 的集成测试）。

## 建议优先级

1. **IN-1**：纸面能力，且与 skills 的 SK-3 同源——建议两处一并定案（接线还是摘字段），别留下两个「文档承诺、代码不生效」的路径限定。
2. **IN-2**：本 crate 唯一能静默丢内容的缺陷，修法一行（空值不视为 topic）。
3. **IN-3**：与 sanitize SN-3 同族的定界符伪造面，建议用同一套「内容里的定界符必须转义」纪律解决。
4. **IN-4**：与 skills/agents 合并成一个共享列表解析器。
5. IN-5 / IN-6 / IN-7 / IN-8：文档与守卫收尾，成本低。
