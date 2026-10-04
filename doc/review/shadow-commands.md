# 审核报告：shadow-commands（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码 + 旧 finding 逐条复核 + 生产路由/分派面核对；未跑 cargo） |
| crate 规模 | 825 LOC / 3 文件（`commands.rs` 532 + `lib.rs` 11 + `tests.rs` 282） |
| 依赖位置 | 依赖 `mlua` + `serde_json` + `thiserror` + `shadow-lua`；不依赖 `shadow-protocol`/`shadow-core`/`shadow-flags`。全仓唯一依赖方是 `shadow-cli`（`Cargo.toml:78`），消费面集中在 `interactive.rs` |
| 参照合约 | 主 014；关联 142（补全描述）/207（Minimal 过滤）/221（`/experimental`）/226（MCP prompt 命令）/230（`/cd`）/232（`/add-dir`）。189/229/231 经文本核对与 `shadow-commands` 无关（189 工具面、229 hooks 事件面、231 serve 控制面，均未触本 crate） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未做交互会话实测；未审 `shadow-lua/src/sandbox.rs` 沙箱实现内部、`shadow-mcp/src/client.rs` 网络面内部 |

## 0. 结论摘要

分派核心（注册 / 查找 / `dispatch_line` 词法 / 插件命名空间 / `Builtin` 穷举 + `description()` 穷举）依旧干净、无 `unwrap`/`todo!`/占位、无 file 级 lint 放宽。但**旧报告的 5 条 finding 全部仍存在**：014 声明的自定义命令交付面（markdown / Lua / plugin）在生产**仍无加载器**（`Command::Markdown`/`Command::Lua`/`lua_command`/`register_plugin` 全仓零生产构造点，仅测试手工 `register`）；11 个内建命令中 10 个的 `run_builtin` 分支在生产不可达（`route_submit` 先行拦截，且**仍不存在**非交互 dispatcher 消费者），其 doc 反复声称的「only serves non-interactive dispatchers」依旧是无消费者的自述。230/232 新增的 `Cd`/`AddDir` 只是让「不可达分支」从 7 个涨到 10 个。本轮新发现集中在「所谓单源 tokenizer 实为四处手写」与「Lua 命令分派绕过 227 阻塞纪律」两处漂移，及若干 API 卫生问题。无 P1。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| CM-1 | **P2**（旧，仍存在·部分缓解） | 自定义命令（markdown / Lua / plugin）生产仍无加载路径，014 两条交付场景仍由手工 `register` 的单元测试自证 | `commands.rs:54,56-59,367-371`；`shadow-lua/src/tool.rs:275-286`；`shadow-config/src/reload/tests.rs:265-289` |
| CM-2 | **P2**（旧，仍存在） | 11 内建中 10 个 `run_builtin` handler 生产不可达，doc 声称的「non-interactive dispatcher」消费者不存在 | `commands.rs:177-192,288-363` vs `interactive.rs:8666-8828` |
| CM-3 | P3（旧，仍存在） | 014 critical 场景「`/status` 输出会话统计」仍由 stub 串自证 | `tests.rs:34-41`；`commands.rs:290-293` |
| CM-4 | P4（旧，仍存在） | `register`/`register_plugin` 同名静默覆盖，无冲突结构守卫 | `commands.rs:194-196,199-210` |
| CM-5 | P4（旧，仍存在） | 空命令名 `/`（`parse_command_line` 产出 `""`）错误文案出现空反引号 | `commands.rs:242-249,380-384` |
| N-1 | **P3**（新） | `parse_command_line` 只按空格切分，与三处「按任意空白切分」的拦截 tokenizer 漂移；MCP prompt 命令用制表符分隔即被误报 unknown（生产可达） | `commands.rs:380-384` vs `interactive.rs:8352,8381,9066` |
| N-2 | P3（新·潜伏） | `Command::Lua` 分派在 async 提交路径上同步跑 Lua VM，未走 227 的 `spawn_blocking` 纪律；CM-1 一落 loader 即变真实停摆 | `commands.rs:269-286` vs `shadow-lua/src/tool.rs:71-100` |
| N-3 | P4（新） | `CommandDispatcher::default()` 是空表、`new()` 是 11 内建，语义分叉无文档 | `commands.rs:172-192` |
| N-4 | P4（新） | `dispatcher_for_profile` Minimal 循环漏列 `reload`，与「走同一全量枚举」注释不符（当前被过滤表 + 全集合测试掩盖） | `interactive.rs:8266-8294` |
| N-5 | P4（新） | 非交互分派器遇 `Command::McpPrompt` 返回 `Output`（成功外形）却未执行，未来非交互消费者无法区分「已展开」与「未执行」 | `commands.rs:264-268` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| CM-1 | 自定义命令（markdown / Lua）生产无可达加载路径 | **仍存在（部分缓解）**：仍无 loader；`Command::Markdown` 仅 `shadow-config/src/reload/tests.rs:271` 一句注释提及「zero production constructors」，`grep` 全仓无生产构造点；Lua 侧新增诊断告警（`tool.rs:275-286`）不再静默丢弃；228 合约与 config 注释明示 v1 无文件自定义命令面，但 **014 合约与 `shadow-commands/CLAUDE.md:5`、crate 头注仍宣称已交付** | `commands.rs:1-6,54,56-59,367-371`；`tests.rs:43-76,96-113`；`tool.rs:220,275-286`；`shadow-config/src/reload/tests.rs:271`；`crates/shadow-commands/CLAUDE.md:5` |
| CM-2 | 8 内建里 7 个 handler 生产不可达 | **仍存在**：现注册 11 个（`status/help/compact/dream/remember/effort/rewind/experimental/reload/cd/add-dir`），`route_submit` 拦截其中 10 个，**唯 `help` 经 `run_builtin` 执行**；全仓仍无 `shadow_commands` 的非交互消费者（唯一依赖方 `shadow-cli` 仅 `interactive.rs`），`run_builtin` 各分支 doc 的「non-interactive dispatchers」消费者依旧不存在 | `commands.rs:177-192,288-363`；`interactive.rs:8666-8828,5927`；`shadow-cli/Cargo.toml:78` |
| CM-3 | 014 critical 场景由 stub 自证 | **仍存在**：`test_builtin_command_dispatch` 仍只断言 `"status"`/`"command"` 两子串，未接触真实 190 面板 | `tests.rs:34-41`；`commands.rs:290-293` |
| CM-4 | `register` 无冲突防护 | **仍存在**：`register` 仍 `insert` 静默覆盖；`register_plugin` 同。MCP 注册路径自行先 `get` 判重（`interactive.rs:5461-5464`），但通用 API 缺口未封 | `commands.rs:194-196,199-210`；`interactive.rs:5454-5479` |
| CM-5 | 空命令名 `/` 错误文案 | **仍存在**：`parse_command_line("/")` 产出 `("","")`，`dispatch("")` → `UnknownCommand{name:""}`，Display 渲染 `` unknown command `/` `` | `commands.rs:11-13,242-249,380-384` |

