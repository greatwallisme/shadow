spec: task
name: "shadow-164-m4-lua-agents-flags-extension-wiring"
inherits: project
tags: [m4, review-fix, lua, agents, flags, tools, done]
depends:
  - shadow-006-tool-system
  - shadow-015-m2-lua-sandbox
  - shadow-018-m2-custom-agents
  - shadow-024-m2-feature-flags
estimate: 1.5d
---

## 意图

一次排除三个暗坑（findings.md 台账 P-04/P-05/P-06）：shadow-lua 的
register_lua_tools(registry, sandbox, tools) 与 shadow-agents 的
AgentLoader::load() 签名就绪但生产零调用者——Lua 扩展工具与自定义 agent 从未
进入生产会话；shadow-flags 的 FlagState 零消费者成为死系统。三者天然互为
一体：**flags 接线后承担实验扩展的运行时开关职责**——[flags] 配置驱动
FlagState，lua 工具与实验面经其门控注册。本合约一并接线并让 flags 获得真实
职责而非删除。

## 已定决策

- flags 复活定案：FlagState 经 shadow-config [flags] 表装配——表内每个布
  尔键（或布尔字符串，crate 级 parse_bool 约定）对应
  FlagRegistry::builtin() 目录中同名旗标的运行时覆写；目录本身以
  experimental_lua 为首个生产消费旗标（其余内建旗标维持 024 既有语义）；
  CLI 启动期经 flag_state_from(config) 构建单例传入接线助手；未声明键与
  非布尔形状分类报错（exit 2，报错列出全部可用旗标名而非指向不存在的
  命令）；[flags] 表整体缺席时零开销空态；flags 键不入安全键白名单（实验
  开关非凭证，项目层可开）
- [164 评审修订] 过期旗标覆写面：目录拒绝的覆写种子返回具名诊断——
  flags_from_config 只验目录成员，FlagState::from_overrides_report 把目录
  拒绝的种子（如过期旗标的 ExpiredFlag）作为诊断返回、由
  flag_state_from 上 stderr——声明的值永不静默失效（F12）
<!-- lint-ack: decision-coverage — 场景「过期旗标覆写具名诊断（目录拒绝的种子不静默）」即本决策验证，matcher 未识别破折号跨行标题 -->

- [164 评审修订] 脚本装载阻塞面：register_user_tools 装载是阻塞工作
  （每脚本一 VM + 沙箱 watchdog），经 tokio::spawn_blocking 执行——
  wire_lua_into_registry 把 registry 整体 move 进任务、随警告移回，move
  即独占证明；阻塞不钉 runtime worker（052 纪律，F10）
  [2026-10-01 227 修订] 运行期同纪律：`LuaTool::run` 的 json 转换+call+渲染
  整体经 `spawn_blocking`（RegistryKey 入 Arc 跨闭包），装载与运行两臂同纪律
- [164 评审修订] 脚本 terminal 通道：register_user_tools 构建沙箱用
  TerminalSink::Collected——shadow.terminal.write 文本收集为逐脚本诊断、
  永不写进程 stdout（stdout 可能是 rpc JSON-RPC 协议面/run --json 输出/
  TUI 交替屏，F3；016 tier 矩阵不变、Stdout sink 保留给交互嵌入者）；
  脚本注册的 hooks/commands 在 tools 通道无消费者，出现即具名诊断（F9）
  [2026-10-01 227 修订] 运行期 terminal 文本不再无限累积——per-run drain
  进 `SandboxRunReport`（字节帽），经 `EventKind::LuaRunReport` wire v27 落会话
- lua 接线：[lua] enabled=true 且 experimental_lua=true 双条件满足时，启动
  期装配 register_user_tools(registry, dir, tier, limits)——每个 `*.lua`
  工具脚本在自己的独立 VM 内 exec（沙箱根=共享脚本目录；同目录脚本共享
  该根，与项目内其他受信文件同级），注册表经 take_registrations →
  register_lua_tools 注入（077 extension 守卫天然拒绝内建撞名并留痕）；
  脚本语法/注册错误逐条启动警告并跳过该脚本，不阻断会话；任一双条件不
  满足时不构建解释器不扫目录（零开销红线）
