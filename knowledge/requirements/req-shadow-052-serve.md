---
kind: requirement
id: REQ-SHADOW-052-SERVE
title: "项目锁远程面：/meta 的结构化投影"
liveness: auto
status: accepted
tags: [concurrency, safety, server]
---

## Problem

REQ-SHADOW-052 的远程面：CLI 装配解析出的冲突列表必须能被浏览器读到，传输层不能自己去扫磁盘。
父需求保留条款与溯源，本需求承载远程面验收场景。

## Requirements

[REQ-SHADOW-052-SERVE] `ServeState` MUST 携带装配时解析出的冲突列表；`GET /meta` MUST 把它发布为
数组字段 `project_lock`，每项含 `pid` / `surface` / `mode` / `started_at` / `cwd`；无冲突时 MUST 是
空数组而不是缺省字段。

[REQ-SHADOW-052-SERVE] 该面 MUST NOT 携带 token 与会话内容；它只多这一个结构化字段，鉴权与内容边界
都不变。

## Scenarios

Scenario: 冲突发布为结构化字段
  Given 一个装配时带两个冲突条目的 serve；一个没有冲突的 serve
  When 分别请求 GET /meta
  Then 有冲突时 project_lock 是带 pid/surface/mode/started_at/cwd 的数组；无冲突时是空数组

## Dependencies

- REQ-SHADOW-052

## Source Trace

- specs/generated/shadow-server.spec.md：Rule `serve-project-lock-meta`
- crates/shadow-server/src/lib.rs（`ProjectLockHolder` / `meta_handler`）

## Open Questions

None.
