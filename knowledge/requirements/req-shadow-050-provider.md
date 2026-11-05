---
kind: requirement
id: REQ-SHADOW-050-PROVIDER
title: "适配器发送客户端身份头"
liveness: auto
status: accepted
tags: [provider]
---

## Problem

两家以上厂商共用同一配置，任一家漏发就是一个匿名客户端；会话头若按进程而非按请求取值，`serve` 的多会话会被上游合并成一路。

## Requirements

[REQ-SHADOW-050-PROVIDER] 配置了身份时三家适配器 MUST 发送 User-Agent 与 `ses_<session id>` 会话头；未配置时 MUST NOT 发送；同一请求的重试 MUST 复用同一会话头值；没有 session id 时 MUST NOT 发送会话头。

## Scenarios

Scenario: 配置身份后三家适配器都发送 UA 与会话头
  Given 三家适配器配置了 `user_agent` 与 `session_header`，请求带 session id
  When 发起流式请求并抓取请求头
  Then 三家都发送该 User-Agent 与 `ses_<id>` 会话头；未配置时两者都不发送；重试值不变且按请求取值

## Dependencies

- REQ-SHADOW-050

## Source Trace

- specs/generated/shadow-provider.spec.md：Rule `client-identity-headers`

## Open Questions

None.
