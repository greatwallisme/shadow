# 审核报告：shadow-agents

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-20 |
| 审核方式 | 静态审查（逐行读码 + 全仓调用点 grep + PRD/spec 交叉核对；未跑编译/测试） |
| crate 规模 | 608 LOC（`agent.rs` 250 + `loader.rs` 144 + `tests.rs` 204 + `lib.rs` 10） |
| 依赖位置 | 仅依赖 `shadow-frontmatter`；被 `shadow-core`（`subagent::merge_agent_specs`）、`shadow-cli`（`discover_agent_specs`）消费 |
| 合约 | `specs/shadow-018-agents.spec.md`（6 场景，过滤名全部可解析）+ 026 / 164 的桥接面 |
| 需求追溯 | REQ-SHADOW-012 / REQ-SHADOW-015；`doc/prd.md` §8.4 |
| 审核范围 | 全部源码与测试、crate `CLAUDE.md`、spec 018/026/164、PRD §8.4、生产调用链（`cli/run.rs:1788-1810` → `core/subagent/mod.rs:1689-1726`）、用户面文档（`shadow.toml.example:298`、`cli/lib.rs:920`） |

## 结论

解析与优先级逻辑本身正确（层序、文件胜 toml、CRLF、EOF 闭合、无 `temperature` 均有测试且与 spec 一致），**但「定义格式」与「运行时消费」之间有一条明显的断层**：

- PRD §8.4 明确写「**正文为 system prompt**」，而 `parse_agent` 把正文当 `_body` 丢弃，core 侧用 frontmatter 的 `initialPrompt` 顶替，且 core 的桥接注释自称用的是「the definition's body」——**注释、PRD、代码三方各说一套**。用户按 PRD 写正文 → 子代理拿到空身份，无任何警告。
- 14 个可解析字段里 **5 个（`model` / `memory` / `isolation` / `skills` / `hooks`）全库零消费者**，`effort` 仅被「记录」不生效。用户面字段承诺大面积落空，且因为「未知键静默忽略」是既定设计，写错字段名同样无声。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| AG-1 | **P1** | agent 文件正文被静默丢弃，与 PRD「正文为 system prompt」冲突；core 注释声称用 body 实为 initialPrompt | `agent.rs:126`，`core/subagent/mod.rs:1698-1703`，`doc/prd.md:680` |
| AG-2 | **P2** | 14 个字段中 5 个零消费者、`effort` 不生效 → 用户面字段是纸面能力 | `agent.rs:59-88`，`core/subagent/mod.rs:1689-1704` |
| AG-3 | **P2** | `tools` 列表不做工具名校验：写错一个名字 → 子代理**零工具**且无警告 | `agent.rs:238-250`，`core/subagent/mod.rs:561` |
| AG-4 | P2 | `collect_dir` 静默吞掉全部 IO 错误（目录不可读 / 文件非 UTF-8），`errors` 通道只收解析错误 | `loader.rs:110-135` |
| AG-5 | P2 | 同名冲突（同层或跨层）静默覆盖，无任何诊断 | `loader.rs:54-63` |
| AG-6 | P3 | `AgentRegistry::spawn` 无生产消费者；doc 声称施加权限限制（不实）；错误变体语义错位 | `loader.rs:40-50` |
| AG-7 | P3 | 布尔字面量三份实现、两套集合（agents/skills 不认 `on`/`off`，config 认） | `agent.rs:158-171` |
| AG-8 | P3 | spec/PRD 字段名漂移：`requiredMcpServers` 这个键并不存在，实际是 `mcpServers` | `specs/shadow-018:21`，`specs/shadow-026:16` |
| AG-9 | P3 | `AgentPriority::Flag` 被复用为 toml 兜底层，与枚举语义（feature-flag 门控）不符 | `loader.rs:90-95` |
| AG-10 | P3 | 不可追溯的引用：core 注释引「Review fix 187-F11」，specs/doc/knowledge 查无此项 | `core/subagent/mod.rs:1699` |

## 详细发现

### AG-1（P1）正文被丢弃，与 PRD 承诺冲突

`doc/prd.md:680`（§8.4 Agents）：

> **格式**：`.shadow/agents/*.md`，frontmatter：`name`（必填）/ … / `initialPrompt` / …；**正文为 system prompt**。

实现侧：

- `parse_agent`（`agent.rs:126`）解构为 `let Some((frontmatter, _body)) = shadow_frontmatter::split(content)`——**正文被显式丢弃**，`AgentDefinition` 里也没有承载正文的字段。
- core 的桥接（`subagent/mod.rs:1698-1703`）取的是 frontmatter 字段：

  ```rust
  // Review fix 187-F11 (spec-promise completion): the definition's
  // body becomes the child's identity layer — ...
  system_prompt: definition.initial_prompt.clone(),
  ```

  注释说 body，代码取 `initialPrompt`。**注释描述的是 PRD 行为，代码实现的是另一个字段**——这正是「有人以为已经实现了」的痕迹。
