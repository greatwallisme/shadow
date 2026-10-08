---
kind: requirement
id: REQ-SHADOW-010-CONFIG
title: "权限模型 敏感键与信任层"
liveness: auto
status: accepted
tags: [functional, security, config]
---

## Problem

权限与安全模型（REQ-SHADOW-010）按 capability 归属拆分的配置安全层：安全键白名单与信任
门控落在 shadow-config。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-010-CONFIG] 项目层配置 MUST NOT 覆盖 provider API key / 遥测开关 / 审计开关 / 沙箱强制等白名单敏感键。

## Scenarios

Scenario: 项目层无法覆盖安全键
  Given 项目层 shadow.toml 声明白名单敏感键
  When 6 层合并
  Then 该键被拒绝采用且给出安全键警告（输出拒绝原因）

Scenario: 未信任项目受门控
  Given 一个未信任的项目目录
  When 加载项目配置
  Then 敏感面被跳过（输出门控行为）

## Dependencies

- REQ-SHADOW-010

## Source Trace

- REQ-SHADOW-010 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-config.spec.md

## Open Questions

None.
