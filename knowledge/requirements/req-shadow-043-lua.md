---
kind: requirement
id: REQ-SHADOW-043-LUA
title: "Lua 命令/hook 注册载荷与宿主适配器面（shadow-lua 面）"
liveness: auto
status: accepted
tags: [functional, lua]
---

## Problem

REQ-SHADOW-043 按 capability 归属拆分的 Lua 面：脚本经 `shadow.register_command` /
`shadow.register_hook` 注册的载荷被 loader 丢弃并报「registered but ignored」诊断
（LU-1，tool.rs report_stored_registrations）。本子单让 loader 产出命令与 hook 两
类载荷（sandbox 存活句柄随载荷走，否则 RegistryKey 失效），并实现 hooks 宿主 callable
适配器（依赖方向：shadow-hooks 定 trait 零 Lua 依赖，适配器在本 crate）。015
「hook 与外部命令 hook 同序执行」场景随桥接成立。

## Requirements

[REQ-SHADOW-043-LUA] loader 结果 MUST 携带脚本注册的命令载荷与 hook 载荷：命令载荷
含名字与 sandbox 存活句柄及可调用键；hook 载荷含事件名与 sandbox 存活句柄及可调用
键；「registered but ignored」诊断 MUST 收窄为仅点名未被宿主消费的通道。适配器
MUST 将 Lua 可调用的返回投影为宿主 callable 结果：返回字符串或空时以退出码 0 与该
文本为 stdout 投影；返回带 `decision` 字段的表时以该表 JSON 为 stdout 且
`decision == "block"` 投影为退出码 2；脚本错误投影为失败。

## Scenarios

Scenario: loader 产出命令载荷
  测试:
    过滤: test_user_tools_load_surfaces_command_bindings
    层级: 集成
  假设 脚本经 `shadow.register_command` 注册一条命令
  当 loader 装载该目录
  Then 结果含该命令载荷且名字一致、可调用（输出：载荷名集合）

Scenario: loader 产出 hook 载荷
  测试:
    过滤: test_user_tools_load_surfaces_hook_bindings
    层级: 集成
  假设 脚本经 `shadow.register_hook` 注册一条 hook
  当 loader 装载该目录
  Then 结果含该 hook 载荷且事件名一致（输出：载荷事件名集合）

Scenario: 诊断收窄为未消费通道
  测试:
    过滤: test_stored_registration_warning_narrowed_to_unconsumed
    层级: 单元
  假设 脚本同时注册命令与 hook 且宿主仅消费命令通道
  当 产诊断
  Then 警告仅点名 hook 通道、不再声称命令被忽略（输出：警告行文本）

Scenario: 适配器字符串返回投影
  测试:
    过滤: test_lua_hook_callable_returns_text_shape
    层级: 单元
  假设 Lua 函数返回字符串
  当 适配器调用
  Then 结果为退出码 0 且 stdout 即该文本（输出：退出码与 stdout）

Scenario: 适配器 block 表投影
  测试:
    过滤: test_lua_hook_callable_block_table
    层级: 单元
  假设 Lua 函数返回 `decision = "block"` 的表
  当 适配器调用
  Then 结果为退出码 2 且 stdout 为该表 JSON（输出：退出码与 stdout）

Scenario: 适配器脚本错误投影为失败
  测试:
    过滤: test_lua_hook_callable_error_fails
    层级: 单元
  假设 Lua 函数抛错
  当 适配器调用
  Then 结果为失败且消息含错误事实（输出：失败消息）

## Dependencies

- REQ-SHADOW-043

## Source Trace

- LU-1（doc/review/shadow-lua.md:22,41,167）；164「存即弃」决策的解除
- 依赖方向锚点：shadow-hooks 定 `HookCallable` trait；适配器 impl 在本 crate
  （shadow-lua 已传递依赖 shadow-hooks 经 shadow-core）

## Open Questions

None.