## 2. 本轮新发现

### N-1（P3）`parse_command_line` 非真单源：空格 vs 任意空白

**位置**：`crates/shadow-commands/src/commands.rs:376-384`；`crates/shadow-cli/src/interactive.rs:8352,8381,9066`

`parse_command_line` 的 doc 自称「the single tokenizer both `dispatch_line` and every host-side intercept consume」，实现却是 `rest.split_once(' ')`（只认空格）。而同仓至少三处拦截各自手写 tokenizer 且按**任意空白**切分：

- `skill_line_override`：`line.trim().strip_prefix('/')?.split_whitespace().next()?`（`interactive.rs:8352`）
- `host_args_notice`：`split_once(char::is_whitespace)`（`interactive.rs:8381`）
- `skill_slash_activation_event`：`split_whitespace().next()?`（`interactive.rs:9066`）

后果不仅是「单源」文档失实，而是可复现的行为分歧：MCP prompt 命令在生产被注册进 dispatcher（`interactive.rs:5454-5479`），但 `mcp_prompt_expansion` 用 `parse_command_line` 取名字（`interactive.rs:5338`）。提交 `/mcp__docs__review<TAB>world`（制表符）时，`skill_line_override`/`host_args_notice` 按空白切出名字、不接管，落到 `mcp_prompt_expansion` 却把 `"mcp__docs__review\tworld"` 当整名，`dispatcher.get` 落空 → 返回 `None` → 最终 `dispatch_line` 报 `unknown command /mcp__docs__review\tworld`，而同一行用空格分隔即正常展开。注册了却报 unknown，属真实（虽低频）缺陷。

