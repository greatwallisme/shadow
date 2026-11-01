---
kind: requirement
id: REQ-SHADOW-049-STATUS
title: "状态栏 IDE 标记"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

状态栏是运营者唯一能确认「IDE 真的连上了」的地方。

## Requirements

[REQ-SHADOW-049-STATUS] TUI 状态栏在 IDE 已连接时 MUST 显示 `ide: <文件名>`；有选区时追加行范围（如 `ide: main.rs:10-15`）。断开时移除该标记。 ### 安全约束

## Scenarios

Scenario: 状态片段
  Given a prerequisite holds
  When 已连接且有选区
  Then 状态栏显示 `ide: <文件名>:<起>-<止>`；断开时移除标记

## Dependencies

- REQ-SHADOW-049

## Source Trace

- REQ-SHADOW-049 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-ide.spec.md：Rule `ide-inject`

## Open Questions

None.
