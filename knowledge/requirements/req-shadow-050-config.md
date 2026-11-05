---
kind: requirement
id: REQ-SHADOW-050-CONFIG
title: "客户端身份键的解析与校验"
liveness: auto
status: accepted
tags: [provider, config]
---

## Problem

两个身份键写在顶层 `[provider]` 段；写错类型或写成非法头名时，静默丢弃会留下「看起来配好了却从不发送」的幽灵配置。

## Requirements

[REQ-SHADOW-050-CONFIG] `provider_identity` MUST 返回两个可选值；键缺席或空白时 MUST 返回 unset；非字符串值、非法 HTTP 头名、含控制字符的 User-Agent MUST 返回点名键的分类错误。

## Scenarios

Scenario: 身份键解析与校验
  Given `[provider]` 分别缺席两个键、配置合法值、配置空白值、配置非法头名与非法 UA、配置非字符串值
  When 解析 provider 身份配置
  Then 缺席与空白得到 unset；合法值原样返回；非法值返回点名 `provider.<key>` 的错误

## Dependencies

- REQ-SHADOW-050

## Source Trace

- specs/generated/shadow-config.spec.md：Rule `provider-client-identity`

## Open Questions

None.