**建议修法**：`parse_command_line` 改为 `rest.split_once(char::is_whitespace).unwrap_or((rest, ""))`，并把 `skill_line_override`/`host_args_notice`/`skill_slash_activation_event` 统一改成消费 `parse_command_line`，兑现注释里的「one source, one shape」；或如实收回该注释。

### N-2（P3·潜伏）`Command::Lua` 分派未遵守 227 阻塞纪律

**位置**：`crates/shadow-commands/src/commands.rs:269-286`；对照 `crates/shadow-lua/src/tool.rs:71-100`

Lua 工具执行在 `tool.rs:85` 显式走 `tokio::task::spawn_blocking`，注释（`tool.rs:71-84`，合约 227）说明「json 转换 + 沙箱调用 + 结果渲染整面都在 blocking 池，任何一步留在 async worker 都可能把 worker 钉满一个沙箱超时」。而 `CommandDispatcher::dispatch` 的 Lua 分支直接 `sandbox.json_to_lua(...).and_then(|v| sandbox.call(...)).map(|v| lua_text(...))` **全在调用线程同步执行**；`submit_route` 是 async 上下文（`interactive.rs:5927` 直接 `dispatcher.dispatch_line(&line)`），一个 Global 层调用 `shadow.http` 的 Lua 命令即可钉住交互事件循环整段超时。

当前因 CM-1（无生产 loader）使该路径不可达，故定 P3 而非 P2；但这是与 227 纪律的结构性不一致，CM-1 一落 loader（哪怕只落 markdown，Lua 侧也在计划内）即升级为真实停摆。

**建议修法**：把 Lua 分派体搬入 `spawn_blocking`（与 `LuaTool::run` 同形），或在 `Command::Lua` 的消费面（`interactive.rs` Command 臂）用 `spawn_blocking` 包 `dispatch_line`。

### N-3（P4）`CommandDispatcher::default()` 与 `new()` 语义分叉且无文档

**位置**：`crates/shadow-commands/src/commands.rs:172-192`

`CommandDispatcher` `#[derive(Debug, Default)]`，`Default::default()` 得到**空表**，而 `new()` 注册 11 个内建。测试大量用 `default()` 是有意为之（`tests.rs:120,189`），但 API 无任何注释说明「`default()` 空 / `new()` 全内建」，调用方极易在非测试代码里误用 `default()` 拿到零内建分派器。合约 014「不引入与内建命令冲突的顶层命令名」在有 `new()` 的同时暴露 `default()` 缺口，语义上自相矛盾。

**建议修法**：提供 `CommandDispatcher::empty()` 显式空表，`Default` 改为委托 `new()`，或至少补一行 doc 说明分叉意图。

### N-4（P4）Minimal 表与「全量枚举」注释不符（`reload` 漏列）

**位置**：`crates/shadow-cli/src/interactive.rs:8266-8294`

注释（8269-8276）声称 Minimal「walks the SAME full stock enumeration and drops the names the filter denies」，但循环体只列了 10 个名字，**没有 `reload`**（`CommandDispatcher::new()` 有 11 个，`commands.rs:177-192`）。当前行为恰因 `reload` 在 `MINIMAL_FILTERED_BUILTINS`（`interactive.rs:8233`）而被全集合测试（`interactive.rs:19452-19471`）掩盖：expected 与 actual 都不含 `reload`，测试仍绿。风险是「注释的可信度」而非现网行为——若将来把 `reload` 移出过滤表，Minimal 面会静默缺失该内建（同文件另一条注释 `8270-8273` 恰好警告的正是这类漏列）。

