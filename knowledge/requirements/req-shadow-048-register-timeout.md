---
kind: requirement
id: REQ-SHADOW-048-REGISTER-TIMEOUT
title: "注册超时断开"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

不设超时的话，未注册的空连接会长期占用注册槽与内存。

## Requirements

[REQ-SHADOW-048-REGISTER-TIMEOUT] shadow client 连上 relay 后 30 秒内未发送注册消息，relay MUST 主动断开连接。 ### 密钥管理

## Scenarios

Scenario: 连上不注册
  Given a prerequisite holds
  When 连接建立后 30 秒内无注册消息
  Then relay 主动断开，不给空连接占位

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-register`

## Open Questions

None.
