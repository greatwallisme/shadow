---
kind: requirement
id: REQ-SHADOW-011
title: "会话与持久化"
liveness: auto
status: proposed
tags: [functional, session]
---

## Problem

会话以 JSONL 事件日志 + 会话树（branch/fork）+ resume 持久化，纯文件化、零数据库依赖；
会话文件带版本字段，加载时自动迁移。

## Requirements

[REQ-SHADOW-011] shadow MUST 以 JSONL 事件日志持久化会话，append-only，路径为 `<project>/.shadow/sessions/<id>.jsonl`。

[REQ-SHADOW-011] 会话树 MUST 支持分支（branch）与分叉（fork），子分支继承父前缀。

[REQ-SHADOW-011] 会话 MUST 支持 --resume 恢复。

[REQ-SHADOW-011] 会话文件 MUST 带版本字段，加载时自动迁移到当前版本。

[REQ-SHADOW-011] 会话持久化 MUST NOT 依赖 SQLite / 嵌入式数据库。

## Scenarios

Scenario: resume 恢复
  Given 一个已持久化的会话
  When 以 --resume 启动
  Then 恢复事件流且续接原上下文（输出历史事件）

Scenario: 分支继承父前缀
  Given 一个会话存在父前缀
  When 从某事件 fork 出子分支
  Then 子分支事件流包含完整父前缀

Scenario: 版本迁移
  Given 一个旧版本会话文件
  When 加载
  Then 自动迁移到当前版本且不丢失事件（输出迁移结果）

Scenario: 零数据库依赖
  Given 依赖清单
  When 检索 sqlite / 嵌入式数据库依赖
  Then 依赖清单（文件）中不存在 sqlite 依赖

## Dependencies

None.

## Source Trace

- doc/prd.md#section-6.1: 会话
- doc/prd.md#section-6.6: 数据概念（会话/事件）
- doc/prd.md#section-13.5: 会话格式版本化

## Open Questions

None.
