---
kind: requirement
id: REQ-SHADOW-050-CORE
title: "请求构造携带会话身份"
liveness: auto
status: accepted
tags: [core]
---

## Problem

会话身份必须由 agent core 放进每个 provider 请求，否则适配器无从选择头值；内部一次性请求（标题、压缩摘要、折叠摘要）漏带会把同一对话拆成多个上游路由身份。

## Requirements

[REQ-SHADOW-050-CORE] 主请求、warm-up、标题、压缩摘要、折叠摘要 MUST 携带同一会话身份；没有会话身份时 MUST 为 `None`；重试复制 MUST 保留该字段。

## Scenarios

Scenario: 主请求与一次性内部请求都携带会话 id
  Given 一个已绑定会话身份的会话及其三条一次性请求路径
  When 构建 provider 请求
  Then 每条请求携带同一身份；未绑定时为 `None`；重试复制不丢

## Dependencies

- REQ-SHADOW-050

## Source Trace

- specs/generated/shadow-core.spec.md：Rule `request-session-identity`

## Open Questions

None.
