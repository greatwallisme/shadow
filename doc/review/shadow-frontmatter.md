# 审核报告：shadow-frontmatter（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码 + 旧 finding 逐条复核 + 消费点核对；未跑 cargo） |
| crate 规模 | 296 LOC，1 源文件（`src/lib.rs`；`#[cfg(test)]` 起于第 133 行，实现+rustdoc 约 132 行、内联测试 17 个用例）；另 `CLAUDE.md` + `Cargo.toml`；`tests/` 目录为空 |
| 依赖位置 | 依赖图最底层，`[dependencies]` 为空（零依赖）被依赖方（消费点核对）：`shadow-agents`、`shadow-skills`、`shadow-instructions`、`shadow-memory`、`shadow-core`（`memory/mod.rs`）用 `split`/`parse_list`，`shadow-config` 用 `parse_bool` |
| 参照合约 | `specs/shadow-220-frontmatter-split-semantics.spec.md`（块切分，11 场景）；`parse_list` 另锚 shadow-017 / 023，`parse_bool` 另锚 shadow-018（AG-7） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁（test/clippy/fmt/lifecycle）；未在真实 Windows checkout 实测 CRLF/BOM；未审非 `---` 形式的 frontmatter（HTML 注释式等，spec 已排除） |

## 0. 结论摘要

旧报告六项 finding 本轮**逐条复核后确认全部已处理，无残留**：FM-1 的 `find_close` 已改为按位置择先（`src/lib.rs:46-73`），FM-2 的 EOF 尾随 CR 消费（`src/lib.rs:61-62`），FM-3 的 BOM 剥离（`src/lib.rs:23-24`），FM-4 的定界符尾随空白容忍（`src/lib.rs:26-27,51,61`）四项均带对应回归测试（`src/lib.rs:180-235`）；FM-5 由新建合约 `specs/shadow-220-frontmatter-split-semantics.spec.md`（11 场景全有测试函数）与 `crates/shadow-frontmatter/CLAUDE.md` 语义段补上；FM-6 经用户定夺维持双形态并在 `split` rustdoc（`src/lib.rs:75-79`）与合约中钉死。核心切分 `split` 本轮未发现新的 P1/P2：零拷贝借用返回、全函数无 panic 路径、按位置择先的语义经逐例推演成立。本轮新发现 5 条，全部 P3/P4，集中在 `parse_list` 的引号/括号语义未闭合、`find_close` 一处冗余判定、crate 级 rustdoc 契约声明缺口与 `parse_bool` 一次微分配。

严重度表（本轮新发现）：

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| NF-1 | P3 | `parse_list` 引号在分词之后才剥离，不阻止空白/逗号切分（`["a b"]`→`["a","b"]`） | `src/lib.rs:95-122` |
| NF-2 | P4 | `parse_list` 括号贪婪剥离且不校验配对，`[[a]]`/`a]` 被静默接受或截断 | `src/lib.rs:98-99` |
| NF-3 | P4 | `find_close` EOF 臂 `after_ws.is_empty()` 为冗余子条件（`all` 对空迭代器恒真） | `src/lib.rs:61` |
| NF-4 | P4 | 模块 rustdoc 未声明「frontmatter 保留尾随 `\r`、消费方必须 trim」与「仅支持 LF/CRLF」两条契约 | `src/lib.rs:1-16` |
| NF-5 | P4 | `parse_bool` 每次调用经 `to_ascii_lowercase()` 分配临时 String | `src/lib.rs:126` |

