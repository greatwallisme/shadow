---
kind: requirement
id: REQ-SHADOW-048-RECOVER
title: "重连后浏览器恢复"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

重连只恢复隧道不够；浏览器侧还要能继续用。

## Requirements

[REQ-SHADOW-048-RECOVER] shadow client 重连成功后，浏览器刷新页面 MUST 正常加载 WebUI，无需重新输入 URL。 ### 本地端口转发

## Scenarios

Scenario: 重连后刷新
  Given a prerequisite holds
  When client 重连成功
  Then 浏览器刷新即可正常加载 WebUI，无需重新输入 URL

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-client-forward`

## Open Questions

None.
