---
kind: requirement
id: REQ-SHADOW-049-INJECT
title: "IDE 上下文块注入"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

注入是缓存前缀的一部分；三种形态必须在提交那一刻定形，否则前缀会漂。

## Requirements

[REQ-SHADOW-049-INJECT] 用户提交消息时，若缓存选区非空，shadow MUST 在用户消息前拼接 IDE 上下文块：当前文件绝对路径、选区行范围、选中文本（ fenced code block 包裹）。若只有当前文件无选区，只注入文件路径一行。若既无选区又无当前文件，不注入任何内容。 ### /ide 命令

## Scenarios

Scenario: 带选区渲染完整上下文块
  Given a prerequisite holds
  When 缓存含选区
  Then 在用户消息前拼接文件绝对路径、行范围与 fenced 选中文本

Scenario: 只有文件无选区
  Given a prerequisite holds
  When 缓存 isEmpty 为 true
  Then 只注入文件路径一行

Scenario: 两者皆无
  Given a prerequisite holds
  When 缓存为空
  Then 不注入任何内容

## Dependencies

- REQ-SHADOW-049

## Source Trace

- REQ-SHADOW-049 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-ide.spec.md：Rule `ide-inject`

## Open Questions

None.