- 用户面文档（`shadow.toml.example:298-303`、`cli/lib.rs:920-926`）列举可选 frontmatter 键时**既没提正文、也没提 `initialPrompt`**，只说「frontmatter 里 name 与 description 必填，可选 tools / disallowedTools / permissionMode / effort / maxTurns / mcpServers」。所以用户唯一能参考的 PRD 说正文有用，实际没用。

后果：用户按 PRD 写一个带完整指令正文的 `.shadow/agents/reviewer.md` → 子代理 `system_prompt: None`（`SubagentSpec::new` 默认），拿不到任何角色指令；`<available_agents>` 清单里它却照常出现（清单来自 name/description），模型会派发到它——**一个没有身份的子代理，且全程无警告**。

**建议**：二选一并同步三处（PRD / core 注释 / 用户面模板）——
1. 认 PRD：`parse_agent` 把 body 存进定义（如 `prompt_body: String`），桥接时 `initial_prompt.or(body)` 取优先级，正文成为身份层；
2. 认实现：把 PRD §8.4 的「正文为 system prompt」删掉，改为「`initialPrompt` 为 system prompt」，并在用户面模板里补上 `initialPrompt` 这一可选键。

顺带：AG-10 的那句 `Review fix 187-F11` 引用在 `specs/`、`doc/`、`knowledge/` 全无对应（`grep 187-F11` 零命中），属于不可追溯的注释——修 AG-1 时一并清掉。

### AG-2（P2）5 个字段零消费者，`effort` 只被记录

`AgentDefinition` 解析 14 个字段，桥接到 `SubagentSpec`（`core/subagent/mod.rs:1689-1704`）的只有 8 个。按字段逐个 grep 全仓消费点：

| frontmatter 键 | 解析 | 生产消费 | 结论 |
| --- | --- | --- | --- |
| `name` / `description` | ✅ | ✅ `<available_agents>` 清单 + 派发 | 生效 |
| `tools` / `disallowedTools` | ✅ | ✅ `allowed_tools` / `disallowed_tools` 过滤 | 生效（但见 AG-3） |
| `permissionMode` | ✅ | ✅ `RestrictedGate` | 生效 |
| `maxTurns` | ✅ | ✅ `SubagentSpec.max_turns` | 生效 |
| `mcpServers` | ✅ | ✅ → `required_mcp_servers` | 生效 |
| `initialPrompt` | ✅ | ⚠️ 桥接进 `system_prompt`（但见 AG-1） | 部分 |
| `model` | ✅ | ❌ 全库无消费（`SubagentSpec` 根本没有 model 字段） | **纸面** |
| `memory` | ✅ | ❌ 全库无消费 | **纸面** |
| `isolation` | ✅ | ❌ 全库无消费 | **纸面** |
| `skills` | ✅ | ❌ 全库无消费 | **纸面** |
| `hooks` | ✅ | ❌ 全库无消费 | **纸面** |
| `effort` | ✅ | ⚠️ 仅 `SubagentSpec.effort`，注释自称「carried for the spawn record」，无应用点 | 记录而非生效 |

`specs/shadow-018:16` 把这些键全部列为定义格式的一部分，PRD §8.4 亦然。用户写 `model: <具体模型>`（spec 还特意注明「允许 `inherit`」）或 `skills: [x]`，得到的是**静默无效**——而 crate 文档把「未知键忽略」当作既定设计（`agent.rs:114-116`），所以拼错键名与写了无效键的行为完全一样，用户没有任何线索。

**建议**：与 FL-3（shadow-flags 的纸面旗标）同类问题——要么接线，要么把未接线的键从 spec/PRD/用户面文档中摘掉并给出「尚未生效」的诊断（loader 的 `errors` 通道现成可用）。至少 `model` 与 `effort` 影响可观测行为，应优先接线。

### AG-3（P2）`tools` 名单不校验，写错即零工具

`core/subagent/mod.rs:561-562` 的准入判定是纯字符串相等：

```rust
let allowed = spec.allowed_tools.is_empty() || spec.allowed_tools.contains(&tool);
let denied = spec.disallowed_tools.contains(&tool);
```

`tools: ["raed"]`（read 拼错）→ `allowed_tools` 非空且永不匹配 → **子代理一个工具都用不了**，而启动诊断、`<available_agents>` 清单、错误信息里都没有任何提示。`disallowedTools` 拼错则是「以为禁掉了其实没禁」——方向相反但同样是静默。

