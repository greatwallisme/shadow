# 审核报告：shadow-core / prompt 面（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码/资产 + 旧 finding 逐条复核 + 跨 crate 装配/消费点核对；未跑 cargo） |
| 规模 | 生产约 1094 行（`mod.rs` 1-575 / `environment.rs` 1-296 / `texts.rs` 1-223）+ `assets/*.md` 七份 486 行；含测试共 3418 行 |
| 参照合约 | 158（主合约）+ 005/020/023/026/027/033/159/160/164/171/172/180/186/187/189/199/206/207/232 |
| 需求追溯 | REQ-SHADOW-001/002/015；PRD §7.1（缓存前缀第一法则）；specs/shadow-158-m4-default-system-prompt-baseline.spec.md 场景表 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁（test/clippy/lifecycle）；未审 `src/tooling`、`src/memory`、`src/subagent` 本体（仅核对其与 prompt 面的接口）；未用真实 MCP 服务器端到端复现 |

## 0. 结论摘要

旧报告 13 条 finding（PR-1 ~ PR-13）在 206/207 minimal、PR-1 咽喉点卫生、PR-3 本地日期快照、PR-2 清单单行化+50 行帽、PR-6 空注册表诊断、PR-13.6 措辞归真等修复后，**12 条已修复，1 条部分修复**（PR-13.3：空 cwd 尾行仍无条件拼接，`mod.rs:319-321`；生产调用点均传非空 lossy cwd，属潜在形态）。主干健康：`compose_system_prompt` 仍是唯一纯拼接单源，层序固定、标记对唯一、内容层过 033 咽喉点卫生、`{{TOOLS}}` 单行化+尖括号中和+50 行帽、日期/环境块/工具提示随 `SessionPromptContext` 会话冻结、SDK 面与子代理面均经同一 composer。

