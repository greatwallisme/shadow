# 审核报告：shadow-sanitize（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码 + 旧 finding 逐条复核 + 全部生产调用点核对；未跑 cargo） |
| crate 规模 | `src/` 811 行（`lib.rs` 204 + `boundary.rs` 356 + `unicode.rs` 251）+ `tests/defense.rs` 92 行 = 903 行 `.rs`；`Cargo.toml` 25 行、`CLAUDE.md` 25 行 |
| 依赖位置 | 仅依赖 `shadow-protocol`（另声明 `chrono`/`serde`/`serde_json`，仅 `chrono` 被死函数用到）；被 `shadow-core`（编排器咽喉点 `tools/orchestrator.rs`、`tooling/mod.rs`、`prompt/mod.rs`、`memory/mod.rs`、`agent/hooks.rs`、`agent/turn.rs`、`agent/title.rs`、`compaction/restore.rs`、`tooling/image.rs`）、`shadow-mcp`、`shadow-instructions`、`shadow-lsp`、`shadow-cli` 消费 |
| 参照合约 | `specs/shadow-033-prompt-injection-defense.spec.md`（13 场景）+ 023/156/157/172/184/160/158/204/226 的渲染面与受信通道面 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁（`cargo test/clippy`）；未审 shadow-memory MEM-2 侧交互、034 wire 兼容迁移面、`--debug` TUI 渲染端到端 |

## 0. 结论摘要