工具注册表在 CLI 启动时已知（`discover_agent_specs` 已经能产出 warnings），把 `tools`/`disallowedTools` 的每个名字对着注册表核一遍、不认识的进 warnings，成本极低。

### AG-4（P2）`collect_dir` 静默吞掉 IO 错误

```rust
let Ok(entries) = std::fs::read_dir(dir) else {
    return;                                   // 目录存在但不可读 → 静默当空
};
...
let Ok(content) = std::fs::read_to_string(&path) else {
    continue;                                 // 权限 / 非 UTF-8 → 静默跳过
};
```

`load()` 返回 `(registry, errors)`，而 `errors` 只被 `parse_agent` 的失败填充。于是：

- `.shadow/agents/` 权限不对（比如从别处 clone 来的目录）、或文件被编辑器存成 UTF-16（Windows 记事本「Unicode」选项）→ 用户看到的景象与「目录不存在」完全一致；
- 生产侧 `discover_agent_specs` 把这些 errors 转成启动 warnings（`cli/run.rs:1802-1805`），所以**只要把 IO 失败也 push 进 errors，用户立刻能看到原因**，不需要新机制。

### AG-5（P2）同名覆盖无诊断

`insert`（`loader.rs:54-63`）的规则是「高层胜；同层后者胜」，`collect_dir` 按文件名排序后依次插入。于是：

- 同一目录 `a.md`（`name: reviewer`）与 `z.md`（`name: reviewer`）→ `z.md` 静默胜出；
- project 层覆盖 user 层 → 静默（这是 spec 期望的语义，但用户不知道自己的全局定义被项目覆盖了）。

对比仓库其它面：lua 工具覆盖会逐条警告（「every overridden global tool is named in a warning」，`cli/run.rs`），reserved 名字冲突也会警告（`merge_agent_specs` 返回 `skipped` → warning）。agent 之间的同名覆盖是**唯一没有诊断的覆盖路径**。建议 `insert` 返回被替换者的层信息，由 `load()` 聚合成诊断。

### AG-6（P3）`AgentRegistry::spawn` 是死代码，且 doc 与错误语义都不实

