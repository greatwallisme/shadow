# 审核报告：shadow-agents（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码与测试 + 旧 finding 逐条复核 + 生产调用链核对；未跑 cargo） |
| crate 规模 | 829 LOC / 4 个 `.rs`（`agent.rs` 264 + `loader.rs` 212 + `tests.rs` 343 + `lib.rs` 10）+ `Cargo.toml` 22 + `CLAUDE.md` |
| 依赖位置 | 依赖 `shadow-frontmatter`（path）+ serde / serde_json / thiserror；被 `shadow-core`（`spec_from_agent_definition`/`merge_agent_specs`，`crates/shadow-core/src/subagent/mod.rs:2133,2157`）、`shadow-config`（`reload_agents`，`crates/shadow-config/src/reload/report.rs:290`）、`shadow-cli`（`discover_agent_specs_typed`，`crates/shadow-cli/src/run.rs:1958`）消费 |
| 参照合约 | `specs/shadow-018-agents.spec.md`（9 场景）、`specs/shadow-026-subagents.spec.md:19`、`specs/shadow-164-m4-lua-agents-flags-extension-wiring.spec.md:75-83`、`specs/shadow-187-subagent-attribution-observability.spec.md:55`、`specs/shadow-228-hot-reload-wiring.spec.md`、`doc/prd.md:682-686` |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未审 `shadow-frontmatter` 内部实现（FM 有独立报告，仅核其对外语义）；未审 `shadow-core/src/subagent` 全量（仅核与 agent 定义相关的桥接/消费面） |

## 0. 结论摘要

上一轮（2026-09-20）10 条 finding（AG-1..AG-10）经 `982bac5`/`e0b307a`/`0ccb766` 三批次修复，**本轮逐条复核全部已修复，无一条仍存在**。AG-1 定案「认 PRD 正文接线」并在 PRD/注释/用户面三处同步；AG-2 六纸面键改为解析期硬拒绝；AG-3/AG-4/AG-5 补齐工具名核验与三层诊断；AG-6 死代码删除、场景重钉生产路径；AG-7 布尔解析收敛到 `shadow-frontmatter::parse_bool`；AG-8/AG-9/AG-10 文档与追溯钉对齐。

但代码在修复中引入了新的边角问题，且旧报告 AG-2 表格对 `mcpServers` 的「生效」判定有误——该字段仍是零消费的纸面键。本轮新发现 12 条：P2 一条（`mcpServers` 静默无效/过宽），P3 六条（热重载面漏校验、`initialPrompt` 缺蛇形别名、`tools: []` 语义陷阱、`maxTurns: 0` 静默空转、无身份定义无告警、AG-3 无测试无场景钉），P4 五条（doc 漂移、重复键、死 API、依赖归位、文案）。红线与代码纪律面全部通过。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| NA-1 | **P2** | `mcpServers` 解析/桥接/入指纹，但 `required_mcp_servers` 全仓零读取——过滤承诺未实现，子代理反而可触达父注册表全部 MCP 工具 | `agent.rs:245`，`core/subagent/mod.rs:105,2140`，`specs/shadow-026:19`，`doc/prd.md:686` |
| NA-2 | P3 | AG-3 工具名核验只在启动装配面，热重载换装 agents 后不再核验——热改出坏 `tools` 名无告警 | `crates/shadow-cli/src/reload.rs:181-344`，对照 `run.rs:2043` |
| NA-3 | P3 | `initial_prompt` 无蛇形别名，而兄弟键 `permission_mode`/`max_turns`/`disallowed_tools`/`mcp_servers` 都接受——写 `initial_prompt:` 被静默忽略 | `agent.rs:244` vs `205-206/219/237-239/246-248` |
| NA-4 | P3 | `tools:` / `tools: []` 均解析为空集，而空集语义是「全部工具放行」——想禁全部者得全部 | `agent.rs:236,260-264`，`core/subagent/mod.rs:658` |
| NA-5 | P3 | `maxTurns: 0` 通过校验，子循环 `0..0` 一次不跑，子代理静默空转 | `agent.rs:218-229`，`core/subagent/mod.rs:1311,1352` |
| NA-6 | P3 | 正文为空且无 `initialPrompt` 的定义照常注册进 `<available_agents>` 并可被派发，子代理零身份层，无任何告警 | `agent.rs:136-142`，`core/subagent/mod.rs:2160-2168` |
| NA-7 | P3 | AG-3 工具名告警无任何测试、也无 spec 018 场景钉（AG-4 测试存在但同样未被场景绑定） | `run.rs:2008-2047`；`specs/shadow-018` 场景表无对应项 |
| NA-8 | P4 | spec 164 字段映射清单仍写已退役的 `effort` | `specs/shadow-164:79` vs `specs/shadow-018:21` |
| NA-9 | P4 | frontmatter 同名键后者静默覆盖（`name: a\nname: b` → b） | `agent.rs:172` |
| NA-10 | P4 | `AgentRegistry::len` 零消费者，`is_empty` 仅测试消费 | `loader.rs:34,40` |
| NA-11 | P4 | `serde_json` 列生产依赖但仅 `tests.rs` 使用（`serde` 供 derive 仍必要） | `Cargo.toml:21`，`tests.rs:94` |
| NA-12 | P4 | 同层覆盖诊断文案「project layer … replaced the … project layer」自我重复、可读性差 | `loader.rs:80-88` |

