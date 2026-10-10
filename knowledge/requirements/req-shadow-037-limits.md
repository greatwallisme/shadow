---
kind: requirement
id: REQ-SHADOW-037-LIMITS
title: "lua 资源限额默认值与可配置面"
liveness: auto
status: accepted
tags: [functional, lua, sandbox, config]
---

## Problem

lua 工具面可用性再设计（REQ-SHADOW-037）按面拆分的资源限额面：默认限额 32MB/5s 过苛且在 CLI 装配层
写死（`crates/shadow-cli/src/run.rs` 两处 `SandboxLimits::default()`），config 无配置入口；读帽
64MiB 与内存帽 32MB 自相矛盾。本面定案新默认值与配置形状，并把配置接线到两 tier 装载的每一 VM。
父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-037-LIMITS] lua 沙箱缺省资源限额 MUST 为内存 128 MiB、deadline 30 秒
（`SandboxLimits::default` 单源承载）。

[REQ-SHADOW-037-LIMITS] `lua.timeout_secs`（整数，1..=600）与 `lua.memory_mb`（整数，16..=1024）
MUST 可配置；缺省、类型错误与越界 MUST 分别按「取默认值」与「含键名的具名拒绝」处理，配置读取失败
MUST 使会话构建失败（与 `lua.enabled` 同语义）。

[REQ-SHADOW-037-LIMITS] 配置生效的限额 MUST 在 CLI 装配处应用于 Global 与 Project 两 tier 装载的
每一 VM（替换装配层写死的 `SandboxLimits::default()`）。

[REQ-SHADOW-037-LIMITS] 配置后的限额 MUST 继续同时钳 Lua hook deadline 与原生调用 wall-clock
（同一 `SandboxLimits` 单源，不得引入第二钳位常数）。

[REQ-SHADOW-037-LIMITS] shadow-config 的 `LuaSandboxSettings::default` 与 shadow-lua 的
`SandboxLimits::default` MUST 为同一值（跨 crate 一致性测试钉定，漂移即测试失败）——两 crate
不得互相依赖，但缺省值不得双源漂移。

## Scenarios

Scenario: 默认限额钉定
  When 以缺省配置构建沙箱
  Then `SandboxLimits::default` 为内存 128 MiB 且 deadline 30 秒

Scenario: 配置覆盖默认值
  Given shadow.toml 设置 lua.timeout_secs=120 与 lua.memory_mb=256
  When CLI 装配装载 lua 脚本
  Then Global 与 Project 两 tier 的每一 VM 以 120 秒与 256MB 构建

Scenario: 越界与类型错具名拒绝
  When lua.timeout_secs=0、lua.timeout_secs="x" 或 lua.memory_mb=2000
  Then 配置读取报含键名的错误且会话构建失败

Scenario: 配置内存帽实际击杀
  Given 配置 lua.memory_mb=16
  When 脚本分配超过 16MB
  Then 运行被 limit 击杀且 lua_run_report 的 error_kind 为 limit

Scenario: 两钳位面同源
  Given 配置 lua.timeout_secs=45
  When 脚本内原生阻塞调用超过 45 秒
  Then 按同一 45 秒 deadline 钳位（原生调用无独立超时常数）

Scenario: 双默认同源
  When 对比 LuaSandboxSettings::default 与 SandboxLimits::default 的换算值
  Then 内存与 deadline 完全一致（跨 crate 漂移被测试钉死）

## Dependencies

- REQ-SHADOW-037

## Source Trace

- 父需求 REQ-SHADOW-037 分面拆分（2026-10-10，033/036 先例）
- crates/shadow-lua/src/sandbox.rs:47-62（SandboxLimits 与 default）
- crates/shadow-cli/src/run.rs:1876-1965（wire_lua_into_registry_with_global_dir 装配面）
- crates/shadow-config/src/lib.rs:2603-2622（lua_enabled_from_config 错误风格先例）
- specs/capabilities/shadow-lua.spec.md: resource-limits-config

## Open Questions

None.
