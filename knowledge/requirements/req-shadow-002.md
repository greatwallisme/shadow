---
kind: requirement
id: REQ-SHADOW-002
title: "CLI 三模式"
liveness: auto
status: accepted
tags: [functional, cli]
---

## Problem

CLI 是 shadow 的门面。交互（TUI）/ 一次性（run --json）/ 程序化（rpc）三种模式必须共享
同一 agent 核心与事件模型，保证「CLI 为门面、SDK 与 Remote Control 同架构」的定位。

模式外壳面（run --json / rpc / resume）落 shadow-cli，共享核心面落 shadow-core。

## Requirements

[REQ-SHADOW-002] 本需求为分组节点：模式外壳与共享核心的规范性条款 SHOULD 分别经 REQ-SHADOW-002-CLI 与 REQ-SHADOW-002-CORE 的验收场景裁定后视为此需求被满足。

## Child Requirements

- REQ-SHADOW-002-CLI
- REQ-SHADOW-002-CORE

## Dependencies

- REQ-SHADOW-001

## Source Trace

- doc/prd.md#section-5.3: 运行模式表
- doc/prd.md#section-6.1: headless 模式
- doc/prd.md#section-11.1: SDK 双轨（B 轨基于 rpc）

## Open Questions

None.
