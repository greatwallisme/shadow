---
kind: requirement
id: REQ-SHADOW-049-NOTIFY
title: "selection_changed 通知形状"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

通知形状是两端唯一的契约；少一个字段就是 CLI 侧静默注入空上下文。

## Requirements

[REQ-SHADOW-049-NOTIFY] VSCode 扩展 MUST 在以下事件发生时发送 `selection_changed` JSON-RPC 通知：（a）活动编辑器切换（`onDidChangeActiveTextEditor`），（b）编辑器选区变化（`onDidChangeTextEditorSelection`）。通知 params MUST 包含 text、filePath、fileUrl、selection 四个字段；selection 包含 start/end/isEmpty 三个子字段。isEmpty 为 true 表示无选区、只有当前文件（text 为空串）。

## Scenarios

Scenario: 切文件时收到空选区通知
  Given a prerequisite holds
  When 活动编辑器切换
  Then 收到 `selection_changed`，含 text/filePath/fileUrl/selection 四字段；isEmpty 为 true 且 text 为空串

## Dependencies

- REQ-SHADOW-049

## Source Trace

- REQ-SHADOW-049 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-ide.spec.md：Rule `ide-notify`

## Open Questions

None.
