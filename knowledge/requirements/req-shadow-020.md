---
kind: requirement
id: REQ-SHADOW-020
title: "Hooks 系统"
liveness: auto
status: accepted
tags: [functional, hooks]
---

## Problem

Hooks 是对外开放的生命周期钩子。必须提供 28 事件分类（v1 核心 16 类）、四类命令、决策语义与失败语义，支持热加载。

## Requirements

[REQ-SHADOW-020] shadow MUST 提供生命周期 hooks（28 事件分类，v1 核心 16 类）。

[REQ-SHADOW-020] hooks 命令 MUST 支持四类形态：command / prompt / http / agent。

[REQ-SHADOW-020] hooks 决策 MUST 支持阻断 / 改写 / continueOnBlock（config_change veto 已退役——该事件 v1 无派发面，钩子配置段被拒绝）。

[REQ-SHADOW-020] hook 失败语义 MUST 区分 FailedContinue / FailedAbort。

## Scenarios

Scenario: 四类命令触发
  Given 配置了 command / prompt / http / agent 四类 hook
  When 会话触发 user_prompt_submit
  Then 四类 hook 均按配置触发（输出触发记录）

Scenario: pre_tool_use 阻断
  Given 一个 pre_tool_use hook 返回 blocked
  When agent 调用匹配工具
  Then 返回错误且工具被阻断

Scenario: config_change 钩子段被拒绝（veto 退役）
  Given 词汇表中的 config_change 事件在 v1 没有生产者
  When 配置 [hooks.config_change] 段
  Then 启动报错并拒绝该段（输出拒绝诊断与可达事件全集；合约 184 F2，exit 2 veto 已退役）

Scenario: 失败语义
  Given 一个抛错的 hook
  When hook 执行失败
  Then 按 FailedContinue 或 FailedAbort 语义决策是否继续（输出决策结果）

## Dependencies

- REQ-SHADOW-012

## Source Trace

- doc/prd.md#section-6.9: Hooks 系统
- doc/prd.md#section-4.2: claude-code 28 事件 + 四类命令
- doc/prd.md#section-4.3: codex HookResult 失败语义

## Open Questions

None.
