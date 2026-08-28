spec: task
name: "shadow-164-m4-lua-agents-flags-extension-wiring"
inherits: project
tags: [m4, review-fix, lua, agents, flags, tools]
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

- flags 复活定案：FlagState 经 shadow-config [flags] 表装配——表内每个布尔
  键对应 FlagRegistry::builtin() 目录中同名旗标的运行时覆写；目录本身以
  experimental_lua 为首个生产消费旗标（其余内建旗标维持 024 既有语义）；
  CLI 启动期经 flag_state_from(config) 构建单例传入接线助手；未声明键与
  非布尔值分类报错（exit 2），[flags] 表整体缺席时零开销空态；flags 键不
  入安全键白名单（实验开关非凭证，项目层可开）
- lua 接线：[lua] enabled=true 且 experimental_lua=true 双条件满足时，启动
  期装配 register_user_tools(registry, dir, tier, limits)——每个 `*.lua`
  工具脚本在其自身所在目录为 root 的独立 SandboxTier 沙箱内 exec，注册表
  经 take_registrations → register_lua_tools 注入（077 extension 守卫天然
  拒绝内建撞名并留痕）；脚本语法/注册错误逐条启动警告并跳过该脚本，不
  阻断会话；任一双条件不满足时不构建解释器不扫目录（零开销红线）
- agents 接线：discover_agent_specs(cwd, global_dir) 于装配期发现全局
  ~/.config/shadow/agents/ 与项目 .shadow/agents/ 两层
  （AgentPriority::User > Project），产出 SubagentSpec 清单——
  AgentDefinition → SubagentSpec 桥面（含 name/tools→allowed_tools/
  disallowedTools→disallowed_tools/permissionMode/effort/maxTurns/
  mcpServers→required_mcp_servers 字段映射）落 shadow-core
  （spec_from_agent_definition + merge_agent_specs 单一碰撞点，core 增
  shadow-agents 依赖，依赖方向 agents→core 自下而上合法）；内建 spec
  （general-purpose）同名优先、自定义定义被忽略并启动警告；frontmatter
  校验错误单条警告跳过、合法者照常注册；agents 面无独立开关（默认常开，
  与 171 技能清单同语义）
- 命名冲突规则：内建工具名与 lua 工具名冲突时 077 守卫拒绝注册留痕（skipped
  清单警告）；agent 同名内建优先（上一条）；内建永远优先
- 信任门控（同 159/171 语义族）：[lua] enabled 键本身非安全键（项目层可
  声明），但脚本位于项目树且属可执行内容——不受信项目的 .shadow/lua/ 永不
  加载（与 AGENTS.md 链同一门）；agents 定义 md 同理（AgentLoader 既有语
  义，无额外门）
- 测试夹具：临时目录写最小合法 lua 工具脚本与 agent 定义 md，全链集成

## 边界

### 允许修改
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/src/serve.rs
- crates/shadow-cli/src/lib.rs
- crates/shadow-cli/Cargo.toml
- crates/shadow-cli/tests/invariant_guards.rs
- crates/shadow-core/src/tooling/mod.rs
- crates/shadow-core/src/subagent/**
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
