---
kind: requirement
id: REQ-SHADOW-050-CLI
title: "装配面接线身份配置"
liveness: auto
status: accepted
tags: [provider, config]
---

## Problem

配置键要真正到达适配器才生效；三处装配各写一份读取逻辑会让某一适配器悄悄掉队。

## Requirements

[REQ-SHADOW-050-CLI] 三处适配器装配 MUST 读取同一顶层身份配置；解析失败 MUST 在装配期返回错误而不是静默丢弃。

## Scenarios

Scenario: 三家适配器装配读取同一身份配置
  Given 顶层 `[provider]` 配置了身份，另一份配置写了非法头名
  When 分别构造三家适配器配置
  Then 三者携带同一身份；非法值在装配期报错

## Dependencies

- REQ-SHADOW-050

## Source Trace

- specs/generated/shadow-cli.spec.md：Rule `provider-identity-wiring`

## Open Questions

None.