Unicode 清洗层与生产咽喉点仍是真接线，且 2026-09-23 起 U+2066..U+2069 isolate 缺口已闭合；`boundary.rs` 不再是整层死代码——它现在托管 4 条**全仓单源**helper（`neutralize_angle_brackets` / `collapse_whitespace` / `escape_delimiter_pairs` / `sanitize_trusted_content`），有真实生产消费者。但旧报告的两条主干问题**没有真正解决**：带标签数据块层（`wrap_data_block` 族）仍零生产消费者，spec 的 isolation 场景仍全部挂在死层上；`suspicious_content` 会话事件仍无生产者。更关键的是**本轮新发现一处确定性回归**：不可信 MCP 输出含可疑字符时，MCP 面会在 canonical findings 前缀之上再叠一层 MCP 归因前缀，导致咽喉点的包裹守卫识别失败 → 二次包裹成 4 行标记，正是 2026-09-12 修订所根治的同一族缺陷（见 NEW-1）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| NEW-1 | **P1** | 不可信 MCP 输出含 findings 时，冠两层前缀 → 咽喉点守卫失配 → 二次包裹（4 marker），复现 2026-09-12 已根治的双层缺陷 | `lib.rs:84-86`、`lib.rs:111-129`、`shadow-mcp/src/tool.rs:164-180`、`orchestrator.rs:668-672` |
| SN-1（旧，部分修复） | P1 | `wrap_data_block`/`data_block`/`escape_delimiters`/`SourceKind`/`BLOCK_*`/`is_instruction_shaped` 仍零生产消费者；spec isolation 场景仍测死层 | `boundary.rs:14,46-95,169-208`、`boundary.rs:230,243,255`、`CLAUDE.md:8` |
| SN-2（旧，仍存在） | P1 | `suspicious_content_event` 零生产消费者、`EventKind::SuspiciousContent` 无生产者 | `lib.rs:132-148`、`shadow-protocol/src/event.rs:449` |
| SN-3（旧，仍存在） | P2 | 生产包裹无分隔符转义，幂等守卫可被外部内容伪造归因行（含多 marker 拓扑） | `lib.rs:79-130` |
| NEW-2 | P3 | 咽喉点先全量清洗再 `materialize_result_counted` 限额，无界结果在封顶前被多份全量拷贝 | `orchestrator.rs:668-673` |
| SN-4（旧，部分修复） | P2 | isolate 已补；U+FEFF/U+00AD/U+206A..U+206F/U+180E/U+1D173..U+1D17A 仍两层不拦 | `unicode.rs:52-83` |
| NEW-3 | P3 | `Finding.detail` 恒为静态串却分配 `String`；`finding_labels` 每调分配 `Vec<String>` | `unicode.rs:14,48-49,37-42,167-170` |
| SN-5（旧，仍存在） | P3 | `non_character` detail 声称剥 private-use area，实现不剥 | `unicode.rs:81,136-140` |
| SN-6（旧，仍存在） | P3 | `join_indicator` 的 ZWJ 分支不可达，分类文档与实际标签不符 | `unicode.rs:58-76,116-118,132-133` |
| SN-7（旧，仍存在） | P3 | 文档空转子句 + `strip_invisible` 过度承诺不处理控制字符 | `unicode.rs:6,175-179` |
| NEW-4 | P3 | `sanitize_trusted_content` 不替换 C0/C1 控制字符，与 `sanitize_for_model_context` 非对称；hook stdout 通道可带 ESC 进上下文 | `boundary.rs:163-165`、`lib.rs:101-110`、`hooks.rs:694-705` |
| SN-8（旧，仍存在） | P3 | `external_output` 声明无完整性守卫；`def(...)` 两个相邻位置 bool | `tooling/mod.rs:135-140`、调用点 `:927,:2501,:3104` |
| NEW-5 | P4 | 陈旧注释：`core/tooling/mod.rs:9379-9380` 仍称 033 不分类 U+2066..U+2069 | `tooling/mod.rs:9379-9380` |
| NEW-6 | P4 | `invisible_findings` 零生产消费者（死公开 API）；模块 doc 仍把死层列为生产层 2/4 | `unicode.rs:155`、`lib.rs:3-16` |
| SN-9（旧，仍存在） | P3 | `serde`/`serde_json` 未使用依赖；`chrono` 仅供死函数 | `Cargo.toml:18-20`、`lib.rs:140` |
| SN-10（旧，仍存在） | P3 | `CLAUDE.md` 验证命令仍只跑 `--test defense`，漏内联单测 | `CLAUDE.md:20` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| SN-1 | `boundary.rs` 整层零消费者，spec isolation 场景全挂死层 | **部分修复** | 已活：`neutralize_angle_brackets`（`boundary.rs:132`）经 `sanitize_trusted_content` 与 `prompt/mod.rs:573` 单源消费；`collapse_whitespace`（`boundary.rs:143`）在 `title.rs:41,125`、`prompt/mod.rs:185`；`escape_delimiter_pairs`（`boundary.rs:103`）在 `shadow-instructions/loader.rs:220`。仍死：`wrap_data_block`/`data_block`/`escape_delimiters`/`SourceKind`/`BLOCK_BEGIN`/`BLOCK_END`/`ESCAPED_*`/`is_instruction_shaped` 全仓 crate 外 0 命中（grep 全仓）。spec isolation 三场景仍只测死层：`boundary.rs:230`（`test_data_boundary_injection`）、`:243`（`test_tool_output_hijack_protection`）、`:255`（`test_instructional_content_not_executed`）；`CLAUDE.md:8` 仍称该层为生产层次 2 |
| SN-2 | `suspicious_content_event` 零消费者、事件无生产者 | **仍存在** | `suspicious_content_event`（`lib.rs:137`）crate 外仅 `tests/defense.rs:61` 调用；`EventKind::SuspiciousContent` 生产构造仅 `lib.rs:142`（死函数内），协议定义 `shadow-protocol/src/event.rs:449`，消费方 `shadow-tui/src/render/mod.rs:3078`、分类臂 `hooks.rs:242`、`rollout/src/store.rs:3141`。`lib.rs:11-16` 模块 doc 仍承诺「findings become session events」 |
| SN-3 | 生产包裹无分隔符转义 + 守卫可被外部内容伪造 | **仍存在** | 守卫 `is_data_block_wrapped`（`lib.rs:79-90`）判定 `lines[0]` 为 marker 或以 `SUSPICIOUS_CONTENT_PREFIX` 开头且 `lines[1]` 为 marker、末行为 marker；包裹 `wrap_for_model_context`（`lib.rs:100-129`）只做控制字符换空格，无 `escape_delimiters` 类转义。外部内容可自拼 `[suspicious content …]\n<external-data>\n…\n<external-data>` 命中守卫 → 原样返回、harness 不再包裹/归因 |
| SN-4 | bidi isolates / U+FEFF 等未分类 | **部分修复** | 已补：`is_bidi_char` 加 `U+2066..=U+2069`（`unicode.rs:120-126`），`CLASSES` detail 同步（`unicode.rs:63-67`），spec 033 2026-09-23 修订 + `unicode.rs:222-238` 测试。仍缺：U+FEFF、U+00AD、U+206A..U+206F、U+180E、U+1D173..U+1D17A 既不在 `CLASSES`（`unicode.rs:52-83`）也非 `char::is_control()` 范畴，全仓无引用（grep `FEFF/00AD/206A/180E/1D173` 零命中） |
| SN-5 | `is_non_character` detail 与实现不符 | **仍存在** | detail `"non-characters and private-use area"`（`unicode.rs:81`），实现 `is_non_character` 只覆盖 `0xFDD0..=0xFDEF` 与 `*FFFE/*FFFF`（`unicode.rs:136-140`），不含 PUA |
| SN-6 | `join_indicator` 的 ZWJ 分支不可达 | **仍存在** | `CLASSES` 中 `format_control`（`unicode.rs:58-62`）先于 `join_indicator`（`unicode.rs:73-77`）；`is_format_control` 含 U+200B..U+200F（`unicode.rs:116-118`）即含 U+200D，故 `is_join_indicator` 的 `c == ZWJ`（`unicode.rs:133`）永不触发；detail 仍写「U+200D and U+2060..U+2064」（`unicode.rs:76`） |
| SN-7 | 文档空转子句 + 不处理控制字符 | **仍存在** | `unicode.rs:6` 仍称剥「unpaired / non-character code points」（`&str` 下 unpaired 不可能存在）；`strip_invisible` doc 仍称「Strips all invisible / deceptive characters」（`unicode.rs:175-179`），未声明不处理 C0/C1 |
| SN-8 | `external_output` 声明无完整性守卫 + 位置 bool | **仍存在** | `def(name, description, schema, concurrency_safe, external_output)`（`tooling/mod.rs:135-140`）两个同型 bool 相邻；调用如 read `(true,true)`（`:927`）、ssh `(false,true)`（`:2501`）、task `(true,false)`（`:3104`）。现有结构守卫只钉个别工具（`tooling/mod.rs:9414-9428,9469`、`ask.rs:953`），无「外部输出工具全集」断言 |
| SN-9 | `serde`/`serde_json` 未使用 | **仍存在** | `Cargo.toml:18-20` 声明三者；`src`/`tests` 内 `serde`/`Serialize`/`Deserialize` 零命中（grep）；`chrono` 仅 `lib.rs:140`（SN-2 死函数） |
| SN-10 | 验证命令覆盖不全 | **仍存在** | `CLAUDE.md:20` 仍为 `cargo test -p shadow-sanitize --test defense`；critical 场景 `test_invisible_characters_stripped`（`unicode.rs:203`）、`test_bidi_characters_stripped`（`unicode.rs:222`）、`test_data_block_wrap_idempotent`（`lib.rs:155`）均在内联单测，该命令跑不到 |

