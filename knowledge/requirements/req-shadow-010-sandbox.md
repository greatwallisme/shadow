---
kind: requirement
id: REQ-SHADOW-010-SANDBOX
title: "权限模型 沙箱边界层"
liveness: auto
status: accepted
tags: [functional, security, sandbox]
---

## Problem

权限与安全模型（REQ-SHADOW-010）按 capability 归属拆分的沙箱边界层：Linux 沙箱
（LocalDirect / bwrap / Container）落在 shadow-sandbox。父需求保留条款与溯源；
满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-010-SANDBOX] 沙箱激活时文件工具与命令执行 MUST 受沙箱边界约束，越界操作被显式拒绝。

## Scenarios

Scenario: 沙箱内越界拒绝
  Given 沙箱强制开启的会话
  When 文件工具尝试访问工作区外路径
  Then 操作被显式拒绝（输出拒绝原因）

Scenario: 沙箱约束命令执行
  Given 沙箱强制开启的会话
  When bash 命令执行
  Then 命令在沙箱驱动内运行且资源受约束（输出执行面）

## Dependencies

- REQ-SHADOW-010

## Source Trace

- REQ-SHADOW-010 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-sandbox.spec.md

## Open Questions

None.
