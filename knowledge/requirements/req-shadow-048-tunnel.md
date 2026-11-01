---
kind: requirement
id: REQ-SHADOW-048-TUNNEL
title: "隧道保持与自动重连"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

内网机器的网络会抖；进程退出意味着运营者必须回来手工拉起。

## Requirements

[REQ-SHADOW-048-TUNNEL] shadow client 注册成功后 MUST 保持隧道打开，等待 relay 转发数据。隧道意外断开时 shadow client MUST 自动重连并重新注册，进程不退出。

## Scenarios

Scenario: 退避参数
  Given a prerequisite holds
  When 隧道断开
  Then 按退避重连并重新注册，进程不退出

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-client-loop`

## Open Questions

None.
