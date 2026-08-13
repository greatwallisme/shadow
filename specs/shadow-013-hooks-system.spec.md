spec: task
name: "shadow-013-hooks-system"
inherits: project
tags: [m2, hooks, events]
depends: [shadow-008-config-layer, shadow-002-core-loop]
estimate: 6d
satisfies: [REQ-SHADOW-020]
---
## 意图

实现 Hooks 系统：28 事件分类（v1 核心 16 类）+ 四类命令 + 决策语义与失败语义，支持热加载。
Hooks 是 shadow 对外部脚本 / 命令 / 服务开放的生命周期钩子。

## 已定决策

- 事件分类（v1 核心）：`session_start` / `session_end` / `user_prompt_submit` / `user_prompt_expansion` / `pre_tool_use` / `post_tool_use` / `post_tool_use_failure` / `permission_request` / `permission_denied` / `pre_compact` / `post_compact` / `subagent_start` / `subagent_stop` / `stop` / `stop_failure` / `config_change`
- 四类命令：`command` / `prompt` / `http` / `agent`
- 决策语义：`pre_tool_use` 返回 `blocked` 阻断或 `continue` 放行（可改写输入）；`config_change` 返回 `exit 2` 则 veto；`stop` 总是 continue；`continueOnBlock` soft-fail
- 失败语义：`FailedContinue`（继续）/ `FailedAbort`（中止）
- 执行方式：同步 / `async` / `asyncRewake`；`once` 运行一次后移除；per-hook `timeout`
- 环境变量白名单 `allowedEnvVars`，不暴露 secrets
- 配置变更即时生效（热加载）
<!-- lint-ack: decision-coverage — 配置变更即时生效语义由合约 019 配置热加载覆盖，本合约仅声明 hooks 参与热加载 -->

## 边界

### 允许修改
- crates/shadow-hooks/**

### 禁止做
- 不暴露 secrets 给 hook 命令
- 不绕过 `disable_all_hooks` / `allow_managed_hooks_only` 管控
- 不把 hooks 逻辑写入 core 主循环

## 完成条件

### Rule: hook-event — 事件触发

场景: 关键事件触发四类命令（critical）
  标签: critical
  测试:
    过滤: test_four_command_kinds_trigger
    层级: 集成
  假设 配置了 `command` / `prompt` / `http` / `agent` 四类 hook 各一
  当 会话触发 `user_prompt_submit`
  那么 四类 hook 均按配置执行

场景: pre_tool_use 阻断
  测试:
    过滤: test_pre_tool_use_blocked
    层级: 单元
  假设 一个返回 `blocked` 的 `pre_tool_use` hook 匹配某工具
  当 agent 调用该工具
  那么 工具被阻断且不执行

### Rule: hook-decision — 决策语义

场景: config_change veto
  测试:
    过滤: test_config_change_veto
    层级: 单元
  假设 `config_change` hook 返回 `exit 2`
  当 配置变更触发
  那么 变更不生效

场景: continueOnBlock soft-fail
  测试:
    过滤: test_continue_on_block_soft_fail
    层级: 单元
  假设 `prompt` 型 hook 设置 `continueOnBlock` 且被阻断
  当 校验器执行
  那么 操作允许继续

场景: FailedAbort 中止
  测试:
    过滤: test_failed_abort_stops
    层级: 单元
  假设 hook 失败语义为 `FailedAbort`
  当 事件触发
  那么 操作中止且后续 hook 不执行

场景: FailedContinue 继续
  测试:
    过滤: test_failed_continue_proceeds
    层级: 单元
  假设 hook 失败语义为 `FailedContinue`
  当 事件触发
  那么 操作继续且其他 hook 照常执行

场景: async 后台执行
  测试:
    过滤: test_async_hook_non_blocking
    层级: 单元
  假设 hook 标记为 `async`
  当 事件触发
  那么 不阻塞主流程且后台完成

### Rule: hook-safety — 安全

场景: allowedEnvVars 白名单
  测试:
    过滤: test_allowed_env_vars_whitelist
    层级: 单元
  假设 hook 配置了 `allowedEnvVars`
  当 执行 hook
  那么 环境仅包含白名单变量且不含 secrets

场景: 超时按配置放行或阻断
  测试:
    过滤: test_hook_timeout_policy
    层级: 单元
  假设 hook 超过 per-hook `timeout`
  当 触发
  那么 按配置放行或阻断，且错误进入事件流
