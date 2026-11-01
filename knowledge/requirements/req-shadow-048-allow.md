---
kind: requirement
id: REQ-SHADOW-048-ALLOW
title: "许可名单准入与热重载"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

端到端加密只保证内容不泄漏，不保证谁能注册；没有准入名单时 relay 就是开放的。

## Requirements

[REQ-SHADOW-048-ALLOW] relay MUST 提供许可名单（relay.allow），只有名单中的公钥可以注册。非许可 shadow daemon client 的连接 MUST 被拒绝。许可名单 MUST 支持热重载，被删除的公钥下次心跳时被断开。许可名单文件不存在或格式错误时 relay MUST 拒绝启动，绝不以空名单运行。

## Scenarios

Scenario: 加载并判定
  Given a prerequisite holds
  When 名单含 A 不含 B，B 尝试注册
  Then A 通过、B 被拒绝；删除 A 后下一次心跳即断开

Scenario: 名单缺失或损坏
  Given a prerequisite holds
  When 名单文件不存在或格式错误
  Then relay 拒绝启动，绝不以空名单运行

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-allow`

## Open Questions

None.
