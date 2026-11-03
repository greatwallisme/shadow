---
kind: requirement
id: REQ-SHADOW-047-CONFIG
title: "运行时观测与诊断 配置面"
liveness: auto
status: accepted
tags: [observability, config]
---

## Problem

REQ-SHADOW-047 的配置面：`[debug]` 段承载观测机制与调试发射的行为键。按 042 教训，新键
MUST 注册进六层合并的接受集，未知键硬失败，永不静默忽略。父需求保留条款与溯源，
本需求承载配置面验收场景。

> **2026-11-03 取代**：原 `[diagnostics]` 段（12 键、六值 `log_level`、`log_to_stderr`、
> `tui_footer`）已由 REQ-SHADOW-DEBUG 整体取代为一张 `[debug]` 表。旧段仍被**迁移**读取
> （键值一对一映射），两个退役键（`log_to_stderr` / `tui_footer`）报错并点名替代面。

## Requirements

[REQ-SHADOW-047-CONFIG] shadow-config MUST 接受 `[debug]` 段并校验类型：`enabled`（bool，默认 true）、`level`（字符串枚举 `off` / `silent` / `trace` / `verbose`，默认 `silent`）、`dir`（字符串，默认 `.shadow/debug`，相对项目根拼接、绝对路径原样）、`sample_interval_ms`（u64，默认 1000）、`stall_cpu_milli_pct`（u64，默认 50000）、`stall_secs`（u64，默认 10）、`cpu_sustained_secs`（u64，默认 30）、`rss_growth_mb_per_min`（u64，默认 50）、`loop_lag_ms`（u64，默认 500）、`incidents_keep`（u64，默认 20）、`metrics_keep_days`（u64，默认 7）、`ring_samples`（u64，默认 1800）、`ring_logs`（u64，默认 2048）、`capture_stacks`（bool，默认 true）。

[REQ-SHADOW-047-CONFIG] `[debug]` 段未知键 MUST 硬失败并点名键名与目录全集（042 目录册纪律）。除 `dir` 外该段键均为非安全键（不引 egress、不动凭据），项目层可设；`dir` MUST 是安全键（`SecurityKey::DebugDir`）——解析它会创建并 `0700` 目录、在其下追加事件日志，属写入与改权限原语，项目层不得指向项目之外的路径。

[REQ-SHADOW-047-CONFIG] 旧 `[diagnostics]` 段 MUST 被整体迁移读取：键值一对一映射，两个退役键（`log_to_stderr` / `tui_footer`）MUST 报错并点名替代面（`/debug` 面板、`.shadow/debug/` 文件面），迁移提示 MUST 每次会话提示一次。当 `[debug]` 与 `[diagnostics]` 同时存在时，MUST 先迁移旧表再由 `[debug]` 覆盖，且迁移提示仍须触发——直接返回 `[debug]` 会静默丢掉旧表独有的键。

[REQ-SHADOW-047-CONFIG] SAMPLE_CONFIG 与 shadow.toml.example MUST 含 `[debug]` 注释样例且保持字节镜像纪律；配置 schema 变更 MUST 在 shadow-contract 版本台账登记。

## Scenarios

Scenario: 默认全开且开销安全
  Given 无 `[debug]` 配置
  When 加载配置
  Then 十四键取默认值且 enabled=true、level=silent、dir=.shadow/debug

Scenario: 未知键硬失败
  Given `[debug]` 含目录外键名
  When 启动解析配置
  Then 启动失败并点名键名与目录全集

Scenario: 类型错误拒绝
  Given sample_interval_ms 为字符串值，或 level 为 `debug`（旧六值词汇）
  When 加载配置
  Then 报类型/词表校验错误并点名键

Scenario: 旧段迁移与双表共存
  Given 只有 `[diagnostics]` 段，或 `[diagnostics]` 与 `[debug]` 同时存在
  When 加载配置
  Then 旧表键值被迁移、`[debug]` 覆盖同名键、旧表独有键保留、迁移提示各触发一次

Scenario: 项目层不能改产物根
  Given 项目层 shadow.toml 设置 `[debug] dir`
  When 合并配置
  Then 该键被按安全键剥离并记录违规

Scenario: 样例镜像
  Given SAMPLE_CONFIG
  When 与 shadow.toml.example 对账
  Then 字节一致（既有镜像测试覆盖新段）

## Dependencies

- REQ-SHADOW-047
- REQ-SHADOW-DEBUG

## Source Trace

- REQ-SHADOW-047 分层拆分（2026-10-21 观测性战役）
- 2026-11-03 debug 面重建：`[diagnostics]` 并入 `[debug]`（REQ-SHADOW-DEBUG）
- specs/generated/shadow-config.spec.md

## Open Questions

None.
