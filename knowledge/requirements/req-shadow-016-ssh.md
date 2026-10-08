---
kind: requirement
id: REQ-SHADOW-016-SSH
title: "远程控制 SSH 客户端面"
liveness: auto
status: accepted
tags: [functional]
---

## Problem

远程控制（REQ-SHADOW-016）按 capability 归属拆分的 SSH 面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-016-SSH] shadow MUST 提供内建 SSH 客户端，远端零安装执行命令与读写文件。

## Scenarios

Scenario: 远端零安装执行
  Given 一台仅可 SSH 的远端
  When 通过内建客户端执行命令
  Then 命令执行且无需远端安装（输出执行结果）

## Dependencies

- REQ-SHADOW-016

## Source Trace

- REQ-SHADOW-016 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-ssh.spec.md

## Open Questions

None.
