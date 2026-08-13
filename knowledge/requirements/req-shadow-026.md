---
kind: requirement
id: REQ-SHADOW-026
title: "Feature Flags"
liveness: auto
status: proposed
tags: [functional, feature-flags]
---

## Problem

内建 feature flag 系统管理未发布/实验功能，构建期死代码消除 + 运行期开关两级门控，可浏览与开关，且 flag 翻转遵循门闩纪律。

## Requirements

[REQ-SHADOW-026] shadow MUST 提供内建 feature flag 系统，两级门控：构建期死代码消除 + 运行期开关。

[REQ-SHADOW-026] flag MUST 可经 /experimental 浏览与开关。

[REQ-SHADOW-026] flag 翻转 MUST 遵循门闩纪律，不影响缓存键。

## Scenarios

Scenario: 浏览与开关
  Given 一个运行中的会话
  When 执行 /experimental 命令
  Then 输出 flags 列表且可切换开关

Scenario: 运行期门控
  Given 一个 flag 关闭
  When 触发其功能路径
  Then 功能不生效（返回禁用状态）

Scenario: 门闩纪律
  Given 会话内翻转 flag
  When 检查请求字节
  Then 缓存键输出不受影响

## Dependencies

- REQ-SHADOW-008

## Source Trace

- doc/prd.md#section-9.4: Feature Flags
- doc/prd.md#section-4.2: claude-code 未发布功能管线

## Open Questions

None.
