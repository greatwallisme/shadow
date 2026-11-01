---
kind: requirement
id: REQ-SHADOW-048-REGISTER-CONFLICT
title: "重复注册拒绝"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

允许覆盖会让第三方用抢注把在线实例踢下线。

## Requirements

[REQ-SHADOW-048-REGISTER-CONFLICT] 同一 ID 的重复注册 MUST 被拒绝，不影响原隧道的正常运行。

## Scenarios

Scenario: 同 ID 重复注册
  Given a prerequisite holds
  When 已在线的 ID 再次注册
  Then 新连接被拒绝，原隧道继续正常运行

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-tunnel-table`

## Open Questions

None.
