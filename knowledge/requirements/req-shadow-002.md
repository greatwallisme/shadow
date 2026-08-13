---
kind: requirement
id: REQ-SHADOW-002
title: "CLI 三模式"
liveness: auto
status: proposed
tags: [functional, cli]
---

## Problem

CLI 是 shadow 的门面。交互（TUI）/ 一次性（run --json）/ 程序化（rpc）三种模式必须共享
同一 agent 核心与事件模型，保证「CLI 为门面、SDK 与 Remote Control 同架构」的定位。

## Requirements

[REQ-SHADOW-002] shadow MUST 提供交互（TUI）/ 一次性（run --json）/ 程序化（rpc）三种 CLI 模式。

[REQ-SHADOW-002] 三种模式 MUST 共享同一 agent 核心与类型化事件流。

[REQ-SHADOW-002] `shadow run "<prompt>" --json` MUST 输出结构化 JSON。

## Scenarios

Scenario: 三种模式驱动同一核心
  Given 同一会话状态
  When 分别以 TUI、run --json、rpc 三种方式发起同一请求
  Then 三种模式输出一致的事件序列（turn_started / tool_call / text_delta）

Scenario: run 输出结构化 JSON
  Given 一个真实或 mock 会话转录
  When 执行 `shadow run "读取 README" --json`
  Then 返回退出码 0
  Then stdout 输出可被 serde_json 解析的对象

Scenario: 非 JSON 模式 stdout 无结构化污染
  Given 终端环境
  When 执行 `shadow run "hi"`（不带 --json）
  Then stdout 不含 JSON 包装前缀

## Dependencies

- REQ-SHADOW-001

## Source Trace

- doc/prd.md#section-5.3: 运行模式表
- doc/prd.md#section-6.1: headless 模式
- doc/prd.md#section-11.1: SDK 双轨（B 轨基于 rpc）

## Open Questions

None.
