---
kind: requirement
id: REQ-SHADOW-048-NO-RETENTION
title: "relay 零保留"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

relay 是可被扣押的一方；只要它写下任何东西，端到端加密的收益就被日志抵消。

## Requirements

[REQ-SHADOW-048-NO-RETENTION] relay MUST NOT 保留任何信息：无日志、无缓存、注册表只在内存，进程重启即清空。

## Scenarios

Scenario: relay 不写盘
  Given a prerequisite holds
  When relay 处理注册与转发
  Then 不产生连接级日志、不落缓存；注册表只在内存，重启即空

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-privacy`

## Open Questions

None.
