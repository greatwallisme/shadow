---
kind: requirement
id: REQ-SHADOW-048-MULTI
title: "多实例注册与按 ID 路由"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

一台 relay 要服务多个项目与多台内网机器，路由必须按 ID 而不是「最后注册者」。

## Requirements

[REQ-SHADOW-048-MULTI] relay MUST 支持多 shadow daemon client 同时注册，按 ID 路由浏览器请求到正确的 shadow 实例。 ### 许可

## Scenarios

Scenario: 注册与查找
  Given a prerequisite holds
  When 两个不同 ID 的 client 注册
  Then 两条隧道并存，按 ID 精确路由到各自实例

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-tunnel-table`

## Open Questions

None.
