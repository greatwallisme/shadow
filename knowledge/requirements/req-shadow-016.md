---
kind: requirement
id: REQ-SHADOW-016
title: "远程控制"
liveness: auto
status: accepted
tags: [functional, remote]
---

## Problem

远程控制是三大支柱之一：serve + WS/JSON + 内建 Web UI + SSH 远程环境操作 + token 认证 + 审计日志。

分层说明：serve/ssh/审计投影/webui 各落对应 capability（见子需求）。

## Requirements

[REQ-SHADOW-016] 本需求为分组节点：serve、SSH、审计投影与 Web UI 的规范性条款 SHOULD 分别经 REQ-SHADOW-016-SERVE、REQ-SHADOW-016-SSH、REQ-SHADOW-016-AUDIT 与 REQ-SHADOW-016-WEBUI 的验收场景裁定后视为此需求被满足。

## Child Requirements

- REQ-SHADOW-016-SERVE
- REQ-SHADOW-016-SSH
- REQ-SHADOW-016-AUDIT
- REQ-SHADOW-016-WEBUI

## Dependencies

- REQ-SHADOW-011

## Source Trace

- doc/prd.md#section-10: 远程控制架构
- doc/prd.md#section-6.4: M4 远程与企业
- doc/prd.md#section-11: SDK 双轨共享协议

## Open Questions

None.