## 2. 本轮新发现

### NEW-1（P1）不可信 MCP 的 findings 形态绕开包裹守卫，咽喉点二次包裹

- 位置：`lib.rs:84-86`、`lib.rs:111-129`、`shadow-mcp/src/tool.rs:164-180`、`orchestrator.rs:668-672`。
- 详细分析：不可信 MCP 结果含任一被分类字符时，`mcp/tool.rs:165` 的 `sanitize_for_model_context` 先产出一段**已带 canonical 前缀**的包裹：`[suspicious content stripped: bidi_override(x1)]\n<external-data>\n…\n<external-data>`。随后 `:172-180` 因 findings 非空又在其上 `format!("{}from mcp:{}]\n{sanitized}", …)`，得到**两行连续前缀**。编排器咽喉点 `orchestrator.rs:669` 对这一文本再跑 `sanitize_for_model_context`；`wrap_for_model_context` 内 `is_data_block_wrapped` 只接受「首行前缀 + 第二行即 marker」的单前缀形态（`lib.rs:84-86`），此处 `lines[1]` 是第二个前缀行而非 `<external-data>` → `opens=false` → 判定未包裹 → `lib.rs:122-129` 再包一对 marker。最终 4 行 `<external-data>`，`safetext` 落在内层对，MCP 归因行落在外层对内。这**逐字复现 2026-09-12 修订根治的同一族缺陷**（`orchestrator.rs:662-667` 的注释与 spec 033 `已包裹文本再清洗不叠加边界`/`咽喉点二次应用保持单层形态` 两场景均要求「恰一对边界」）。影响面：不构成注入直通（内容仍在边界内），但破坏会话内边界拓扑与归因形状，且审计/TUI/结构断言按 marker 计数会误判。可达性是确定的——不可信 MCP 返回 bidi/tag/格式控制字符正是本防御面向的首要输入。
- 为何未测试到：`test_data_block_wrap_idempotent` 的 MCP 形态用的是**无 findings 的包裹**（`lib.rs:186-192`，`once = sanitize_for_model_context("hello")` 无前缀），`lines[1]` 恰为 marker；`shadow-mcp/tests/wiring.rs:440` 只调 `tool.run`（不经编排器）且仅断言 `contains()` 与不含 U+202E；无任何用例把「不可信 MCP + findings + 真编排器」串起来。
- 建议修法（任选其一，须补回归测试）：
  1. 守卫改为**容忍连续前缀行**：自 `lines[0]` 起跳过所有以 `SUSPICIOUS_CONTENT_PREFIX` 开头的行，要求下一个非前缀行为 marker，且末行为 marker；
  2. MCP 面**只产一段前缀**：不要在已含 canonical 前缀的输出上再拼归因行，改为基于 `strip_invisible` 的 `report.clean` 自行组装单行归因 + 单层包裹；
  3. 提供返回 `Report` 的管线 API，让 MCP 面一次组装单前缀，消除二次 `strip_invisible`（见第 3、4 节）。
  补一条经真 `ToolOrchestrator` 的用例：mock 返回含 U+202E 的文本、`trusted=false`，断言最终 inline 文本 `matches(EXTERNAL_DATA_BOUNDARY).count() == 2`。

