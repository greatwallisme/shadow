---
kind: requirement
id: REQ-SHADOW-023
title: "契约稳定性与上游兼容"
liveness: auto
status: accepted
tags: [non_functional, contract]
---

## Problem

v1 发布后外部契约必须冻结（CLI / SDK / 会话格式 / 配置 schema / 权限 / MCP 格式），破坏性变更须版本化 + 自动迁移；
上游 provider API 变更需跟踪。

## Requirements

[REQ-SHADOW-023] 外部契约 MUST 在 v1 后冻结（CLI / SDK / 会话格式 / 配置 schema / 权限 / MCP 格式）。

[REQ-SHADOW-023] 破坏性变更 MUST 版本化 + 自动迁移，禁止静默替换。

[REQ-SHADOW-023] 会话 JSONL MUST 带版本字段并可自动迁移。

[REQ-SHADOW-023] 上游 provider API 变更 MUST 映射到 owner 模块并 port 行为且带测试。

## Scenarios

Scenario: 破坏性变更版本化
  Given 一个契约变更
  When 发布
  Then 变更带版本号且旧版本自动迁移（输出迁移结果）

Scenario: 会话格式迁移
  Given 旧版会话 JSONL
  When 加载
  Then 自动迁移且事件不丢失（输出事件数）

Scenario: 上游变更回归
  Given 一个 provider API 字段变化
  When 上游兼容性基线检测
  Then 对应模块 port 行为且有回归测试（返回测试通过）

Scenario: 上游回归失败
  Given provider API 行为漂移
  When 运行上游兼容回归
  Then 返回错误且测试失败，退出码非 0

## Dependencies

- REQ-SHADOW-011
- REQ-SHADOW-017

## Source Trace

- doc/prd.md#section-13.5: 契约稳定性与上游兼容性
- doc/prd.md#section-4.2: claude-code runtime-baseline / upstream-compatibility

## Open Questions

None.