（旧 FM-1~FM-6 于专属合约 `shadow-220` 与代码/测试中均已收口，无「仍存在」条目。）

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| FM-1 | P1 `find_close` 按模式优先级（先 LF 后 CRLF）取闭合点，CRLF 文件正文含 `---` 时被吞 | **已修复** | 重写为 `for (start, _) in rest.match_indices('\n')` 逐换行候选、首个合法闭合行即返回（`src/lib.rs:46-73`）；回归测试复刻旧反例 `"---\r\nname: x\r\n---\r\nbody\n---\nmore"` 与 `"---\nfoo\n---\r\nbar\n---\nbaz"`，断言 `body` 保完整（`src/lib.rs:180-192`） |
| FM-2 | P3 EOF 前尾随 CR 未被消费，残留 body | **已修复** | EOF 臂由旧 `trim_end_matches` 派生改为 `rest.len() - start` 全消费（`src/lib.rs:61-62`）；测试 `split("---\nname: x\n---\r")` → `body == ""`（`src/lib.rs:194-201`） |
| FM-3 | P3 无 BOM 容错，带 UTF-8 BOM 文件静默判为无 frontmatter | **已修复** | `open_len` 先 `content.strip_prefix('\u{feff}').unwrap_or(content)` 计 BOM 偏移（`src/lib.rs:23-24`）；LF/CRLF 两形态测试（`src/lib.rs:203-214`） |
| FM-4 | P3 定界符尾随空白（`--- `）不识别且未文档化 | **已修复** | 开定界符 `after.trim_start_matches([' ', '\t'])`（`src/lib.rs:26-27`）、闭定界符 `after_delim.trim_start_matches([' ', '\t'])`（`src/lib.rs:51-52`）、EOF 形并入尾随空白判定（`src/lib.rs:61`）；含空格/tab/CRLF/EOF 四例测试（`src/lib.rs:216-235`） |
| FM-5 | P2 单源切分规则无专属合约冻结 | **已修复** | 新建 `specs/shadow-220-frontmatter-split-semantics.spec.md`（11 场景，逐一对应同名测试）；`crates/shadow-frontmatter/CLAUDE.md` 语义段重写，声明「块切分语义由 shadow-220 合约冻结」 |
| FM-6 | P3 空 frontmatter 两写法（`---\n---` 拒、`---\n\n---` 收）处理不一致 | **已变更（有意冻结）** | `split` rustdoc 明写两形态不统一并锚 shadow-220（`src/lib.rs:75-79`）；测试分别钉死拒绝（`src/lib.rs:170-178`）与空块（`src/lib.rs:237-243`）；合约 `已定决策` 条「空 frontmatter 双形态历史行为冻结」 |

旧报告「通过的检查项」再核：单源无旁路（见 §6）与零依赖仍成立。

## 2. 本轮新发现

### NF-1（P3）`parse_list` 引号在切分后剥离，不参与分词/分词保护

- 位置：`src/lib.rs:95-122`
- 详细分析：无论「无逗号按空白切」还是「有逗号按逗号切」，实现都是**先切分、后对每个条目 `trim_matches('"').trim_matches('\'')`**（`src/lib.rs:104-105`、`src/lib.rs:110-113`）。因此引号只做首尾剥离，不会把 `"a b"` 视为一个整体：
  - `parse_list("[\"a b\"]")` → `inner` 无逗号 → `split_whitespace` → `["\"a","b\""]` → 去引号 → `["a","b"]`（期望一个条目 `a b`）。
  - `parse_list("[\"a,b\", c]")` → 含逗号 → `split(',')` → `["a","b","c"]`（引号内的逗号未受保护）。
  - rustdoc 仅写「Surrounding quotes are stripped per entry」（`src/lib.rs:91-92`），据此读者会误以为引号具备分组语义。
- 影响面：`parse_list` 现被 skills `paths`/`allowed-tools`（`crates/shadow-skills/src/skill.rs:253,291`）、agents `tools`/`mcpServers`/`disallowed_tools`（`crates/shadow-agents/src/agent.rs:262`）、instructions `paths`（`crates/shadow-instructions/src/loader.rs:651`）消费；这些字段均为工具名/glob/mcp 名，不含空格与逗号，**当前无生产路径触发**，故定 P3 而非 P2。
- 建议修法：二选一并写清契约——(a) 实现引号感知的切分（在 `split_whitespace`/`split(',')` 前先按 `"`/`'` 做一次分组扫描）；或 (b) 在 rustdoc 明确「引号仅剥离首尾、不具备分组保护语义」，并把 `["a b"]` 记为已知边界。若走 (a)，需同步 shadow-017 的 `parse_list` 场景。

### NF-2（P4）`parse_list` 方括号贪婪剥离、不校验配对

- 位置：`src/lib.rs:98-99`
- 详细分析：`.trim_start_matches('[').trim_end_matches(']')` 会删除**任意数量**的首 `[` 与尾 `]`，且不要求配对：
  - `parse_list("[[a]]")` → `a`；`parse_list("[a]]")` → `a`（接受畸形输入）。
  - 更实质：一个以字符类开头的 glob 会被误剥前导 `[`。`parse_list("[a-c]*.rs")` → `trim_start_matches('[')` 吃掉字符类的 `[` → `a-c]*.rs`；而该串正是 skills `paths` 经 `parse_paths` 送 `glob::Pattern::new` 校验的输入（`crates/shadow-skills/src/skill.rs:291`）。
- 影响面：畸形输入被静默接受；字符类开头的 glob 被破坏（会得到错误 pattern 或误报 invalid glob）。实际用户少写 `[` 开头的 glob，故 P4。
- 建议修法：只剥一层且成对——先判 `strip_prefix('[')` 与 `strip_suffix(']')` 是否同时成立再剥，否则保留原串交各自消费方（glob 编译器）校验。