- [164 第三轮修订] 全局 lua 入口（015 Global tier 生产接线）：全局目录
  `~/.shadow/lua/`（HOME/USERPROFILE 派生，与 global_skills_dir 同形）与
  项目目录同受 [lua] enabled + [flags] experimental_lua 双闸；全局层不受
  项目信任门控（操作者自控目录，与 ~/.shadow/agents/、~/.shadow/skills/
  同一信任模型）；全局脚本以 SandboxTier::Global 装载（获得 shadow.process
  / shadow.http 特权模块，016 定案面），项目脚本维持 Project tier；
  装载次序=先全局后项目，跨层同名工具时项目脚本胜出——后注册者覆盖先注
  册者（与 skills 发现序/MCP 层合并的项目优先同向），被覆盖的全局工具以
  具名警告留痕（`overridden by a project script`），内建撞名仍由 077 守
  卫拒绝；全局层与项目层各自逐脚本独立容错（警告点名文件路径）
<!-- lint-ack: decision-coverage — 全局入口三场景（全局工具可达/项目覆盖全局留痕/全局层不测项目信任）即本决策验证 -->
- [164 评审修订] 信任门具名拒绝：不受信项目双闸全开时门拒绝以 stderr 警
  告呈现并提示 SHADOW_TRUST_PROJECT=1——门拒绝从不静默（F6）；信任读法用
  is_some_and（None config = 未建立信任，与指令链同向，F11）
<!-- lint-ack: output-mode-coverage — stderr 呈现由信任门警告与脚本诊断类场景钉行为，警告文本断言在集成测试内 -->

- agents 接线：discover_agent_specs(cwd, global_dir, trusted) 于装配期发
  现全局 ~/.shadow/agents/ 与项目 .shadow/agents/ 两层，产出
  SubagentSpec 清单——AgentDefinition → SubagentSpec 桥面（含
  name/tools→allowed_tools/disallowedTools→disallowed_tools/permissionMode
  /maxTurns/mcpServers→required_mcp_servers 字段映射）落
  shadow-core（spec_from_agent_definition + merge_agent_specs 单一碰撞
  点，core 增 shadow-agents 依赖，依赖方向 agents→core 自下而上合法）；
  内建 spec（general-purpose）同名优先、自定义定义被忽略并启动警告；
  frontmatter 校验错误单条警告跳过、合法者照常注册；agents 面无独立开关
  （默认常开）
  [164 修订 2026-10-06 批4c1，第三方复审 agents NA-8] 映射清单去 `/effort`——
  AgentDefinition→SubagentSpec 桥面从无 effort 映射（effort 请求参数面属
  134~139 配置链，非 agent frontmatter 字段），原清单笔误
- [164 评审修订] agents 信任门（F2）：项目 .shadow/agents/ 仅受信项目读
  取（trusted=false 跳过该源），全局层恒读——定义配置子代理权限门控
  （permissionMode/tools），属项目层本不得设置的行为面，与 159/171 信任
  族同构
- [164 评审修订] 跨层层序（F4）：全局层以 AgentPriority::User(4)、项目层
  以 Project(3) 挂载，AgentRegistry 按 rank 比较判胜——同名时全局定义静
  默胜出（与 018 优先级序 built-in > plugin > user > project 一致；文档
  与样例已按此修正）
- [164 修订 2026-09-12] 跨层层序随 018 层序定案翻转为项目胜出：全局层以
  User(3)、项目层以 Project(4) 挂载——同名时项目定义静默胜出（与 018
  修订序 built-in > plugin > project > user 及 skills/lua/config 的项目
  先于全局合并序同向；此条取代上方 F4 的全局胜出方向，挂载机制本身不变）
