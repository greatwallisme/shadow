---
kind: requirement
id: REQ-SHADOW-024
title: "项目指令文件"
liveness: auto
status: proposed
tags: [functional, instruction-files]
---

## Problem

项目指令文件（AGENTS.md/CLAUDE.md）作为覆盖层，用户指令覆盖模型默认行为；需实现发现、优先级、传递包含、路径限定与信任门控。

## Requirements

[REQ-SHADOW-024] shadow MUST 发现项目级 .shadow/AGENTS.md（cwd 到 git root 逐级）与全局 ~/.config/shadow/AGENTS.md，兼容 CLAUDE.md/AGENTS.md 约定。

[REQ-SHADOW-024] 指令优先级 MUST 为全局 < 项目 < 工作区，支持 @import 传递包含与路径范围限定。

[REQ-SHADOW-024] 指令文件 MUST 作为稳定前缀注入系统提示，变更触发缓存重建。

[REQ-SHADOW-024] 未信任项目 MUST NOT 加载项目指令文件。

## Scenarios

Scenario: 优先级
  Given 全局与项目均含指令文件
  When 注入系统提示
  Then 输出项目覆盖全局、工作区覆盖项目

Scenario: 传递包含
  Given 指令文件含 @import 引用
  When 解析
  Then 被引用文件内容被展开

Scenario: 未信任不加载
  Given 项目未被信任
  When 会话启动
  Then 项目指令文件不注入

Scenario: 变更触发缓存重建
  Given 指令文件内容变更
  When 下一轮请求
  Then 系统提示前缀重建且缓存 miss 归因可诊断（输出归因信息）

## Dependencies

- REQ-SHADOW-008

## Source Trace

- doc/prd.md#section-5.4: 项目指令文件
- doc/prd.md#section-4.2: claude-code CLAUDE.md 注入系统
- doc/prd.md#section-4.1: pi resource-loader

## Open Questions

None.
