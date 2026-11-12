---
kind: requirement
id: REQ-SHADOW-056-CLI
title: "自定义系统基线 prompt：启动旗标与四模式穿线"
liveness: auto
status: accepted
tags: [prompt, cli]
---

## Problem

基线来源必须能在启动时指定，且在 interactive / run / rpc / serve 四个会话模式上一致生效。
但来源解析一旦分散到各入口，同一个会话就会出现两个真相：某个模式读旗标、另一个读配置，
操作者无从判断到底哪份文本在跑。另有两组开关互斥需要显式拒绝而不是静默取舍。

## Requirements

[REQ-SHADOW-056-CLI] MUST 提供 `--system-prompt`（内联文本）与 `--system-prompt-file`
（文件路径）两个旗标，二者互斥；同一次启动在顶层与子命令两处各给一个 MUST 是用法错误。

[REQ-SHADOW-056-CLI] 来源优先级 MUST 是：CLI 旗标 > `[prompt]` 配置段 > 内置基线；
MUST NOT 混用两份文本。

[REQ-SHADOW-056-CLI] `--minimal` 与自定义基线同时给出 MUST 是用法错误（退出码 2），
MUST NOT 静默忽略基线。

[REQ-SHADOW-056-CLI] 四个会话入口 MUST 通过同一处解析并冻结基线；基线的修复告警在交互面
MUST 进入 TUI 时间线（alternate screen 里 stderr 不可见）。

[REQ-SHADOW-056-CLI] 非会话子命令收到基线旗标 MUST 是用法错误（退出码 2）并点名该旗标；
MUST NOT 静默忽略——旗标排在子命令之前时 clap 把它收进顶层会话记录，只有分派拒绝面能报出它。

[REQ-SHADOW-056-CLI] 基线文件读取 MUST 有界且只接受普通文件：字符设备与 FIFO 的
`metadata().len()` 为 0，stat-then-read 的形状对它们不设界（FIFO 会挂住、`/dev/zero` 会涨到
分配失败）；读取本身 MUST 按上限截断，超限即报错而不是静默截成半份基线。

[REQ-SHADOW-056-CLI] `shadow config --init-prompt [PATH]` MUST 写出与模板资产逐字节相同的
文件，且 MUST NOT 覆盖已存在的文件。

## Scenarios

Scenario: 两个旗标互斥
  Given 一次同时给出 --system-prompt 与 --system-prompt-file 的启动
  When 解析
  Then 用法错误退出码 2，报错点名两个旗标

Scenario: 非会话子命令拒绝基线旗标
  Given 基线旗标写在 config / doctor / stats / gc / audit / mcp / vault / daemon 之前
  When 分派
  Then 用法错误退出码 2 并点名该旗标，会话模式仍然接受

Scenario: 基线文件读取有界
  Given 基线文件指向字符设备、FIFO 或超过上限的普通文件
  When 读取
  Then 非普通文件被拒，超限报错，读取按上限截断

Scenario: Minimal 与自定义基线互斥
  Given --minimal 与自定义基线同时给出
  When 启动
  Then 用法错误退出码 2，不运行任何会话

Scenario: 四模式共用同一解析与冻结
  Given interactive / run / rpc / serve 四个入口
  When 装配
  Then 四个入口都调用同一解析函数并把结果冻结进会话槽

Scenario: 交互面告警进时间线
  Given 一份缺 {{TOOLS}} 的基线在交互面启动
  When 装配
  Then 告警作为时间线警告出现

Scenario: config --init-prompt 写出模板
  Given 目标路径不存在，以及目标路径已存在一个文件
  When 执行 shadow config --init-prompt
  Then 前者写出与模板资产逐字节相同的文件，后者不覆盖并报错

## Dependencies

- REQ-SHADOW-056
- REQ-SHADOW-056-CORE
- REQ-SHADOW-056-CONFIG

## Source Trace

- specs/generated/shadow-cli.spec.md：Rule `cli-prompt-custom-baseline`

## Open Questions

None.
