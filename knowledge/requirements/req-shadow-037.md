---
kind: requirement
id: REQ-SHADOW-037
title: "lua 工具面可用性再设计"
liveness: auto
status: accepted
tags: [functional, lua, sandbox]
---

## Problem

lua 工具面三项设计在真实复杂任务下不可用（2026-10-10 用户评审定案，代码核实全部属实）：
一、资源限额硬编码且过苛——`SandboxLimits::default()`（32MB 内存 / 5 秒 deadline）在 CLI 装配两处写死，
config 无入口；且与 `shadow.fs.read_file` 的 64MiB 单次读帽自相矛盾（读进来的内容作为 Lua 字符串装不进
32MB VM）；对照 bash 工具 30s+ 的调用预算，同一模型面前的两种工具预算差 6 倍以上。
二、装载根无任何模块机制（package/require/dofile/load 全缺席）且只扫顶层 `*.lua`，复杂逻辑被迫堆在
单个巨文件里。
三、`shadow.fs`/`shadow.glob` 访问根=脚本所在目录且拒绝 `..`，项目脚本（位于 `<项目>/.shadow/lua/`）
读不到任何项目源码——「工具处理项目代码」这一主用例不成立；而 Global 层 `shadow.process` 可执行任意
子进程，文件面比进程面严，边界失焦。

设计校准：沙箱防的是失控与逃逸，不是把工具饿死。deadline/memory 击杀机制、逐组件 symlink 走查、
`SHADOW_TRUST_PROJECT` 信任门、特权模块分级全部保留；放宽的只有数值（可配置）、文件根作用域、与
受控模块装载面。VM-per-script 保留（注册不冲突/错误域隔离/全局表不污染三价值成立），代码组织以
同 VM 受控 require 解决。

分层说明：限额可配置面、模块机制面、文件访问根面与模块化目录布局面分别经 REQ-SHADOW-037-LIMITS、
REQ-SHADOW-037-MODULES、REQ-SHADOW-037-FSROOTS 与 REQ-SHADOW-037-LAYOUT 的验收场景裁定。

## Requirements

[REQ-SHADOW-037] 本需求为分组节点：限额可配置面、模块机制面与文件访问根面的规范性条款 SHOULD 分别经
REQ-SHADOW-037-LIMITS、REQ-SHADOW-037-MODULES 与 REQ-SHADOW-037-FSROOTS 的验收场景裁定后视为此需求
被满足。

## Child Requirements

- REQ-SHADOW-037-LIMITS
- REQ-SHADOW-037-MODULES
- REQ-SHADOW-037-FSROOTS
- REQ-SHADOW-037-LAYOUT

## Dependencies

- REQ-SHADOW-012-LUA
- REQ-SHADOW-032

## Source Trace

- crates/shadow-lua/src/sandbox.rs:55-62（`SandboxLimits::default` 现值 32MB/5s）
- crates/shadow-cli/src/run.rs:1943、run.rs:1952（装配写死 default，config 接不进来）
- crates/shadow-lua/stdlib/fs.rs:16（64MiB 读帽与 32MB 内存帽自相矛盾）、fs.rs:161-177（单根 resolve）
- crates/shadow-lua/README.md:37-43、112-126（三批评的文档面）
- specs/capabilities/shadow-lua.spec.md: resource-limits-config / module-require / fs-roots / load-root-whitelist（修订）
- 2026-10-10 立项（用户三批评 + 四问定夺：限额 30s/128MB 可配置；受控 require 脚本根搜索；两 tier 根=[脚本目录,项目根] 可追加；三项一批）
- 2026-10-10 二次评审追加 LAYOUT 面（平铺布局删除需人工排查依赖；三问定夺：init.lua 入口 / 每模块一 VM+根=模块目录 / 硬切换+迁移警告）

## Open Questions

None.