### NEW-2（P3）清洗先于结果限额，无界输出在封顶前被多份全量拷贝

- 位置：`orchestrator.rs:668-673`。
- 详细分析：咽喉点先对 `output.text` 调 `sanitize_for_model_context`（`:669`，内部 `strip_invisible` + 控制字符 map + `format!` 至少 3 份全量拷贝），再调 `materialize_result_counted(..., &text, single_limit)`（`:673`）做限额/落盘。若某外部工具自身未先封顶（bash 等），单条超大结果会在裁剪之前经历多重 O(n) 分配与驻留。
- 建议修法：对已知超限的结果先按 `single_limit` 截断（或流式清洗），再做清洗；或让 `sanitize_for_model_context` 接受字节上限。属性能/稳定性双向优化，非合约违反。

### NEW-3（P3）`Finding.detail` 恒为静态串却按 `String` 持有

- 位置：`unicode.rs:14`（`pub detail: String`）、`unicode.rs:48-49`（`ClassSpec` 的 detail 是 `&'static str`）、`unicode.rs:167-170`（`detail.to_owned()`）。
- 详细分析：detail 的源头 `CLASSES` 全部是 `&'static str`（`unicode.rs:52-83`），`invisible_findings` 却每个 finding 分配一次 `String`，`finding_labels`（`unicode.rs:37-42`）每次调用再分配 `Vec<String>`——`shadow-mcp/src/tool.rs:166-169` 正是一次「只为判空、随即丢弃」的分配。
- 建议修法：`detail: &'static str`；`finding_labels` 改迭代器或复用。

### NEW-4（P3）受信内容清洗不含控制字符替换，与不可信管线非对称

- 位置：`boundary.rs:163-165`、`lib.rs:101-110`、`agent/hooks.rs:694-705`。
- 详细分析：`sanitize_trusted_content = neutralize_angle_brackets(strip_invisible(text).clean)`（`boundary.rs:163-165`），不做 `lib.rs:101-110` 那样的 C0/C1→空格替换。spec 033 2026-09-25 修订把该面定义为 `strip_invisible + neutralize_angle_brackets`（合约内自洽），但 hook stdout 通道的注释明确「脚本可 `cat` 任意文件回显，其输出不必然是 operator 内容」（`hooks.rs:698-705`）——此类内容可携带 ESC/BEL 原样进入 `<system-reminder>` 上下文。属合约-实现缝隙与健壮性待定夺，建议在 spec 与 `strip_invisible` doc 中显式声明「不含控制字符」，或让受信清洗也复用控制字符替换。