- [164 评审修订] 模型可见清单（F1）：agents_listing_layer 渲染
  <available_agents> 层（compose 第五标记层，171 同构+50 行帽+尖括号中性
  化），内容读自 SubagentRunner::spec_pairs()（=runtime 实际可派发表，单
  一真源；SubagentSpec.description 为其载荷）；task 工具描述与 schema
  prompt 参数说明均写明 {"agent": name, "prompt": ...} 请求形态，顶层
  {"agent": ...} 参数经 TaskTool 转 envelope——清单、schema、派发三面同
  源可达。
  [164 修订 2026-09-26 PR-4/D4] 截断文案独立常量
  `AGENTS_LISTING_TRUNCATION_NOTE`——原复用 skills 常量致 agents 清单溢出时
  印出 "[skills listing truncated]" 假话，改点名 agents；描述为空的条目
  省略 ": " 分隔符（行形态 `- name`，无尾随分隔符），非空时保持
  `- name: description`（内建 general-purpose 的描述由 026 单源提供）
- 命名冲突规则：内建工具名与 lua 工具名冲突时 077 守卫拒绝注册留痕（skipped
  清单警告）；agent 同名内建优先（上一条）；内建永远优先。
  [2026-09-26 复审修订] lua 脚本侧工具名接**同一形态门**
  （`shadow_core::tools::is_valid_extension_tool_name`，contract 012 单源）：
  违反 `[A-Za-z0-9_-]{1,64}` 的脚本名拒绝注册并出 per-script 诊断点名拒绝
  原因——工具名直透 wire 工具表与提示词清单，改写即断调用名，拒绝为唯一
  自洽臂（与 MCP 面同语义同谓词）
- [164 修订 2026-09-27 TS-2] 扩展注册通道层仲裁单源落档（第四修订）：
  跨层同名工具的赢家由 `ExtensionTier` 的 `Ord` 决定
  （`register_extension_replacing`，`LuaGlobal < LuaProject < Mcp`），
  非注册顺序——第三轮修订文本「后注册者覆盖先注册者」的机制描述自此由
  层序仲裁接替（项目胜全局的**方向**不变）；显式钉方向：**`Mcp >
  LuaProject`**——MCP 接管 project 脚本占用的名字，project 脚本永不接管
  MCP 工具（077「MCP 不被替换」的另一半，原文本只写了「MCP 不被替换」
  未写正向）；通用入口 `register_extension` 增 tier 参数并内部转调
  replacing（MCP 两调用点携 `ExtensionTier::Mcp` 经本仲裁器；
  [2026-09-27 复审修订 V-3] MCP 两面直调 `register_extension_replacing`
  并把替换上报为接线警告/具名诊断），skip-on-collision 与
  层仲裁两通道并存形态退役；通道行为场景与守卫绑 006
  `test_extension_channel_arbitrates_by_tier`
- 信任门控（同 159/171 语义族）：[lua] enabled 键本身非安全键（项目层可
  声明），但脚本位于项目树且属可执行内容——不受信项目的 .shadow/lua/ 永不
  加载（与 AGENTS.md 链同一门）；agents 项目层同理（见上条评审修订）
- 测试夹具：临时目录写最小合法 lua 工具脚本与 agent 定义 md，全链集成

## 边界

