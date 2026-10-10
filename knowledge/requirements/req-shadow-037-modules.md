---
kind: requirement
id: REQ-SHADOW-037-MODULES
title: "lua 受控 require 模块机制"
liveness: auto
status: accepted
tags: [functional, lua, sandbox]
---

## Problem

lua 工具面可用性再设计（REQ-SHADOW-037）按面拆分的模块机制面：装载根白名单移除了 package/require/
dofile/load 且装载只扫顶层 `*.lua`，复杂逻辑被迫堆在单个巨文件里。VM-per-script 的隔离价值（注册不
冲突、单脚本报错不连坐、全局表不污染）保留；本面以同 VM 受控 require 解决单个脚本内部的代码组织。
父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-037-MODULES] 沙箱 MUST 提供受控 `require(名字)`：点分名按段映射为脚本根下子目录路径
（`a.b` → `<脚本根>/a/b.lua`；单段名仅 `<脚本根>/a/init.lua` 形态），模块文件 MUST NOT 是脚本根的
顶层入口文件（顶层文件只作启动装载入口）。

[REQ-SHADOW-037-MODULES] 模块 MUST 在同一 VM 内执行（deadline hook、内存上限与协程守卫自动继承，
不得产生绕过沙箱钳位的执行路径）；模块返回值经 per-VM 模块缓存，同一 VM 内重复 require MUST NOT
重复执行模块顶层代码。

[REQ-SHADOW-037-MODULES] 模块查找失败 MUST 具名报错（含模块名与搜索根）；名字形状非法（空段、
连续点、`..` 成分、绝对路径、路径分隔符）MUST 具名拒绝。

[REQ-SHADOW-037-MODULES] `os`/`io`/`package` 全局 MUST 保持装载根缺席，`load`/`dofile`/`loadstring`
MUST 保持移除——require 是宿主实现的唯一代码装载面（对 shadow-227 既有「require 查得 nil」场景的
原地修订：require 在位为受控函数，非 C package 系统回归）。

[REQ-SHADOW-037-MODULES] 模块路径解析 MUST 与 `shadow.fs` 同一边界：候选路径逐项 canonicalize
界内复查，经 symlink 越出模块根的模块 MUST 具名拒绝（界内 link 照常装载）。

[REQ-SHADOW-037-MODULES] 失败装载 MUST NOT 驻留缓存（stand-in 回滚，后续 require 可重试，
同 stock Lua 的 package.loaded 时序）；名字形状错误的回显 MUST 过帽并消毒控制字符。

## Scenarios

Scenario: 模块加载并缓存
  Given 脚本根下 lib/util.lua 返回计数表
  When 脚本两次 require("lib.util")
  Then 拿到同一表且模块顶层代码只执行一次（执行计数为 1）

Scenario: 嵌套 require 链
  Given a 模块 require b、b 模块 require c
  When 脚本 require("x.a")
  Then 整链装载且各层返回值可用

Scenario: 缺失模块具名报错
  When require("lib.nope")
  Then 错误含模块名与脚本根路径

Scenario: 顶层入口文件拒载
  Given 脚本根顶层存在 entry.lua
  When require("entry")
  Then 具名拒绝（顶层文件只作启动装载入口）

Scenario: 名字形状非法具名拒绝
  When require("a..b")、require("../x") 或 require("/abs")
  Then 具名拒绝且不触碰文件系统

Scenario: 模块代码受 deadline 钳位
  Given 模块顶层含死循环
  When 脚本 require 该模块
  Then 在沙箱 deadline 内被 limit 击杀（同 VM hook 继承）

Scenario: symlink 越根模块拒载而界内 link 照常
  Given lib/leak.lua 指向模块根之外、lib/alias.lua 指向界内文件
  When require("lib.leak") 与 require("lib.alias")
  Then leak 具名拒绝（shadow.fs 对同路径同样拒绝）且 alias 正常装载

Scenario: 失败装载可重试
  Given 模块顶层装载期报错
  When 同一 VM 内再次 require
  Then 再次报同一错误（非 stand-in true）；模块修复后 require 成功

Scenario: 装载根白名单修订态
  When 脚本触 os / io / package 全局与 require 全局
  Then os / io / package 查得 nil 且 require 为受控函数（修订 227 既有钉定场景）

## Dependencies

- REQ-SHADOW-037

## Source Trace

- 父需求 REQ-SHADOW-037 分面拆分（2026-10-10，033/036 先例）
- crates/shadow-lua/src/sandbox.rs（装载根白名单与协程守卫安装面）
- specs/capabilities/shadow-lua.spec.md: module-require / load-root-whitelist（修订）
- crates/shadow-lua/README.md:37-43、114-117（文档面随迁）

## Open Questions

None.