**建议修法**：把 `("reload", Builtin::Reload)` 补进枚举循环；`builtin_command_allowed` 自会过滤，注释随即成真。

### N-5（P4）非交互面把「未执行的 MCP prompt 节点」渲染为成功外形

**位置**：`crates/shadow-commands/src/commands.rs:264-268`

`dispatch()` 对 `Command::McpPrompt` 返回 `CommandResult::Output("mcp prompt: interactive only …")`，即 `output()` 为 `Some`、语义等价「成功」。`mcp_prompt_expansion`（`interactive.rs:5343`）在交互面先拦截，故当下无妨；但注释自陈「A dispatcher that still sees the node reports the routing contract instead of pretending to expand」，返回 `Output` 恰恰是「未执行」被包成「有输出」，未来任何非交互消费者无法据 `CommandResult` 区分「展开成功」与「节点未执行」。合约 226 允许此形状，属设计欠清晰。

**建议修法**：为「未在该面执行」增设显式结果形态（如 `CommandResult::NotExecuted`/`Error(Execution)`），或至少让该串以 error 语义返回，避免 `output().is_some()` 误判成功。

## 3. 性能优化建议（命令解析、注册、补全、热路径）

1. **解析热路径零分配（当前达标，宜钉住）**：`parse_command_line` 返回 `&str` 借用（`commands.rs:380-384`），`dispatch_line`/`mcp_prompt_expansion` 无解析分配；建议在 `tests.rs:234` 附近补一条「返回借用、无 `to_owned`」的结构断言，防未来改成 owned `String`。
2. **`/help` 每次提交重建字符串**：`run_builtin(Help)` 每次 `self.names().collect::<Vec<_>>().join(", ")`（`commands.rs:296-298`）。提交频次低，可忽略；但若改为「名称 + 描述」（见第 4 节建议 1），应改为复用 `entries()` 一次的单个 `String` 缓冲，避免 `format!` 嵌套。
3. **补全源重建分配**：`rebuild_completion_sources`（`interactive.rs:5484-5494`）每次把全部 `entries()` 克隆成 `(String,String)`。目前仅 boot 与 MCP prompt landing 触发（`interactive.rs:4247-4253`），非 per-keystroke，可接受；建议在 doc 注明「仅装配/落地触发」，防止未来并入按键路径。
4. **`completion_slash_entries` 去重是 O(dispatcher × host)**：`interactive.rs:8325-8338` 对每个 host 行线性扫 dispatcher 条目。host 表仅 6 行、可忽略；若 MCP prompt 数量增长，此处随 prompt 数线性，建议改为一次 `BTreeSet`/`HashSet` 建索引。属预防性。
5. **`dispatch` 的 MCP prompt 检测**：`get(name)` 为 `BTreeMap` O(log n)，无问题；`register_mcp_prompt_commands`（`interactive.rs:5454-5479`）逐条 `get` + `register` 亦为 O(n log n)，落地一次性，无需优化。

## 4. 易用性优化建议（命令文案、usage、参数校验、补全菜单）