本轮**新发现 8 条**，其中 1 条 P2、1 条 P3、6 条 P4。最值得处理的是 **NF-1**：`first_sentence` 对**未截断的原始 `description`** 逐终结符调用 O(char_idx) 的 `char_end`，外部 MCP server 的 `tools/list` 单条描述上限达 16 MiB（`shadow_protocol::http::MAX_BODY_BYTES`），构造一条百万级 `.` 且无从终结的描述可在装配期把 `render_tool_listing` 拖入 O(n²) 停顿（可达的可用性缺陷）。其次是 **NF-2**：咽喉点对内容层**全部** ASCII 尖括号中和，会把 AGENTS.md/配置指令里的 `Vec<T>`、JSX、HTML 片段渲染成全角，损害阅读（合约既定行为，需 spec 层定夺收敛范围）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| NF-1（新） | **P2** | `first_sentence`→`char_end` 对未截断原始描述 O(n²)，恶意/超长 MCP 描述可在装配期停顿 | `prompt/mod.rs:183`、`:335-378`、`:359`、`:381-384` |
| NF-2（新） | P3 | 咽喉点中和全部 ASCII 尖括号，AGENTS.md/指令中的代码片段被渲染成全角 | `prompt/mod.rs:287`；`shadow-sanitize/src/boundary.rs:132-135` |
| PR-13.3（旧） | P4 | 空 cwd 仍渲染 `Current working directory: ` 尾行（无条件拼接） | `prompt/mod.rs:319-321` |
| NF-3（新） | P4 | 空 `description` 的工具渲染成 `- name: `（缺 agents 面同款空描述分支） | `prompt/mod.rs:187-191` |
| NF-4（新） | P4 | 环境块/尾行 cwd 原样拼接，未做控制字符（换行/尖括号）归一 | `prompt/mod.rs:318-324`；`environment.rs:91-94` |
| NF-5（新） | P4 | 探测子进程 `which`/`where` 无超时，探针挂起会卡住装配 | `environment.rs:177-184` |
| NF-6（新） | P4 | `texts.rs` 文档称资产为"两份 full markdown prompt"且均有字节等价守卫，与实际七份/三份守卫不符 | `texts.rs:1-18`、`:61`、`:79-83` |
| NF-7（新） | P4 | agents 清单复用 `MAX_SKILL_LISTING_LINES`（skill 命名），tools 另有同值常量 `MAX_TOOL_LISTING_LINES` | `prompt/mod.rs:76`、`:82`、`:533`、`:551` |
| NF-8（新） | P4 | "禁裸 set_system_prompt"结构守卫只扫 shadow-core/shadow-cli，漏第四个装配面 shadow-sdk | `shadow-cli/src/run.rs:8350`、`:8357` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| PR-1 | 组合器/生产者不做边界中性化，层内容可伪造标记 | **已修复** | `prompt/mod.rs:287` 每个内容层过 `sanitize_trusted_content`；守卫 `prompt/mod.rs:960`（标记对唯一 + `<system-reminder>` 不可伪造）；`shadow-sanitize/src/boundary.rs:163-165` |
| PR-2 | `{{TOOLS}}` 清单注入外部 metadata（换行/尖括号/任意文本） | **已修复** | `prompt/mod.rs:183-191` 首句→sanitize→collapse→truncate，行帽 `:182`/`:199-204`；工具名校验 `shadow-mcp/src/tool.rs:266`、`shadow-core/src/tools/mod.rs:1346`；守卫 `prompt/mod.rs:1583`、`:1609` |
| PR-3 | 日期为 UTC 且不在快照内 | **已修复** | `environment.rs:214-226` `assembly_local_date`+`SessionPromptContext.date`；冻结 `agent/mod.rs:1003-1028`；子代理共享槽 `subagent/mod.rs:2406`；守卫 `prompt/mod.rs:1026` |
| PR-4 | agents 截断提示复用 skills 文案 | **已修复** | `texts.rs:175` `AGENTS_LISTING_TRUNCATION_NOTE`；`prompt/mod.rs:538-543`；守卫 `:1344` |
| PR-5 | 内建 general-purpose 描述为空 → `- general-purpose: ` | **已修复** | 渲染器空描述分支 `prompt/mod.rs:534-540`；内建描述 `subagent/mod.rs:2079-2096`；守卫 `:1360` |
| PR-6 | 空工具表：SDK panic 文案指错面；子代理静默无系统提示词 | **已修复** | SDK 文案 `shadow-sdk/src/harness.rs:226`；子代理空注册表 Err/告警 `subagent/mod.rs:1095-1107`；SDK 守卫 `shadow-sdk/tests/sdk.rs:1059` |
| PR-7 | 模块文档缺 `<available_agents>`、入口只写三处 | **已修复** | `prompt/mod.rs:5-8`（第四装配面）、`:14-31`（含 `<available_agents>`） |
| PR-8 | baseline Capabilities 手写工具枚举漂移 | **已修复** | `assets/baseline.md:9` 去枚举；守卫 `prompt/mod.rs:686` |
| PR-9 | CJK 守卫逐行重置 `in_string`，多行字面量续行漏扫 | **已修复** | `texts.rs:297` 起字符级状态机；守卫 `texts.rs:536` |
| PR-10 | `SELECT_MEMORIES_SYSTEM_PROMPT` 仍内联于 memory，与单源声明不符 | **已修复** | `texts.rs:208`（+`:220` 请求模板）；守卫 `texts.rs:591` |
| PR-11 | `render_tool_listing` 用 `zip` 静默截断且为 `pub` 死面 | **已修复** | 单切片签名+私有 `prompt/mod.rs:180`；结构守卫 `interactive.rs:17898`（`prompt::PromptLayers {` 恰一处） |
| PR-12 | Minimal 白付环境探针成本 | **已修复** | `run.rs:3037-3065` 剖面先判、Minimal 只取 cwd+冻结日期；结构守卫 `run.rs:11736` |
| PR-13 | 五条卫生 + 一条文档错配 | **部分修复** | 13.1 层尾归一 `mod.rs:288`；13.2 去 `Default` `mod.rs:120-123` + 守卫 `:1631`；13.4 列表模式 `mod.rs:345-353` + 守卫 `:1319`；13.5 七资产守卫 `mod.rs:713`；13.6 措辞 `boundary.rs:132-135`——**13.3 仍存在**（见下） |