严重度图例：P1=合约违反/崩溃/数据错误且生产可达；P2=明确缺陷；P3=健壮性/漂移/待定夺；P4=卫生。**旧 finding 仍存在：0 条。**

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据 |
| --- | --- | --- | --- |
| AG-1 | P1 正文被丢弃、与 PRD 冲突 | **已修复** | `agent.rs:118`（`prompt_body` 承载正文）、`136-142`（`identity_prompt`：`initialPrompt` 优先、缺省正文顶上）、`250`；桥接 `core/subagent/mod.rs:2122-2126,2146`；PRD `doc/prd.md:682`、spec `specs/shadow-018:16,21`、用户面 `shadow.toml.example:305-308` 三处同步 |
| AG-2 | P2 5 字段零消费者、`effort` 不生效 | **已修复**（但其中 `mcpServers` 行判定有误，见 NA-1） | `agent.rs:20` 六键入 `RETIRED_KEYS`、`176-184` 解析期报错；`tests.rs:99-117` `test_retired_keys_rejected_loudly`；`specs/shadow-018:21,107` |
| AG-3 | P2 `tools` 名单不校验 | **已修复** | `run.rs:2008-2047`（`agent_tool_warnings`/`report_agent_tool_warnings`）+ 装配点 `run.rs:3785`、`rpc.rs:378`、`serve.rs:526`、`interactive.rs:686-690`；有 MCP 待接线时延后至落地臂 `interactive.rs:4270-4277` |
| AG-4 | P2 `collect_dir` 静默吞 IO 错误 | **已修复** | `loader.rs:151-168`（目录读失败非 NotFound 才告警）、`172-181`（枚举中途错误）、`186-195`（文件读/非 UTF-8 失败）；`tests.rs:202-236` 两测试 |
| AG-5 | P2 同名覆盖无诊断 | **已修复** | `loader.rs:51-96,200-206`（`InsertOutcome` 双臂皆出诊断）；`tests.rs:151-201`（同层）、`236-260`（败者臂） |
| AG-6 | P3 `AgentRegistry::spawn` 死代码 + 错误语义错位 | **已修复** | 全 crate 无 `spawn`；场景重钉生产路径 `core/subagent/tests.rs:2623-2650`（`test_custom_agent_definition_spawns_by_name_restricted`）；`specs/shadow-018` agent-spawn 规则 |
| AG-7 | P3 布尔解析三份实现、两套集合 | **已修复** | 单源 `shadow-frontmatter/src/lib.rs:125-132`；`shadow-config/src/lib.rs:823-824`、`shadow-skills/src/skill.rs:258,268` 均改调；agent 侧原 `memory` 布尔字段已随 AG-2 退役 |
| AG-8 | P3 spec 写「`requiredMcpServers`」，实际键不存在 | **已修复** | `specs/shadow-018:16` 与 `specs/shadow-026:19` 均已写 `mcpServers`；`doc/prd.md:686` 同步 |
| AG-9 | P3 `AgentPriority::Flag` 被当 toml 兜底、语义不符 | **已修复** | `agent.rs:52-57` 文档已如实标注为 feature-flag 预留层；`with_toml` 全仓零命中（`e0b307a` 退役）；`specs/shadow-018:22`（2026-09-22b 修订） |
| AG-10 | P3 注释引「187-F11」不可追溯 | **已修复** | `specs/shadow-187-subagent-attribution-observability.spec.md:55` 补钉，明示 187-F11 语义与 018 身份层定案关系 |

