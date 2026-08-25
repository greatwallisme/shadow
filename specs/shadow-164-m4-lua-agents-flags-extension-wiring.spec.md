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

- flags 复活定案：FlagState 经 shadow-config [flags] 键族装配（布尔键，如
  experimental_lua），CLI 启动期构建单例传入 registry 构建助手；无配置时
  全部默认关闭——flags 是运行时开关载体，不再保留任何零消费状态
<!-- lint-ack: observable-decision-coverage — 由 lua 门控两场景覆盖 -->
- lua 接线：[lua] enabled=true 且 flags.experimental_lua=true 双条件满足时，
  启动期加载 crate 根 stdlib/ 与用户目录工具脚本 → register_lua_tools 注入；
  LuaSandbox 沿用 032 沙箱路由（SandboxTier 既有分级）；脚本语法错误逐条
  启动警告并跳过该工具，不阻断会话
- agents 接线：AgentLoader::load() 于装配期发现全局与项目 .shadow/agents/
  目录定义，产出 AgentRegistry；TaskTool 子代理 spec 解析链接入该 registry
  （内建 spec 优先、同名 agent 定义启动警告并忽略）；frontmatter 校验错误
  单条警告跳过
- 命名冲突规则：内建工具名与 lua 工具名冲突时 lua 侧拒绝注册留痕；agent
  同名同理——内建永远优先
- 测试夹具：临时目录写最小合法 lua 工具脚本与 agent 定义 md，全链集成

## 边界

### 允许修改
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-core/src/tooling/mod.rs
- crates/shadow-core/src/subagent/**
- crates/shadow-config/src/lib.rs
- crates/shadow-flags/src/**
- crates/shadow-lua/src/tool.rs
- crates/shadow-agents/src/**
- shadow.toml.example

### 禁止做
- 不改 LuaSandbox 沙箱分级语义与 mlua vendored 构建（015/016 面）
- 不改 TaskTool 既有内建 spec 行为（additive：registry 叠加）
- flags 键不得进入安全键白名单（非凭证面，项目层可开实验开关）
- 未启用时 lua/agents 面零开销（不加载解释器、不扫目录）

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
  那么 cli 生产段存在装配消费点（P-06 排除机械化）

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