说明：PR-2 的另一半"wire 的 `tools[].description` 不动"仍成立（合约定夺），故不做 finding。

## 2. 本轮新发现

### NF-1（P2）`first_sentence` × `char_end` 对外部长描述是 O(n²)，装配期可被拖停

- **位置**：`prompt/mod.rs:183`（对原始 `description` 调用）、`:335-378`（`first_sentence`）、`:359`（每个限定终结符调用 `char_end`）、`:381-384`（`char_end` 用 `text.chars().take(char_idx)` 前缀求和）。
- **详细分析**：`render_tool_listing` 在 sanitize **之前**、截断 **之前**，对注册表的**完整原始 `description`** 调 `first_sentence`；循环对每个未被列表模式跳过的 `.`/`!`/`?` 先算 `char_end(trimmed, idx, ch)`（O(idx)），再判断是否终结。若描述由大量"句点后接小写/非空白"（如 `a.a.a.…` 或长逗号串）构成，则没有任何终结符命中，全部 terminator 都触发一次 O(idx) 前缀求和 → 总代价 O(n²)。数据源可达：MCP 工具定义面 `shadow-mcp/src/tool.rs:74-96` 直接把 server `tools/list` 的 `description` 搬进 `ToolDefinition`，注册面只校验**名字**（`tool.rs:266`），描述长度不受 `is_valid_extension_tool_name` 约束，单行/单响应上限仅 `shadow_protocol::http::MAX_BODY_BYTES = 16 MiB`（`shadow-protocol/src/http.rs:27`，经 `shadow-mcp/src/transport.rs:32` 复用）。16 MiB 描述（约 8M 个 `.`）在 `1.25e7 × 8e6` 量级字符操作，装配/`rebuild_prompt_for_late_toolset` 可在一条 server 描述上停顿数分钟，且对每个超长工具各付一次。这不是"排序/分配慢"，而是可被外部内容触发的二次复杂度。
- **建议修法**：把 `first_sentence` 的字节边界改为**一次遍历内增量维护** byte offset（`for (byte_idx, ch) in text.char_indices()`），`char_end` 退化为 `byte_idx + ch.len_utf8()`；或在进入 `first_sentence` 前先对**原始描述**做长度上限（如 `TOOL_USAGE_MAX_CHARS` 的若干倍）预截断，并在需要保留省略号语义时由 `truncate_chars` 统一补齐。两种都保持输出字节不变（对正常长度描述），复杂度降为 O(n)。

### NF-2（P3）咽喉点中和全部 ASCII 尖括号，可信指令/AGENTS.md 中的代码片段被改写

- **位置**：`prompt/mod.rs:287`；`shadow-sanitize/src/boundary.rs:132-135`（`neutralize_angle_brackets` 替换**每个** `<` `>`）。
- **详细分析**：PR-1 修复把五个内容层（含 `user_instructions` 与 `project_context`）全部过 `sanitize_trusted_content`，而该函数无条件中和全部尖括号。后果：AGENTS.md / 配置指令里极常见的 Rust 泛型 `Vec<String>`、HTML/JSX `<div>`、比较 `a < b`、`->` 之外的 `<>` 等，会被渲染成 `Vec＜String＞`、`＜div＞`，模型拿到的是被改写的代码而非原文。158 合约明确接受该取舍（"结构保真+变换幂等，非逐字节透传"），所以本条**不是合约违反**，而是可读性/可用性成本：它作用在"可信项目指令"这条本应高保真的通道上，且生产里 AGENTS.md 恰恰以代码片段为主。相比之下 023 的 eager 面用 `escape_delimiter_pairs` 只逃逸自家 tier 标签族（`shadow-instructions/src/loader.rs:220`），破坏面小得多。
- **建议修法**：把咽喉点从"中和全部尖括号"收窄为"只逃逸组合器自己的标记族 + harness 权威标签"——对每个 tag 用 `escape_delimiter_pairs(content, &[(format!("<{tag}>"), …), (format!("</{tag}>"), …)])` 再加对 `<system-reminder>` 的逃逸，其余 `<` `>` 原样透传。这需要在 158 spec 上做一次决策（改动"内容层卫生变换"条），但能同时保住"标记不可伪造"与"指令高保真"。若坚持全量中和，建议至少在 spec/finding 里显式记录"指令层代码片段会被全角化"这一已知代价。