### NEW-5（P4）陈旧注释：033 已分类 isolate，注释仍称未分类

- 位置：`core/tooling/mod.rs:9379-9380`。
- 详细分析：注释仍写「U+202E … not U+2066..U+2069 isolate marks, which 033 does not classify today」，而 `unicode.rs:120-126` 与 spec 033 2026-09-23 修订早已分类 isolate。属文档漂移。
- 建议修法：同步删除/改写该括注。

### NEW-6（P4）`invisible_findings` 零生产消费者；模块 doc 仍把死层列为生产层

- 位置：`unicode.rs:155`、`lib.rs:3-16`。
- 详细分析：`invisible_findings` 全仓 crate 外零命中（生产面用 `strip_invisible(...).finding_labels()`）；`lib.rs:3-16` 的层次表第 2 条仍指向 `wrap_data_block`、第 4 条仍承诺 `suspicious_content` 事件，二者都非生产机制（见 SN-1/SN-2）。
- 建议修法：模块 doc 改为真实两机制（Unicode 清洗 + `<external-data>` 标记包裹）+ 兜底 + findings-前缀可观测；`invisible_findings` 若确定无外部用途则收窄可见性或删除。

## 3. 性能优化建议

1. `strip_invisible` 对全文分类两遍：`invisible_findings`（`unicode.rs:157-163`）先 `classify` 每字符，随后 `unicode.rs:184` 的 `filter` 再 `classify` 同一字符。合并为单遍同时产出 `clean` 与计数即可。
2. `invisible_findings` 每字符对 `order` 做线性 `find`（`unicode.rs:159`）并 `Vec<(&str,&str,usize)>` 装箱式增长；类目仅 6，可用固定小数组按索引累加，去掉线性查找与中间 Vec。
3. `wrap_for_model_context` 无条件 `chars().map().collect()` 复制全文（`lib.rs:101-110`）；`is_data_block_wrapped` 又 `collect::<Vec<&str>>()` 全文所有行（`lib.rs:80`）。无控制字符时可用 `Cow`/借用返回，行判定改迭代器只取首/末与 `lines[1]`。
4. `escape_delimiter_pairs`（`boundary.rs:103-126`）对内容执行 `distinct_products.len() + pairs.len()` 次整串 `replace`，每次产新 `String`；023 前缀面为 6 对/2 产物即 8 遍全文拷贝（`shadow-instructions/src/loader.rs:205-221`）。可先 `contains` 预检，或单遍扫描改写。
5. 不可信 MCP 面重复 `strip_invisible`：`shadow-mcp/src/tool.rs:165` 内部已扫一遍，`:166` 又扫一遍仅为判空。改为复用 `Report`（如 NEW-1 修法 3）。
6. 咽喉点先清洗后限额导致大结果多重驻留（NEW-2，`orchestrator.rs:668-673`）。
7. `is_instruction_shaped` 的 `to_ascii_lowercase()`（`boundary.rs:209`）分配全文；当前为死代码，若复活应改零分配大小写不敏感 `contains`。

## 4. 易用性优化建议

1. 模块 doc 归真：`lib.rs:3-16` 的 4 层表应改为「Unicode 清洗（`strip_invisible`）+ `<external-data>` 标记包裹（`wrap_for_model_context`）+ 权限兜底 + findings 前缀可观测」，并显式说明 `wrap_data_block` 族为测试/历史面（或删除）。
2. 入口可发现性：三个入口 `sanitize_for_model_context` / `wrap_for_model_context` / `sanitize_trusted_content` 语义边界只散落在各自 doc 里；建议在 crate 顶部加一张「何时用哪个」对照表（不可信外部数据=wrap 版、已持 report=wrap_for、受信通道=trusted 版）。
3. `CLAUDE.md:8` 与 `:20`：层次 2 描述与验证命令都需归真（后者见 SN-10，应改为 `cargo test -p shadow-sanitize`）。
4. `Finding.detail` 改为 `&'static str` 后，`Report`/`Finding` 的公开形状更诚实（`unicode.rs:14`）。
5. `suspicious_content_event`（`lib.rs:137`）要求调用方自行提供 `seq`/`turn_id`/`source` 且内部取 `chrono::Utc::now()`，缺少编排器侧可直接调用的接线样例，是它至今零消费者的直接原因（SN-2）；建议给出接线示例或提供一个由编排器持有的构造入口。
6. `EXTERNAL_DATA_BOUNDARY` 对所有来源共用单一拼写（`lib.rs:38`），与 spec「显式标记来源」字面不符（来源标记只在不信任 MCP 且 findings 非空时出现）。建议在 doc/spec 明确「来源归因仅 MCP 面」的取舍，避免读文档者误判所有工具结果都带来源。

