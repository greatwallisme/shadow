spec: task
name: "shadow-018-agents"
inherits: project
tags: [m2, agents, roles, done]
depends: [shadow-017-skills, shadow-015-lua-runtime]
estimate: 4d
satisfies: [REQ-SHADOW-012, REQ-SHADOW-015]
---
## 意图

实现自定义 agent（子代理 / 角色）定义：`.shadow/agents/*.md` frontmatter + 优先级解析 + 按名 spawn。
对齐 claude-code 事实（无 temperature 字段）。

## 已定决策

- 格式：`.shadow/agents/*.md`，frontmatter 含 `name`（必填）/ `description`（必填，兼作 whenToUse）/ `tools` / `disallowedTools` / `permissionMode` / `maxTurns` / `initialPrompt` / `mcpServers`；frontmatter 以下的正文为身份层提示词（写了 `initialPrompt` 时以其为准）
- 无 `temperature` 字段（模型不暴露该参数）
- 优先级：`built-in > plugin > project > user > flag > managed`（同名后者生效）
- [018 修订 2026-09-12] 层序定案=项目级优先于全局（Project(4) > User(3)，用户定夺；与 skills/lua/config 合并序同向）——起草时决策写 user > project 而场景文本写「project 层覆盖 user 层」自相矛盾，本轮按用户定夺收敛到场景一侧
- [018 修订 2026-09-22] AG-1 定案=认 PRD 正文接线：正文进定义（prompt_body），桥接时 initialPrompt 优先、缺省正文顶上；core 桥接注释与 SubagentSpec 文档同步写实
- [018 修订 2026-09-22] AG-2 定案=摘除+诊断：`model` / `memory` / `isolation` / `effort` / `skills` / `hooks` 六键声明后从未接线（SubagentSpec 无对应字段、全仓零消费点），从定义格式摘除；解析期对六键报错不再静默，未知键忽略设计不变
- [018 修订 2026-09-22] AG-3 tools/disallowedTools 名单在 CLI 装配点对最终工具注册表核验，未知名启动警告；AG-4 目录/文件 IO 失败进诊断（目录不存在仍静默）；AG-5 同名覆盖产出层名诊断（lua 工具接管/内建撞名早有警告，agent 覆盖不再例外）；AG-6 AgentRegistry::spawn 死代码删除、按名 spawn 场景改钉生产路径；AG-7 布尔解析单源 shadow-frontmatter（超集含 on/off）；AG-9 Flag 变体文档如实标注 toml 兜底用途；AG-10 断链引用 187 spec 补钉
- [018 修订 2026-09-22b] toml 兜底承诺摘除（用户定夺）：`shadow.toml` 轻量 agent 定义从未有生产接线（`with_toml` 零调用点）且 toml 装不了正文身份层（AG-1 定案后身份层在 .md 正文）；`AgentLoader::with_toml` 与「冲突以文件为准」场景测试删除；定义唯一入口=分层 `.shadow/agents` 目录；优先级词表五层不动，`flag` 回归 feature-flag 预留位原义（AG-9 的 toml 用途标注随之回退，与 plugin/managed 同为预留层）
- [018 修订 2026-09-22c] 评审清偿八项：AG-3 交互面时序修正——装配时注册表未含 MCP 后台接线工具（假阳性定谳），改为无 MCP 待接线即时核验、有待接线延后至 MCP 落地臂走 timeline 面（specs 骑 McpBackgroundWiring 句柄）；AG-5 补败者臂——低层定义被无视同样出诊断（insert 双臂有报）；AG-4 补目录枚举中途错误诊断；四装配点核验收敛 report_agent_tool_warnings 单点；`initialPrompt` 空键=缺席语义补测试（身份层正文顶上）；identity_prompt 去浪费克隆；边界条目改纯路径行（斜杠短式与行内注记非 glob），prd §14.4/Q34 补登

- NA-3 initialPrompt 蛇形别名（2026-10-05 批3c修订，第三方复审）：`initialPrompt` 补
  `initial_prompt` 别名（与 disallowedTools/maxTurns/mcpServers 双拼纪律一致，写错不再静默忽略）
- NA-4 tools 显式空集拒绝（2026-10-05 批3c修订，第三方复审）：`tools: []` 按配置错误拒绝注册
  并诊断——「显式空」与「缺席」不再同形（缺席仍=全放行；想禁全部者用 disallowedTools）
- NA-5 maxTurns 零拒绝（2026-10-05 批3c修订，第三方复审）：`maxTurns: 0` 产出 must be >= 1
  配置错误（0 不再静默空转子代理）
- NA-6 空 identity 拒绝注册（2026-10-05 批3c修订，第三方复审）：空正文且无 initialPrompt 的
  定义产出诊断且不注册（identity 层为空的定义不可派发）

- [018 修订 2026-10-07 批4c2]（第三方复审 agents NA-9）frontmatter 重复键从
  「后者静默覆盖」（BTreeMap::insert last-wins）改**响亮拒**：同键二次出现
  即 InvalidValue「duplicate key」，与 AG-2 retired-key 的 fail-loudly 纪律
  同族；手写/合并文件的同键覆盖面根除（skills 清单的同名 skill 去重是另一
  面，不受此约束）。