### NF-3（P4）空 `description` 的工具渲染成 `- name: `

- **位置**：`prompt/mod.rs:187-191`（`push_str("- ")` / name / `": "` / usage 恒拼接，无空描述分支）。
- **详细分析**：与旧 PR-5 完全同构，但只修了 agents 面：`agents_listing_layer` 有空描述分支（`prompt/mod.rs:534-540`），`render_tool_listing` 没有。内建工具经 `test_registry_tool_pairs_matches_registry_order`（`prompt/mod.rs:1648`）保证描述非空，但 MCP 工具的 `description` 来自外部 server，可为空串 → 清单出现 `- mcp_x: `（尾随分隔符、无说明）。模型据此只能看到名字而不知用法。
- **建议修法**：比照 agents 面在 `usage` 为空时输出裸 `- {name}` 行；加一条渲染器用例（空描述 + 非空描述）并入 `test_compose_tools_listing_paired_with_usage` 族。

### NF-4（P4）环境块/尾行 cwd 原样拼接，未归一控制字符

- **位置**：`prompt/mod.rs:318-324`（尾行 `Current working directory: {cwd}` 无条件原样拼接）；`environment.rs:88-94`（`working_directory` 原样进 `# Environment`）。
- **详细分析**：`working_directory` 是 `cwd.to_string_lossy()`（`environment.rs:73`），在 unix 上目录名可合法包含 `\n`、`<`、`>`。含换行的 cwd 会让尾行/环境块多出一行，模型可能把它读成独立事实（例如伪造 `Today's date:`）；含 `<` `>` 的路径进环境块但未包裹标记，伪造面低于层内容，仍属畸形渲染。生产可达性取决于操作者是否 `cd` 进此类目录，故定 P4。
- **建议修法**：在 `EnvironmentInfo::collect`/`collect_context` 的 lossy 渲染后对 cwd 做一次控制字符归一（换行/制表压成空格）或至少拒绝 `\n`；与 033 的 `collapse_whitespace` 同源即可，不改变正常路径字节。

### NF-5（P4）探测子进程 `which`/`where` 无超时

- **位置**：`environment.rs:177-184`（`probe_path` 用 `command.output()` 同步等待）。
- **详细分析**：装配期对 `fd/fdfind/rg/ripgrep` 逐候选 spawn `which`（最多 4 次），无任何超时。`which` 本身缺席/非零退出已按"未检测到"处理（正确），但若探测二进制因 PATH 上某异常条目、网络文件系统或病态 wrapper 挂起，`output()` 会无限等待，卡住整个会话装配。规格只要求"失败即未检测"，未要求超时必须做成异步。
- **建议修法**：用 `wait_timeout`（`wait-timeout` crate，需评估新依赖）或把探针改为不 spawn 的 PATH 扫描（`std::env::split_paths` + 目标文件可执行位判断），后者零子进程、天然无挂起，且与"平台差异仅 unix/windows"三平台同源。若保留 spawn，至少加注释记录无超时的既有边界。

### NF-6（P4）`texts.rs` 文档与资产事实不符

- **位置**：`texts.rs:5-10`（"the two full markdown prompts (the 158 baseline and the 160 memory-extraction template), each a byte-identical crate copy of its reviewed specs/assets finalization asset, pinned by the asset/copy equality guards"）。
- **详细分析**：`prompt/assets/` 实有七份（`ls` 证据），其中 `compact-summary.md`（`:61`）、`partial-compact-from.md`（`:79`）、`partial-compact-up-to.md`（`:83`）均为完整 markdown prompt；"two" 与"each … pinned by equality guards"均不成立——`compact-summary.md` 与两份 `partial-compact-*.md` 在 `specs/assets/` 无对应文件、无字节等价守卫（199 的资产是"crate 内 include_str! 单源"，非 specs/assets 副本）；真正有 specs/assets 等价守卫的是 158 baseline、160 extract、180 dream 三份。
- **建议修法**：把该段改写为"七份 markdown 资产；其中 158/160/180 三份有 specs/assets 字节等价守卫，027/199 的资产以 crate 内 include_str! 单源（无 specs 副本）"，避免后来者以为 027/199 资产受等价守卫保护。

