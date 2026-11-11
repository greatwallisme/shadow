---
kind: requirement
id: REQ-SHADOW-049-STATUS
title: "IDE 状态的承载面（输入栏 pill）"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

状态栏曾是操作者唯一能确认「IDE 真的连上了」的地方，但它同时是误选的静默通道：页脚上的标记
既不显眼，也无法在提交前撤销，于是误选的文本会跟着下一条消息进入模型上下文，成为噪音。

## Requirements

[REQ-SHADOW-049-STATUS] TUI 页脚 MUST NOT 渲染 IDE 标记（不出现 `ide: <file>` 段）。IDE 连接状态与
当前文件/选区 MUST 由输入栏 pill 承载（REQ-SHADOW-049-PILL）；`/ide` 命令是唯一的状态查询面，
也是「已连接但没有文件」这一中间态的唯一提示来源。断开时 pill 一并消失，不得留下陈旧标记。

## Scenarios

Scenario: 页脚不再出现 IDE 段
  Given IDE 已连接且缓存里有选区
  When 渲染一帧
  Then 页脚拼接文本不含 `ide:`，输入栏 pill 承载同一份信息

Scenario: 断开后不留陈旧标记
  Given 曾有选区 pill 正在显示
  When 连接断开
  Then 页脚与 pill 都不含任何 IDE 内容

Scenario: 已连接但无文件的中间态
  Given 连接活跃但没有窗口报告过文件
  When 执行 `/ide`
  Then 提示「去编辑器打开一个文件」——页脚不再承载状态后，这是唯一能区分该状态的地方

## Dependencies

- REQ-SHADOW-049
- REQ-SHADOW-049-PILL
- REQ-SHADOW-049-IDE-CMD

## Source Trace

- REQ-SHADOW-049 分层拆分（2026-11-01）
- 2026-11-11 operator 裁决：页脚 ide 段彻底移除，改由输入栏 pill 承载
- specs/generated/shadow-tui.spec.md：Rule `ide-pill`
- specs/generated/shadow-ide.spec.md：Rule `ide-summary`

## Open Questions

None.