1. **`/help` 输出既不完整也无描述**：`Builtin::Help` 只列 dispatcher 名字（`commands.rs:296-298`），因此**不含** host-only 命令（`exit/quit/clear/reset/new/mcp`，`interactive.rs:8171-8189`）与 route-only 命令（`/resume`、`/rename`，`interactive.rs:8759-8778`）；同时把 `mcp__server__prompt`、`plugin:name:cmd` 原样拼进逗号串。建议让交互面接管 `/help` 的渲染，输出 `名称 — 描述` 两列并合并 host 表（描述已由 `entries()`/`HOST_SLASH_TABLE` 提供），或至少把 MCP/插件命名空间归组显示。
2. **route-only 命令不可补全**：`/resume`、`/rename` 既不在 dispatcher（`commands.rs:177-192`）也不在 `HOST_SLASH_TABLE`（`interactive.rs:8171-8189`），因此补全菜单完全看不到（`interactive.rs:19503-19509` 的测试注释承认 `/resume` 无菜单行）。建议至少把这两条加入 host 表（hidden 亦可，`visible:false`），保留可发现性。
3. **MCP prompt 缺必填参数提示不携 usage 位次**：`mcp_prompt_expansion` 的拒绝文案只列缺失参数名（`interactive.rs:5358-5364`），不告诉用户参数顺序/其余可选参数。建议改为 `` mcp prompt `name` requires: <required...>; usage: /name <arg1> <arg2> … ``，把 `arg_names` 声明序一并展示。
4. **空命令名文案（CM-5）**：`/` 或 `/   ` 报 `` unknown command `/` ``（`commands.rs:11-13`）。建议在 `dispatch_line` 对空名短路为专门文案（如 `` empty command — type `/help` ``），或让 `parse_command_line` 对空 rest 返回 `None` 走「expected a `/command` line」。
5. **`/status`、`/rewind`、`/reload`、`/dream` 的多余参数被静默吞掉**：`route_submit` 对它们统一 `let _ = rest;`（`interactive.rs:8712,8790,8802`）。对 `/mcp` 这类 argument-free 命令已有 `host_args_notice` 给出「takes no arguments」（`interactive.rs:8373-8389`），但同类的 `/status foo` 却无声忽略，体验不一致。建议统一为「忽略并保留现状」或「给出 takes no arguments」二选一。

## 5. 稳定性优化建议（解析健壮性、冲突处理、profile/Minimal 门控）

1. **tokenizer 收敛（N-1）**：见第 2 节，建议把四处手写 tokenizer 收到 `parse_command_line` 一处，杜绝「拦截认、分派不认」的错误路径。
2. **Lua 分派阻塞纪律（N-2）**：见第 2 节，Lua 命令体与 Lua 工具体应共用同一「整面入 blocking 池」纪律。
3. **冲突守卫（CM-4）**：`register`/`register_plugin`（`commands.rs:194-210`）应拒绝已存在名字（返回 `Result` 或提供显式 `override` 通道）。MCP 路径已在调用点先判重（`interactive.rs:5461-5464`），但真正注册 API 无守卫；建议下沉到 `register` 自身，与 077「扩展撞名不劫持内建」精神一致。
4. **Minimal 门控复核（本轮通过）**：`/experimental` 以 `flags.is_none()` 代 Minimal 门（`interactive.rs:6278-6291`）、`/reload` 显式 `is_minimal()` 门（`interactive.rs:5966-5969`）、`/mcp` 门（`interactive.rs:5944-5957`）、`/cd`/`/add-dir` 保留仅在 watcher 面收窄（`interactive.rs:6031,6116`），与 207/230/232 的「retained/ filtered」矩阵一致；`reload` 漏列见 N-4。
5. **`Command::Markdown`/`Lua` 的「已定决策停在纸面」风险（CM-1）**：`shadow-config/src/reload/tests.rs:265-289` 已把 `ReloadKind::Command` 定性为「reserved primitive」，与 014 的完成条件正面冲突。建议二选一并落一条修订注：(a) 落 loader（markdown 目录扫描 + `take_registrations().commands` 经 `lua_command` 注册）并把 014 场景接到真实路径；(b) 若 v1 由 skills 取代，则在 014 与 `crates/shadow-commands/CLAUDE.md:5` 同步降级措辞、删除或显式标注 `Command::Markdown`/`Command::Lua`/`lua_command`/`register_plugin` 为预留。当前「代码里承认未实现、合约与 crate 文档仍声称已交付」的双口径是最应消除的漂移。
6. **`dispatch_line` 非 `/` 行的错误变体**：无前导 `/` 时返回 `Execution{name:""}`（`commands.rs:243-248`），与「未知命令」并非同类；调用方若按 `UnknownCommand` 分类会漏判。建议改用具名解析错误。

## 6. 通过的检查项

