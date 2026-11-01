---
kind: requirement
id: REQ-SHADOW-048-DAEMON
title: "daemon 两角色与最小暴露面"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

内网 client 主动连出、公网 relay 只转发，两个角色的进程模型与暴露面必须分开，否则内网机器要开入站端口。

## Requirements

[REQ-SHADOW-048-DAEMON] shadow MUST 提供 `shadow daemon` 子命令，包含 `client` 和 `relay` 两个角色。`client` 运行在内网机器上主动连出到 relay，`relay` 运行在公网服务器上接受注册并转发浏览器流量。relay MUST 只暴露两个端口：WebUI 端口（浏览器直接访问）和注册/隧道端口（shadow client 主动连出）。

## Scenarios

Scenario: daemon 子命令在场
  Given a prerequisite holds
  When 执行 `shadow daemon --help`
  Then `client` 与 `relay` 两个角色子命令都在场

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-cli-config`

## Open Questions

None.
