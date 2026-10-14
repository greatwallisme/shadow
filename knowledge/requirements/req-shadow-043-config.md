---
kind: requirement
id: REQ-SHADOW-043-CONFIG
title: "ReloadKind::Command 转 live 与命令重扫报告面（shadow-config 面）"
liveness: auto
status: accepted
tags: [functional, config, reload]
---

## Problem

REQ-SHADOW-043 按 capability 归属拆分的配置面：`ReloadKind::Command` 自 228 起为
reserved 保留位（「rescan 随 plugin/MCP 合约落地」），自定义命令落地后该保留位转
正：重扫按目录指纹 diff 产命令类变更行，汇总面如实列出 commands。既有 reserved
定性测试与注释随转正归真。

## Requirements

[REQ-SHADOW-043-CONFIG] 命令重扫 MUST 以指纹 diff 产 `ReloadKind::Command` 变更行
（新增 / 删除 / 变更）；变更分类 MUST 复用既有 kind 分类与作用域语义；汇总面 MUST
如实列出 commands 行；reserved 定性测试 MUST 改写为 live 行为见证。

## Scenarios

Scenario: 命令重扫指纹 diff 产变更行
  测试:
    过滤: test_command_kind_rescan_reports_changes
    层级: 单元
  假设 新旧两份命令目录指纹分别含新增与删除条目
  当 计算 diff
  Then 变更行 kind 为 Command 且操作分别为 Added / Deleted（输出：变更行集合）

Scenario: 汇总面列出 commands 行
  测试:
    过滤: test_reload_summary_lists_commands
    层级: 单元
  假设 变更集合含 Command 类变更
  当 渲染汇总
  Then 汇总含 commands 行且计数正确（输出：汇总文本）

Scenario: 命令变更作用域分类
  测试:
    过滤: test_command_changes_classify_scope
    层级: 单元
  假设 一条 Command 类变更
  当 分类作用域
  Then 作用域语义与相邻 kind 一致且可被宿主换表消费（输出：作用域枚举）

## Dependencies

- REQ-SHADOW-043

## Source Trace

- 228 reserved 保留位（reload/report.rs:125 + tests.rs test_command_kind_reserved_as_primitive）
- 2026-10-14 用户定夺：reload 重扫命令（reserved→live）

## Open Questions

None.
