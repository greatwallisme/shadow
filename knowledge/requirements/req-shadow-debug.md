---
kind: requirement
id: REQ-SHADOW-DEBUG
title: "调试发射面与进程自观测"
liveness: auto
status: accepted
tags: [observability, debug]
---

## Problem

两套机制描述同一件事，且都接不上：

1. **两份真相**。`[diagnostics]`（12 键、六值 `log_level`）与 `--debug` 的 trace 面
   （`DEBUG_CATEGORY_*` 七常量、无档位）各说一套；产物分落两处
   （`~/.shadow/diagnostics/` 与运行期 live-only 不落盘）。实测：键面重叠 9/12，
   且 `metrics_keep_days` 只在旧表里，合并时极易静默丢失。
2. **发射面接不上**。发射入口长在 `AgentLoop` 上且为 `pub(crate)`，于是 9 个 crate
   的插桩数为 0（lua / lsp / sandbox / memory / mcp / skills / hooks / ide / daemon）。
   新模块要发射只能改 `shadow-core`，依赖方向是反的。
3. **证据链断**。panic bundle 在发布产物（musl static + `strip = symbols`）上
   `crash.txt` 只有 `Backtrace []`，三个 sidecar 全 0 字节、`session_id` 为 null；
   旧 trace 从不落盘，屏幕一滚即失。
4. **人机工效错位**。debug 行进 TUI 时间线，单条请求摘要实测 80,936 字节、折成数千行，
   把对话与工具卡挤出 200 块预算。

本需求取代 `REQ-SHADOW-047-DIAG`（其验收场景整体迁入本需求的 capability 合约），
并吸收 `--debug` 的发射面。

## Requirements

[REQ-SHADOW-DEBUG] `shadow-debug` MUST 是调试发射机制的唯一定义点：一个 `DebugSink` trait、
一个 `DebugEvent` 类型、一个 `emit_if_armed` 调用形状、一个 `DebugReport` trait；其余 crate
MUST NOT 自建 sink 实现或 debug 事件类型。

[REQ-SHADOW-DEBUG] `shadow-debug` MUST NOT 依赖任何业务 crate（依赖方向只能是更底层）；
`shadow-protocol` MUST 只承载数据（通道/档位/字段/上限常数与 `EventKind::DebugTrace`），
MUST NOT 承载 trait、闭包或 sink 实现。

[REQ-SHADOW-DEBUG] 发射 MUST 为惰性：档位不发射 trace 时，报告的构造闭包 MUST NOT 执行。
实现方 MUST 用一个可观察副作用（构造计数）证明这一点，而不是只断言「没有产出」。

[REQ-SHADOW-DEBUG] 通道 MUST 是封闭枚举（九个成员：loop / provider / context / tools /
hooks / gating / store / resource / memory）。第三方代码（含 Lua 插件）MUST NOT 自定义通道名；
新增通道 MUST 加在枚举上并评审消费面。

[REQ-SHADOW-DEBUG] 运行期观测配置 MUST 只有一张表 `[debug]`。旧 `[diagnostics]` 段读到即整体
迁移并提示一次；其两个已退役键（`log_to_stderr` / `tui_footer`）MUST 报错并点名替代面。
键面 MUST 含 `metrics_keep_days`（旧表已有、合并时最容易丢的一项）。

[REQ-SHADOW-DEBUG] 一切调试产物 MUST 落在 `<project>/.shadow/debug/`（事件日志 / metrics /
incidents / logs），目录私有（unix `0700`）。项目目录不可写时 MUST NOT 落盘、MUST NOT 改写到
用户目录、MUST 只提示一次，且进程 MUST 继续运行。

[REQ-SHADOW-DEBUG] `shadow-debug` MUST 提供进程资源采样器（Linux `/proc` 全量含每线程归因；
macOS/Windows 降级为 `Option`）、有界环形缓冲、四条检测规则（spin_suspected / cpu_sustained /
memory_growth / loop_lag）、incident bundle、metrics JSONL、panic 捕获与离线符号化。

[REQ-SHADOW-DEBUG] panic 捕获 MUST 写 `module+0xoffset` 坐标而非 `{Backtrace:?}` 渲染
（后者只保留有符号名的帧，在 strip 产物上输出空栈），并 MUST 一并写 samples / threads /
日志环 / session_id；链回原 hook MUST NOT 破坏 Drop 终态恢复。

[REQ-SHADOW-DEBUG] 告警（`AlertRecord`）MUST 经同一个 sink 发射（实现 `DebugReport`），
与工具/回合等通道落在同一份事件日志里；MUST NOT 自建第二条落盘路径。

[REQ-SHADOW-DEBUG] 观测开销 MUST 维持：1 Hz 采样 35 µs/op、`PhaseMark::enter` 3 ns/op、
单核 ≤4%、RSS ≤60 MB；栈捕获 MUST 只在告警 episode 内发生（200 ms 硬超时），
符号化 MUST 只在 `shadow doctor symbols` 起子进程。

## Scenarios

Scenario: 惰性发射
  Given 档位为 silent 的 sink
  When 一个插桩点调用 emit_if_armed
  Then 报告构造闭包不执行（构造函数调用计数为 0），且不产生任何行

Scenario: 新模块接入不触碰三层
  Given 一个此前没有 debug 的 crate
  When 它定义 report 结构并从 ToolContext 取 sink 发射
  Then 只改该 crate 内部文件，shadow-core / shadow-protocol / shadow-debug 零改动

Scenario: 单配置表
  Given 配置里只有 [debug] 段
  When 解析
  Then 得到 14 键设置（含 metrics_keep_days），无第二套档位词汇

Scenario: 旧段迁移一次
  Given 配置里只有 [diagnostics] 段
  When 解析
  Then 键值映射进 [debug] 并产生一条迁移提示；退役键报错并点名替代面

Scenario: 只读项目目录
  Given 项目 `.shadow` 不可写
  When 装配调试
  Then 不创建任何文件、只提示一次、进程继续运行、面板与指针行写明 not writable

Scenario: 崩溃坐标可离线解析
  Given 一个带坐标崩溃包
  When 走 `shadow doctor symbols`
  Then 还原出函数名与行号，未解析帧计数可见

## Dependencies

- REQ-SHADOW-047

## Source Trace

- 用户任务（2026-10-21）：debug 机制不完善、无运行时性能监测，CPU 单核 100% 与内存上涨无法复现排查
- 用户任务（2026-11-03）：debug 开关太分散、应只留配置文件/TUI/webui；debug 与 diagnose 应合并；
  日志落项目目录；TUI 不输出 debug；插桩点不够
- 用户裁决（2026-11-03）：定义 debug 的代码全部撤销重来；独立 shadow-debug crate；通道封闭枚举
- doc/prd.md#section-13.3: 可观测性（--debug、结构化无敏感日志）
- doc/prd.md#section-12.6: 零遥测，一切观测产物纯本地
- doc/prd.md#section-13.1: 性能验收（观测开销不得侵蚀 ≤60MB）

## Open Questions

（无）
