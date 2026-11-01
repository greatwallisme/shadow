---
kind: requirement
id: REQ-SHADOW-048-KEY-PERMS
title: "密钥权限与不入库"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

静默重新生成会让运营者手里的公钥失效却毫无提示；密钥入库等于把身份提交到远端。

## Requirements

[REQ-SHADOW-048-KEY-PERMS] key.pem 权限不是 0600 或内容损坏时，shadow client MUST 拒绝启动并报出明确错误，不静默生成新密钥。`.shadow/daemon/` 目录 MUST 被 `.gitignore` 忽略，密钥 MUST NOT 进入 git 版本控制。 ### 隧道生命周期

## Scenarios

Scenario: 权限或内容异常
  Given a prerequisite holds
  When key.pem 权限非 0600 或内容损坏
  Then 拒绝启动并报明确错误，不静默重新生成

Scenario: 不入版本控制
  Given a prerequisite holds
  When 检查 `.gitignore`
  Then `.shadow/daemon/` 被忽略

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-identity`

## Open Questions

None.
