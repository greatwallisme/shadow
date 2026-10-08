spec: task
name: "shadow-163-m4-hooks-production-firing"
inherits: project
tags: [m4, review-fix, hooks, core, done]
depends:
  - shadow-013-m2-lifecycle-hooks
estimate: 1.5d
---

## 意图

排除暗坑台账 P-03：shadow-hooks 库完整（HookEvent 16 种、四形态命令、
HookRunner::run、DecisionSet 决策面，2026-08-25 实证）但生产零调用者——
**任何 hook 从未在任何事件点运行过，PRD §6.9 自动化观测与干预面整体缺失**。
本合约把 HookRunner 接进 core 回合驱动的事件单锚：emit_event（149 结构守卫
钉过的生产唯一 push 点）按 EventKind→HookEvent 映射表派发，fire-and-forget
不阻塞回合；pre-tool-use 类 hook 的 deny/rewrite 决策作用于工具执行链。

## 已定决策

- 派发锚唯一：AgentLoop::emit_event 内按映射表同步查表后派发，Vec 压入
  与广播顺序零改动——hook 结果不回写事件流，仅决策类例外（见下）；149
  守卫形状保持
<!-- lint-ack: decision-coverage — 由派发锚守卫与 deny 阻断两场景覆盖 -->
- 可否决面 v1：PreToolUse 类 hook 的 Block 判定拒绝该工具调用（拒绝原因
  含 hook 名）、Rewrite 判定以改写后参数执行该调用并补发同 call_id 的
  ToolCall 事件（[163 评审修订] F3：rewrite 消费 wire 可见）；其余事件仅
  执行与留痕，不产生 veto（Stop/UserPromptSubmit 等 veto 面后续合约）
- 决策面内联 await、其余面后台派发（[163 评审修订] F9 同步定案）：决策
  结果必须先于进程启动抵达工具门，故 pre_tool_use 以单 hook 超时封顶内联
  await；观测面 tokio::spawn fire-and-forget 不进回合返回路径
- 配置键族：[hooks.<event>] 四形态键——command(shell 字符串)/http(url)/
  prompt(shell 字符串)/agent 二选一；timeout_ms 默认 5000；failure_policy
  = continue|block 默认 continue；on_timeout = pass|block 默认 pass
  （[163 评审修订] F8：超时是独立失败形态，守卫钩子可 fail-closed）
<!-- lint-ack: decision-coverage — 由跨层合并与安全键场景覆盖 -->
- 跨层合并定案（[163 评审修订] F10）：同一事件段在多层各自声明时，6 层
  deep-merge 后同一表内出现多形态不再启动失败——按形态优先级取一
  （command > prompt > http > agent），可执行形态（安全键、仅受信层可设）
  恒胜出，与层优先序一致；段内零形态仍启动报错
- 安全分级（[163 评审修订] F1 按执行面类级）：hooks.*.command 与
  hooks.*.prompt 同走平台 shell 执行，同属 RCE 面——SecurityKeyPolicy 的
  SecurityKey::HookCommand 双成员纳入 classify（项目层均不可设置，对齐
  129 bash_command_prefix 先例）；其余键（url/timeout_ms/failure_policy/
  on_timeout/matcher）项目层可配
- agent 形态生产可运行（[163 评审修订] F2）：装配点把 ToolContext 的
  SubagentRunner 桥接为 HookRunner 的 AgentHookRunner——[hooks.<event>.
  agent] 经 task 工具同一 runner 真实派生子代理，不再是启动可过、触发
  必败的死配置
- matcher 载荷五面可达（[163 评审修订] F4/F5）：ToolResult 事件增补
  serde default 的 tool_name 字段（旧会话文件反序列化为 None，纯正向），
  protocol tool_name() 单源补 tool_result 臂；HookFace::tool 覆盖
  pre/post/post_failure + permission_request/permission_denied 五面，
  matcher 作用域钩子在各面真实匹配
- prompt 面触发语义（[163 评审修订] F6）：user_prompt_submit 只由
  submit_prompt（076 唯一提交入口）武装——inject/inject_replay/steer 的
  user 角色消息永不误触发；提示词文本在回合头部取用并清空
- session_start 会话级一次（[163 评审修订] F7）：TurnStarted 逐回合发射
  但该面以 AtomicBool 门控只在会话首个回合派发
