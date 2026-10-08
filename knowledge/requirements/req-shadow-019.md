---
kind: requirement
id: REQ-SHADOW-019
title: "工具系统"
liveness: auto
status: accepted
tags: [functional, tools]
---

## Problem

工具是 agent 与本地环境交互的唯一通道。必须提供内建工具集、工具 schema、编排四层执行、并行准入门控与结果预算。

## Requirements

[REQ-SHADOW-019] shadow MUST 提供内建工具集：read/ls/grep/glob/edit/write/apply_patch/bash/task/todo。

[REQ-SHADOW-019] 工具编排 MUST 采用 registry → router → orchestrator → 执行器四层，并行准入门控（只读并行、写串行）。

[REQ-SHADOW-019] 单工具结果超 50K 字符 MUST 落盘并返回路径预览。

[REQ-SHADOW-019] 每轮聚合工具结果 MUST ≤ 200K 字符。

[REQ-SHADOW-019] bash 工具 MUST 接受 `shell_command_prefix` 配置：执行某条 bash 命令时以其为前缀，与命令以换行拼接为同一 shell 输入，以保留 shell 环境（aliases/env，对齐 pi）。

[REQ-SHADOW-019] `shell_command_prefix` 配置的项目层覆盖 MUST 被拒——仅 global/env/信任层可设（仓库内 shadow.toml 不得设置该键以向 bash 工具注入 shell 代码，防注入面）。

## Scenarios

Scenario: 读改验证闭环
  Given mock provider
  When agent 依次调用 read → edit → bash 验证
  Then 每步工具结果正确回填且事件流包含 tool_call / tool_result

Scenario: 并行准入门控
  Given 模型请求并行调用一个只读工具与一个写工具
  When 编排层执行
  Then 输出只读工具并行、写工具串行

Scenario: 单结果超限落盘
  Given 一个输出 60K 字符的工具
  When 处理其结果
  Then 结果落盘且回填内容为路径预览（写入文件）

Scenario: 聚合超限降级
  Given 一轮内多个并行工具结果合计超 200K 字符
  When 聚合
  Then 触发降级且不越过绝对上限（返回降级状态）

## Dependencies

- REQ-SHADOW-010

## Source Trace

- doc/prd.md#section-6.7: 工具系统
- doc/prd.md#section-14.6: 工具系统测试
- /root/project/reference/codex (工具编排四层 + 并行准入)

## Open Questions

None.