### 允许修改
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/completion.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/src/serve.rs
- crates/shadow-cli/src/lib.rs
- crates/shadow-cli/Cargo.toml
- crates/shadow-cli/tests/invariant_guards.rs
- crates/shadow-core/src/tooling/mod.rs
- crates/shadow-core/src/prompt/mod.rs
- crates/shadow-core/src/tools/mod.rs
- crates/shadow-core/src/memory/tests.rs
- crates/shadow-core/src/subagent/**
- crates/shadow-sdk/src/harness.rs
- crates/shadow-core/Cargo.toml
- crates/shadow-config/src/lib.rs
- crates/shadow-flags/src/**
- crates/shadow-flags/Cargo.toml
- crates/shadow-lua/src/**
- crates/shadow-agents/src/**
- crates/shadow-agents/Cargo.toml
- shadow.toml.example

### 禁止做
- 不改 LuaSandbox 沙箱分级语义与 mlua vendored 构建（015/016 面）
- 不改 TaskTool 既有内建 spec 行为（additive：registry 叠加）
- flags 键不得进入安全键白名单（非凭证面，项目层可开实验开关）
- 未启用时 lua/agents 面零开销（不加载解释器、不扫目录）
- 不得向 ToolRegistry.register 主通道注册扩展工具（扩展工具只经
  register_extension 通道，077 撞名守卫必须保持执法）
- 脚本通道不得写进程 stdout（shadow.terminal.write 经 Collected sink 收
  集为诊断——stdout 是协议/TUI 面，F3 红线）
- 接线完整性红线：清单、schema、派发三面必须同源可达——提示词层渲染的
  spec 集必须等于 runtime 可派发集（spec_pairs 单源），禁止出现装配进了
  runtime 但模型不可达的 spec（F1 形态禁绝）

## 排除范围

- lua 工具热重载与版本管理
- agent 定义的模型/温度覆盖面扩展（沿用 frontmatter 既有键）
- WebUI 对扩展工具的管理

## 完成条件

### Rule: flags-gate — 开关载体复活

场景: flag 关闭时 lua 工具缺席（critical）
  标签: critical
  测试:
    过滤: test_lua_tool_absent_when_flag_off
    层级: 集成
  当 experimental_lua=false 或 lua.enabled=false 时组装注册表
  那么 零 lua 工具注册且解释器零加载

场景: flag 开启全链注册
  测试:
    过滤: test_lua_tool_registered_via_flags_and_config
    层级: 集成
  当 双条件满足且用户目录含合法工具脚本
  那么 脚本工具以声明名出现在注册表并可被调用返回脚本产物

场景: FlagState 生产消费守卫
  测试:
    过滤: test_flag_state_has_production_consumer_structural
    层级: 守卫
  当 扫描 FlagState 外部生产引用
  那么 cli 生产段存在装配消费点（P-06 排除机械化）；
    ZERO_CALLER_ALLOWLIST 不新增 164 豁免条目（三库全有真实生产调用者，
    豁免清单零改动即证明）

### Rule: agents-registry — 自定义代理接入

场景: 项目 agent 定义进 TaskTool 可用集（critical）
  标签: critical
  测试:
    过滤: test_project_agent_definition_reaches_task_tool
    层级: 集成
  假设 .shadow/agents/ 含合法定义 md
  当 组装会话并列出 task 可派发的 spec 集
  那么 该定义以声明名在场且描述来自 frontmatter

场景: 非法 lua 脚本被拒绝注册
  测试:
    过滤: test_invalid_lua_script_rejected_at_load
    层级: 单元
  当 用户目录含语法错误的工具脚本
  那么 该脚本被拒绝注册并警告点名文件、合法脚本不受影响

场景: 同名冲突内建优先
  测试:
    过滤: test_builtin_agent_spec_wins_conflict
    层级: 单元
  当 自定义定义与内建 spec 同名
  那么 内建保留、自定义被忽略并启动警告

场景: 非法定义单条降级
  测试:
    过滤: test_invalid_agent_definition_skipped_with_warning
    层级: 集成
  当 目录混含合法与缺字段定义
  那么 合法者照常注册、非法者警告点名文件路径

### Rule: agents-visibility — 模型可见面（评审修订）

场景: agents 清单层渲染 spec 集含派发指引（critical）
  标签: critical
  测试:
    过滤: test_agents_listing_layer_lists_specs_with_guidance
    层级: 单元
  当 待展示清单含若干名称与描述条目
  那么 渲染逐行清单+task 派发指引+尖括号中性化；空清单输出空层

场景: 组合提示词携带 available_agents 层
  测试:
    过滤: test_compose_includes_available_agents_layer
    层级: 单元
  当 agents 层非空
  那么 <available_agents> 标记层出现在组合输出；空层整段缺席

场景: 清单读自 runtime 单一真源（critical）
  标签: critical
  测试:
    过滤: test_agent_listing_layer_renders_runtime_specs
    层级: 集成
  当 以带 description 的自定义 spec 装配 loop
  那么 清单层同时含内建与自定义条目及派发指引（=可派发表）

场景: agents 清单截断文案点名 agents（2026-09-26 新增）
  测试:
    过滤: test_agents_listing_truncation_note_names_agents
    层级: 单元
  当 agents 清单超过 50 行帽渲染
  那么 截断提示为 agents 语义文案（skills 字样的借用文案禁绝）

场景: 空描述条目省略分隔符（2026-09-26 新增）
  测试:
    过滤: test_agents_listing_omits_separator_for_empty_description
    层级: 单元
  当 清单条目描述为空串渲染
  那么 该行为裸 `- name` 形态（无尾随 `: ` 分隔符残留），非空条目保持
  `- name: description` 形态

场景: 非法形态 lua 工具名拒绝注册并出诊断（2026-09-26 复审新增）
  测试:
    过滤: test_lua_invalid_tool_name_rejected_with_diagnostic
    层级: 单元
  假设 脚本以违反 `[A-Za-z0-9_-]{1,64}` 的名字调用 `shadow.register_tool`
  （同脚本另一合法名工具照常注册）
  当 目录工具装载执行
  那么 非法名工具不入注册表（wire 工具表与提示词清单不出现该名），
  诊断点名被拒工具与原因；合法名工具照常注册

场景: 不受信项目 agents 定义零加载
  测试:
    过滤: test_untrusted_project_agent_definitions_not_loaded
    层级: 集成
  当 trusted=false 发现 specs
  那么 项目层贡献零 spec；trusted=true 同目录定义照常桥接

场景: 过期旗标覆写具名诊断（目录拒绝的种子不静默）
  测试:
    过滤: test_from_overrides_report_names_refused_seeds
    层级: 单元
  当 目录拒绝的覆写种子（未知名/过期旗标）进入构建
  那么 构建成功且返回具名诊断、该旗标保持默认值

场景: 脚本 hooks/commands 注册具名诊断与 terminal 收集，装载是阻塞工作经阻塞池
  测试:
    过滤: test_lua_hooks_and_commands_registration_surfaced_and_terminal_collected
    层级: 集成
  当 装载声明了 hook 与 command、且装载期产生 terminal 写出的脚本
  那么 register_user_tools 注册被存即弃但诊断点名数量；terminal 文本进
    诊断不进 stdout（装载工作经阻塞池执行，不钉 runtime worker）

### Rule: global-lua-entry — 全局 lua 入口（第三轮修订）

场景: 全局脚本以 Global tier 注册且特权模块可达（critical）
  标签: critical
  测试:
    过滤: test_global_lua_script_registers_with_global_tier
    层级: 集成
  假设 HOME 下 .shadow/lua/ 含注册工具的合法脚本、双闸全开
  当 组装注册表（项目目录为空目录）
  那么 全局脚本工具以声明名注册在案且 shadow.process 在场（Global tier
    特权面可达）

场景: 项目脚本覆盖全局同名工具并留痕
  测试:
    过滤: test_project_tool_overrides_global_same_name_with_warning
    层级: 集成
  假设 全局与项目脚本注册同名工具
  当 双闸全开且项目受信组装注册表
  那么 项目版本胜出（描述为项目侧声明）、stderr 警告点名全局被覆盖

场景: 全局层装载不受项目信任门控
  测试:
    过滤: test_global_lua_loads_without_project_trust
    层级: 集成
  假设 全局目录含合法脚本、双闸全开、项目不受信
  当 组装注册表
  那么 全局脚本工具照常注册（信任门只作用于项目层）

场景: 全局层零开销红线与项目层同构
  测试:
    过滤: test_global_lua_gate_off_loads_nothing
    层级: 集成
  当 双闸任一关闭时组装注册表
  那么 全局目录零扫描零注册（与项目层同一零开销红线）

### Rule: closure-guards — 暗坑排除守卫

场景: lua 注册孤儿归零守卫（critical）
  标签: critical
  测试:
    过滤: test_register_lua_tools_has_production_caller_structural
    层级: 守卫
  当 扫描 register_lua_tools 外部生产引用
  那么 cli/core 生产段存在真实调用点

场景: agents 加载孤儿归零守卫
  测试:
    过滤: test_agent_loader_has_production_caller_structural
    层级: 守卫
  当 扫描 AgentLoader::load 外部生产引用
  那么 cli 生产段存在真实调用点（P-04/P-05 排除机械化）

## 排除范围

- lua 工具热重载、脚本市场与签名校验
- agent 定义继承/组合语法
- flags 的远期 A/B 度量面