### NF-7（P4）清单帽常量命名不齐

- **位置**：`prompt/mod.rs:76`（`MAX_SKILL_LISTING_LINES = 50`）、`:82`（`MAX_TOOL_LISTING_LINES = 50`）、`:533`/`:551`（agents 清单复用 `MAX_SKILL_LISTING_LINES`）。
- **详细分析**：agents 帽借用 skills 命名，tools 帽另起同值常量。功能正确，但"skills/agents/tools 同族帽"在源码层没有体现为同一命名族，未来调整任一面容易漏改。
- **建议修法**：抽 `MAX_LISTING_LINES`（或 `MAX_LISTING_ROWS`）为族级常量，三面引用；或在 164 场景里显式记录 agents 借用 skills 帽名。

### NF-8（P4）"禁裸 set_system_prompt"守卫漏 shadow-sdk

- **位置**：`shadow-cli/src/run.rs:8350`（守卫定义）、`:8357`（`let crates = ["shadow-core", "shadow-cli"];`）。
- **详细分析**：该守卫扫描 shadow-core/shadow-cli 的生产 `set_system_prompt(` 调用，白名单组合路径/分支恢复/子代理组合。`shadow-sdk/src/harness.rs:227` 是第四个装配点（模块文档 `prompt/mod.rs:5-8` 明认），其 `agent.set_system_prompt(prompt)` 未被扫描；今日它是组合路径（无违反），但结构守卫覆盖面与"四装配面"叙述不一致。
- **建议修法**：把 `"shadow-sdk"` 加入 `crates` 数组，并按需扩展白名单识别（SDK 侧变量名同为 `prompt`，现有 `.set_system_prompt(prompt)` 规则应可直接命中）。

## 3. 性能优化建议（提示拼装、分配、环境探测、前缀稳定性）

1. **NF-1 优先**：`first_sentence` 增量维护字节 offset，消掉 O(n²)（见上）。这是唯一有量级意义的提示拼装性能问题。
2. **`render_tool_listing` 的每工具四次分配**（`prompt/mod.rs:183-188`：`first_sentence` 的 `String`、sanitize 的 `String`、collapse 的 `String`、truncate 的 `String`）。50 行量级可忽略；若要在超长描述上防峰值，可先按字节上限预切、再走同一条清洗链（与 NF-1 一并做）。
3. **`registry_tool_pairs` 每次组合克隆全部 `(String,String)`**（`prompt/mod.rs:421-433`），CLI 侧再造一遍 `tool_refs`（`run.rs:3065-3070`）。装配一次、重建偶发，量级不大；可改为返回借用视图 `Vec<(&str,&str)>` 或让调用方持 `Arc` 定义。
4. **`frozen_prompt_context` 每次组合 `clone()` 整份快照**（`agent/mod.rs:1003-1020`，含 `Vec<ToolHint>`）。CLI 已改为借用字段，但 clone 本身仍在；可返回 `Arc<SessionPromptContext>` 消除每轮拷贝。
5. **环境探测**：`EnvironmentInfo::collect` 每会话 spawn 2~4 次 `which`（`environment.rs:77`、`:153-155`）。Minimal 已跳过（PR-12 修复）；Full 侧若改 PATH 扫描（NF-5 建议）可同时省掉子进程开销。
6. **前缀稳定性**：本轮未发现前缀非确定性来源——`ToolRegistry` 用 `IndexMap` 保插入序（`tools/mod.rs:1328`，`names()` `:1557-1563`），工具顺序确定；日期/环境/工具提示随会话冻结；列表模式与首句边界均为纯函数。此项通过。

