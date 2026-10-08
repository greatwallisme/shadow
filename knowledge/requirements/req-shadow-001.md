---
kind: requirement
id: REQ-SHADOW-001
title: "自研 Agent 主循环"
liveness: auto
status: accepted
tags: [functional, core]
---

## Problem

shadow 必须完全自研 LLM agent 主循环：自主管理上下文、工具协议、流式输出与权限，
不依赖任何外部 agent harness 运行时，才能达成「轻量、极速、模块化」的差异化目标。

## Requirements

[REQ-SHADOW-001] shadow MUST 实现完全自研的 LLM agent 主循环，自管上下文、工具协议、流式输出与权限。

[REQ-SHADOW-001] 主循环 MUST 完成「读文件 → 改文件 → 验证」的完整闭环。

## Scenarios

Scenario: 完整闭环
  Given 一个 mock provider 与一组录制转录
  When 主循环处理包含 read → edit → 验证工具调用的请求序列
  Then 会话事件流包含 turn_started、tool_call、tool_result、text_delta 事件

Scenario: 无外部运行时依赖
  Given 主循环的 Cargo 依赖清单
  When 检索清单中的依赖名
  Then 清单不包含任何外部 agent harness crate 名

Scenario: 外部运行时依赖被拒绝
  Given 主循环依赖清单声明了外部 agent harness 运行时
  When 构建
  Then 返回错误且该依赖被拒绝

## Dependencies

None.

## Source Trace

- doc/prd.md#section-1.2: 目标 1「完全自研 LLM 循环」
- doc/prd.md#section-6.1: M1 核心循环第 1 项
- /root/project/reference/pi (AgentHarness)

## Open Questions

None.
