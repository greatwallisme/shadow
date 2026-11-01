---
kind: requirement
id: REQ-SHADOW-048-FORWARD
title: "本地端口转发透明性"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

首块被丢会让每个请求都卡在等响应；daemon 对 shadow-server 必须完全透明。

## Requirements

[REQ-SHADOW-048-FORWARD] shadow client MUST 将隧道收到的 HTTP/WebSocket 流量转发到本地 shadow-server 端口（默认 127.0.0.1:8081），响应经原路返回浏览器。shadow-server MUST NOT 需要任何改动——daemon 对 shadow-server 完全透明。

## Scenarios

Scenario: 新 stream 的首块必须转发
  Given a prerequisite holds
  When 隧道收到新 HTTP stream
  Then 首块也转发到本地 127.0.0.1 的 shadow-server，响应原路返回

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-client-forward`

## Open Questions

None.
