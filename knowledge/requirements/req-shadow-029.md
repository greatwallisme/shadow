---
kind: requirement
id: REQ-SHADOW-029
title: "多附加根工作区（/add-dir）"
liveness: auto
status: accepted
tags: [functional, workspace]
---

## Problem

真实工程常横跨多个目录（monorepo 子包、文档仓、生成物目录）；单一工作根使工具够不到相邻目录，
用户被迫退出会话换目录重启，丢失上下文。

## Requirements

[REQ-SHADOW-029] shadow MUST 提供 `/add-dir` 命令向当前会话追加附加工作根，支持相对路径、`~` 前缀与规范化解析。

[REQ-SHADOW-029] 附加根 MUST 扩展文件工具与沙箱的可达范围，且重复添加幂等。

[REQ-SHADOW-029] 附加根 MUST 传递到指令装配层：项目指令、skills 发现与 watcher 随附加根生效。

[REQ-SHADOW-029] 附加目录变更 MUST 触发 `dir_added` hook 事件（可观测）。

[REQ-SHADOW-029] 附加根清单 MUST 随会话持久化，resume 后还原。

## Scenarios

Scenario: 追加并列举
  Given 一个运行中的交互会话
  When 用户执行 /add-dir <合法目录>
  Then 附加根清单新增该目录且 /status 列出（输出清单）

Scenario: 工具可达范围扩展
  Given 一个已附加的目录
  When 文件工具读取其下文件
  Then 读取成功且沙箱允许该路径（输出读取结果）

Scenario: 相对路径与 ~ 前缀解析
  Given 相对路径与 ~ 前缀两种输入
  When /add-dir 解析
  Then 均解析为规范化绝对路径（输出解析结果）

Scenario: 附加根持久化
  Given 已附加目录的会话
  When 退出后 resume
  Then 附加根清单还原且工具可达范围一致（输出还原清单）

## Dependencies

- REQ-SHADOW-019 (工具系统)
- REQ-SHADOW-010 (权限与安全模型)

## Source Trace

- doc/prd.md#section-6: 工作区面
- specs/capabilities/shadow-hooks.spec.md: add-dir-command / workspace-slot / dir-added-face
- git 232（2026-10-03 交付，wire v28）

## Open Questions

None.
