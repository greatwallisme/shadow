spec: task
name: "shadow-101-m3-subagent-production-wiring"
inherits: project
tags: [m3, review-fix, core, cli, subagent, class-level, wiring, done]
depends: [shadow-100-m3-anthropic-resilience]
estimate: 2d
---

## 意图

处置 M3 六轮评审确认的**接线断层**类级缺陷：subagent 运行时（contract 026）
在生产 CLI 路径**零接线**，`task` 工具恒报 `SubagentUnavailable`。
<!-- lint-ack: output-mode-coverage — file-output 触发来自意图中 agent spec 注册/发现的行文指称；本合约输出面为工具结果与子代理事件流，无文件输出承诺 -->

> **R7 记录修正（决策纠错例外，2026-08-18）**：本合约的「裸 prompt 解析修正」
> 决策（F13）经 `git show ae5ed2b` 逐输入比对实证为**行为 no-op**——旧代码对
> `"hello"`/`42`/`["a"]`/`true` 等非对象 JSON 的 `get("prompt")` 恒返回 `None` 后
> `unwrap_or(&prompt)` 原样透传（含引号），与新 `_` 分支逐字节相同；F13 基于对旧
> 代码的误读。测试 `test_task_runner_bare_prompt_passthrough` 保留（钉的是既有
> 透传行为），实现无行为变化。

事实链：`TaskTool::run`（tooling/mod.rs:863-869）要求 `ctx.subagent`，否则
`ToolError::SubagentUnavailable`；但全 workspace 仅测试设置
`context.subagent = Some(...)`（agent/mod.rs:1979/2031/2723）。CLI 构建
`ToolContext`（interactive.rs:84）从未附件 `SubagentRunner`，因此任何生产会话调
用 `task` 工具立即失败。同时暴露 `TaskRunner`（subagent/mod.rs:369-453）的裸
prompt 解析缺陷（下述 F13）：`TaskRunner::run`（420 行）对任何**能解析为 JSON
文本**的裸 prompt 走 `serde_json::from_str::<Value>` 分支——`"42"`、`["..."]`、
`"hello"`（合法 JSON 字符串字面量）等裸文本会被误判为结构化 task 请求，`.get`
落空后把**原样 JSON 文本**（含引号）当子代理 prompt，语义错误。

本合约把「`task` 工具在生产可调用于注册的 subagent 定义 + `TaskRunner` 裸 prompt
解析在非 JSON 对象时原样透传」固化为类级不变量（M4 接线断层主题在 M3 侧的闭环）。

## 已定决策

- **CLI 接线 SubagentRunner**：在 CLI 构建 `ToolContext` 的路径（interactive/
  run/rpc 的 `build_agent` 共线处）附件 `context.subagent = Some(Arc::new(TaskRunner))`，
  `TaskRunner` 包装一个 `SubagentRuntime`（provider、registry、context + 注册的
  specs）。
  - 注册 specs：提供一个**生产默认 spec**（`general-purpose`，
    `SubagentSpec::new` + 合理默认：permission_mode 沿用父会话、allowed_tools 空=
    父 registry、max_turns 默认）。不依赖 shadow-agents 的自定义发现——本合约只
    保证 task 工具可调用注册的定义；扩展自定义 agent 注册不在范围（018 拥有）。
  - 接线点**单一**：新增一个共享构建子代理运行时的函数（如
    `shadow_core::subagent::cli_runtime(provider, registry, context)` 或在 CLI
    封装），交互/run/rpc 三模式经同一 paths 复用，避免三处零散接线漂移。
    （钉定场景：`test_build_agent_shares_subagent_wiring`）
  - spring：若 provider/registry 构造顺序限制，`TaskRunner` 可在 `context` 附件
    后于首个 turn 前惰性创建（延迟到实际需要时），但**必须在任何 `task` 调用前
    就位**。
- **context.subagent 生命周期**：`TaskRunner` 的 `events` 缓冲由 `execute_tool_calls`
  的 `drain_events` 每轮清空（agent/mod.rs:811-817 既有），接线后子代理
  start/stop 事件到达轮流。不改 drain 机制。
- **TaskRunner 裸 prompt 解析修正**：`TaskRunner::run` 的 JSON 判定改为「仅当
  prompt 解析为**JSON 对象**且含 `agent`/`prompt` 键时才按结构化 task 请求处理」；
  否则**原样透传**（不含引号/括号）。即：`serde_json::from_str::<Value>` 结果为
  `Value::Object` 才走结构化分支，`Number`/`Array`/`String`/`Bool`/`Null` 一律
  视作裸 prompt 原样传。这样 `"hello"`、`"42"`、`["a"]` 都不会被剥离。
  - 若对象含 `agent` 但缺 `prompt`：`prompt` 缺失回退为**整个原始 prompt 字符串**
    （当前 `unwrap_or(&prompt)` 已如此，保留）。
- **单源**：TaskRunner 的 prompt 分类与 SubagentRuntime 的 spec 解析不新增第二处；
  复用 subagent/mod.rs 既有结构。
