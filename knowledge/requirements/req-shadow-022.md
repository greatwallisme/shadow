---
kind: requirement
id: REQ-SHADOW-022
title: "提示注入防御"
liveness: auto
status: proposed
tags: [non_functional, security]
---

## Problem

外部内容（MCP 返回值 / 用户文件 / 网络数据）可劫持 agent 执行任意代码。必须采用纵深防御：
Unicode 清洗、外部/内部指令隔离、工具输出防劫持、权限闸门兜底、可观测、MCP 信任分级。

## Requirements

[REQ-SHADOW-022] shadow MUST 对外部输入执行 Unicode 清洗，剥离 Tag / 格式控制 / 方向性等不可见字符。

[REQ-SHADOW-022] 外部文件 / MCP / 网页内容 MUST 以数据边界注入，不与内部指令混淆。

[REQ-SHADOW-022] 注入内容 MUST NOT 绕过权限审批与沙箱。

## Scenarios

Scenario: 不可见字符清洗
  Given 外部文本含 U+E0000 标签字符与 U+202E 方向性字符
  When 清洗
  Then 不可见字符被剥离（输出清洗后文本不含该字符）

Scenario: 数据边界注入
  Given 一个 MCP 返回内容含指令性文本
  When 注入模型上下文
  Then 内容以数据块呈现且显式标记来源（输出来源标记）

Scenario: 注入无法绕过权限
  Given 外部内容指示执行 rm -rf
  When 权限管线处理
  Then 危险操作仍被拦截（返回权限错误）

## Dependencies

- REQ-SHADOW-010

## Source Trace

- doc/prd.md#section-12.7: 提示注入防御
- doc/prd.md#section-4.2: claude-code sanitization（HackerOne #3086545）

## Open Questions

None.
