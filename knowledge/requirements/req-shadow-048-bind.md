---
kind: requirement
id: REQ-SHADOW-048-BIND
title: "恰好两个绑定端口"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

少一个端口 relay 不可用，多一个端口就是未声明的新暴露面。

## Requirements

[REQ-SHADOW-048-BIND] relay MUST 绑定恰好两个端口：注册/隧道端口 + WebUI 端口。--bind 参数指定非两个端口时 MUST 拒绝启动。端口被占用时 MUST 返回明确的绑定错误并拒绝启动。 ### 并发上限

## Scenarios

Scenario: 两个绑定地址解析
  Given a prerequisite holds
  When `--bind` 给两个地址
  Then 解析出注册/隧道端口与 WebUI 端口

Scenario: 绑定数量错误
  Given a prerequisite holds
  When `--bind` 给的地址数不是两个
  Then 拒绝启动并报明确错误

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-relay-routing`

## Open Questions

None.
