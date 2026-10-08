---
kind: requirement
id: REQ-SHADOW-034
title: "写前必读（read-before-write freshness）"
liveness: auto
status: accepted
tags: [functional, tools, safety]
---

## Problem

Edit/Write 若基于陈旧读取内容，会静默覆盖用户或外部进程的并发修改。写前必须确认文件自上次读取后
未被改动，否则拒绝写入并把决定权交还用户。

## Requirements

[REQ-SHADOW-034] Edit/Write 工具 MUST 校验目标文件自上次读取后未被外部修改（freshness 检查），过期即拒绝。

[REQ-SHADOW-034] freshness 状态 MUST 随会话持久化并在 resume 后还原。

[REQ-SHADOW-034] 拒绝 MUST 附带冲突说明（读取时点 vs 当前 mtime/内容指纹），用户重新读取后方可写入。

[REQ-SHADOW-034] 写入成功 MUST 更新 freshness 基线，使连续编辑不被自己的写入误判。

## Scenarios

Scenario: 陈旧写入被拒
  Given 一个在读取后被外部修改的文件
  When Edit 工具尝试写入
  Then 写入被拒绝且说明冲突原因（输出拒绝原因）

Scenario: 重新读取后可写
  Given 一个 freshness 过期的文件
  When 用户重新读取
  Then freshness 基线刷新且写入成功（输出写入结果）

Scenario: 连续编辑不误判
  Given 同一会话内连续两次 Edit 同一文件
  When 第二次编辑执行
  Then 自己的首次写入不触发 freshness 拒绝（输出写入结果）

Scenario: resume 后基线还原
  Given 一个有 freshness 基线的会话
  When 退出后 resume
  Then 基线还原且过期判定继续有效（输出还原基线）

## Dependencies

- REQ-SHADOW-019 (工具系统)

## Source Trace

- doc/prd.md#section-6.1: 工具安全面
- specs/capabilities/shadow-core.spec.md#shadow-225-read-before-write-freshness
- git 225（2026-09-30 交付，wire bump 三族钉点）

## Open Questions

None.