## 4. 易用性优化建议（提示文本、工具描述、错误信息）

1. **NF-2**：收窄咽喉点逃逸范围，避免把指令层里的代码片段全角化（对"coding agent 的 AGENTS.md"是实打实的可读性损失）。
2. **NF-3**：空工具描述渲染裸 `- name`，别留 `- name: ` 尾分隔符。
3. **`AGENTS_GUIDANCE_INVOKE`**（`texts.rs:194`）同时告诉模型"省略 agent 参数则用 general-purpose"，而内建 `general-purpose` 描述已非空（`subagent/mod.rs:2079`）——语义自洽，通过。
4. **空工具表错误文案**：CLI `expect`（`run.rs:3096-3098`）与 SDK `expect`（`harness.rs:226`）均已指对"空工具清单"这一真实失败面（PR-6 修复），通过。
5. 建议顺手把 `SKILL_GUIDANCE_PATHS` 的定语（`texts.rs:188`）再顺一句，当前 "Resolve relative paths inside a SKILL.md against the skill's directory" 读起来略拗，但属措辞微调，非缺陷。

## 5. 稳定性优化建议（缺失文件、平台差异、探测失败）

1. **NF-5**：探针加超时或改 PATH 扫描，防挂起。
2. **NF-4**：cwd 控制字符归一，防畸形尾行/环境块。
3. **平台差异**：`os_version` 三平台全覆盖（unix `libc::uname` `environment.rs:238-274`、windows `RtlGetVersion` `:276-296`），`probe_path` unix `which`/windows `where` 门控（`:177-184`），符合三平台同源纪律，通过。
4. **探测失败语义**：git 探测失败=非仓库、OS 版本探测失败=整行缺席、工具探测失败=该族不提示，均"不造值"（`environment.rs:71-79`、`:88-124`、`:153-155`），通过。
5. **子代理组合降级**：`compose_child_prefix` 空注册表 + 自定义身份降级为身份层，空注册表 + 无身份返 Err（`subagent/mod.rs:1095-1107`），并对组合失败 `unwrap_or_else(identity)` 记 `tracing::warn`（`:1195-1204`）。残余理论缺口：若注册表**非空**而 composer 因资产缺 marker 失败且身份为空，会回退空串并由 `run_child` 的 `if !composed_prefix.is_empty()`（`:1305-1306`）跳过设置系统提示词——但该路径需编译期资产丢 marker（有静态守卫），实际不可达，仅记录。
6. **缺失文件**：`project_context_layer_or_warn`（`run.rs:2892`）发现失败降级空层+stderr 告警，不丢基线；skills 发现错误逐条告警不致命（`run.rs:3253`），通过。

## 6. 通过的检查项

- **红线：缓存前缀稳定**——`compose_system_prompt` 纯函数、无时钟/随机/env 读取；日期、环境块、工具提示、`{{TOOLS}}` 序列均随会话冻结或保插入序；同输入字节稳定有守卫（`prompt/mod.rs:774` `test_compose_deterministic_bytes`、`:1026` 日期快照、`run.rs:8877`/`:8929` 冻结重建）。通过。
- **单源 `compose_system_prompt`**——`grep` 确认唯一生产定义为 `prompt/mod.rs:259`；消费点为 SDK `harness.rs:217`、CLI `run.rs:3096`、子代理 `subagent/mod.rs:1188`，无旁路裸串启动（结构守卫 `run.rs:8350`）。通过（守卫覆盖面见 NF-8）。
- **内容层卫生单源**——五层咽喉点走 `shadow_sanitize::sanitize_trusted_content`，memory/lazy/hook 通道同一单源（`boundary.rs:163-165`）。通过。
- **`unwrap()`/`todo!()`/`unimplemented!()`**——生产段（三文件 `#[cfg(test)]` 之前）零命中（`grep` 证据）；`expect` 仅出现在测试与 composer 调用点（合约定夺的构造期 panic）。通过。
- **lint 放宽**——`prompt/` 三文件无 `#![allow]`/`#![expect]`（`grep` 零命中），item 级 expect 仅见于 `subagent/mod.rs`（本面外）。通过。
- **资产与编译副本一致**——158 baseline 守卫 `run.rs:8483-8500`；160/180 守卫 `memory/tests.rs:687-726`。通过（027/199 资产无此守卫，见 NF-6）。
- **CJK/emoji 卫生**——七份资产全量扫描（`prompt/mod.rs:713`），texts 常量为英文（`texts.rs:600`）。通过。
- **层标记唯一/不可伪造**——`prompt/mod.rs:960` 断言各标记恰一对、harness 权威标签不可伪造、伪环境面留在层内。通过。

