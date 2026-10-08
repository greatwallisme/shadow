---
kind: requirement
id: REQ-SHADOW-010
title: "权限与安全模型"
liveness: auto
status: accepted
tags: [functional, security]
---

## Problem

安全是 agent harness 的底线。必须提供三层权限模型、可配置沙箱、安全键白名单与配置信任门控，防止注入内容绕过权限。

分层说明：决策层落 shadow-execpolicy，配置安全层落 shadow-config，沙箱边界层落 shadow-sandbox。

## Requirements

[REQ-SHADOW-010] 本需求为分组节点：决策层、配置安全层与沙箱边界层的规范性条款 SHOULD 分别经 REQ-SHADOW-010-POLICY、REQ-SHADOW-010-CONFIG 与 REQ-SHADOW-010-SANDBOX 的验收场景裁定后视为此需求被满足。

## Child Requirements

- REQ-SHADOW-010-POLICY
- REQ-SHADOW-010-CONFIG
- REQ-SHADOW-010-SANDBOX

## Dependencies

None.

## Source Trace

- doc/prd.md#section-12.1: 权限模型
- doc/prd.md#section-12.2: 沙箱
- doc/prd.md#section-9.1: 安全键白名单
- /root/project/reference/codex (exec policy)

## Open Questions

None.
