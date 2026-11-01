---
kind: requirement
id: REQ-SHADOW-049-IDE-CMD
title: "/ide 命令三态"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

三种状态对运营者意味着完全不同的下一步动作，含糊的提示会让他反复试错。

## Requirements

[REQ-SHADOW-049-IDE-CMD] shadow MUST 提供 `/ide` 斜杠命令，三态行为：（a）无锁文件 → 提示安装扩展，给出 marketplace 或 VSIX 路径；（b）有锁文件但未连接 → 尝试连接，成功则显示当前文件/选区状态，失败则报出原因；（c）已连接 → 显示当前缓存选区信息，用户确认后断开连接。

## Scenarios

Scenario: 三态行为
  Given a prerequisite holds
  When 分别处于无锁文件 / 有锁文件未连接 / 已连接
  Then 无锁文件提示安装扩展并给出路径；未连接尝试连接并按结果报告；已连接显示缓存选区并在确认后断开

## Dependencies

- REQ-SHADOW-049

## Source Trace

- REQ-SHADOW-049 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-ide.spec.md：Rule `ide-lock`, Rule `ide-inject`

## Open Questions

None.