## 7. 建议优先级

1. **NF-1（P2）**：`first_sentence`/`char_end` 改增量字节 offset，消除外部描述触发的 O(n²)。
2. **NF-2（P3）**：在 158 spec 决策"咽喉点只逃逸组合器标记族"，保住可信指令层高保真（需合约修订）。
3. **NF-5（P4）**：环境探针加超时或改 PATH 扫描（顺带省子进程）。
4. **NF-3（P4）**：工具清单空描述渲染裸行 + 用例。
5. **NF-4（P4）**：cwd 控制字符归一（尾行 + 环境块）。
6. **NF-8（P4）**：结构守卫补 shadow-sdk。
7. **NF-6 / NF-7（P4）**：文档归真与帽常量命名统一。
8. 旧 PR-13.3（P4）：空 cwd 尾行的潜在形态，可随 NF-4 一并处理（`cwd` 为空时省略或归一）。

注：本轮为只读静态复审，未运行 `cargo test`/`clippy`/`agent-spec lifecycle`；NF-1 的复杂度结论来自源码逐行分析（`char_end` 的前缀求和 + terminator 循环内的调用点），未做运行期计时，属"待核实"级性能判断——建议实现修复时补一条超长描述的有界耗时用例。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：158 的 `compose_system_prompt` 单源、极简模式 206/207、日期快照三条设计面**均已落地且与合约一致**；差距集中在文档未回改（`texts.rs` 资产清单描述与七份实物不符）、`禁裸 set_system_prompt` 结构守卫覆盖面与「四装配面」叙述不一致、以及两处健壮性字面缺口（空 cwd 尾行、空描述工具行）。