### NF-3（P4）`find_close` EOF 臂 `after_ws.is_empty()` 冗余

- 位置：`src/lib.rs:61`
- 详细分析：`after_ws.is_empty() || after_ws.bytes().all(|b| matches!(b, b'\r' | b' ' | b'\t'))`——`Iterator::all` 对空迭代器返回 `true`，故左项恒被右项覆盖，属死子条件。行为正确，仅表达冗余（`src/lib.rs:53-59` 的注释也只用「`all` 臂」表述）。
- 建议修法：删除 `after_ws.is_empty() ||`，或保留但补一句「显式表达空串亦属 EOF 闭合」的注释。

### NF-4（P4）模块 rustdoc 未声明两条跨 crate 契约

- 位置：`src/lib.rs:1-16`
- 详细分析：模块级 rustdoc 列举了「BOM 剥离 / CRLF 容错 / 尾随空白 / 位置择先 / 末行闭合」，但未写两点：
  1. CRLF 文件下返回的 `frontmatter` **保留尾随 `\r`**，消费方必须 trim——该契约只在合约场景「CRLF 文件解析基线（消费方 trim 契约）」与各消费方注释里，crate 自身 rustdoc 缺位。由此派生一个易踩点：CRLF 的**空块** `"---\r\n\r\n---\r\nbody"` 返回 `front == "\r"`（非 `""`），而 LF 的 `"---\n\n---\nbody"` 返回 `front == ""`；两者经消费方「跳过空白行」后等价，但直接比较 `front.is_empty()` 会得到相反结果。
  2. 仅识别 `\n` 与 `\r\n`（`src/lib.rs:28-33`、`src/lib.rs:63-66`），**经典 Mac 单 `\r`** 行尾既非开头也非闭合，整文件返回 `None`，文档未提。
- 建议修法：rustdoc 增列「返回值契约：frontmatter 末行可能带 `\r`，消费方需 trim/跳过空白行」与「行尾支持集：LF、CRLF（不含单 CR）」两行。

### NF-5（P4）`parse_bool` 每次调用分配临时 String

- 位置：`src/lib.rs:126`
- 详细分析：`value.trim().to_ascii_lowercase().as_str()` 为每次调用堆分配一个 String。`parse_bool` 被 config 热路径（`crates/shadow-config/src/lib.rs:824` 经其公开 `parse_bool` 每次取值调用）与 skills 每字段调用，属高频小函数。
- 建议修法：改为对去空白后的 `&str` 做 `eq_ignore_ascii_case` 逐个字面量匹配（`"true"|"yes"|"on"|"1"` 与 `"false"|"no"|"off"|"0"`），零分配，语义不变。

## 3. 性能优化建议

1. **`parse_bool` 去分配**（同 NF-5，`src/lib.rs:126`）：`to_ascii_lowercase()` 换 `eq_ignore_ascii_case` 链，单次省一次 String 分配；config 取值与 skills 每字段解析均受益。
2. **`parse_list` 返回所有权可后移**（`src/lib.rs:95-115`）：现对每个条目 `to_owned()` 生成 `Vec<String>`，而多数消费点只读随即消费（如 agents `list` 仅 `map`；instructions 直接赋 `paths`）。可考虑增设 `parse_list_ref(&str) -> Vec<&str>` 借用版或改 `Vec<Cow<'_, str>>`，让热配置路径免拷贝；因涉及 API/合约（shadow-017），属可选项。
3. **保持 `split` 零拷贝**（`src/lib.rs:81-85`）：`Option<(&str, &str)>` 借用返回、全程无分配，热路径设计正确，重构时应显式保持此不变量。
4. **`find_close` 单遍线性且无谓扫描**（`src/lib.rs:47-71`）：`match_indices('\n')` 只扫换行，`strip_prefix("---")` 不在行首时 O(1) 短路，`trim_start_matches` 仅在行首命中 `---` 后运行，总体 O(n)。无需改动；若担心超长单行可加「首个非 `-` 字节即 `continue`」的微短路，但收益可忽略。

## 4. 易用性优化建议