- 生产路径不用它：`merge_agent_specs`（`core/subagent/mod.rs:1713-1726`）走 `registry.names()` + `registry.get()`；全仓 `spawn` 调用点只有 `shadow-agents/src/tests.rs:127,131`（`shadow-hooks/src/runner.rs:582` 的 `.spawn(name, prompt)` 是进程 spawn，同名不同物）。
- doc 说「Resolves `name` for a `Task` spawn, **applying the definition's permission restriction**」——函数体只做 `self.get(name)`，不施加任何限制（限制由 core 的 `RestrictedGate` 施加）。
- 未知名字复用 `AgentError::MissingField { path: PathBuf::from(name), field: "name" }`，用户看到的是「agent \`nope\` is missing required field \`name\`」——把「查不到」报成「缺字段」，会把人往错误方向引（会去检查文件里有没有写 name，而其实名字打错了）。
- spec 018 把「按名 spawn」标为 `层级: 集成`，而 `test_task_tool_spawns_agent` 是 crate 内单测：全程没有 `Task` 工具参与，测试注释里写的「The Task tool spawns by name … permission restriction applied」在断言里也没有对应物（只断言 `permission_mode()` 的字符串值）。

**建议**：要么让 `spawn` 成为生产入口（core 改用它），要么删掉它、把场景测试改为直接覆盖生产路径；无论哪条，加一个 `AgentError::UnknownAgent` 变体，别再用 `MissingField`。

### AG-7（P3）布尔解析三份实现、两套字面量

| 位置 | 接受 |
| --- | --- |
| `shadow-agents/agent.rs:158-171`（`memory`） | `true/1/yes`、`false/0/no`（大小写不敏感） |
| `shadow-skills/skill.rs:232-238` | `true/yes/1`、`false/no/0`（同集） |
| `shadow-config/lib.rs:805-811` | 上集 **+ `on`/`off`** |

同一个 `memory: on` 在 `shadow.toml` 里合法、在 agent frontmatter 里报错；`user-invocable: on`（skills）同样报错。三份手写实现没有任何一份被声明为单源。建议收敛到一个 `shadow-protocol` 级别的 `parse_bool`（config 的超集），三处共用。

### AG-8（P3）spec/PRD 字段名漂移：`requiredMcpServers` 并不存在

`specs/shadow-018:21` 与 `specs/shadow-026:16` 都写「过滤 `requiredMcpServers`」，但：

- frontmatter 里解析的是 `mcpServers`（`agent.rs:238-242`）；
- 它被桥接成 core 的 `SubagentSpec.required_mcp_servers`（`core/subagent/mod.rs:1697`）。

所以 `requiredMcpServers` 这个词只存在于 spec 文本里；按 spec 写这个键的用户会得到一个**被静默忽略的键**（AG-2 的静默面）。建议统一措辞为「`mcpServers` → `required_mcp_servers` 过滤」。

### AG-9（P3）`AgentPriority::Flag` 被复用为 toml 兜底层

`with_toml`（`loader.rs:90-95`）把 `shadow.toml` 里的轻量定义标成 `AgentPriority::Flag`，而枚举文档（`agent.rs:44-45`）写的是「A feature-flag-gated definition」。行为上没问题（rank 2 低于 Project 4，文件胜 toml 成立且有测试），但语义标签会误导后续维护者——`shadow.toml` 定义与 feature flag 毫无关系。建议要么加 `AgentPriority::Toml`（rank 与 Flag 同位），要么把 `Flag` 的文档改成它实际的用途。

### AG-10（P3）不可追溯的注释引用

见 AG-1 末尾：`core/subagent/mod.rs:1699` 的 `Review fix 187-F11` 在 `specs/`、`doc/`、`knowledge/` 中零命中。仓库其它地方普遍用「合约号 + review fix 编号」做可追溯引用（如 `164 review fix F12`，可在 spec 164 中找到），这一处是断链。

## 通过的检查项

- **红线核对**：无 `temperature` 字段（spec 018 硬约束，有测试 `test_no_temperature_field` 直接对序列化结果断言）；无 `unwrap()`/`todo!()`/`unimplemented!()`（测试内 `expect` 合规）；无 `unsafe`；无 `#![allow]`；`#[expect(clippy::too_many_lines)]` 带 reason（`agent.rs:120-123`），符合仓库纪律。
- **单源纪律**：frontmatter 切分走 `shadow_frontmatter::split`（`agent.rs:126`），未旁路自建——但因此也**继承了 shadow-frontmatter 的 FM-1**（CRLF 文件的正文含 `---` 时 frontmatter 被吞）；`test_crlf_frontmatter_parses` 用的是无正文 `---` 的简单样例，覆盖不到该缺陷。
- **优先级语义与 spec 一致**：`rank()` 的数值序（BuiltIn 6 → Managed 1）与 spec 018 定案的 `built-in > plugin > project > user > flag > managed` 完全一致，包括 2026-09-12 定案的「Project > User」（`test_agent_priority_override` 钉死）；文件胜 toml 有 `test_file_wins_over_toml`。注意枚举**声明顺序**（User 在 Project 前）与 rank 顺序不同，靠 `rank()` 显式取值避免了这个坑——建议在枚举上加一句「声明顺序与优先级无关，以 `rank()` 为准」的提示，防止有人后来加变体时按声明位置推断。
- **trust 门控**：项目层 `.shadow/agents` 只在 `trusted` 时加入（`cli/run.rs:1793-1798`），与 AGENTS.md 的信任语义一致；内建同名冲突跳过 + warning（`merge_agent_specs` → `skipped`）也接了生产告警面。
- **解析严格性**：`permissionMode` 在解析期校验并列出合法集（`test_invalid_permission_mode_rejected_at_parse`），`maxTurns` 非数字报错，缺 `name`/`description`/frontmatter 分别报 `MissingField`/`MissingFrontmatter`（`test_missing_name_rejected`）——错误类型与场景文本对得上。
- **无残留依赖**：`Cargo.toml` 只有 `shadow-frontmatter` 一条 path 依赖，未引入领域外知识；`AgentDefinition` 的 `Serialize` 目前只有测试消费（生产走 `SubagentSpec`），不是问题，但若将来要跨 wire 需注意它输出的是 snake_case 字段名，与 frontmatter 的 camelCase 键不同。

## 建议优先级

1. **AG-1**：正文语义三方不一致且直接影响用户能否用起来——先定案（认 PRD 还是认实现），再同步 PRD / core 注释 / 用户面模板，并清掉断链引用（AG-10）。
2. **AG-2 / AG-3**：都属于「用户写了字段但静默无效」，与 shadow-flags 的 FL-3 是同一种病；建议按同一策略处理（接线或摘掉 + 诊断）。
3. **AG-4 / AG-5**：诊断面缺口，`errors` 通道现成，改动小、收益直接。
4. **AG-6**：死代码 + 错误语义错位 + spec 场景层级不实，一并处理。
5. AG-7 / AG-8 / AG-9：收尾。
