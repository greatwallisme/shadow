---
kind: requirement
id: REQ-SHADOW-035
title: "会话内目录切换与目录生命周期 hook"
liveness: auto
status: accepted
tags: [functional, workspace, hooks]
---

## Problem

agent 常需在工程内跨目录工作（cd 到子包跑构建）；会话内无目录切换原语时，用户只能重启会话。
同时目录变更必须对扩展体系可观测（hook），否则监听器、skills 缓存会指向旧目录产生脏读。

## Requirements

[REQ-SHADOW-035] shadow MUST 提供 `/cd` 原语切换会话工作目录：相对路径与 `~` 前缀可解析，目录不存在或为文件即拒绝，裸 `/cd` 显示当前目录。

[REQ-SHADOW-035] 目录变更 MUST 触发 `cwd_changed` hook 事件，并重挂 watcher 到新目录。

[REQ-SHADOW-035] 目录变更后指令、skills 发现与工具可达范围 MUST 随新 cwd 重算，旧目录监听不残留。

## Scenarios

Scenario: 合法切换
  Given 一个运行中的交互会话
  When 用户执行 /cd <存在的目录>
  Then 会话 cwd 更新且后续命令在新目录执行（输出新 cwd）

Scenario: 非法目标拒绝
  Given 不存在的路径或文件路径
  When /cd 执行
  Then 拒绝且当前目录不变（输出拒绝原因）

Scenario: 裸 /cd 显示当前目录
  Given 一个运行中的会话
  When 用户执行裸 /cd
  Then 显示当前工作目录（输出 cwd）

Scenario: hook 触发与重挂
  Given 一次成功的 /cd
  When 目录变更生效
  Then cwd_changed hook 触发且 watcher 重挂新目录（输出 hook 事件）

## Dependencies

- REQ-SHADOW-012 (扩展体系)
- REQ-SHADOW-020 (Hooks 系统)

## Source Trace

- doc/prd.md#section-6.2: 交互面
- specs/capabilities/shadow-hooks.spec.md: cd-command / cwd-changed-face / review-fix-230
- git 230（2026-10-02 交付）

## Open Questions

None.
