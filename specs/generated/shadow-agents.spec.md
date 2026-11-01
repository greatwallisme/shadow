spec: capability
name: "shadow-agents"
tags: [capability]
satisfies: [REQ-SHADOW-012-AGENT, REQ-SHADOW-015-DEF, REQ-SHADOW-042-AGENTS]
---

## 意图

自定义 agent 定义与分层优先级合并（contract 018）。`.shadow/agents/*.md` 的
frontmatter 定义 agent 字段，正文即 system prompt 身份层；优先级序
`built-in > plugin > project > user > flag > managed`，同名高者优先。frontmatter
切分与列表值语法走 `shadow-frontmatter` 单源，agent 专属字段集留在本 crate。

四条硬纪律：

1. **fail-loudly**。已退役六键（`model`/`memory`/`isolation`/`effort`/`skills`/
   `hooks`）与重复键在解析期拒绝并报错点名——未知键被忽略的设计下，静默会让
   退役键与拼写错误不可区分（AG-2/NA-9）
2. **身份层非空**。正文即身份；`initialPrompt` 优先于正文；两者皆空则拒绝注册
   （NA-6）——空身份定义曾注册成功并静默派发无 system prompt 的子代理
3. **双拼写等价**。`permissionMode`/`permission_mode`、`maxTurns`/`max_turns`、
   `initialPrompt`/`initial_prompt`、`disallowedTools`/`disallowed_tools`、
   `mcpServers`/`mcp_servers` 五对字段双拼写等价（NA-3）；`temperature` 不存在
   （模型不暴露该参数）
4. **合并双臂可观测**。同名合并的替换臂与无视臂都产出诊断——agent 遮蔽曾是
   全仓唯一静默覆盖路径（AG-5）

