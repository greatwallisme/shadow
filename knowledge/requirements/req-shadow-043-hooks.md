---
kind: requirement
id: REQ-SHADOW-043-HOOKS
title: "Lua hook 第五命令变体与执行臂（shadow-hooks 面）"
liveness: auto
status: accepted
tags: [functional, hooks]
---

## Problem

REQ-SHADOW-043 按 capability 归属拆分的 hooks 面：四类命令形态（`command` /
`prompt` / `http` / `agent`，合约 013）无法表达进程内 Lua 可调用。本子单增第五变
体 `Lua`，以 trait 对象承载宿主注入的进程内 callable（依赖方向：本 crate 是基础
层，只定 trait 不依赖 shadow-lua）。决策协议与 `command` 形态同构（stdout JSON
decision 解析 + 退出码 2 blocking），kind 标签小写 `lua` 进执行记录与审计投影。
v1 仅同步模式：非同步模式的 Lua 变体响亮失败，不静默跳过。变体持有 trait 对象，
`Debug` / `PartialEq` / `Eq` 手写（地址比较排除，合约 #3 `EventRewrite` 先例）。

## Requirements

[REQ-SHADOW-043-HOOKS] 命令形态 MUST 新增 `Lua` 变体承载进程内 callable；执行臂
MUST 对该变体调用 callable 并复用与 `command` 形态同构的决策解析（退出码 2 判
blocking、stdout JSON decision 同表）；执行记录 kind 标签 MUST 为小写 `lua`；
非同步模式的 Lua 变体 MUST 产出失败记录并点名「仅同步模式」，MUST NOT 走后台派发
路径；trait 对象变体的相等比较 MUST NOT 依赖对象地址之外的语义（手写实现排除地址
比较脆弱性）。

## Scenarios

Scenario: Lua 变体执行与决策解析同构（critical）
  标签: critical
  测试:
    过滤: test_lua_hook_command_runs_callable_with_decision_parity
    层级: 单元
  假设 一个 `Lua` 变体 hook 的 callable 产出退出码 2 与 block JSON
  当 runner 派发
  Then 决策为 Block 且理由与 `command` 形态同规则（输出：决策与理由）

Scenario: 执行记录 kind 标签为 lua
  测试:
    过滤: test_lua_hook_execution_kind_label
    层级: 单元
  假设 一个 `Lua` 变体 hook 执行完成
  当 读执行记录
  Then kind 标签为小写 `lua`（输出：kind 字符串）

Scenario: 非同步模式响亮失败
  测试:
    过滤: test_lua_hook_non_sync_mode_fails_loudly
    层级: 单元
  假设 一个 `Lua` 变体 hook 配置为后台模式
  当 runner 派发
  Then 产出失败记录且消息点名仅同步模式、callable 未被调用（输出：失败消息）

Scenario: callable 失败投影失败记录
  测试:
    过滤: test_lua_hook_callable_failure_record
    层级: 单元
  假设 callable 返回失败
  当 runner 派发
  Then 执行记录为失败且沿用失败策略语义（输出：记录状态）

## Dependencies

- REQ-SHADOW-043

## Source Trace

- LU-1 hook 半边；合约 013 四类形态词汇表扩展
- 手写 PartialEq/Eq 先例：批 6-#3 MigrationStep（unpredictable_function_pointer_comparisons）
- 决策协议同构锚点：runner.rs HookDecision / allowed_decisions

## Open Questions

None.