### 8.1 逐条差距表

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据（file:line） |
| --- | --- | --- | --- | --- |
| `specs/shadow-158...spec.md:24-31` | `compose_system_prompt(layers)` 单源组合函数，层序固定、逐字节稳定 | 已实现：唯一生产定义，CLI/SDK/子代理三消费面同源 | 一致 | `prompt/mod.rs:259`；`run.rs:3096`；`shadow-sdk/src/harness.rs:217`；`subagent/mod.rs:1188` |
| `specs/shadow-158...spec.md:56-61,71-76`（内容层卫生/标记/日期） | 层标记对唯一不可伪造；日期=装配本地日历日随快照冻结 | 已实现：五层过 `sanitize_trusted_content`，标记对唯一守卫；`SessionPromptContext.date` 快照 | 一致 | `prompt/mod.rs:287,960`；`environment.rs:214-226`；`agent/mod.rs:1003-1028` |
| `specs/shadow-206...spec.md`（极简 prompt） | `baseline-minimal` 资产、发现四层置空、工具收窄六核心件、`search_hint` 单行 | 已实现 | 一致 | `prompt/mod.rs:54,60,96-111`；`prompt/assets/baseline-minimal.md`；`tooling/search_hint.rs`；`run.rs` Minimal 分支 |
| `specs/shadow-207...spec.md`（极简闸门） | 指令/记忆/skills/agents/hooks/MCP/LSP/Lua/预取全关，压缩保留 | 已实现 | 一致 | `run.rs:2177`（`disable_all(true)`）、`:3801`（`attach_lsp_faces` 门控）、Minimal 装配臂；`run.rs:11804,12544,12596,12937` 场景守卫 |
| `specs/shadow-158...spec.md`「SDK 面」 | SDK AgentHarness 同源走 compose；唯一覆盖路径 `override_system_prompt` | 已实现 | 一致 | `shadow-sdk/src/harness.rs:217,227`；守卫 `run.rs:8350` |
| `prompt/texts.rs:5-10`（文档） | doc 称 `prompt/assets/` 为「两份 full markdown prompt，各自有 specs/assets 字节等价守卫」 | 实有**七份**；其中 158/160/180 三份有等价守卫，027/199 三份以 crate 内 `include_str!` 单源（无 specs 副本） | 文档未回改 | `prompt/texts.rs:5-10,61,79-83`；`ls crates/shadow-core/src/prompt/assets/`（七份） |
| `prompt/mod.rs:319-321`（旧 PR-13.3） | 尾注 cwd 行应处理空值 | `Current working directory: {cwd}` 仍无条件拼接；生产调用点均传非空 lossy cwd，属潜在形态 | 部分实现（遗留） | `prompt/mod.rs:319-321` |
| `specs/shadow-158...spec.md:120-125`（三/四入口接线；结构守卫） | 「禁裸 set_system_prompt」守卫覆盖装配面 | 守卫 `crates` 数组仅 `shadow-core`/`shadow-cli`，漏第四个装配面 `shadow-sdk`（今日无违反，覆盖不全） | 部分实现（守卫覆盖） | `shadow-cli/src/run.rs:8350,8357`；`prompt/mod.rs:5-8`（四装配面）；注：spec 场景自述「shadow-cli 与 shadow-core 生产段」——**文档/守卫口径待核实** |
| `prompt/mod.rs:187-191`（工具清单渲染） | 清单行 `- {name}: {usage}`；agents 面已有空描述裸行分支 | `render_tool_listing` 无空描述分支，MCP 空 `description` 渲染成 `- name: `（agents 面对照有分支） | 部分实现（健壮性） | `prompt/mod.rs:187-191` vs `:534-540` |
| `prompt/mod.rs:287` + `shadow-sanitize/src/boundary.rs:132-135`（NF-2） | 内容层卫生「保真变换」 | 全量 ASCII 尖括号中和，AGENTS.md 代码片段被全角化 | 一致（合约既定取舍，非差距；可读性成本见 NF-2） | `prompt/mod.rs:287`；`boundary.rs:132-135`；`specs/shadow-158...spec.md`「组合器咽喉点卫生变换」 |
| `specs/shadow-158...spec.md`「排除范围」 | 分模型提示词变体 / 压缩评审专用提示词 / 多语言 / git branch 进 system / 跨午夜日期提醒 | 均未做 | 一致（excluded，非差距） | `specs/shadow-158...spec.md`「排除范围」与「排除面」决策行 |

### 8.2 明确 deferred / excluded（非差距）

| 项 | 出处 | 说明 |
| --- | --- | --- |
| 分模型/版本提示词变体 | `specs/shadow-158...spec.md`「排除范围」 | 明确排除 |
| 压缩/评审子任务专用提示词 | `specs/shadow-158...spec.md`「排除范围」 | 归对应子任务资产（027/199） |
| 基线多语言化 / 用户自定义模板 | `specs/shadow-158...spec.md`「排除范围」 | 明确排除 |
| 跨午夜尾部日期提醒 | `specs/shadow-158...spec.md`「排除面」 | v1 日期冻结在装配时刻，接受跨午夜陈旧（CC 清缓存教训） |
| git branch / model / shell 名进 system | `specs/shadow-158...spec.md`「环境块字段排除面」 | checkout 高频变化=高频全破前缀，明确排除 |
| 尖括号全角化 | `specs/shadow-158...spec.md` 卫生条 | 合约既定取舍（结构保真+幂等），非差距；收敛范围需 spec 定夺 |
| 206 Minimal 下 task/子代理排除 | `specs/shadow-206...spec.md` | 刻意（极简无子代理派生），非差距 |
| 207 命令面按剖面过滤 | `specs/shadow-207...spec.md` | 用户定夺，非差距 |
