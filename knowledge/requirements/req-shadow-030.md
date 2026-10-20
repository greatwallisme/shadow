---
kind: requirement
id: REQ-SHADOW-030
title: "资源画像与稳态门禁"
liveness: auto
status: accepted
tags: [functional, performance]
---

## Problem

PRD 硬指标（单 agent 单核 CPU ≤4%、内存 ≤60MB）此前无系统化度量手段；无采样器与门禁时，
资源回归只能靠偶发观察发现，无法在 CI/验收期拦截。（内存上限 2026-10-19 由 50MB 上调。）

## Requirements

[REQ-SHADOW-030] shadow MUST 内置资源采样器（/proc 采样），按会话周期采集 CPU 与 RSS 画像。

[REQ-SHADOW-030] 资源门禁 MUST 以稳态口径判定：剔除启动预热窗口后对照 PRD 指标，超限即失败。

[REQ-SHADOW-030] 门禁 MUST 提供 mock provider 供给面与双驱动（pty 交互/run 一次性）以支持自动化验证。

[REQ-SHADOW-030] 资源指标文档 MUST 与实现同源归真，禁令值不得在活文档残行。

## Scenarios

Scenario: /proc 采样
  Given 一个运行的 shadow 会话
  When 采样器周期读取 /proc
  Then 产出 CPU 与 RSS 时间序列画像（输出采样序列）

Scenario: 稳态门禁判定
  Given 一段含预热窗的采样画像
  When 门禁以稳态口径判定
  Then 预热窗被剔除且稳态值对照 PRD 指标给出 pass/fail（输出判定）

Scenario: 超限拦截
  Given 稳态 RSS 超过 60MB 的画像
  When 门禁运行
  Then 判定 fail 且退出码非零（输出超限值）

## Dependencies

- REQ-SHADOW-001 (主循环)
- REQ-SHADOW-005 (内存占用)

## Source Trace

- doc/prd.md#section-13.1: 资源指标测量协议
- specs/capabilities/shadow-cli.spec.md: proc-sampling / gates-summary / soak-drivers / doc-truth
- git 233（2026-10-04 交付）

## Open Questions

None.