模板变量面（REQ-SHADOW-042）：agent 正文在 spawn 时经
`shadow-protocol::template_render` 单源渲染，属 shadow-core `compose_child_prefix`
消费面，本 crate 不渲染。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-agents/**：src/agent.rs、src/loader.rs、src/tests.rs

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁自写 frontmatter 切分或列表值解析——`shadow-frontmatter::split`/`parse_list` 唯一单源（AG-3/SK-7 收敛）
- 禁把 `temperature` 加回定义模型——模型不暴露该参数，写入即被忽略且序列化无此字段
- 禁让已退役六键或重复键静默通过——fail-loudly 纪律（AG-2/NA-9）
- 禁注册空身份定义（正文全空且无 initialPrompt）——不可派发的定义必须拒绝（NA-6）
- 禁让 `tools: []` 显式空表通过——与缺席同义曾致「想全拒却全放」（NA-4）；缺席仍 是全放行拼写，拒特定工具用 `disallowedTools`
- 禁让 `maxTurns: 0` 通过——零预算是无效配置（NA-5）
- 禁让权限模式拼写错误静默落到 ask——解析期校验 allow/ask/never 三值
- 禁让目录读失败/文件读失败/枚举失败静默等同「无 agent」——只缺目录保持安静， 其余读失败全部具名诊断（AG-4）
- 禁让同名合并的替换臂或无视臂静默——双臂都进诊断（AG-5）
- 禁在本 crate 直写 spawn/渲染/装配逻辑——消费面在 shadow-core（spawn、模板渲染） 与 shadow-cli（装配点工具名告警）

## 完成条件

### Rule: definition-parse — 定义解析（contract 018）

场景: 合法文件解析基线 等 6 项见证
  标签: critical
  测试:
    过滤: test_agent_file_parsed
    过滤: test_body_is_the_identity_prompt
    过滤: test_no_temperature_field
    过滤: test_retired_keys_rejected_loudly
    过滤: test_duplicate_frontmatter_key_rejected_loudly
    过滤: test_missing_name_rejected
    层级: 单元
  假设 合法文件解析基线：frontmatter 含 name/description/permissionMode=never/maxTurns=8、正文非空；正文即身份层、initialPrompt 优先：四形态：仅正文、正文+initialPrompt、两者皆空、initialPrompt 键在而值为空；无 temperature 字段：frontmatter 写 temperature: 0.7；已退役六键拒绝：frontmatter 分别写 model/memory/isolation/effort/skills/hooks 一键；重复 frontmatter 键拒绝：frontmatter 中 name 出现两次；必填字段缺失拒绝：三形态：缺 name、缺 description、全文无 frontmatter 块
  当 合法文件解析基线：parse_agent 解析；正文即身份层、initialPrompt 优先：parse_agent 解析并取 identity_prompt；无 temperature 字段：parse_agent 解析并序列化；已退役六键拒绝：parse_agent 解析；重复 frontmatter 键拒绝：parse_agent 解析；必填字段缺失拒绝：parse_agent 解析
  那么 以下各条同时成立：
    - 合法文件解析基线：name/description/permission_mode/max_turns/prompt_body 各字段正确落位
    - 正文即身份层、initialPrompt 优先：仅正文时正文即身份；双在时 initialPrompt 胜出；皆空时报 no identity 拒绝； 键在值空视为缺席、正文仍为身份层
    - 无 temperature 字段：解析通过（键被忽略）且序列化输出无 temperature 字段——模型不暴露该参数
    - 已退役六键拒绝：六键全部解析失败、错误文案点名该键且含 retired 说明——退役键与拼写错误 不可静默混淆
    - 重复 frontmatter 键拒绝：解析失败、错误点名 name 键且含 duplicate 说明；无重复文件不受影响—— 手工合并的文件不能静默自覆盖
    - 必填字段缺失拒绝：分别报 MissingField(name)/MissingField(description)/MissingFrontmatter

场景: CRLF 行尾 frontmatter 解析 等 4 项见证
  测试:
    过滤: test_agent_crlf_frontmatter_parses
    过滤: test_invalid_permission_mode_rejected_at_parse
    过滤: test_agent_frontmatter_close_at_eof
    过滤: test_space_separated_tool_list_parses
    层级: 单元
  假设 CRLF 行尾 frontmatter 解析：Windows 检出的 agent.md（CRLF 行尾）；非法 permissionMode 解析期拒绝：permissionMode 写 nerver（拼写错误）；对照 allow/ask/never 三合法值；EOF 无尾换行闭合 frontmatter：闭合 --- 位于文件末行且无尾换行；空白分隔 tools 列表解析：tools: [read write]（空白分隔）与 disallowedTools: [bash, edit]（逗号分隔）
  当 CRLF 行尾 frontmatter 解析：parse_agent 解析；非法 permissionMode 解析期拒绝：parse_agent 解析；EOF 无尾换行闭合 frontmatter：parse_agent 解析；空白分隔 tools 列表解析：parse_agent 解析
  那么 以下各条同时成立：
    - CRLF 行尾 frontmatter 解析：name/description 正确解析——CRLF 容错与 shadow-frontmatter split 单源一致
    - 非法 permissionMode 解析期拒绝：非法值解析失败、错误点名 nerver 与合法集 allow/ask/never（不静默落到 ask）； 三合法值各解析通过且 permission_mode() 原样返回
    - EOF 无尾换行闭合 frontmatter：正常解析（与 shadow-skills/instructions 同规则）
    - 空白分隔 tools 列表解析：tools 得 read/write 两条、disallowedTools 得 bash/edit 两条——共享 frontmatter 列表语法单源，空白形不再被逗号切分器并成一条永不匹配的工具名

### Rule: config-validation — 配置校验（批3c NA-3/4/5/6）

场景: initialPrompt 蛇形别名等价 等 4 项见证
  测试:
    过滤: test_agent_definition_initial_prompt_snake_alias
    过滤: test_agent_definition_explicit_empty_tools_rejected
    过滤: test_agent_definition_max_turns_zero_rejected
    过滤: test_agent_definition_empty_identity_rejected
    层级: 单元
  假设 initialPrompt 蛇形别名等价：frontmatter 写 initial_prompt（蛇形）；显式空 tools 列表拒绝：frontmatter 写 tools: []；对照省略 tools 键；maxTurns 零拒绝：frontmatter 写 maxTurns: 0；空身份定义拒绝：正文全空白且无 initialPrompt
  当 initialPrompt 蛇形别名等价：parse_agent 解析并取 identity_prompt；显式空 tools 列表拒绝：parse_agent 解析；maxTurns 零拒绝：parse_agent 解析；空身份定义拒绝：parse_agent 解析
  那么 以下各条同时成立：
    - initialPrompt 蛇形别名等价：蛇形值与驼峰同字段等价——最后一对双拼写字段不再被静默忽略
    - 显式空 tools 列表拒绝：显式空表解析失败、错误点名 tools 与 empty list 且给出省略键/用 disallowedTools 的指引；缺席键解析通过且 tools 为空（缺席语义=全放行不变）
    - maxTurns 零拒绝：解析失败、错误点名 maxTurns 且含 >= 1——零预算不再静默通过
    - 空身份定义拒绝：解析失败、错误含 no identity——身份层全无的定义不可注册派发

### Rule: precedence-merge — 分层优先级合并（AG-5）

场景: 跨层覆盖 project 胜 user 等 3 项见证
  标签: critical
  测试:
    过滤: test_agent_priority_override
    过滤: test_same_layer_override_reported
    过滤: test_lower_layer_ignored_reported
    层级: 单元
  假设 跨层覆盖 project 胜 user：user 与 project 层各定义同名 helper；同层后到者胜出且具名：同层 a.md 与 z.md 各定义同名 reviewer；低层被无视臂具名：project 层先注册 helper、user 层同名定义后到
  当 跨层覆盖 project 胜 user：AgentLoader 顺序装载两层；同层后到者胜出且具名：AgentLoader 装载该层；低层被无视臂具名：AgentLoader 装载两层
  那么 以下各条同时成立：
    - 跨层覆盖 project 胜 user：project 版胜出（rank 序 built-in > plugin > project > user > flag > managed）、 诊断恰一条点名 project 替换 user——rank 是单一权威，不依赖枚举声明序
    - 同层后到者胜出且具名：z.md 版胜出、诊断点名 second project layer definition replaced（同层替换 不读作 bug 的 X replaced X）
    - 低层被无视臂具名：project 版保持、诊断点名 incoming user layer definition was ignored—— 被无视的文件与从未存在可区分（AG-5 输家臂）

### Rule: discovery-diagnostics — 发现面诊断（AG-4）

场景: 缺目录保持安静 等 3 项见证
  测试:
    过滤: test_missing_directory_stays_quiet
    过滤: test_unreadable_directory_reported
    过滤: test_unreadable_file_reported
    层级: 单元
  假设 缺目录保持安静：装载指向不存在的 agents 目录；目录不可读具名诊断：目录路径被常规文件占位；文件不可读具名诊断：目录含非 UTF-8 字节的 broken.md
  当 缺目录保持安静：AgentLoader::load；目录不可读具名诊断：AgentLoader::load；文件不可读具名诊断：AgentLoader::load
  那么 以下各条同时成立：
    - 缺目录保持安静：注册表为空且零诊断——未配置是正常默认形态
    - 目录不可读具名诊断：注册表为空且恰一条 cannot read agent directory 诊断——不再伪装为无 agent
    - 文件不可读具名诊断：恰一条 cannot read agent definition 诊断——编辑器另存编码不再静默跳过
