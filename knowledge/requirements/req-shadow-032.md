---
kind: requirement
id: REQ-SHADOW-032
title: "Lua 沙箱期限硬化"
liveness: auto
status: accepted
tags: [functional, lua, security]
---

## Problem

Lua 脚本在宿主进程内执行，脚本若能逃逸超时（busy loop / 协程绕过 / 阻塞调用）即拖垮整个 agent。
deadline 必须对一切执行路径不可逃逸，这是沙箱可信的底线。

## Requirements

[REQ-SHADOW-032] Lua 脚本执行 MUST 受 deadline 约束，对协程、循环、阻塞路径均不可逃逸。

[REQ-SHADOW-032] 脚本执行 MUST NOT 钉死 async worker 线程（经 spawn_blocking 隔离）。

[REQ-SHADOW-032] 超时中断 MUST 覆盖进程级超时与脚本级 hook 两层，期限错误消息与实际截止一致。

[REQ-SHADOW-032] RunReport MUST 经 wire 登记落宿主（v27），执行结果可观测。

## Scenarios

Scenario: busy loop 被打断
  Given 一个 while true do end 脚本
  When 超过 deadline
  Then 执行被中断并返回超时错误（输出错误）

Scenario: 协程不逃逸
  Given 一个用协程包裹的死循环脚本
  When 超过 deadline
  Then 仍被中断（输出错误）

Scenario: 不钉死 worker
  Given 一个长时间运行的脚本
  When 执行
  Then async worker 线程保持可调度（输出调度证据）

Scenario: RunReport 落宿主
  Given 一次脚本执行完成
  When 结果回传
  Then RunReport 以 wire 登记的形状出现在宿主事件流（输出报告）

## Dependencies

- REQ-SHADOW-012 (扩展体系)

## Source Trace

- doc/hld.md#lua-stdlib: Lua 运行时
- specs/capabilities/shadow-lua.spec.md: deadline-inescapable / blocking-discipline / host-exposure
- git 227（2026-10-01 交付，wire v27）

## Open Questions

None.
