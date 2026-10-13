spec: capability
name: "shadow-agents"
tags: [capability]
satisfies: [REQ-SHADOW-012-AGENT, REQ-SHADOW-015-DEF, REQ-SHADOW-042-AGENTS]
---

## 意图

自定义 agent 定义与 spawn的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-018-agents -->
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

<!-- 来源: shadow-018-agents -->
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

<!-- 来源: REQ-SHADOW-042-AGENTS -->
### Rule: variable-rendering — 模板变量渲染

场景: 正文三变量替换（critical）
  标签: critical
  测试:
    过滤: test_agent_body_renders_identity_variables
    层级: 单元
  假设 一份 agent 正文含 `${SHADOW_PROJECT_DIR}`、`${SHADOW_SESSION_ID}`、`${SHADOW_EFFORT}` 且会话两值齐备
  当 agent 加载渲染
  那么 正文含项目 cwd、会话 id、effort 值

场景: skill_dir 无来源保留原文
  测试:
    过滤: test_agent_body_skill_dir_placeholder_kept_verbatim
    层级: 单元
  假设 agent 正文含 `${SHADOW_SKILL_DIR}`
  当 agent 加载渲染（无 skill 目录来源）
  那么 该形参逐字保留

场景: 未定义形参保留原文
  测试:
    过滤: test_agent_body_undefined_form_kept_verbatim
    层级: 单元
  假设 agent 正文含 `${OTHER_VAR}`
  当 agent 加载渲染
  那么 该形参逐字保留
