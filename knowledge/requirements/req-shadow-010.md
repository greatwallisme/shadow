---
kind: requirement
id: REQ-SHADOW-010
title: "权限与安全模型"
liveness: auto
status: proposed
tags: [functional, security]
---

## Problem

安全是 agent harness 的底线。必须提供三层权限模型、可配置沙箱、安全键白名单与配置信任门控，防止注入内容绕过权限。

## Requirements

[REQ-SHADOW-010] shadow MUST 提供三层权限模型：显式规则层、启发式分类层、审批策略层。

[REQ-SHADOW-010] 未授权危险操作 MUST 被拦截。

[REQ-SHADOW-010] 项目层配置 MUST NOT 覆盖 provider API key / 遥测开关 / 审计开关 / 沙箱强制等白名单敏感键。

## Scenarios

Scenario: 未授权危险操作拦截
  Given 一个未批准 rm -rf 权限的会话
  When agent 调用 bash 执行 rm -rf /
  Then 返回错误且工具被阻断，事件流包含 permission_request 与 permission_denied

Scenario: 安全键白名单
  Given 一个项目层 shadow.toml 试图设置 provider API key
  When 合并配置
  Then 项目层覆盖被拒绝，key 仅从全局/环境读取（返回错误）

Scenario: 沙箱约束越权
  Given 沙箱启用
  When 工具进程尝试访问沙箱外路径
  Then 返回错误且访问被拒绝

## Dependencies

None.

## Source Trace

- doc/prd.md#section-12.1: 权限模型
- doc/prd.md#section-12.2: 沙箱
- doc/prd.md#section-9.1: 安全键白名单
- /root/project/reference/codex (exec policy)

## Open Questions

None.
