---
kind: requirement
id: REQ-SHADOW-031
title: "文件历史 checkpoint/rewind"
liveness: auto
status: accepted
tags: [functional, session, safety]
---

## Problem

agent 的编辑操作会覆盖用户文件；无快照与回退手段时，一次错误批量编辑即造成不可逆损失。
文件历史机制把「可回退」做成会话级默认能力。

## Requirements

[REQ-SHADOW-031] shadow MUST 在每回合开始对将编辑的文件做内容寻址快照（checkpoint），blob 去重。

[REQ-SHADOW-031] shadow MUST 支持 rewind：把工作区文件恢复到指定回合起点状态，mtime 变化与同 tick 重写均被记录。

[REQ-SHADOW-031] blob 池 MUST 项目级共享，旧全局池以只读回退兼容，且提供 GC 清理不再引用的 blob。

[REQ-SHADOW-031] checkpoint MUST 在文件被工具写入前捕获（track-before-write），漏拍即缺陷。

## Scenarios

Scenario: 回合起点快照
  Given 一个即将编辑文件的回合
  When 回合开始
  Then 该文件被快照入 blob 池且内容寻址去重（输出 blob 键）

Scenario: 写前捕获
  Given 一个 Edit 工具调用
  When 执行写入
  Then 目标文件此前已被快照（输出快照记录）

Scenario: rewind 恢复
  Given 一个已执行两轮编辑的会话
  When rewind 到第一轮起点
  Then 文件内容恢复到该时点且变更被记录（输出恢复记录）

Scenario: blob GC
  Given 池内存在无引用 blob
  When GC 运行
  Then 无引用 blob 被清理且被引用 blob 保留（输出清理清单）

## Dependencies

- REQ-SHADOW-011 (会话与持久化)

## Source Trace

- doc/prd.md#section-6.4: 文件历史面
- specs/capabilities/shadow-rollout.spec.md#shadow-193-checkpoint-rewind
- git 193（2026-10-03 双轮实证交付）

## Open Questions

None.