## 5. 稳定性优化建议

1. 守卫不可伪造性（SN-3）：`is_data_block_wrapped` 目前纯凭行形状，外部内容可自拼；建议让守卫只接受 harness 自身产出的形状（如带仅 harness 生成的标记），并把开/闭 marker 改为互异拼写以便定义转义。
2. NEW-1 的双层回归：补「连续前缀行」容忍与真编排器回归测试，恢复 spec 的「恰一对边界」不变量。
3. `is_data_block_wrapped` 只检首/次/末行，不校验标记配对与总数（`lib.rs:79-90`）；配合 SN-3 应至少断言「全文 marker 行数 == 2」。`str::lines()` 不覆盖 U+2028 等 Unicode 行分隔符，属边界待定夺。
4. 受信通道控制字符非对称（NEW-4）：hook stdout 等"可 echo 任意文件"的通道建议补控制字符处理或在契约显式免责。
5. `escape_delimiter_pairs`/`wrap_for_model_context` 无长度上限，超大内容多份拷贝；对不可信输入建议加上游字节上限（与 NEW-2 同向）。
6. `suspicious_content_event` 内嵌 `chrono::Utc::now()`（`lib.rs:140`）使事件不可确定性测试，且绑定 chrono 依赖；其它事件构造多为时长/时刻显式传入，建议对齐。
7. 跨平台：全角替换与字符分类均为 BMP/标量值运算，无平台分支，未见差异风险（平台特例不在本 crate）。

## 6. 通过的检查项

- **红线核对**：无 SQLite/嵌入式库、无向量/embedding/语义检索、无 Responses API、无 Ollama/llama.cpp；`src`+`tests` 内 `unwrap()`/`todo!`/`unimplemented!`/`unsafe`/`#[allow]`/`#[expect]` 零命中（grep 空；`unicode.rs:197` 的 `unwrap_or` 是 `char::from_u32` 容错分支，非 `unwrap()`）；未放宽 lint（`Cargo.toml:22` `[lints] workspace = true`，工作区为 `pedantic`/`perf`/`restriction` 全 warn，`Cargo.toml:130-155`）。
- **生产接线（M4 教训面）**：编排器咽喉点对 `external_output` 工具在 Ok 臂（`orchestrator.rs:668-669`）与 Err 臂（`:711-712`）都强制清洗；`read/ls/grep/glob/bash/ssh/web_search/web_fetch` 于 `tooling/mod.rs` 声明 `true`，`mcp`（`shadow-mcp/src/tool.rs:88`、`resource_tool.rs:111,144`）、`lsp`（`shadow-lsp/src/tool.rs:157`）、`lua`（`shadow-lua/src/tool.rs:43`）同样为 `true`。
- **单源纪律**：findings 词干 `SUSPICIOUS_CONTENT_PREFIX`（`lib.rs:46`）由守卫与 MCP 面共用（`shadow-mcp/src/tool.rs:177`）；`neutralize_angle_brackets` 单一实现、`prompt/mod.rs:573` 委托（`prompt/mod.rs:565-573`）；`collapse_whitespace` 单源消费（`title.rs:41,125`、`prompt/mod.rs:185`）；023 前缀的定界符与头部同源——`InstructionTier` 的 `Display` 委托 `label()`（`shadow-instructions/src/loader.rs:106-108`），保证 `escape_delimiter_pairs` 的 pair 拼写与实际头行一致。
- **幂等纪律（单前缀形态）**：`test_data_block_wrap_idempotent` 覆盖 canonical / canonical+findings / MCP 归因（无 findings）三形态（`lib.rs:155-204`）；编排器侧 `test_chokepoint_reapplication_single_layer`（`tooling/mod.rs:5784-5811`）钉住 grep 的二次应用单层。**（MCP+findings 形态缺失，见 NEW-1）**
- **MCP 信任分级**：`McpTrust` 已退役（全仓仅 `lib.rs:19`、`defense.rs:12` 文档提及）；untrusted 强制清洗在生产路径（`shadow-mcp/src/tool.rs:164-180`），trusted 跳过本地清洗但经真编排器仍被包裹——`shadow-mcp/tests/transports.rs:1796+` 断言含 boundary 且不含归因前缀。
- **Err 双臂**：`test_external_output_error_path_sanitized`（`shadow-core/src/tools/orchestrator.rs:2257`）覆盖错误体清洗。
- **权限兜底**：`tests/defense.rs:25-49` 以真 `shadow-execpolicy` 断言注入命令不会静默 Allow（Ask/Deny + deny 规则）。
- **spec 过滤名**：033 全部 13 个 `过滤:` 名均可解析（清洗 5 + 隔离 5 + 兜底 2，含跨 crate 的 `test_hook_stdout_sanitized_before_injection`@`agent/mod.rs:15197`、`test_lsp_diagnostics_entry_lines_sanitized_before_injection`@`shadow-lsp/diagnostics.rs:564`、`test_compose_layer_markers_cannot_be_forged`@`prompt/mod.rs:960`、`test_image_meta_line_trusted_sanitized`@`tooling/mod.rs:6994`、`test_chokepoint_reapplication_single_layer`@`tooling/mod.rs:5784`），无悬空。
- **SN-4 关键缺口闭合**：U+2066..U+2069 已入 `is_bidi_char`（`unicode.rs:120-126`）并有测试（`unicode.rs:222-238`），spec 033 2026-09-23 修订同步。
- **测试对字符类的正/负覆盖**：`test_invisible_characters_stripped`、`test_bidi_characters_stripped`、`ordinary_text_untouched`（`unicode.rs:202-245`）——含 CJK/重音不被误剥的防误剥用例。

