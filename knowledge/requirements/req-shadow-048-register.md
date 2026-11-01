---
kind: requirement
id: REQ-SHADOW-048-REGISTER
title: "注册消息与签名"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

没有签名时，能连到 relay 的任何人可以冒用别人的 ID 抢占隧道。

## Requirements

[REQ-SHADOW-048-REGISTER] shadow client MUST 通过 Noise 加密通道向 relay 发送注册消息，消息包含 type/id/public_key/signature 四个字段。ID MUST 是 128-bit 随机值，从持久化密钥派生，重启不变。签名 MUST 覆盖 id 和 public_key，防止篡改。

## Scenarios

Scenario: 注册消息形状
  Given a prerequisite holds
  When client 发送注册消息
  Then 含 type/id/public_key/signature 四字段；ID 由持久化密钥派生且重启不变；签名覆盖 id 与 public_key

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-register`

## Open Questions

None.
