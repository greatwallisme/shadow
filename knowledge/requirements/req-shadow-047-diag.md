---
kind: requirement
id: REQ-SHADOW-047-DIAG
title: "运行时观测与诊断 诊断核心面"
liveness: auto
status: accepted
tags: [observability, diag]
---

## Problem

REQ-SHADOW-047 的诊断核心面：进程资源采样、卡顿/自旋/内存增长检测、incident 尸检、
metrics 落盘、panic 捕获，集中在 shadow-diag crate（基础层，仅依赖 shadow-protocol）。
父需求保留条款与溯源，本需求承载诊断核心面验收场景；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-047-DIAG] shadow-diag MUST 提供进程资源采样器：Linux 读 /proc/self/{stat,status,fd} 与 /proc/self/task/* 全量（含每线程 utime/stime 差分归因与线程名）；macOS/Windows 经系统 API 提供进程级最小集（RSS/CPU 时间/线程数），字段缺失以 Option 降级。

[REQ-SHADOW-047-DIAG] shadow-diag MUST 提供事件循环 lag 探针（tokio interval 期望 vs 实际唤醒差）与有界环形缓冲（采样 ring、日志 ring），任何缓冲 MUST 有固定上界。

[REQ-SHADOW-047-DIAG] shadow-diag MUST 提供规则检测器：单核 CPU 超阈值持续 N 秒且心跳无进展判定 spin_suspected；RSS 增长斜率超阈值判定 memory_growth；loop lag 超阈值判定 loop_lag；空闲稳态 MUST NOT 产生误报。

[REQ-SHADOW-047-DIAG] shadow-diag MUST 在触发时写 incident bundle 至 `<HOME>/.shadow/diagnostics/incidents/<时间戳>-<原因>-<pid>/`：meta.json（版本/会话 id/触发理由/脱敏配置快照）、samples.jsonl（ring 尾部）、threads.txt（每线程归因表）、traces.log（日志 ring）；敏感信息 MUST 经 shadow-protocol redaction 单源脱敏；incident 目录数 MUST 有保留上界并先进先出清理。

[REQ-SHADOW-047-DIAG] shadow-diag MUST 以 shadow-protocol metrics_log schema 向 `<HOME>/.shadow/diagnostics/metrics/` 追加 JSONL：首行 header、其后每行一条样本；常规节流写、告警窗口逐样本写；单文件大小与文件数 MUST 有界轮转。

[REQ-SHADOW-047-DIAG] shadow-diag MUST 提供 panic hook：写 crash 文件（含地址级 backtrace）到 incidents 后链回原 hook，MUST NOT 破坏现有 Drop 终态恢复。

[REQ-SHADOW-047-DIAG] 诊断机制自身开销 MUST 可忽略：默认 1s 采样间隔下采样循环 CPU 贡献远低于单核 4% 预算，常驻内存增量 MUST 低于 1MB。

## Scenarios

Scenario: Linux 采样字段齐全
  Given Linux 平台运行中的进程
  When 执行一次采样
  Then 样本含 RSS/VMS/CPU 时间/线程数/fd 数，且含每线程归因（线程名+utime/stime）

Scenario: 非 Linux 平台降级
  Given macOS 或 Windows
  When 执行一次采样
  Then 进程级字段可用，平台不支持的字段为 None

Scenario: 环形缓冲上界
  Given 采样 ring 容量 3600（上界测例；运行默认 1800 = 30 分钟）
  When 连续写入 10000 条样本
  Then ring 只保留最近 3600 条且次序最旧在前

Scenario: 自旋检测触发
  Given 单核 CPU 持续超阈值且心跳计数停滞
  When 检测器评估
  Then 产出 spin_suspected 判定并附最热线程名

Scenario: 空闲无误报
  Given 空闲稳态会话样本序列
  When 检测器评估
  Then 无任何判定产出

Scenario: incident 目录布局与脱敏
  Given 一次触发的 incident
  When 检查产物目录
  Then 存在 meta.json/samples.jsonl/threads.txt/traces.log，meta.json 无敏感键明文

Scenario: metrics 落盘轮转有界
  Given metrics 写入器
  When 持续写入超过单文件上界
  Then 发生轮转且文件总数不超上界，所有行可被 schema 解析

Scenario: panic 写 crash 文件且链回原 hook
  Given 已安装 panic hook
  When 发生 panic（受控捕获）
  Then incidents 下出现含 backtrace 地址的 crash 文件且原默认 hook 仍被调用

Scenario: 采样自身开销达标
  Given Linux 平台
  When 连续执行 1000 次采样
  Then 总耗时低于预算线（采样不得成为热线程）

## Dependencies

- REQ-SHADOW-047

## Source Trace

- REQ-SHADOW-047 分层拆分（2026-10-21 观测性战役）
- specs/capabilities/shadow-diag.spec.md
- crates/shadow-cli/tests/profile/sampler.rs（233 测试解析器，提拔为生产代码的来源）

## Open Questions

None.
