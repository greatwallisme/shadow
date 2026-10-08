---
kind: requirement
id: REQ-SHADOW-016-WEBUI
title: "远程控制 Web UI 资源面"
liveness: auto
status: accepted
tags: [functional]
---

## Problem

远程控制（REQ-SHADOW-016）按 capability 归属拆分的 Web UI 面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-016-WEBUI] shadow MUST 内建零构建 Vanilla JS Web UI 并由 serve 托管。

## Scenarios

Scenario: Web UI 托管
  Given serve 运行中
  When 浏览器访问 Web UI
  Then 页面渲染且可驱动会话（输出页面行为）

## Dependencies

- REQ-SHADOW-016

## Source Trace

- REQ-SHADOW-016 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-webui.spec.md

## Open Questions

None.