1. **`parse_list` 引号语义写清或实现**（NF-1）：当前 rustdoc 措辞会让使用者以为引号能分组；建议按 §2 NF-1 二选一收口，避免同一「单源列表语法」在 skills/agents 与未来消费方之间产生理解分歧。
2. **`parse_list` 括号包裹边界写清**（NF-2）：`[`…`]` 包裹与 glob 字符类同形，建议文档点名「包裹括号只剥一层」或改实现，减少 glob pattern 被误伤的排查成本。
3. **crate rustdoc 补两条契约**（NF-4）：把「尾随 `\r` 需 trim」与「仅 LF/CRLF」写进模块文档；这是消费方最容易踩的隐性契约，已在合约/消费方注释存在，唯 crate 自身缺位。
4. **错误可发现性**：crate 返回 `Option` 而未自建错误类型（符合极小面边界），BOM/尾随空白现已容忍，可考虑在 `CLAUDE.md` 的「边界」段补一句「本 crate 不做错误分类，`None` 即『无良构块』，缺字段/坏值由消费方报」，减少答案「为什么报 MissingFrontmatter」的排查成本。
5. **空 `tests/` 目录**：`crates/shadow-frontmatter/tests/` 为空目录（未被 git 跟踪），所有测试内联于 `src/lib.rs`。若团队约定集成测试放 `tests/`，可留一句说明；否则属可清理的卫生项（非缺陷）。

## 5. 稳定性优化建议

1. **补一条 `split` 往返性质测试**：断言对任意成功切分的输入，`open_line + front + sep + body == content`，且 `body` 中不存在比返回闭合点更早的 `---` 行。可把 FM-1 这类「取错闭合点」缺陷变成性质守护，而非只靠两个固定反例（`src/lib.rs:180-192`）。
2. **补 FM-4×FM-6 交互用例**：`"--- \n---\nbody"`（开定界符带尾空格 + 相邻定界符）应仍返回 `None`，确认尾随空白容忍未意外放宽相邻拒绝语义（`src/lib.rs:26-27` 与 `src/lib.rs:47` 的隐含前提）。
3. **补 CRLF 空块用例**：`"---\r\n\r\n---\r\nbody"` 的 `front == "\r"` 现无测试覆盖，建议连同 NF-4 的契约一起钉死，防止后续「统一空块」冲动误改（FM-6 已冻结）。
4. **panic-free 不变量显式化**：`split` 的所有切片点（`src/lib.rs:83`、`src/lib.rs:85`）均在 ASCII 定界符/find_close 计算出的边界上，无 panic 路径；建议在 rustdoc 或 crate 注释声明「本 crate 全函数无 panic」，并在 review checklist 中作为回归条件。
5. **输入上限留在消费方**：crate 自身不设大小上限（切分为 O(n) 零拷贝，风险低），instructions 已在 `MAX_DOC_BYTES` 预检（`crates/shadow-instructions/src/loader.rs` 的 oversized 臂），但 agents/skills/memory 直接 `read_to_string` 后切分——建议在各自消费方复核「超大文件是否先拒」，超出本 crate 范围，列为待核实项。

## 6. 通过的检查项

- **红线**：非测试代码无 `unwrap()`（`src/lib.rs:23` 为 `unwrap_or`，非 panic）、无 `todo!()`/`unimplemented!()`、无 `unsafe`；测试内 17 处 `expect("splits")` 合规。
- **lint 放宽**：`src/lib.rs` 无 `#[allow]`/`#[expect]`；`Cargo.toml` 无本地 `[lints]` 覆盖（`[lints] workspace = true`），未放宽任何标准。
- **单源旁路**：全仓 grep `strip_prefix("---")` 在 crate 外**零命中**；5 家消费点（`crates/shadow-agents/src/agent.rs:156`、`crates/shadow-skills/src/skill.rs:213`、`crates/shadow-instructions/src/loader.rs:631,728`、`crates/shadow-memory/src/lib.rs:114`、`crates/shadow-core/src/memory/mod.rs:208`）均经 `shadow_frontmatter::split`。
- **零依赖边界**：`Cargo.toml` 的 `[dependencies]` 为空，符合 `CLAUDE.md`「保持零依赖、极小面」；未混入领域字段知识。
- **零调用 API**：三个 public 函数 `split`/`parse_list`/`parse_bool`（`src/lib.rs:81,95,125`）均有真实消费方（见「依赖位置」），无死 API；均带 `#[must_use]`。
- **合约-测试对齐**：shadow-220 的 11 个场景 `测试:` 字段与 11 个同名内联测试函数逐一对应（`src/lib.rs:137-243`）。
- **`parse_bool`/`parse_list` 单源**：`parse_bool` 仅 config/skills 调用并指向本 crate（`crates/shadow-config/src/lib.rs:824`），无第二份手写布尔解析；`parse_list` 无第二份列表切分。

## 7. 建议优先级

