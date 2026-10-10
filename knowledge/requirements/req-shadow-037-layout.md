---
kind: requirement
id: REQ-SHADOW-037-LAYOUT
title: "lua 脚本模块化目录布局（每模块一目录一 VM）"
liveness: auto
status: accepted
tags: [functional, lua, sandbox, config]
---

## Problem

REQ-SHADOW-037 兑现后的装载布局仍是平铺式：`.shadow/lua/` 顶层散置 `*.lua`，所有脚本共享
`.shadow/lua` 作为 fs/require 根。用户评审定案（2026-10-10）：移除某个脚本模块前必须人工排查它与
其他脚本的文件/代码依赖（谁 require 谁、谁读谁的文件），增改删的管理成本随脚本数线性上涨。本面把
装载单位改为「一个模块一个子目录」：入口固定 `init.lua`，每模块一个独立 VM，fs/require 主根=模块
目录自身——跨模块依赖结构性不可能，删除目录即完整移除模块。

设计定夺（2026-10-10 用户三问批准）：入口形态=固定 `init.lua`；粒度=每模块一 VM 且根=模块目录；
旧平铺布局=硬切换+逐文件迁移警告（双闸实验通道无存量兼容承诺）。

## Requirements

[REQ-SHADOW-037-LAYOUT] 装载器 MUST 把 lua 根（项目 `.shadow/lua/` 与全局 `~/.shadow/lua/` 同规则）
的每个直接子目录视为一个模块：入口=该目录的 `init.lua`；每个模块一个独立 VM；该 VM 的主
`shadow.fs`/`shadow.glob`/require 根=模块目录自身，项目根与 `lua.fs_roots` 追加根照常附加其后
（REQ-SHADOW-037-FSROOTS 根序不变，仅主根收窄为模块目录）。

[REQ-SHADOW-037-LAYOUT] 装载器 MUST NOT 装载 lua 根顶层散置的 `*.lua`：每个这样的文件 MUST 产生
具名迁移警告（逐脚本诊断，不致命，指向新形态）；不含 `init.lua` 的直接子目录 MUST 具名跳过；
嵌套更深的子目录只是模块内部代码树，MUST NOT 被当作模块。

[REQ-SHADOW-037-LAYOUT] require 与文件访问 MUST 结构性限定在模块目录子树内：兄弟模块目录不在任何
根序列中，跨模块 require 与跨模块文件读写结构性不可能——删除模块目录即完整移除该模块（文件、VM
与其注册的全部工具随之消失，无需人工排查依赖）。

[REQ-SHADOW-037-LAYOUT] 双闸（`lua.enabled` + `experimental_lua`）、项目信任门控、两 tier 分级
（Project 安全模块 / Global 追加特权模块）与同名工具仲裁 MUST 全部不变；仲裁与覆盖报告 MUST 以
模块入口路径（`<mod>/init.lua`）具名。

[REQ-SHADOW-037-LAYOUT] 模块入口 `init.lua` MUST 结构性不可被 require（REQ-SHADOW-037-MODULES 的
单段名仅映射 `<root>/<seg>/init.lua`，不映射 `<root>/init.lua`；require 语义零改动）。

## Scenarios

Scenario: 子目录模块装载
  Given `.shadow/lua/alpha/init.lua` 经 register_tool 注册工具
  When 会话装载 lua 面
  Then 工具注册进 registry 且该 VM 的主 fs/require 根为 alpha 目录

Scenario: 顶层散置脚本迁移警告
  Given `.shadow/lua/legacy.lua` 存在
  When 会话装载 lua 面
  Then legacy.lua 不装载且出具名迁移警告（不致命）

Scenario: 无入口子目录具名跳过
  Given `.shadow/lua/beta/` 存在但无 init.lua
  When 会话装载 lua 面
  Then beta 不装载且出具名跳过诊断

Scenario: 跨模块结构性不可达
  Given alpha 与 beta 两模块目录
  When alpha 内 require beta 内模块路径或 fs 读 beta 内文件
  Then 一律具名拒绝（兄弟模块目录不在根序列）

Scenario: 删目录即删模块
  Given alpha 模块已注册工具
  When 移除 `.shadow/lua/alpha/` 目录后重启
  Then 其工具不再注册且无任何残留诊断

Scenario: 跨模块同名工具仲裁不变
  Given 两个模块注册同名工具
  When 会话装载
  Then 既有 tier 仲裁语义生效且报告以两个 init.lua 路径具名

Scenario: 全局目录同规则
  Given `~/.shadow/lua/gamma/init.lua` 存在
  When 会话装载 global tier
  Then gamma 按同一布局装载并获得 Global 特权模块

## Dependencies

- REQ-SHADOW-037
- REQ-SHADOW-037-MODULES（require 语义沿用）
- REQ-SHADOW-037-FSROOTS（多根根序沿用，主根收窄）

## Source Trace

- 父需求 REQ-SHADOW-037 分面拆分（2026-10-10，033/036 先例；本面为二次评审追加面）
- crates/shadow-lua/src/tool.rs:339-489（register_user_tools_ext / load_user_script 平铺扫描，改造点）
- crates/shadow-cli/src/run.rs:1884-1899（extra_roots 装配，主根改由装载器按模块目录构建）
- crates/shadow-lua/README.md:36-43、112-126（布局文档面随迁）
- specs/capabilities/shadow-lua.spec.md: module-layout（新增 Rule）
- 2026-10-10 立项（用户评审：平铺布局删除需排查依赖；三问定夺：init.lua 入口 / 每模块一 VM+根=模块目录 / 硬切换+迁移警告）

## Open Questions

None.