逐条结论：AG-1/3/4/5/6/7/8/9/10 均为实修（有代码或文档落点，非笼统声明）；AG-2 主命题（六纸面键）实修，但其复核表把 `mcpServers` 误判为「生效」——实证该键同样零消费，单独列为 NA-1。

## 2. 本轮新发现

### NA-1（P2）`mcpServers` 是纸面键：过滤承诺零实现
- 位置：`crates/shadow-agents/src/agent.rs:245-249`，`crates/shadow-core/src/subagent/mod.rs:105,2140`，`specs/shadow-026-subagents.spec.md:19`，`doc/prd.md:686`。
- 详细分析：`mcpServers` 被解析进 `mcp_servers`（`agent.rs:245`），桥接时写入 `SubagentSpec.required_mcp_servers`（`core/subagent/mod.rs:2140`），并进指纹材料（`mod.rs:2117`）。但全仓对 `required_mcp_servers` 的引用只有「字段定义 / `Vec::new()` 默认 / 指纹 join / 赋值」四处，**没有任何读取点**（`grep -rn required_mcp .` 仅命中 `subagent/mod.rs:105,185,2117,2129,2140` 与测试）。子注册表装配 `child_registry_at_depth`（`mod.rs:637-683`）只按 `allowed_tools`/`disallowed_tools`/`main_agent_only`/深度过滤，不按 MCP server 过滤。因此若 MCP 工具已进父注册表，子代理会**无条件继承全部 MCP 工具**——用户写 `mcpServers: [docs]` 期望收窄，实际既没收窄也无提示，方向是「比承诺更宽」。
- 建议修法：三选一——(1) 在 `child_registry_at_depth` 按工具定义携带的 server provenance 对非 `required_mcp_servers` 的 MCP 工具做剔除，兑现 spec 026:19；(2) 若 MCP 子代理接线本就未落地，则把 `mcpServers` 与 AG-2 六键同策略处理（解析期报「暂未生效」或从格式摘除），不要留成静默无效键；(3) 至少在启动/重载装配点仿 `agent_tool_warnings` 出「`mcpServers` 尚未生效」告警。无论哪条，都需同步 spec 026/prd 或补测试，避免「文档说过滤、代码不过滤」的再次漂移。

### NA-2（P3）热重载面漏掉 AG-3 工具名核验
- 位置：`crates/shadow-cli/src/reload.rs:181-344`（尤其 `338-344` 换装），对照 `crates/shadow-cli/src/run.rs:2043-2047`。
- 详细分析：启动四装配面都调 `report_agent_tool_warnings`；而 `reload.rs` 在 `discover_agent_specs_typed`（`reload.rs:181-185`）得到 `fresh_specs` 后，只把 `agents_rescan_errors` 与 `reserved_skips` 转成 warning（`191-197`）、然后 `runner.swap_specs(swapped)`（`338-344`），**未调用 `agent_tool_warnings(fresh_specs, registry)`**。于是：启动时写坏 `tools` 名会告警，会话内热编辑同一文件改出坏名却静默——同一缺陷在两个入口结论不一致。
- 建议修法：在 `reload.rs` 的 agents apply 段（`338` 之前）对 `fresh_specs` 调 `crate::run::agent_tool_warnings(&fresh_specs, face.tool_context.registry())`，把结果并入 `outcome.warnings`（交互面已有 `warn_notice` 渲染路径）。