## 7. 建议优先级

1. **NEW-1**：先修双层回归并补真编排器回归测试——这是唯一确定可达且直接违反 033 dated 修订的缺陷，且与 SN-3 同属守卫面，宜一并设计。
2. **SN-1 / SN-2**：定夺「接线还是降级」——决定 spec 033、`CLAUDE.md`、REQ-SHADOW-022 中多少内容需改写；当前按文档评估会高估一层（标签数据块）+ 一层（可观测事件）。
3. **SN-3**：守卫不可伪造化（互异开/闭 marker + 非伪造形状），与 NEW-1 的守卫重写合并做。
4. **SN-4 残余类**：把 U+FEFF 等补入类表并同步 spec，成本低、对攻击者常用字符直接生效。
5. **NEW-2 + 第 3 节条目**：清洗与限额次序、单遍扫描、去冗余 strip——热路径收益明确。
6. **SN-8**：`def(...)` 具名化 + 外部输出工具全集结构守卫，防未来漏标。
7. **NEW-5 / NEW-6 / SN-5 / SN-6 / SN-7 / SN-9 / SN-10**：文档、注释、依赖、验证命令一次性收尾。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：033 四层设计中，第 1 层（Unicode 清洗）与第 3 层（权限门兜底）是真生产接线（且 2026-09-25/26 受信通道清洗已落地）；但第 2 层的「带标签数据块 + 显式来源标记」（`wrap_data_block`/`data_block`/`SourceKind`/`is_instruction_shaped`）是死层（生产改用无来源标签的 `<external-data>` 单标记包裹），第 4 层「可疑内容会话事件」（`suspicious_content_event`）零生产消费者——`src/lib.rs` 模块 doc 与 crate `CLAUDE.md` 仍把这两层列为生产机制（文档未回改）。

