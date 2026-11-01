---
kind: requirement
id: REQ-SHADOW-048-CONCURRENCY
title: "注册与浏览器连接上限"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

无上限时一个 client 或一台浏览器就能把 relay 的内存吃光。

## Requirements

[REQ-SHADOW-048-CONCURRENCY] relay MUST 限制最大注册连接数（默认 100）和单 shadow 最大浏览器连接数（默认 10），超限 MUST 拒绝并返回明确错误。 ### CLI 面

## Scenarios

Scenario: 浏览器计数递减饱和并清理
  Given a prerequisite holds
  When 单隧道浏览器连接达到上限
  Then 超限被拒绝并返回明确错误；连接关闭后计数回落

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-relay-concurrency`

## Open Questions

None.