### NA-3（P3）`initial_prompt` 缺蛇形别名，独树一帜地静默
- 位置：`crates/shadow-agents/src/agent.rs:244`，对照 `205-206`（`permissionMode`/`permission_mode`）、`219`（`maxTurns`/`max_turns`）、`237-239`（`disallowedTools`/`disallowed_tools`）、`246-248`（`mcpServers`/`mcp_servers`）。
- 详细分析：四个兄弟键都接受 snake_case 别名，唯独 `initialPrompt` 只认 camelCase。用户按同样习惯写 `initial_prompt: ...` 时，该行不属未知键告警、也不属退役键拒绝，直接被 `fields` 忽略；由于正文此时生效，用户看到「定义能跑但角色指令不是想要的」，毫无线索。
- 建议修法：`fields.get("initialPrompt").or_else(|| fields.get("initial_prompt"))`，并补一条测试；或反向统一——把所有别名一并删除并文档只认 camelCase。二选一即可，忌留下「有的认有的不认」的现状。

### NA-4（P3）`tools:` / `tools: []` 等于「放行全部」
- 位置：`crates/shadow-agents/src/agent.rs:236,260-264`，`crates/shadow-core/src/subagent/mod.rs:658`。
- 详细分析：`parse_list`（`shadow-frontmatter/src/lib.rs:108-131`）对 `""` 与 `"[]"` 都返回空 `Vec`；admission 判定 `allowed = spec.allowed_tools.is_empty() || contains`（`mod.rs:658`）把空集当「全部允许」。因此想「不给任何工具」的用户写 `tools: []` 得到的是全部工具，恰好相反，且与 CLAUDE 语义直觉（空清单=无）冲突。`agent.rs:103` 的文档虽写「empty = all built-ins allowed」，但要求用户读到源码注释。
- 建议修法：区分「键缺席」与「显式空列表」。`tools: []` 应表达「零工具」（子代理走纯身份形态，或按 026 PR-6 触发空注册表诊断），`tools` 键缺席才代表不设限；或至少在 `tools` 值为空串/空列表时出诊断，避免静默反向。

### NA-5（P3）`maxTurns: 0` 通过校验，子代理零轮空转
- 位置：`crates/shadow-agents/src/agent.rs:218-229`，`crates/shadow-core/src/subagent/mod.rs:1311,1352`。
- 详细分析：`maxTurns` 只校验能否 `parse::<u32>`，`0` 合法并桥接为 `Some(0)`；`run_child` 用 `spec.max_turns.unwrap_or(1)`（`mod.rs:1311`）后 `for _turn_index in 0..max_turns`（`1352`），`0` 时循环不执行——子代理立即返回空报告，父模型收到一次无产出的委派且无异常。
- 建议修法：解析期拒绝 `0`（`detail: "maxTurns must be >= 1"`），与 `permissionMode` 的「非法值解析期报错」同一纪律。

