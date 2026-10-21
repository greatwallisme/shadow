---
kind: requirement
id: REQ-SHADOW-047-PROTOCOL
title: "运行时观测与诊断 wire schema 单源面"
liveness: auto
status: accepted
tags: [observability, protocol]
---

## Problem

REQ-SHADOW-047 的 schema 单源面：metrics JSONL 文件家族的格式定义与会话内
ResourceAlert 事件，都必须以 shadow-protocol 为唯一定义点（任何组件不得自建事件
词汇表或 wire schema）。父需求保留条款与溯源，本需求承载 schema 面验收场景。

## Requirements

[REQ-SHADOW-047-PROTOCOL] shadow-protocol MUST 定义 metrics log 文件家族 schema：FORMAT_ID `shadow-metrics-log`、独立版本号（首版 1）、MetricsLogHeader（format/version/session_id/pid/started_at/shadow_version/platform）与 MetricsSampleRecord（ts/rss_bytes/vms_bytes/cpu_milli_pct/threads/fds/loop_lag_ms/hot_threads），serde roundtrip 稳定。

[REQ-SHADOW-047-PROTOCOL] shadow-protocol MUST 新增 EventKind::ResourceAlert：wire 名 `resource_alert`，告警种类枚举（spin_suspected/memory_growth/loop_lag）+ 量化字段；按 CacheBreakAlert 先例落盘持久化、非审计事件、persists_mid_turn=true；min_session_version/type_name 穷举 arm 同步，会话版本 bump 并在 shadow-contract 注册迁移 step；向低版本会话文件写入时该行 MUST 被省略而非写坏。

[REQ-SHADOW-047-PROTOCOL] 观测数据 MUST NOT 引入敏感信息：metrics 样本与 ResourceAlert 字段仅为数值与线程名枚举，不经过 redaction 亦不含敏感键；incident meta 的配置快照 MUST 复用 protocol redaction 单源。

## Scenarios

Scenario: metrics log header 与样本 roundtrip
  Given 构造的 MetricsLogHeader 与 MetricsSampleRecord
  When serde 序列化再反序列化
  Then 逐字段相等且 format 字段为 shadow-metrics-log

Scenario: resource_alert wire 纪律
  Given EventKind::ResourceAlert 实例
  When 序列化为事件行
  Then type 字段为 resource_alert，min_session_version 返回引入版本，persists_mid_turn 为 true，is_audit_event 为 false

Scenario: 低版本会话省略告警行
  Given 目标会话版本低于 ResourceAlert 引入版本
  When 投影写盘
  Then 该事件行被省略且其余行不受影响

## Dependencies

- REQ-SHADOW-047

## Source Trace

- REQ-SHADOW-047 分层拆分（2026-10-21 观测性战役）
- specs/capabilities/shadow-protocol.spec.md
- shadow-protocol CLAUDE.md：单源纪律与新增事件变体工序

## Open Questions

None.