1. NF-4：补模块 rustdoc 两条契约（尾随 `\r` trim、仅 LF/CRLF）——零风险、消除消费方最易踩的隐性契约缺口。
2. NF-1：为 `parse_list` 引号语义二选一定稿（实现分组或明确「无分组」）——单源语法语义需一致无歧义。
3. NF-2：`parse_list` 括号改为成对只剥一层——避免 glob 字符类被误剥。
4. NF-5：`parse_bool` 去分配——一处小改，config/skills 热路径受益。
5. NF-3：删除 `find_close` EOF 臂冗余子条件——纯卫生。
6. §5.1/5.2/5.3：补 `split` 往返性质测试、FM-4×FM-6 交互用例、CRLF 空块用例——把已冻结语义变成守护。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：220 冻结的 11 项块切分语义在实现中**全部落地**（FM-1~FM-6 已清），`split` 与设计一致；设计面差距仅在 220 主动排除的边界——`parse_list` 语义缺口（NF-1/NF-2）归 017 管辖且 crate rustdoc 与实现有出入（NF-4），非 `---` 形式 frontmatter 与消费方错误文案明确 excluded。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| specs/shadow-220-...:23 | 闭合点按位置择先（最早的合法闭合行胜出，混合行尾无 LF 优先于 CRLF） | 实现（逐换行候选扫描） | 一致 | `crates/shadow-frontmatter/src/lib.rs:46-73` |
| specs/shadow-220-...:25 | BOM 容错：剥离一次 UTF-8 BOM 再判 `---` | 实现 | 一致 | `crates/shadow-frontmatter/src/lib.rs:23-24` |
| specs/shadow-220-...:26 | 定界符尾随空白容错（开/闭，含 EOF 形） | 实现 | 一致 | `crates/shadow-frontmatter/src/lib.rs:26-27,51-52,61` |
| specs/shadow-220-...:27 | EOF 闭合：末行 `---` 无尾换行仍闭合；闭合行后仅剩尾随 CR/空白一并消费 | 实现 | 一致 | `crates/shadow-frontmatter/src/lib.rs:61-62` |
| specs/shadow-220-...:28 | 空 frontmatter 双形态历史行为冻结（`---\n---` 拒、`---\n\n---` 空块） | 实现，rustdoc 明写不统一并锚 220 | 一致 | `crates/shadow-frontmatter/src/lib.rs:75-79` |
| specs/shadow-220-...:33 | 单源无旁路：五家消费方均经 `split` 取块，仓库内禁止自建 `strip_prefix` 切分 | 实现（crate 外 `strip_prefix("---")` 零命中） | 一致 | `crates/shadow-frontmatter/CLAUDE.md:1-9` |
| specs/shadow-220-...:30,52（排除范围） | `parse_list` 列表值语法**不在本合约内**（锚 shadow-017） | rustdoc 称「Surrounding quotes are stripped per entry」，实际引号不参与分词（`["a b"]`→`["a","b"]`）；方括号贪婪剥离（`[[a]]`/`[a-c]*.rs` 被误剥） | 部分实现/文档未回改（属 017 管辖面） | `crates/shadow-frontmatter/src/lib.rs:88-122`（NF-1/NF-2） |
| specs/shadow-220-...:30（字段集不在本合约） | 字段集留各消费 crate | 消费方错误文案与字段必备性确不在本 crate | 一致（设计边界） | `specs/shadow-220-frontmatter-split-semantics.spec.md:53` |
| crate 级契约（模块 rustdoc） | 应声明「CRLF 下 frontmatter 保留尾随 `\r`、消费方必须 trim」与「仅识别 LF/CRLF（单 CR 不支持）」 | 模块 rustdoc 未声明这两条跨 crate 契约 | 文档未回改（缺位） | `crates/shadow-frontmatter/src/lib.rs:1-16`（NF-4） |
| specs/shadow-220-...:30,52（parse_list 管辖外） | `parse_bool` 非本合约面 | 实现正确（config/skills 单源）；每次调用 `to_ascii_lowercase()` 分配临时 String | 一致（可优化，非差距） | `crates/shadow-frontmatter/src/lib.rs:126`（NF-5） |

### 明确 deferred / excluded（非差距）

| 设计出处 | 设计面 | 性质 |
| --- | --- | --- |
| specs/shadow-220-...:50-54 排除范围 | `parse_list` 列表值语法（017 锚定）、消费方错误文案与字段必备性、非 `---` 形式的 frontmatter（HTML 注释式等） | 明确 excluded |
| specs/shadow-220-...:42-48 Forbidden | 不新增依赖、不落领域字段知识、不改 `parse_list`、不统一空 frontmatter 双形态、不改五家消费方调用点 | 约束，实现一致 |
| read 报告 §4.5 | 空 `tests/` 目录（测试全内联于 `src/lib.rs`） | 卫生项，非设计差距 |
