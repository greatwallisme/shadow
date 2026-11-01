---
kind: requirement
id: REQ-SHADOW-049-LOCK
title: "IDE 锁文件写入与权限"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

CLI 与扩展之间没有共享内存，锁文件是唯一不需要配置的服务发现面。

## Requirements

[REQ-SHADOW-049-LOCK] VSCode 扩展 MUST 在激活时生成 128-bit 随机 token（32 字符小写 hex，CSPRNG），写锁文件到 `~/.shadow/ide/<port>.lock`。锁文件 MUST 包含 pid、workspaceFolders、ideName、transport、authToken 五个字段，JSON 格式。锁文件权限 MUST 是 0600，目录 `~/.shadow/ide/` 权限 MUST 是 0700。

## Scenarios

Scenario: 扩展激活时写锁文件
  Given a prerequisite holds
  When VSCode 扩展激活
  Then 生成 128-bit CSPRNG token（32 字符小写 hex），在 `~/.shadow/ide/<port>.lock` 写入 pid/workspaceFolders/ideName/transport/authToken 五字段；文件 0600、目录 0700

## Dependencies

- REQ-SHADOW-049

## Source Trace

- REQ-SHADOW-049 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-ide.spec.md：Rule `ide-lock`

## Open Questions

None.