### 2) 设计要求 vs 现状

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `specs/shadow-033-prompt-injection-defense.spec.md:22` | 外部内容包装为数据边界并**显式标记来源** | 生产 `wrap_for_model_context` 只输出单一 `<external-data>` 标记，无来源标签；来源归因仅在不信任 MCP 且 findings 非空时以 `from mcp:` 前缀出现 | 部分实现/偏离 | `specs/shadow-033-prompt-injection-defense.spec.md:22`；`crates/shadow-sanitize/src/lib.rs:100-129,34-38`；对照 `crates/shadow-sanitize/src/lib.rs:111-118` |
| `crates/shadow-sanitize/CLAUDE.md:8`；`specs/shadow-033-...spec.md:145-153`（isolation 场景） | `wrap_data_block` 带标签数据块为生产层次 2（`SourceKind` 标来源、tab 逃逸、`is_instruction_shaped` 观测） | `wrap_data_block`/`data_block`/`SourceKind`/`BLOCK_*`/`ESCAPED_*`/`is_instruction_shaped` crate 外生产零命中，仅 `tests/defense.rs` 与自身定义引用；isolation 三场景测的是死层 | 未实现（死层）/文档未回改 | `crates/shadow-sanitize/CLAUDE.md:8`；`crates/shadow-sanitize/src/boundary.rs:14,169,185,209`；`crates/shadow-sanitize/tests/defense.rs:7-8,21` |
| `specs/shadow-033-prompt-injection-defense.spec.md:45` | 可观测：可疑内容（隐藏字符/指令模式）进会话事件流，`--debug` 可见 | `suspicious_content_event` 零生产消费者（仅测试调用）；`EventKind::SuspiciousContent` 仅在死函数内构造；TUI/hooks/rollout 有消费臂但无生产者 | 未实现 | `specs/shadow-033-...spec.md:45`；`crates/shadow-sanitize/src/lib.rs:137-148`；`crates/shadow-sanitize/tests/defense.rs:61` |
| `crates/shadow-sanitize/src/lib.rs:3-16`（模块 doc 层次表 2/4）；`crates/shadow-sanitize/CLAUDE.md:8,12` | 层次表把数据块包裹与 `suspicious_content` 事件列为生产机制 | 与实现不符（两者均死层） | 文档未回改 | `crates/shadow-sanitize/src/lib.rs:3-16`；`crates/shadow-sanitize/CLAUDE.md:8,12` |
| `specs/shadow-033-...spec.md:30-42`（2026-09-25/26 修订） | 受信尾部通道 = 清洗但不包裹（hook stdout/172/204/158/160） | 已落地：`sanitize_trusted_content` 有真实生产消费者 | 一致 | `crates/shadow-sanitize/src/boundary.rs:163-165`；`crates/shadow-core/src/agent/hooks.rs:694-705` |
| `specs/shadow-033-...spec.md:17-21`（2026-09-23 修订） | bidi isolate U+2066–U+2069 入方向性类别 | 已落地并有测试 | 一致 | `crates/shadow-sanitize/src/unicode.rs:120-126,222-238` |
| `specs/shadow-033-...spec.md:43`（工具输出防劫持） | `bash`/`read`/`grep` 不可信来源以数据块注入 | 已落地（编排器咽喉点强制 `<external-data>` 包裹），但为无来源标签形态（见上第 1 行） | 部分实现 | `crates/shadow-core/src/tools/orchestrator.rs:668-673` |
| `specs/shadow-033-...spec.md:83`（禁止做） | 不把外部不可信内容以指令边界注入 | 已落地 | 一致 | `crates/shadow-core/src/tools/orchestrator.rs:668-673` |

### 3) 明确 deferred / excluded（非差距）

| 项 | 设计出处 | 性质 |
| --- | --- | --- |
| `suspicious_content` 事件的 TUI/hooks/rollout 消费臂存在但无生产者 | `crates/shadow-tui/src/render/mod.rs:3078`、`crates/shadow-core/src/agent/hooks.rs:242`、`crates/shadow-rollout/src/store.rs:3141` | 消费面已就绪，缺的是生产者接线；属未实现而非设计排除（已在第 2 表登记） |
| `McpTrust` 枚举退役（信任分级仅 `McpTool.trusted` bool） | `specs/shadow-033-...spec.md`（2026-09-27 MC-5 修订） | 既定退役，非差距 |
| 权限决策管线本身 | `specs/shadow-033-...spec.md` 排除范围 | 归属 007，非本 crate 差距 |
| Linux 沙箱 | `specs/shadow-033-...spec.md` 排除范围 | 归属 032 |
