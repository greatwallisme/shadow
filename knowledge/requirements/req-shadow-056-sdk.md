---
kind: requirement
id: REQ-SHADOW-056-SDK
title: "自定义系统基线 prompt：SDK 嵌入面"
liveness: auto
status: accepted
tags: [prompt, sdk]
---

## Problem

SDK 是第四个系统提示装配点（合约 158 已把它纳入）。若嵌入者不能用同一份基线组合前缀，
他与 CLI 跑出来的行为差异就无从归因。构造函数签名属于冻结表面，加参数是破坏性变更，
所以入口必须是纯加法。

## Requirements

[REQ-SHADOW-056-SDK] `AgentHarness` MUST 提供一个纯加法的 builder 方法接受操作者基线；
MUST 通过同一规范化函数处理，修复告警 MUST 返回给嵌入者（嵌入者拥有自己的诊断面）。

[REQ-SHADOW-056-SDK] 空文本 MUST 被拒绝（158 禁止空系统提示）。

[REQ-SHADOW-056-SDK] 新方法 MUST 登记到 `Surface::Sdk` ledger，并由结构守卫钉定。

## Scenarios

Scenario: 自定义基线进入 SDK 前缀
  Given 一个带自定义基线的 harness
  When 装配
  Then 首个请求的 system 字段以该文本开头，工具清单按 harness 注册表展开

Scenario: 空文本被拒绝
  Given 一次传入空文本
  When 调用
  Then 返回分类错误，不落空系统提示

Scenario: 占位符与 CLI 同源修复
  Given 一次传入缺 {{TOOLS}} 的基线
  When 调用
  Then 返回一条点名该标记的告警，且前缀仍含工具清单

## Dependencies

- REQ-SHADOW-056
- REQ-SHADOW-056-CORE

## Source Trace

- specs/generated/shadow-sdk.spec.md：Rule `sdk-custom-baseline`

## Open Questions

None.
