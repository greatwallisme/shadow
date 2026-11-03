---
kind: requirement
id: REQ-SHADOW-047-CLI
title: "运行时观测与诊断 CLI 面"
liveness: auto
status: accepted
tags: [observability, cli]
---

## Problem

REQ-SHADOW-047 的 CLI 面：日志 subscriber 接线、进程级采样/检测器装配、SIGUSR2 手动
转储、`shadow stats` 查看器、`shadow doctor` incidents 节、可选 pprof 构建特性。
父需求保留条款与溯源，本需求承载 CLI 面验收场景。

> **2026-11-03 取代**：产物根从用户级 `~/.shadow/diagnostics/` 迁到项目级
> `<project>/.shadow/debug/`（REQ-SHADOW-DEBUG）；`SHADOW_LOG` 与 `log_to_stderr` 退役，
> 终端从来不是 tracing 汇；日志级别改由 `[debug] level` 单源推导。debug 行不再逐行打
> stderr（那会把 80 KB 请求体塞进操作者通道），headless 面只印一行指针。

## Requirements

[REQ-SHADOW-047-CLI] shadow-cli MUST 在 main 早期接线 tracing subscriber：日志写 `<project>/.shadow/debug/logs/` 滚动文件（按日轮转、有界保留），级别 MUST 由 `[debug] level` 单源推导（`silent` → `warn`、`trace` → `debug`、`verbose` → `trace`、`off` → 关闭）；interactive 模式 MUST NOT 向终端写日志，headless 面 MUST NOT 把日志行混进 stdout。

[REQ-SHADOW-047-CLI] shadow-cli MUST 在各模式（interactive/run/rpc/serve）装配进程级采样器与检测器单例；检测判定时 MUST 自动写 incident bundle。`[debug] level = "off"` MUST 同时停掉采样、metrics 与 incident 产物（该档位的词表承诺是「no sink, no files, no panels」），`[debug] enabled = false` 是独立的总开关。

[REQ-SHADOW-047-CLI] 调试发射面 MUST 只由一份 sink 驱动：同一进程内所有消费方（provider / tool context / loop / hook runner / session store）MUST 共享同一个构造好的 sink，不得每次取用都新建 `FileSink`（各自的描述符与轮转状态会互相改名覆盖）。`events.jsonl` MUST 有界轮转，且轮转 MUST 先改名再打开新文件——否则新句柄仍指向被改名走的 inode，活文件消失、下次轮转覆盖历史。

> **2026-10-21 运营决策取代**：本条原「MUST 向会话事件流发 `EventKind::ResourceAlert`」已撤销。
> 告警是 harness 自观测，不入会话：`AlertRecord` 只落调试事件日志、incident bundle 与宿主 TUI
> notice（`note_resource_alert`），故会话重放看不到告警。`EventKind::ResourceAlert` 仅作为旧会话
> 可读的 wire 变体保留，代码中已无任何构造点。取代场景（告警落盘 + TUI notice）由
> `specs/generated/shadow-debug.spec.md` 承载。

[REQ-SHADOW-047-CLI] shadow-cli MUST 在 Unix 安装 SIGUSR2 处理器：收到信号即写 incident bundle（原因 manual）；Windows MUST 编译通过且该机制降级为空操作。采样器未启动时（`enabled=false` 或产物根不可用）panic 捕获 MUST 仍然安装——崩溃取证不依赖采样器。

[REQ-SHADOW-047-CLI] shadow-cli MUST 提供 `shadow stats [--last N] [--session <id>] [--dir DIR]`：读 metrics JSONL 渲染资源摘要（RSS/CPU 均值与峰值、最热线程、告警计数）；无数据时给出可读空态，空态 MUST 点名本次实际读取的目录。`shadow doctor [--dir DIR]` MUST 增列最近 incidents（时间/原因/路径），其 `symbols` 子命令 MUST 接受 `--dir`。三个读面 MUST 按写入侧同一规则解析产物根（`shadow.toml` 所在项目根 + `[debug] dir`），显式 `--dir` 覆盖之。新 flag MUST 注册进 shadow-contract CLI 冻结面（快照 bump）。

[REQ-SHADOW-047-CLI] shadow-cli MAY 提供 build-time feature `profiling`（默认关、仅 Linux gnu）：启用且 SHADOW_PPROF=1 时 SIGUSR2 附加约 10 秒 CPU profile 火焰图至 incident；默认构建 MUST NOT 链入 pprof。

## Scenarios

Scenario: 日志文件创建与级别纪律
  Given `[debug] level = "trace"`，或默认档位（silent → warn）
  When 运行任意子命令
  Then 项目 `.shadow/debug/logs/` 下出现滚动文件且含 debug 级行；默认档位只有 warn 及以上

Scenario: interactive 不占屏
  Given interactive 模式
  When 默认配置运行
  Then 终端输出无日志行（仅写文件）

Scenario: SIGUSR2 触发 incident
  Given Unix 上一个运行中的 shadow 进程
  When 发送 SIGUSR2
  Then 项目 debug 根的 incidents 目录出现 manual 原因 bundle

Scenario: shadow stats 渲染摘要
  Given 存在 metrics JSONL 文件
  When 执行 `shadow stats`
  Then 输出 RSS/CPU 摘要与告警计数

Scenario: shadow stats 空态
  Given 无任何 metrics 文件
  When 执行 `shadow stats`
  Then 输出可读空态（点名实际读取的目录）且退出码 0

Scenario: 读面跟随配置根
  Given 项目配置 `[debug] dir = "var/dbg"` 且其中存在 metrics
  When 执行 `shadow stats`（不带 --dir）
  Then 读到该目录的数据，而不是 `<cwd>/.shadow/debug`

Scenario: doctor 列出 incidents
  Given incidents 目录有历史 bundle
  When 执行 `shadow doctor`
  Then 输出含最近 incidents 列表节

Scenario: profiling 默认不链入
  Given 默认特性构建
  When 检查二进制/构建图
  Then pprof 依赖不在其中

## Dependencies

- REQ-SHADOW-047
- REQ-SHADOW-DEBUG

## Source Trace

- REQ-SHADOW-047 分层拆分（2026-10-21 观测性战役）
- 2026-11-03 debug 面重建：项目级产物根、单 sink、读面跟随配置（REQ-SHADOW-DEBUG）
- specs/generated/shadow-cli.spec.md
- crates/shadow-tui/CLAUDE.md：tmux+stderr 调试法（本需求使其成为正式机制而非土法）

## Open Questions

None.
