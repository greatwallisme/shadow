---
kind: requirement
id: REQ-SHADOW-049-IDE-CMD
title: "/ide 命令三态与控制"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

三种状态对操作者意味着完全不同的下一步动作，含糊的提示会让他反复试错。而「已连接」被误当成
「该显示选区」时，跨项目窗口里那条不属于本会话的选区会以「当前上下文」的名义回显出来。

## Requirements

[REQ-SHADOW-049-IDE-CMD] shadow MUST 提供 `/ide` 斜杠命令，三态行为：（a）无锁文件 → 提示安装扩展，给出 marketplace 或 VSIX 路径；（b）有锁文件但未连接 → 尝试连接，成功则显示当前文件/选区状态，失败则报出原因；（c）已连接 → 显示当前缓存选区信息，不自动断开。

关闭与重开是两条独立命令：`/ide off`（`disconnect` 为同义别名）断开全部连接并清空缓存，幂等且无锁文件时也可用；`/ide on`（`enable` / `connect` 为同义别名）显式重连。裸 `/ide` 在未连接时重新连接（REQ-SHADOW-049-RECONNECT）。

`/ide` 的其余参数 MUST 报用法而不是按裸 `/ide` 处理：一个 `of` 笔误若被当作裸命令，就会静默把操作者刚关掉的通道重新打开。

已连接但缓存选区的文件落在会话工作域之外时（REQ-SHADOW-049-SCOPE），`/ide` MUST 报出「已连接，但当前选区属于别的项目」，而不是回显那个域外选区。

## Scenarios

Scenario: 三态行为
  Given a prerequisite holds
  When 分别处于无锁文件 / 有锁文件未连接 / 已连接
  Then 无锁文件提示安装扩展并给出路径；未连接尝试连接并按结果报告；已连接显示缓存选区且不自动断开

Scenario: 关闭用 `off`
  Given 已连接且有缓存选区
  When 执行 `/ide off`
  Then 连接被断开、缓存被清空，并给出已断开提示

Scenario: 未知参数报用法
  Given 任意状态
  When 执行 `/ide of`
  Then 报出用法提示，且不触发连接、也不清空任何状态

Scenario: 域外选区如实报告
  Given 已连接，缓存选区的文件在会话工作域之外
  When 执行裸 `/ide`
  Then 提示「当前选区属于别的项目」，不回显那个文件的路径或行范围

## Dependencies

- REQ-SHADOW-049
- REQ-SHADOW-049-SCOPE

## Source Trace

- REQ-SHADOW-049 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-ide.spec.md：Rule `ide-scope`
- specs/generated/shadow-cli.spec.md：Rule `cli-ide-command`

## Open Questions

None.
