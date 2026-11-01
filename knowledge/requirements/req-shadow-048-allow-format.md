---
kind: requirement
id: REQ-SHADOW-048-ALLOW-FORMAT
title: "许可名单文件格式"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

名单是运营者手写的文件，静默忽略拼错的一行等于静默放行或静默拒登。

## Requirements

[REQ-SHADOW-048-ALLOW-FORMAT] 许可名单 MUST 是文本文件，每行一个 ed25519 公钥，允许 `#` 开头的注释行和空行，其他内容报出具体行号和原因并拒绝启动。 ### 注册协议

## Scenarios

Scenario: 注释与空行
  Given a prerequisite holds
  When 名单含 `#` 注释行与空行
  Then 被忽略，不影响其余条目解析

Scenario: 非法行
  Given a prerequisite holds
  When 名单含非公钥内容
  Then 报出具体行号与原因并拒绝启动

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-allow`

## Open Questions

None.
