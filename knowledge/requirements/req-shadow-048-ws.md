---
kind: requirement
id: REQ-SHADOW-048-WS
title: "WebSocket 完整透传"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

在隧道层解析 WS 等于维护第四份 WS 实现，且与 shadow-server 的协议版本脱钩。

## Requirements

[REQ-SHADOW-048-WS] WebSocket 流量 MUST 完整透传，shadow-server 正常处理 WS 帧，隧道层不理解 WS 协议。

## Scenarios

Scenario: WS 帧透传
  Given a prerequisite holds
  When 浏览器建立 WebSocket
  Then 帧完整透传、shadow-server 正常处理；隧道层不理解 WS 协议

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-client-forward`

## Open Questions

None.