- 零回归纪律：026 既有场景原样通过——`test_task_spawns_by_name`、
  `test_task_runner_caps_and_events`、`test_task_runner_error_maps_to_tool_error`、
  `test_no_parallel_fanout`、`test_result_capped_1000`、
  `test_restricted_permission_blocks`。生产接线为新场景。
  （[2026-09-25 评审修订 AG-6] 原清单中的 `test_result_message_user_role` 随死公共 API
  `result_message` 退役删除，改列 026 现行场景 `test_result_capped_1000`）
<!-- lint-ack: decision-coverage — 零回归条引用的测试属 026 合约场景面（本合约本地钉定为「026 运行时零回归」场景），由 026 lifecycle 守护 -->

## 边界

<!-- lint-ack: decision-coverage — CLI 接线决策由 subagent-cli-wiring 规则场景覆盖；
spec 默认决策由 default-spec 场景覆盖；prompt 解析修正决策由
bare-prompt-pass-through 规则场景覆盖；零回归由各场景覆盖；决策关键词为技术中文
表述未被 matcher 识别 -->

### 允许修改
- crates/shadow-cli/src/interactive.rs、run.rs、rpc.rs（build_agent 共享接线点附件
  context.subagent）
- crates/shadow-core/src/subagent/mod.rs（TaskRunner 的 prompt 分类 + 新增
  cli_runtime 辅助或默认 spec 装配）
- crates/shadow-core/src/subagent/tests.rs / 新集成测试（生产接线守卫）
- crates/shadow-cli/tests/*（接线集成测试）

### 禁止做
- 不允许 `task` 工具在生产纯文本请求下仍 `SubagentUnavailable`（接线未就位即半
  完成形态）
- 不允许 CLI 三模式各自零散接线（必须经共享构建点，避免三处漂移）
- 不允许 TaskRunner 对 `"hello"`/`"42"`/`["a"]` 这类非对象 JSON 文本剥离引号/
  括号透传（语义错误的半完成修复）
- 不允许依赖 shadow-agents 的自定义 agent 发现来提供默认 spec（018 拥有；本合约
  只保证 task 可调用默认定义）
- 不改 subagent 的工具注册 / 权限门 / 生命周期事件 / ResultBudget 语义（097 已
  动预算，本合约不动）
- 不新增依赖

## 完成条件

### Rule: subagent-cli-wiring — task 工具生产可调用注册的 subagent

场景: 生产 `task` 工具调用注册定义成功（critical）
  标签: critical
  测试:
    过滤: test_production_task_tool_invokes_subagent
    层级: 集成
  假设 一个经 CLI build_agent 装配的 AgentLoop（context.subagent 已附件）
  当 模型调用 `task` 工具（prompt 触发注册的 general-purpose 定义）
  那么 task 工具返回子代理结果而非 SubagentUnavailable
  并且 子代理 subagent_start/subagent_stop 事件流入父会话事件流

场景: 默认 spec 装配（critical）
  标签: critical
  测试:
    过滤: test_default_subagent_spec_wired
    层级: 单元
  当 审查 CLI 接线点
  那么 context.subagent 为 Some 且其内 SubagentRuntime 注册了 general-purpose
    默认 spec（permission_mode、max_turns 等有生产合理默认）

场景: 三模式共享接线单点
  测试:
    过滤: test_build_agent_shares_subagent_wiring
    层级: 单元
  当 审查 interactive/run/rpc 的 build_agent
  那么 三模式经同一共享构建函数附件 context.subagent（不存在第三处零散附件）

场景: 026 运行时零回归
  测试:
    过滤: test_task_spawns_by_name
    层级: 单元
  当 026 既有 spawn 场景执行
  那么 子代理按名生成与结果封顶原样通过

### Rule: bare-prompt-pass-through — TaskRunner 非对象 JSON 原样透传

场景: 裸文本 prompt 原样透传（critical）
  标签: critical
  测试:
    过滤: test_task_runner_bare_prompt_passthrough
    层级: 单元
  假设 prompt 为 `"hello world"`、`"42"`、`"[\"a\"]"` 之一（合法 JSON 字面量但
    非对象）
  当 TaskRunner.run 处理
  那么 子代理收到的 prompt 为原字符串（含引号/括号，不被剥离）
  并且 不按结构化 task 请求处理

场景: 结构化 task 请求仍解析（critical）
  标签: critical
  测试:
    过滤: test_task_runner_structured_obj_resolves
    层级: 单元
  假设 prompt 为 JSON 对象 `{"agent":"x","prompt":"do"}` 
  当 TaskRunner.run 处理
  那么 按 agent/prompt 结构化解析（既有语义保留）
  并且 agent 缺失回退默认 spec、prompt 缺失回退原始字符串

场景: 运行时零回归
  测试:
    过滤: test_task_runner_caps_and_events
    层级: 单元
  当 026 既有 runner 场景执行
  那么 结果封顶与事件缓冲原样通过
