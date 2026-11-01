---
kind: requirement
id: REQ-SHADOW-048-CONFIG
title: "[daemon] 配置段与安全键"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

项目层可写 relay_addr 意味着克隆一个仓库就能把流量指向攻击者的 relay。

## Requirements

[REQ-SHADOW-048-CONFIG] shadow.toml MUST 支持 `[daemon]` 段，包含 relay_addr 和 local_port 两个键，CLI 参数覆盖配置值。`[daemon]` 段全部键 MUST 是安全键，项目层 shadow.toml 写 [daemon] 会被剥离。 ### 错误处理

## Scenarios

Scenario: 配置与安全键
  Given a prerequisite holds
  When shadow.toml 含 `[daemon]` 段
  Then relay_addr / local_port 被读取且 CLI 参数覆盖配置；该段全部键是安全键，项目层写入被剥离

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-cli-config`

## Open Questions

None.
