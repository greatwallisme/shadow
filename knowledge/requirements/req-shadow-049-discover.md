---
kind: requirement
id: REQ-SHADOW-049-DISCOVER
title: "锁文件扫描与活性判定"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

崩溃残留的锁文件若不判活性，CLI 会一直连一个不存在的端口。

## Requirements

[REQ-SHADOW-049-DISCOVER] shadow CLI MUST 在启动时扫描 `~/.shadow/ide/*.lock`，解析出端口和 authToken，跳过 pid 字段对应的进程已不存在的锁文件。`workspaceFolders` 与会话工作域（REQ-SHADOW-049-SCOPE：cwd ∪ `/add-dir`）有交集的锁文件 MUST 全部尝试连接，任何一个活跃即视为 IDE 已连接；无交集的窗口 MUST NOT 连接。 ### WebSocket 连接与认证

## Scenarios

Scenario: 扫描与跳过死进程
  Given a prerequisite holds
  When 存在多个锁文件，其中一个 pid 已不存在，另有一个属于别的项目
  Then 活锁文件全部尝试连接，死进程对应的那份被跳过；与会话工作域无交集的窗口不连接

## Dependencies

- REQ-SHADOW-049

## Source Trace

- REQ-SHADOW-049 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-ide.spec.md：Rule `ide-lock`

## Open Questions

None.
