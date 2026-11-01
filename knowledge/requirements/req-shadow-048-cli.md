---
kind: requirement
id: REQ-SHADOW-048-CLI
title: "daemon 子命令面"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

参数面是运营者唯一的操作界面；缺参数时的模糊失败会变成误配置。

## Requirements

[REQ-SHADOW-048-CLI] shadow MUST 提供 `shadow daemon client --relay <addr> [--local-port <port>]` 和 `shadow daemon relay --bind <addr1,addr2> --allow <file>` 两个子命令。缺少必需参数时 MUST 返回明确错误。 ### 配置

## Scenarios

Scenario: daemon 子命令在场
  Given a prerequisite holds
  When 分别执行 `daemon client` 与 `daemon relay`
  Then 参数形状为 `client --relay <addr> [--local-port]` 与 `relay --bind <a,b> --allow <file>`；缺必需参数报明确错误

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-cli-config`

## Open Questions

None.