### NA-6（P3）无身份层的自定义定义照常入清单、无告警
- 位置：`crates/shadow-agents/src/agent.rs:136-142`，`crates/shadow-core/src/subagent/mod.rs:2160-2168`。
- 详细分析：`identity_prompt()` 在正文空且无 `initialPrompt` 时返回 `None`，`spec_from_agent_definition` 写入 `system_prompt: None`。`merge_agent_specs`（`mod.rs:2157-2170`）只按内建同名跳过，不检查身份层——该定义照常进 `<available_agents>` 清单并被 `task` 派发。旧 AG-1 的后果（无身份子代理被派发）在「有工具、无正文」形态下仍然成立：`compose_child_prefix`（`mod.rs:1097-1107`）只在**工具也为空**时才硬失败，工具非空则放行（这本身是 026 PR-6 的既定设计，用于承载「纯工具/纯推理」合法形态）。缺的是诊断：用户可能只是忘了写正文。
- 建议修法：在 `AgentLoader::load` 或 `discover_agent_specs_typed` 增加「`agent \`x\`: definition has no identity prompt (empty body and no initialPrompt)」warning，复用现成 warnings 通道，与 AG-3 告警同面输出。

### NA-7（P3）AG-3 已实现但零测试、零场景钉
- 位置：`crates/shadow-cli/src/run.rs:2008-2047`；`specs/shadow-018-agents.spec.md`「完成条件」场景表。
- 详细分析：`agent_tool_warnings` 是 AG-3 唯一兑现代码，但全仓无任何测试用例断言其输出（`grep "matches no registered tool"` 只命中实现自身），spec 018 的 9 个场景也没有一条绑定工具名核验；AG-4 虽在 `tests.rs:202-236` 有单测，同样未被 spec 场景绑定。结果是：`agent_tool_warnings` 被改坏（例如把 `contains` 写成反向）不会有门禁报警，lifecycle 也照过。
- 建议修法：补 crate 级或 cli 级测试（合法名不告警 / `tools` 与 `disallowedTools` 各一条未知名告警 / 精确文案），并在 spec 018 增两条场景（或至少一条）绑定该测试；AG-4 两测试同理补场景钉。

### NA-8（P4）spec 164 字段映射仍列已退役的 `effort`
- 位置：`specs/shadow-164-m4-lua-agents-flags-extension-wiring.spec.md:79`，对照 `specs/shadow-018-agents.spec.md:21`。
- 详细分析：164 的映射清单写 `permissionMode/effort/maxTurns/mcpServers→required_mcp_servers`，而 `effort` 已在 018 的 2026-09-22 修订中随 AG-2 摘除（解析期拒绝）。映射清单是跨 crate 的实现约定，残留退役键会误导后续维护者重新接线。
- 建议修法：删去 `effort`，与 018 修订注保持同源；顺带核对 `doc/prd.md:672` 的 skills 预留键列表不含混入 agent 语义。

### NA-9（P4）frontmatter 重复键静默后者覆盖
- 位置：`crates/shadow-agents/src/agent.rs:172`（`fields.insert`）。
- 详细分析：`BTreeMap::insert` 对 `name: a` 后跟 `name: b` 静默保留 b；与 AG-2「退役键必须响亮」的飞线级纪律相比，重复键仍静默。用户手写/合并文件时容易产生。
- 建议修法：`insert` 返回值非 `None` 时追加 `InvalidValue`（field 为重复键名，detail「duplicate key」）。低成本、与既有 fail-loudly 方向一致。

### NA-10（P4）`AgentRegistry::len` 零消费者，`is_empty` 仅测试
- 位置：`crates/shadow-agents/src/loader.rs:34-42`。
- 详细分析：全仓无 `AgentRegistry::len()` 调用；`is_empty()` 仅 `tests.rs:206,219` 使用。作为 `pub` 面，它们是 `clippy::len_without_is_empty` 的连带产物，但目前无实际价值。
- 建议修法：删除 `len`，或将其用于 `discover_agent_specs_typed` 的装配断言/日志；不要保留纯装饰的公共 API。

### NA-11（P4）`serde_json` 仅为测试依赖却列生产依赖
- 位置：`crates/shadow-agents/Cargo.toml:21`，使用点 `crates/shadow-agents/src/tests.rs:94`。
- 详细分析：`serde` 因 `#[derive(Serialize)]`（`agent.rs:97`）确属生产依赖；`serde_json` 只被 `test_no_temperature_field` 用来对序列化结果断言。
- 建议修法：`serde_json` 移入 `[dev-dependencies]`；若想连 `Serialize` 也去生产化，则把 derive 与断言一并改为测试侧，生产只需结构体。