## 边界

### 允许修改
- crates/shadow-agents/**
- crates/shadow-core/src/subagent/**
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/src/serve.rs
- crates/shadow-cli/src/lib.rs
- shadow.toml.example
- crates/shadow-frontmatter/**
- crates/shadow-skills/src/skill.rs
- crates/shadow-config/src/lib.rs
- crates/shadow-config/Cargo.toml
- specs/shadow-026-subagents.spec.md
- specs/shadow-187-subagent-attribution-observability.spec.md
- doc/prd.md

### 禁止做
- 不引入 `temperature` 字段
- 不绕过优先级直接采用同名校验
- 不把 agent 定义逻辑写入 core 主循环

## 完成条件

### Rule: agent-definition — 定义

场景: 文件定义解析（critical）
  标签: critical
  测试:
    过滤: test_agent_file_parsed
    层级: 单元
  假设 `.shadow/agents/<name>.md` 含合法 frontmatter
  当 解析
  那么 生成 agent 定义且 `name` / `description` 必填通过

场景: 正文为身份层
  测试:
    过滤: test_definition_identity_initial_prompt_beats_body
    层级: 集成
  假设 定义文件有正文且未写 `initialPrompt`
  当 桥接为子代理 spec
  那么 正文成为 system 层身份，写了 `initialPrompt` 时以其为准

场景: 优先级覆盖
  测试:
    过滤: test_agent_priority_override
    层级: 单元
  假设 project 与 user 层各定义同名 agent
  当 解析
  那么 project 层覆盖 user 层（built-in > plugin > project > user > flag > managed）

场景: 覆盖产出诊断
  测试:
    过滤: test_same_layer_override_reported
    层级: 单元
  假设 同层两个文件定义同名 agent
  当 解析
  那么 后者生效且覆盖事实进入诊断

场景: 低层定义被无视产出诊断
  测试:
    过滤: test_lower_layer_ignored_reported
    层级: 单元
  假设 project 层先注册而 user 层同名定义后到
  当 解析
  那么 project 层保持生效且无视事实进入诊断

场景: 无 temperature 字段
  测试:
    过滤: test_no_temperature_field
    层级: 单元
  假设 agent frontmatter 声明 `temperature`
  当 解析
  那么 该字段被忽略且不存在对应配置

场景: 已摘除键被拒绝
  测试:
    过滤: test_retired_keys_rejected_loudly
    层级: 单元
  假设 frontmatter 写 `model` / `memory` / `isolation` / `effort` / `skills` / `hooks` 之一
  当 解析
  那么 报错拒绝且不静默

场景: 缺失 name 被拒绝
  测试:
    过滤: test_missing_name_rejected
    层级: 单元
  假设 agent 文件缺 `name` 或 `description`
  当 解析
  那么 返回无效配置错误且不注册

### Rule: agent-spawn — 生成

场景: 按名 spawn
  测试:
    过滤: test_custom_agent_definition_spawns_by_name_restricted
    层级: 集成
  假设 已注册的 agent 定义
  当 `Task` 工具按名 spawn
  那么 子代理以该定义启动且权限受限

场景: initialPrompt 蛇形别名等价
  测试:
    过滤: test_agent_definition_initial_prompt_snake_alias
    层级: 集成
  假设 定义 frontmatter 以 initial_prompt 书写
  当 解析
  那么 与 initialPrompt 同值（不静默忽略）

场景: tools 显式空集拒绝注册
  测试:
    过滤: test_agent_definition_explicit_empty_tools_rejected
    层级: 集成
  假设 定义 frontmatter `tools: []`
  当 解析注册
  那么 产出配置错误诊断且该定义不注册（缺席语义不变=全放行）

场景: maxTurns 零拒绝
  测试:
    过滤: test_agent_definition_max_turns_zero_rejected
    层级: 集成
  假设 定义 frontmatter `maxTurns: 0`
  当 解析
  那么 产出 must be >= 1 配置错误

场景: 空 identity 定义拒绝注册
  测试:
    过滤: test_agent_definition_empty_identity_rejected
    层级: 集成
  假设 定义正文全空白且无 initialPrompt
  当 解析注册
  那么 产出诊断且不注册（不可派发）

场景: 装配点未知工具名告警
  测试:
    过滤: test_agent_tool_name_warning_reported
    层级: 集成
  假设 一个 agent 定义 frontmatter `tools`/`disallowedTools` 含注册表中不存在的工具名
  当 装配点对最终工具注册表核验（AG-3 单点 report_agent_tool_warnings）
  那么 产出点名 agent 与工具名的启动告警（tools 面=「子代理将无此工具」、
      disallowedTools 面=「无任何拒绝效果」两类形状各一）
  （[018 修订 2026-10-06 批4c1，第三方复审 agents NA-7] AG-3 告警生成面补场景钉：
  生成单源 agent_tool_warnings 此前仅 reload 换装面有测试
  （test_reload_agents_swap_reports_tool_warnings），装配/serve/rpc/interactive 四面共用
  的生成器无场景绑定；本场景钉生成器形状，热加载臂语义由既有 reload 测试继续覆盖）

## 排除范围

- 嵌套子代理运行时（合约 026）
- skills 解析（合约 017）
