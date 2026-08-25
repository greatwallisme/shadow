spec: task
name: "shadow-163-m4-hooks-production-firing"
inherits: project
tags: [m4, review-fix, hooks, core]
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
不阻塞回合；pre-tool-use 类 hook 的 deny 决策作用于工具审批门。

## 已定决策

- 派发锚唯一：AgentLoop::emit_event 内按映射表同步查表后异步执行
  （tokio::spawn + 单 hook 超时），Vec 压入与广播顺序零改动——hook 结果不回
  写事件流，仅决策类例外（见下）；149 守卫形状保持
<!-- lint-ack: decision-coverage — 由派发锚守卫与 deny 阻断两场景覆盖 -->
- 可否决面 v1：PreToolUse 类 hook 返回 deny 时该工具调用被拒绝（经
  PermissionGate 包装层生效，拒绝原因含 hook 名）；其余事件仅执行与留痕，
  不产生 veto（Stop/UserPromptSubmit 等 veto 面后续合约）
- 配置键族：[hooks.<event>] 四形态键——command(shell 字符串)/http(url)/
  prompt/agent 二选一，配多形启动报错；timeout_ms 默认 5000；failure_policy
  = continue|block 默认 continue
<!-- lint-ack: decision-coverage — 由多形态混配与安全键两场景覆盖 -->
- 安全分级：hooks.*.command 属 RCE 面——SecurityKeyPolicy 新增
  SecurityKey::HookCommand 变体纳入 classify（项目层不可设置，对齐 129
  bash_command_prefix 先例）
- 执行留痕：每次运行产出诊断记录（事件/命令/耗时/退出态），失败不静默
<!-- lint-ack: decision-coverage — 由观测留痕与非阻塞两场景覆盖 -->

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/tools/mod.rs
- crates/shadow-execpolicy/src/security.rs
- crates/shadow-config/src/lib.rs
- crates/shadow-hooks/src/**
- shadow.toml.example

### 禁止做
- 不改 emit_event 的 Vec+广播同点结构与事件顺序（149 契约）
- hook 执行不得阻塞或拖慢回合返回路径（全部异步+超时封顶）
- 不新增第五种 hook 形态、不改既有 HookCommand 语义
- 未配置 hooks 时零开销（无注册即直通）

## 排除范围

- Stop/UserPromptSubmit 类 veto 决策面（v1 仅 PreToolUse deny）
- hook 输出注入上下文（system-reminder 形态）
- hooks 热重载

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

场景: 观测类事件全量留痕
  测试:
    过滤: test_observability_hook_runs_and_records
    层级: 集成
  当 配置 user_prompt_submit 观测 hook 并驱动一回合
  那么 hook 真实执行且诊断记录含事件名/耗时/退出态

场景: hook 失败与超时不阻塞回合
  测试:
    过滤: test_hook_failure_and_timeout_nonblocking
    层级: 集成
  当 分别配置挂起超 timeout_ms 与非零退出的 command hook
  那么 回合照常完成、failure_policy=continue 时结果不影响流程、留痕可见

场景: 十六事件映射全表
  测试:
    过滤: test_event_kind_to_hook_event_mapping_complete
    层级: 单元
  当 对 EventKind 全变体查派发表
  那么 每个 HookEvent 至少一个来源且未知变体走默认臂不 panic

### Rule: config-security — 配置与安全分级

场景: hook 命令属安全键
  测试:
    过滤: test_hooks_command_security_classified
    层级: 单元
  当 项目层配置 hooks.pre_tool_use.command
  那么 合并期被剥离且 classify 判定为敏感（项目层不可注入 shell）

场景: 多形态混配报错
  测试:
    过滤: test_hook_multi_form_config_rejected
    层级: 单元
  当 同一事件段同时配置 command 与 http
  那么 启动返回分类错误

### Rule: closure-guards — 暗坑排除守卫

场景: 派发锚结构守卫（critical）
  标签: critical
  测试:
    过滤: test_hooks_dispatched_at_emit_anchor_structural
    层级: 守卫
  假设 shadow-core agent 生产段源码
  当 扫描 emit_event 函数体
  那么 存在 hook 派发调用且 Vec+广播结构未被改动（P-03 排除机械化）

场景: 孤儿复扫归零守卫
  测试:
    过滤: test_hook_runner_has_production_consumer_structural
    层级: 守卫
  当 扫描 HookRunner 的外部生产引用
  那么 core/cli 生产段存在真实调用点

## 排除范围

- 非 PreToolUse 的 veto 面、hook 输出回注上下文
- hooks 配置热重载
- serve 侧 hooks 管理
