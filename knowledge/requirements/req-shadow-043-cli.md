---
kind: requirement
id: REQ-SHADOW-043-CLI
title: "命令装配、宿主扩展臂与 reload 换表面（shadow-cli 面）"
liveness: auto
status: accepted
tags: [functional, cli, commands]
---

## Problem

REQ-SHADOW-043 按 capability 归属拆分的宿主面：loader 载荷无人装配（目录推导、
注册优先序、Lua hooks 桥接全缺），dispatcher 的 `Output` 臂只本地 notice 不驱动
回合，reload 链不重扫命令。命令面为 interactive 会话专属（dispatcher 仅
interactive 构造；run / rpc / serve 与 MCP prompt 同口径不可达，记档）；Lua hooks
搭既有 loader 单源四面生效。注册优先序：内建名受保护（冲突保留内建并警告），
global markdown → project markdown → Lua 脚本命令依次注册，同级冲突后注册方胜出
且逐冲突警告。

## Requirements

[REQ-SHADOW-043-CLI] 装配层 MUST 推导全局命令目录（与既有全局 skills/lua 目录同
族）并扫描项目 `.shadow/commands/`；注册 MUST 按内建受保护、global → project →
Lua 次序进行且逐冲突产出警告；宿主臂 MUST 将扩展形状结果路由为回合驱动（展开文本
为用户消息、与 skill 行扩展同一条提交路径）；Lua hook 载荷 MUST 桥入 hook 注册表
（事件名经既有解析面映射，未知事件名响亮警告且不入注册表）；`/reload` MUST 重扫
命令目录并换装会话命令表（增删文件反映为新命令集）且产出命令类变更报告行。

## Scenarios

Scenario: 全局命令目录推导
  测试:
    过滤: test_global_commands_dir_derivation
    层级: 单元
  假设 宿主推导全局目录
  当 读推导结果
  Then 路径与既有全局 skills/lua 目录同族（输出：目录路径）

Scenario: 自定义命令撞内建受保护
  测试:
    过滤: test_custom_commands_builtin_conflict_protected
    层级: 单元
  假设 命令文件名与内建命令同名
  当 装配注册
  Then 内建保留、自定义不覆盖且警告点名冲突（输出：警告行文本）

Scenario: project 覆盖 global 并警告
  测试:
    过滤: test_project_commands_override_global_with_warning
    层级: 单元
  假设 global 与 project 各有一同名命令文件
  当 装配注册
  Then project 正文胜出且警告点名覆盖（输出：胜出正文与警告行）

Scenario: Lua 命令最后注册可覆盖并警告
  测试:
    过滤: test_lua_commands_register_after_markdown
    层级: 单元
  假设 markdown 与 Lua 脚本注册同名命令
  当 装配注册
  Then Lua 载荷胜出且警告点名覆盖（输出：胜出来源与警告行）

Scenario: 宿主扩展臂驱动回合（critical）
  标签: critical
  测试:
    过滤: test_custom_command_expansion_drives_turn
    层级: 集成
  假设 会话注册一个自定义命令且用户提交该命令行带参数
  当 宿主路由
  Then 展开文本驱动回合且与 skill 行扩展同一条提交路径（输出：回合输入文本）

Scenario: Lua hook 桥入注册表
  测试:
    过滤: test_lua_hooks_bridged_into_registry
    层级: 集成
  假设 脚本注册一个合法事件名的 hook
  当 装配桥接
  Then hook 注册表含该 hook 且事件映射正确（输出：注册表计数与事件）

Scenario: 未知事件名响亮警告不入表
  测试:
    过滤: test_lua_hook_unknown_event_warns_loudly
    层级: 单元
  假设 脚本注册一个不存在的事件名
  当 装配桥接
  Then 警告点名脚本与事件名且注册表不含该 hook（输出：警告行文本）

Scenario: reload 重扫换装命令表
  测试:
    过滤: test_reload_rescans_custom_commands
    层级: 集成
  假设 会话运行中命令目录新增一个文件且删除另一个
  当 执行 /reload
  Then 会话命令表反映新命令集且报告行点名命令类变更（输出：命令表与报告行）

## Dependencies

- REQ-SHADOW-043

## Source Trace

- CM-1 装配半边；wire_lua_into_registry 四面装配单源先例（run.rs:2080）
- 宿主扩展臂先例：interactive.rs SubmitRoute::Command 的 skill / MCP prompt 臂
- reload 链锚点：crate::reload::apply_session_reload(ReloadFace)

## Open Questions

None.