- **无 `unwrap()`/`todo!()`/`unimplemented!()`**：`shadow-commands/src` 生产代码零命中；`expect`/`panic!` 仅在 `#[cfg(test)]` 内（`commands.rs:473,523`；`tests.rs:19,38,59,64,70,157,267,280`）。
- **无 file 级 lint 放宽**：`shadow-commands/src` 无 `#![allow]`/`#![expect]`；`interactive.rs` 相关处均为 item 级且带 `reason`（如 `interactive.rs:8663-8667,5315-5319,5480-5487`）。
- **穷举纪律**：`Builtin::description()`（`commands.rs:141-167`）与 `run_builtin`（`commands.rs:288`）均为穷举 `match`，新增内建必编译报错；`test_builtin_entries_carry_descriptions`（`commands.rs:474-497`）钉住运行面非空。
- **命令表锁步**：`test_minimal_command_surface_filtered`（`interactive.rs:19437-19509`）把 `dispatcher_for_profile(Minimal)` 的实际名集与「stock 表经 `builtin_command_allowed` 过滤」的期望名集比对，能捕捉 stock 表与 Minimal 循环的漏列（`reload` 因同时在过滤表而被掩盖，见 N-4）。
- **插件命名空间**：`plugin:<name>:<cmd>` 走 `PLUGIN_SEPARATOR` 单源（`commands.rs:17,199-210`），`test_plugin_namespace_isolation`（`tests.rs:96-113`）证同名 `cmd` 不冲突、顶层不泄漏。
- **MCP 命令面**：226 的 `mcp__<server>__<prompt>` 命名、`zip_prompt_arguments` 按位、description/required 携带、碰撞先注册者胜均有测试钉住（`tests.rs:119-232`；`interactive.rs:20228-20460`），清洗面在 `interactive.rs:5398-5410` 走 033。
- **未知命令**：返回结构化 `UnknownCommand`，`output()` 为 `None`（`commands.rs:44-50,254-257`），不误当成功。
- **Lua 结果渲染**：`lua_text` 对结构化返回走 `value_to_json`+`serde_json`，避免 `table: 0x…` 污染（`commands.rs:420-431`）。
- **`/experimental` 文案单源**：`Builtin::Experimental` 的 usage 串与 221 交互面同字节，`test_experimental_builtin_usage`（`commands.rs:463-478`）钉定 `/experimental [<name> [on|off]]`。
- **红线**：命令层不触系统提示拼装、不动 provider 缓存前缀、不引 SQLite/向量/Responses API（本 crate 无相关依赖与代码）。

## 7. 建议优先级

1. **CM-1**：确定自定义命令面去留（落 loader 或同步降级 014 与 crate 文档），消除双口径漂移。
2. **CM-2**：让 10 个不可达 handler 的 doc 如实（或落一个真实非交互消费者），停止声称不存在的消费者。
3. **N-1**：收敛 tokenizer 单源，修掉「注册了却报 unknown」的可达分歧。
4. **N-2**：Lua 命令分派纳入 227 阻塞纪律（与 CM-1 的 loader 同批落地）。
5. **CM-3**：把 014 critical 场景绑定到真实 190 面板测试，或如实降级层级。
6. **CM-4**：`register`/`register_plugin` 加冲突守卫。
7. **N-4**：补 `reload` 进 Minimal 枚举循环，使注释与实现同真。
8. **CM-5 + 易用性 1/2/3**：错误文案、`/help` 完整性、route-only 补全、MCP usage 提示。
9. **N-3 / N-5**：API 卫生（`empty()`/`Default` 语义、未执行结果形态）。

---
未验证事项：本轮为只读静态复审，未执行 `cargo build/test/clippy`，未跑交互会话实测 `/help`/MCP prompt 展开/自定义命令加载；N-1 的行为分歧由 tokenizer 逐字比对推断（制表符输入的端到端复现待实测），N-2 的不可达性由全仓 `grep`（`Command::Lua`/`lua_command`/`register_plugin` 零生产构造点）交叉确认。

## 8. 设计与实现差距（2026-10-04 补审）

