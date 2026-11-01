---
kind: requirement
id: REQ-SHADOW-048-E2E
title: "Noise 端到端加密"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

relay 位于不可信的公网，只有端到端加密能让「relay 被入侵」不等于「流量被读」。

## Requirements

[REQ-SHADOW-048-E2E] shadow daemon client 和浏览器之间的所有流量 MUST 经过 Noise 协议端到端加密。relay 只见密文，无法解出任何明文 HTTP/WebSocket 内容。

## Scenarios

Scenario: Noise XX 握手完成
  Given a prerequisite holds
  When client 与 relay 建立隧道
  Then 握手完成且双方各自持有会话密钥；relay 侧拿不到明文

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-noise`

## Open Questions

None.
