---
kind: requirement
id: REQ-SHADOW-047-SERVE
title: "运行时观测与诊断 远程面"
liveness: auto
status: accepted
tags: [observability, server]
---

## Problem

REQ-SHADOW-047 的远程面：serve 模式的进程资源快照经 HTTP 端点暴露，供远程会话排查。
端点承载会话运行数据，MUST 与 /ws 同级 token 鉴权。父需求保留条款与溯源，本需求承载
远程面验收场景。

## Requirements

[REQ-SHADOW-047-SERVE] shadow-server MUST 提供 `GET /metrics`：token 鉴权（与 /ws 同一 TokenAuth 中间件模式，无 token 401），200 返回 JSON 快照（最新样本字段、uptime、检测器告警计数、ring 深度）。

[REQ-SHADOW-047-SERVE] serve 模式进程级采样器/检测器 MUST 随 server 启动即运行；端点载荷 MUST NOT 含敏感信息（仅数值与枚举）。

[REQ-SHADOW-047-SERVE] 新端点 MUST 同步 serve 契约检查（端点清单钉死纪律）。

## Scenarios

Scenario: 无 token 拒绝
  Given serve 运行中
  When 无 token 请求 GET /metrics
  Then 返回 401

Scenario: 有 token 返回快照
  Given serve 运行中且采样器已产出样本
  When 带合法 token 请求 GET /metrics
  Then 返回 200 且 JSON 含最新 RSS/CPU/uptime/告警计数

Scenario: 端点清单契约
  Given serve 端点清单
  When 契约检查运行
  Then /metrics 在册且鉴权级别正确

## Dependencies

- REQ-SHADOW-047

## Source Trace

- REQ-SHADOW-047 分层拆分（2026-10-21 观测性战役）
- specs/capabilities/shadow-server.spec.md

## Open Questions

None.
