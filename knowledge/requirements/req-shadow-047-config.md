---
kind: requirement
id: REQ-SHADOW-047-CONFIG
title: "运行时观测与诊断 配置面"
liveness: auto
status: accepted
tags: [observability, config]
---

## Problem

REQ-SHADOW-047 的配置面：[diagnostics] 段承载观测机制的行为键。按 042 教训，新键
MUST 注册进六层合并的接受集，未知键硬失败，永不静默忽略。父需求保留条款与溯源，
本需求承载配置面验收场景。

## Requirements

[REQ-SHADOW-047-CONFIG] shadow-config MUST 接受 [diagnostics] 段并校验类型：enabled（bool，默认 true）、sample_interval_ms（u64，默认 1000）、log_level（字符串枚举 off/error/warn/info/debug/trace，默认 warn）、log_to_stderr（bool，默认 false）、tui_footer（bool，默认 false：窄屏下资源段会让 footer 折成两行并在首样本到达时重排版面，故 opt-in；/status 随时可看读数）、stall_cpu_milli_pct（u64，默认 50000）、stall_secs（u64，默认 10）、rss_growth_mb_per_min（u64，默认 50）、loop_lag_ms（u64，默认 500）、incidents_keep（u64，默认 20）、metrics_keep_days（u64，默认 7）。

[REQ-SHADOW-047-CONFIG] [diagnostics] 段未知键 MUST 硬失败并点名键名与目录全集（042 目录册纪律）；该段键均为非安全键（不引 egress、不动凭据），项目层可设。

[REQ-SHADOW-047-CONFIG] SAMPLE_CONFIG 与 shadow.toml.example MUST 含 [diagnostics] 注释样例且保持字节镜像纪律；配置 schema 变更 MUST 在 shadow-contract 版本台账登记。

## Scenarios

Scenario: 默认全开且开销安全
  Given 无 [diagnostics] 配置
  When 加载配置
  Then 各键取默认值且 enabled=true、log_level=warn

Scenario: 未知键硬失败
  Given [diagnostics] 含目录外键名
  When 启动解析配置
  Then 启动失败并点名键名与目录全集

Scenario: 类型错误拒绝
  Given sample_interval_ms 为字符串值
  When 加载配置
  Then 报类型校验错误并点名键

Scenario: 样例镜像
  Given SAMPLE_CONFIG
  When 与 shadow.toml.example 对账
  Then 字节一致（既有镜像测试覆盖新段）

## Dependencies

- REQ-SHADOW-047

## Source Trace

- REQ-SHADOW-047 分层拆分（2026-10-21 观测性战役）
- specs/capabilities/shadow-config.spec.md

## Open Questions

None.