### NA-12（P4）同层覆盖诊断文案自我重复
- 位置：`crates/shadow-agents/src/loader.rs:80-88`，触发见 `tests.rs:172-178`。
- 详细分析：同层覆盖时输出「agent \`reviewer\`: the project layer definition replaced the project layer definition」——前后层名相同，读起来像冗余。虽不误判，但对用户不自解释（同层为何会覆盖）。
- 建议修法：同层时改文案，例如「a second file in the project layer replaced the earlier project layer definition」，或在 `override_message` 内对 `previous == current` 分支特化。

## 3. 性能优化建议

crate 位于启动/重载路径而非请求热路径，绝对开销小；以下为可做可不做的可选优化，按收益排序。

1. `identity_prompt()` 返回拥有型 `String`（`agent.rs:136-142`）每次都克隆一份正文/提示，调用点 `core/subagent/mod.rs:2140` 与潜在的空身份告警检查（NA-6）都会各自克隆。可改为 `Option<&str>`，把最终一次 `to_owned` 收敛到真正需要拥有权的 `spec_from_agent_definition`；顺带消除「空身份检查」的第二份克隆。
2. `loader.load()` 每个文件都新建 `BTreeMap<String,String>` 并克隆全部键值（`agent.rs:158-172`），文件数少时可忽略；若将来 agents 目录规模上升，可改为单趟遍历直接匹配目标键，避免为未知键分配。
3. `merge_agent_specs`（`core/subagent/mod.rs:2160-2168`）对每个名字克隆整份 `AgentDefinition`；`registry.names()` 与 `registry.get()` 各做一次 `BTreeMap` 查找。可提供 `iter()` 一次性遍历 `(name, &definition)`，省一次查找与字符串键借用。
4. `parse_list` 对每个条目 `to_owned()` 并做两轮 `trim_matches`（`shadow-frontmatter/src/lib.rs:112-131`）；`tools`/`mcpServers` 条目数极小，无需优化，但若统一收敛到 `&str` 借用形态，可让 agents/skills/instructions 三处都少一次分配。
5. 指纹路径 `format!(...join(","))`（`core/subagent/mod.rs:2109-2120`、`config/reload/report.rs:293-306`）在每次重载对每个定义做一次字符串拼装，属预期成本；若定义数量大，可考虑将各字段用 `\u{1f}` 分隔符写到复用的 `String` 缓冲，避免 `join` 的中间 `Vec`。

## 4. 易用性优化建议

1. **补空身份告警**（NA-6）：`discover_agent_specs_typed` 或 loader 出「no identity prompt」warning，复用启动 warnings 面。
2. **`initialPrompt` 别名补齐或文档唯一化**（NA-3）：至少在用户文档明示「键名大小写敏感，仅 camelCase」，消除四键认蛇形、一键不认的不一致。
3. **`tools: []` 语义说明**（NA-4）：在 `shadow.toml.example:305-308` 与 `crates/shadow-cli/src/lib.rs:1126-1129` 明确「`tools` 缺席或为空表示不限制；要禁用全部工具请改走 `disallowedTools`」，否则陷阱持续存在。
4. **`maxTurns` 上界/下界提示**（NA-5）：解析错误信息目前只报「invalid number」，可在 `maxTurns: 0` 时补「must be >= 1」。
5. **退役键错误附替换建议**（`agent.rs:176-184`）：`model` 等报错只说「retired; remove the key」，可补一句「模型选择当前不支持」之类的落地说明，避免用户反复试。
6. **提供清单查询入口**：目前用户只能靠启动 warnings 与 `<available_agents>` 间接感知加载了哪些定义；可考虑在 `shadow config`/doctor 面列出各层 agents 与胜出层（loader 已产 `label()`，见 `agent.rs:76-87`），成本低、可观测性直接受益。

## 5. 稳定性优化建议

1. **热重载面补 AG-3 核验**（NA-2）：见上，直接复用 `agent_tool_warnings`，防止「启动告警、热改静默」的入口分叉。
2. **`mcpServers` 语义二元化**（NA-1）：要么真过滤（安全相关，当前是过宽方向），要么显式标注未生效；不要保留静默无效键，这是 AG-2 已确立的纪律。
3. **重复键拒绝**（NA-9）：与退役键的 fail-loudly 同源，避免「同一文件里写两遍、后者悄悄赢」。
4. **读取尺寸护栏**：`collect_dir` 用 `read_to_string` 整文件读入（`loader.rs:186`），对超大 `.md` 无上限；可加同 skills 面一致的尺寸上限并出诊断，防止病态文件拖慢启动/重载（低概率，登记为待定夺）。
5. **测试覆盖补齐**（NA-7）：把 `agent_tool_warnings` 与 `collect_dir` 三条诊断路径绑到 spec 018 场景，避免实现被回归时无人发现；这同时是对 AG-3/AG-4 修复的「冻结面」。

## 6. 通过的检查项

- **红线/崩溃面**：`crates/shadow-agents/` 全目录 `grep -rnE "unwrap\(|todo!|unimplemented!|unsafe|panic!|#!\[allow|#\[allow|#\[expect"` **零命中**——无 `unwrap`/`todo!`/`unimplemented!`、无 `unsafe`、无 file 级或 item 级 lint 放宽；上一版 `agent.rs:120-123` 的 `#[expect(clippy::too_many_lines)]` 已随文件拆分消失。
- **无 `temperature`**：`test_no_temperature_field`（`tests.rs:88-97`）直接对序列化结果断言字段不存在；`temperature` 按 spec 静默忽略，与「退役键响亮拒绝」是两套明确规则（`agent.rs:148-149` 文档）。
- **单源纪律**：frontmatter 切分走 `shadow_frontmatter::split`（`agent.rs:156`）、列表语法走 `parse_list`（`agent.rs:260-264`）、布尔走 `parse_bool`（`shadow-frontmatter/src/lib.rs:125`），本 crate 未旁路自建；`Cargo.toml` 仅引入 `shadow-frontmatter` 一条领域内 path 依赖（其余为 serde/thiserror 通用库），未引入领域外知识。
- **优先级语义与 spec 一致**：`rank()`（`agent.rs:69-78`）数值序 BuiltIn 6 → Managed 1，枚举**声明顺序**与 rank 顺序不同且已在文档显式声明「以 rank 为准、新增变体须显式定秩」（`agent.rs:41-45`），`test_agent_priority_override`（`tests.rs:60-86`）钉死 Project > User。
- **信任门控**：项目层 `.shadow/agents` 仅在 `trusted` 时加入（`crates/shadow-cli/src/run.rs:1974-1979`），与 AGENTS.md 信任语义同向；内建同名跳过 + warning 已接生产告警面（`rpc.rs:265`、`serve.rs:356`、`run.rs:3666`）。
- **解析严格性**：`permissionMode` 解析期校验并列合法集（`agent.rs:205-217`，`test_invalid_permission_mode_rejected_at_parse`）、缺 `name`/`description`/frontmatter 分别报 `MissingField`/`MissingFrontmatter`（`agent.rs:188-203`，`test_missing_name_rejected`）、退役键响亮拒绝（`test_retired_keys_rejected_loudly`）、CRLF 与 EOF 闭合各有测试（`tests.rs:150-170`）。
- **死代码清理**：`AgentLoader::with_toml` 与 `AgentRegistry::spawn` 均已删除（全仓零命中），spec/PRD 的 toml 兜底承诺同步摘除（`specs/shadow-018:22`）；AG-6 场景已重钉到生产桥接路径。
- **测试基建**：临时目录用 `TempRootGuard` RAII 清理（`tests.rs:11-33`），无残留；诊断断言用 `{diagnostics:?}` 内联，风格合规。