一句话结论：命令分派内核与 226/230/232 的扩展面均已兑现；014 的核心交付面——「自定义命令以 markdown 文件或 Lua 脚本实现」——生产仍无加载路径，其两条完成场景靠手工 `register` 自证，且所宣称的非交互 dispatcher 消费者不存在。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `specs/shadow-014-slash-commands.spec.md:14-15` | 内建命令 + 用户自定义命令（markdown 或 Lua） | 分派体在位，但全仓无生产 loader；`Command::Markdown`/`Command::Lua` 仅测试构造 | 未实现 | `crates/shadow-commands/src/commands.rs:260,269,367-371`；`crates/shadow-commands/src/tests.rs:46,72`；`crates/shadow-commands/CLAUDE.md:7` |
| `specs/shadow-014-slash-commands.spec.md:35-40,49-58` | 完成场景 `test_custom_markdown_command` / `test_lua_command_execution`（层级=集成） | 实为单元替身：手工 `register` 后断言分派，无文件加载入口 | 部分实现 | `crates/shadow-commands/src/tests.rs:43-76` |
| `specs/shadow-014-slash-commands.spec.md:34-38` | critical 场景「`/status` 输出会话统计」 | 仍为 stub 串（`ready (N command(s) available)`），未接真实 190 面板 | 部分实现 | `crates/shadow-commands/src/commands.rs:290-293`；`crates/shadow-commands/src/tests.rs:34-41` |
| `specs/shadow-014-slash-commands.spec.md:60-77` | 插件命名空间 `plugin:<name>:<cmd>`、未知命令拒绝 | 已实现 | 一致 | `crates/shadow-commands/src/commands.rs:199-210,254-257`；`tests.rs:96-113` |
| `specs/shadow-226-mcp-client-capabilities.spec.md` | `mcp__<server>__<prompt>` 斜杠命令注册与补全 | 已实现 | 一致 | `crates/shadow-commands/src/commands.rs:260-268`；`tests.rs:119-232` |
| `specs/shadow-230-cd-primitive-cwd-changed-hook.spec.md:20-21` | `Builtin::Cd` 注册名 `cd`，非交互面回 usage 契约 | 已实现 | 一致 | `crates/shadow-commands/src/commands.rs:188`；`tests.rs`（`test_cd_builtin_reports_usage_contract`） |
| `specs/shadow-232-additional-working-dirs.spec.md:23-24` | `Builtin::AddDir` 注册名 `add-dir`，非交互面回 usage 契约 | 已实现 | 一致 | `crates/shadow-commands/src/commands.rs:189`；`crates/shadow-cli/src/interactive.rs:8802` |
| `crates/shadow-commands/src/commands.rs:288-363`（`run_builtin` doc） | doc 声称各分支服务「non-interactive dispatchers」 | 11 内建中 10 个 `run_builtin` 分支生产不可达（互动面 `route_submit` 先行拦截），且全仓无非交互消费者 | 偏离/待定夺 | `crates/shadow-commands/src/commands.rs:177-192,288-363`；`crates/shadow-cli/src/interactive.rs:8666-8828`；`crates/shadow-cli/Cargo.toml:78` |
| `specs/shadow-227-lua-sandbox-deadline-class-contract.spec.md`（阻塞纪律，本轮 N-2） | Lua 执行整面入 blocking 池 | `Command::Lua` 分派在 async 提交路径上同步跑 Lua VM（当前因无 loader 不可达） | 部分实现/潜伏 | `crates/shadow-commands/src/commands.rs:269-286` vs `crates/shadow-lua/src/tool.rs:71-100` |

明确 deferred / excluded（非差距）：

| 设计项 | 出处 | 状态 |
| --- | --- | --- |
| Lua 运行时本身 | `specs/shadow-014-slash-commands.spec.md:80` | 排除范围（合约 015） |
| Skills 的 `/skill-name` 显式调用 | `specs/shadow-014-slash-commands.spec.md:81` | 排除范围（合约 017） |
| 插件 marketplace 分发（第三级发现） | `doc/prd.md:703,953`；`doc/prd-non-v1-inventory.md` §二.6 | roadmap，非 v1 |
| 189/229/231 面 | 工具面 / hooks 事件面 / serve 控制面 | 经核对不触 `shadow-commands`，非本模块设计面 |