- 执行留痕：每次运行产出诊断记录（事件/命令/耗时/退出态），失败不静默
<!-- lint-ack: decision-coverage — 由观测留痕与非阻塞两场景覆盖 -->

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/tools/mod.rs
- crates/shadow-core/src/subagent/mod.rs
- crates/shadow-core/src/compaction/tests.rs
- crates/shadow-execpolicy/src/security.rs
- crates/shadow-config/src/lib.rs
- crates/shadow-hooks/src/**
- crates/shadow-protocol/src/event.rs
- crates/shadow-cli/src/**
- crates/shadow-cli/tests/invariant_guards.rs
- crates/shadow-tui/src/render/mod.rs
- crates/shadow-audit/tests/audit.rs
- shadow.toml*
- specs/shadow-163-m4-hooks-production-firing.spec.md
- findings.md

### 禁止做
- 不改 emit_event 的 Vec+广播同点结构与事件顺序（149 契约）
- 未配置 hooks 时零开销（无注册即直通）：EventKind 克隆仅发生在
  hooks.is_some() 分支内——零开销红线机械化（[163 评审修订] F9）
- 观测类 hook 面不得阻塞回合返回路径（tokio::spawn + 单 hook 超时封
  顶）；决策面（pre_tool_use）内联 await 但必须以单 hook 超时封顶
  （[163 评审修订] 同步实现定案，替代本条 v1 的「全部异步」表述）
- 不新增第五种 hook 形态、不改既有 HookCommand 语义
- 项目层 shadow.toml 永不可设置 hooks.*.command / hooks.*.prompt
  （宿主执行 shell 面类级封死）

## 排除范围

- Stop/UserPromptSubmit 类 veto 决策面（v1 仅 PreToolUse deny/rewrite）
- hook 输出注入上下文（system-reminder 形态）
- hooks 热重载
- 非 PreToolUse 的 rewrite 判定消费（其余事件仍只执行与留痕）

## 完成条件

### Rule: dispatch — 事件派发与决策

场景: pre_tool_use deny 阻止工具执行（critical）
  标签: critical
  测试:
    过滤: test_pre_tool_use_hook_deny_blocks_tool
    层级: 集成
  假设 配置一个返回 deny 的 command hook 于 pre_tool_use
  当 模型发起 bash 调用
  那么 工具被拒绝且错误说明 hook 名、bash 进程零启动

场景: pre_tool_use rewrite 以改写参数执行且 wire 可见
  测试:
    过滤: test_pre_tool_use_rewrite_is_wire_visible
    层级: 集成
  当 pre_tool_use hook 输出 {"decision":"rewrite","input":{...}}
  那么 同 call_id 补发携带改写参数的 ToolCall 事件且工具以改写后参数执行

场景: 观测类事件全量留痕
  测试:
    过滤: test_observability_hook_runs_and_records
    层级: 集成
  当 配置 user_prompt_submit 观测 hook 并经 submit_prompt 驱动一回合
  那么 hook 真实执行且诊断记录含事件名/耗时/退出态

场景: hook 失败与超时不阻塞回合
  测试:
    过滤: test_hook_failure_and_timeout_nonblocking
    层级: 集成
  当 分别配置挂起超 timeout_ms 与非零退出的 command hook
  那么 回合照常完成、failure_policy=continue 时结果不影响流程、留痕可见

场景: session_start 每会话一次
  测试:
    过滤: test_session_start_hook_fires_once_per_session
    层级: 集成
  当 同一会话两次派发 TurnStarted 面
  那么 session_start hook 仅首次执行、第二次直通

场景: permission 面 matcher 载荷可达
  测试:
    过滤: test_permission_denied_hook_receives_tool_matcher
    层级: 集成
  当 permission_denied 事件携带 tool 字段且钩子声明 matcher
  那么 matcher 作用域钩子真实匹配执行

场景: 十六事件映射全表
  测试:
    过滤: test_event_kind_to_hook_event_mapping_complete
    层级: 单元
  当 对 EventKind 全变体查派发表
  那么 每个 HookEvent 至少一个来源且未知变体走默认臂不 panic

场景: matcher 载荷五面覆盖结构守卫
  测试:
    过滤: test_hook_face_tool_covers_five_faces_structural
    层级: 守卫
  当 扫描 matcher 载荷函数体
  那么 五个工具/许可面逐一在臂内（回归三面臂即失败）

场景: ToolResult 携带工具名
  测试:
    过滤: test_tool_result_carries_tool_name
    层级: 单元
  当 ToolResult 变体携带 tool_name（含 None 的旧记录形态）
  那么 protocol tool_name() 单源正确解析两形态

### Rule: config-security — 配置与安全分级

场景: hook 命令属安全键
  测试:
    过滤: test_hooks_command_security_classified
    层级: 单元
  当 项目层配置 hooks.pre_tool_use.command
  那么 合并期被剥离且 classify 判定为敏感（项目层不可注入 shell）

场景: hook prompt 同为安全键
  测试:
    过滤: test_hook_prompt_form_is_security_key
    层级: 单元
  当 项目层配置 hooks.pre_tool_use.prompt（与 command 同执行面）
  那么 合并期被剥离且 global 层值存活（类级：按执行面而非键名分级）

场景: 跨层多形态按优先级取舍
  测试:
    过滤: test_hook_cross_layer_multi_form_priority
    层级: 单元
  当 global 层 command 与项目层 http 声明同一事件（合并后同表双形态）
  那么 启动成功且可执行形态（受信层）胜出；零形态段仍报错

### Rule: closure-guards — 暗坑排除守卫

场景: 派发锚结构守卫（critical）
  标签: critical
  测试:
    过滤: test_hooks_dispatched_at_emit_anchor_structural
    层级: 守卫
  假设 shadow-core agent 生产段源码
  当 扫描 emit_event 函数体
  那么 存在 hook 派发调用且 Vec+广播结构未被改动（P-03 排除机械化）

场景: 零开销直通结构守卫
  测试:
    过滤: test_emit_event_zero_overhead_bypass_structural
    层级: 守卫
  当 扫描 emit_event 函数体
  那么 EventKind 克隆位于 hooks.is_some() 守卫之后（禁止做 #4 机械化）

场景: 孤儿复扫归零守卫
  测试:
    过滤: test_hook_runner_has_production_consumer_structural
    层级: 守卫
  当 扫描 HookRunner 的外部生产引用
  那么 core/cli 生产段存在真实调用点

## 排除范围

- 非 PreToolUse 的 veto/rewrite 消费面、hook 输出回注上下文
- hooks 配置热重载
- serve 侧 hooks 管理