## 7. 建议优先级

1. **NA-1（P2）**：`mcpServers` 过宽/静默无效，方向偏安全，先定案「真过滤 / 明示未生效」。
2. **NA-2（P3）**：热重载面补 AG-3 核验，属同一缺陷两入口结论分叉，改动小。
3. **NA-3 / NA-4 / NA-5（P3）**：三个「写了但静默反向/无效」的字段陷阱，与 NA-1 同族，建议一并按 fail-loudly 处理。
4. **NA-6 / NA-7（P3）**：可观测性与测试钉，防回归。
5. **NA-8 ~ NA-12（P4）**：文档漂移、重复键、死 API、依赖归位、文案，收尾批次。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：018 的定义解析、正文身份层、优先级、桥接、清单与启动期 `tools` 核验均已落地；但 PRD §8.4:686「spawn 时过滤 `mcpServers`」零实现——`required_mcp_servers` 只被写入、无任何读取点，子代理反而继承父注册表全部 MCP 工具；`plugin`/`managed` 优先级层与 marketplace 第三级均无发现来源。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| PRD §8.4:682；018 spec:已定决策 | frontmatter 字段 `name`/`description`/`tools`/`disallowedTools`/`permissionMode`/`maxTurns`/`initialPrompt`/`mcpServers` | 全部解析（多词键 snake 别名，`initialPrompt` 除外见下） | 一致 | `crates/shadow-agents/src/agent.rs:97-116,205-251` |
| PRD §8.4:683 | 无 `temperature` 字段（模型不暴露该参数） | 解析期忽略 | 一致 | `crates/shadow-agents/src/agent.rs:148-149`；`crates/shadow-agents/src/tests.rs:88-97` |
| PRD §8.4:682；018 spec:16（AG-1） | 正文为 system prompt，写了 `initialPrompt` 时以其为准（缺省正文顶上） | 实现 | 一致 | `crates/shadow-agents/src/agent.rs:136-142` |
| PRD §8.4:684 | 优先级 `built-in > plugin > project > user > flag > managed` | `rank()` 实现；但 `Plugin`/`Managed`/`Flag` 为预留层，无任何生产发现来源 | 部分实现 | `crates/shadow-agents/src/agent.rs:41-57` |
| PRD §8.4:686 | `Task` 工具按名 spawn，**过滤 `mcpServers`** | `mcpServers` 解析入 `required_mcp_servers` 并进指纹，但全仓对 `required_mcp_servers` 只有定义/默认/指纹/赋值四处，**无读取点**；子注册表只按 `allowed_tools`/`disallowed_tools`/深度过滤 | 未实现/偏离（方向比承诺更宽） | `crates/shadow-agents/src/agent.rs:245`；`crates/shadow-core/src/subagent/mod.rs:105,185,2117,2140` |
| PRD §8.4:685 + §8.6:703；inventory #6:23 | 定义入口 = 全局 `~/.shadow/agents/` + 项目 `.shadow/agents/`；插件 marketplace 第三级（roadmap） | 全局 + 项目两级已接线（项目层走信任门）；marketplace 第三级零实现 | 未实现（roadmap） | `crates/shadow-cli/src/run.rs:1781-1782,1944-1945,2012`；`doc/prd-non-v1-inventory.md:23` |
| 018 spec:16（AG-3） | `tools`/`disallowedTools` 名单在装配点对最终注册表核验，未知名告警 | 启动四装配面已核验；热重载面换装 agents 后**不核验** | 部分实现（入口分叉） | `crates/shadow-cli/src/run.rs:2062,2097`；`crates/shadow-cli/src/reload.rs:342-344`（swap 前无 `agent_tool_warnings`） |
| PRD §8.4:682（键名语义一致性） | 兄弟多词键（`permissionMode`/`maxTurns`/`disallowedTools`/`mcpServers`）均接受 snake 别名 | `initialPrompt` 只认 camelCase，写 `initial_prompt:` 被静默忽略 | 偏离/部分实现 | `crates/shadow-agents/src/agent.rs:244` 对照 `agent.rs:205-206,219,237-239,246-248` |
| PRD §8.4:684（maxTurns turn cap） | `maxTurns` 限制子代理轮数 | `0` 通过校验，`run_child` 的 `0..0` 一次不跑，子代理静默空转 | 偏离 | `crates/shadow-agents/src/agent.rs:218-229`；`crates/shadow-core/src/subagent/mod.rs:1311,1352` |
| 018 spec:16（AG-1 身份层）/ PRD §8.4:682 | 定义应有身份层（正文或 `initialPrompt`） | 正文为空且无 `initialPrompt` 的定义照常入 `<available_agents>` 并可被派发，无告警 | 部分实现（缺可观测诊断） | `crates/shadow-agents/src/agent.rs:136-142`；`crates/shadow-core/src/subagent/mod.rs:2160-2168` |

### 明确 deferred / excluded（非差距）

| 设计出处 | 设计面 | 性质 |
| --- | --- | --- |
| specs/shadow-018-agents.spec.md:129-133 排除范围 | 嵌套子代理运行时（026）、skills 解析（017） | excluded |
| specs/shadow-018-agents.spec.md:19（AG-2） | `model`/`memory`/`isolation`/`effort`/`skills`/`hooks` 六键从格式摘除、解析期报错 | 明确 retired |
| specs/shadow-018-agents.spec.md:20（2026-09-22b） | `shadow.toml` 轻量 agent 定义兜底摘除 | 明确 retired |
| `crates/shadow-agents/src/agent.rs:53-57` | `Plugin`/`Managed`/`Flag` 预留优先级层（无生产来源） | 预留，非差距 |
| specs/shadow-164-...:排除范围 | agent 定义继承/组合语法 | excluded |
