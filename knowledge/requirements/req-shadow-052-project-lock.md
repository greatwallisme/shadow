---
kind: requirement
id: REQ-SHADOW-052
title: "项目锁：同一项目的并发 shadow 进程互相提醒"
liveness: auto
status: accepted
tags: [cli, concurrency, safety]
---

## Problem

两个可写模式的 shadow 进程（TUI / run / rpc / serve）同时工作在同一个项目里时，双方都不知道对方存在：
一个进程正在编辑的文件可能被另一个进程的工具写回旧内容，会话记录也会交错。目前没有任何跨进程的
存在性声明。操作者要的是「启动时提醒」，不是「拒绝启动」——明知故犯的场景必须仍然可用。

本需求为跨 crate 特性，按 capability 归属分层拆分：锁的写入/存活探测/stale 清理与四个 CLI 入口
落 shadow-cli；`/meta` 的结构化投影落 shadow-server；浏览器横幅落 shadow-webui。

## Requirements

[REQ-SHADOW-052] 本需求为分组节点：项目锁的规范性条款 SHOULD 分别经 REQ-SHADOW-052-CLI、
REQ-SHADOW-052-SERVE、REQ-SHADOW-052-WEBUI 的验收场景裁定后视为此需求被满足。

## Child Requirements

- REQ-SHADOW-052-CLI
- REQ-SHADOW-052-SERVE
- REQ-SHADOW-052-WEBUI

## Dependencies

None.

## Source Trace

- bug.md（2026-11-06）：同一项目并行启动多个可写进程会冲突，要求启动时提醒且退出即释放
- specs/generated/shadow-cli.spec.md（Rule `cli-project-lock` / `cli-project-lock-headless` / `cli-project-lock-wiring`）

## Open Questions

None.
