---
kind: requirement
id: REQ-SHADOW-047
title: "运行时观测与诊断"
liveness: auto
status: accepted
tags: [observability]
---

## Problem

shadow 缺乏运行时自观测：tracing 仅有 facade 无 subscriber（日志黑洞），进程内零资源测量
（CPU/内存盲区，单核 100%、RSS 上涨类问题无法复现定位），无 panic/卡顿尸检机制。用户报告
运行时反复出现单核 CPU 100% 与内存持续上涨，因无机制而无法准确复现与排查。

本需求为跨 crate 特性，按 capability 归属分层拆分：诊断核心（采样/检测/尸检）与调试发射面落
shadow-debug（2026-11-03 由 shadow-diag 更名并合入发射机制），wire schema 单源落
shadow-protocol，配置段落 shadow-config，CLI 暴露面落 shadow-cli，TUI 读数落 shadow-tui，
远程端点落 shadow-server。

## Requirements

[REQ-SHADOW-047] 本需求为分组节点：运行时观测与诊断的规范性条款 SHOULD 分别经 REQ-SHADOW-DEBUG、REQ-SHADOW-047-PROTOCOL、REQ-SHADOW-047-CONFIG、REQ-SHADOW-047-CLI、REQ-SHADOW-047-TUI、REQ-SHADOW-047-SERVE 的验收场景裁定后视为此需求被满足。

## Child Requirements

- REQ-SHADOW-DEBUG
- REQ-SHADOW-047-PROTOCOL
- REQ-SHADOW-047-CONFIG
- REQ-SHADOW-047-CLI
- REQ-SHADOW-047-TUI
- REQ-SHADOW-047-SERVE

## Dependencies

- REQ-SHADOW-018

## Source Trace

- 用户任务（2026-10-21）：debug 机制不完善、无运行时性能监测，CPU 单核 100% 与内存上涨无法复现排查
- doc/prd.md#section-13.3: 可观测性（/status、--debug、结构化无敏感日志）
- doc/prd.md#section-12.6: 遥测与隐私（零遥测默认；一切观测产物纯本地）
- doc/prd.md#section-13.1: 性能验收（机制自身开销不得侵蚀 ≤60MB / <20ms 预算）

## Open Questions

None.
