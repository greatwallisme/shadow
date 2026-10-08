spec: task
name: "shadow-015-lua-runtime"
inherits: project
tags: [m2, lua, sandbox, done]
depends: [shadow-008-config-layer, shadow-006-tool-system]
estimate: 5d
satisfies: [REQ-SHADOW-012]
---
## 意图

实现 Lua 5.4 + mlua 沙箱化运行时：`shadow.*` 为唯一白名单入口，脚本可注册工具 / 命令 / hooks，
沙箱实例可按需重建以支持热加载。

## 已定决策

- 运行时：Lua 5.4 + `mlua`（沙箱化）
- 构建方式：mlua 使用 `vendored` 特性（内嵌 Lua 源码编译），不依赖开发机系统 Lua 开发库，保证三平台同一运行时
- 入口：脚本以 `shadow.*` 模块为主入口，注册工具 / 命令 / hooks
- 安全边界：`shadow.*` 是脚本访问系统的唯一白名单入口，脚本不可直呼任意系统 API / C API
  （2026-10-01 227 修订：Lua 自身库装载根同步白名单化
  `Lua::new_with(TABLE|STRING|MATH|COROUTINE|UTF8)`，os/io/package/require 全局缺席；
  mlua 的 `_G`/base 无条件装载，hide-list 保留为 print/dofile/load 的防御层）
- 沙箱资源限制：内存上限 / `timeout` / 嵌套深度
  （2026-10-01 227 修订：`timeout` 对协程路径不可逃逸——协程经 shadow 安装面逐线程装钩，
  类级不变量由 227 承载）
- 生命周期：沙箱实例可按需重建（热加载时）
<!-- lint-ack: decision-coverage — 沙箱重建语义由合约 019 配置热加载统一覆盖，本合约仅声明生命周期可重建 -->
- 插件来源可信度分级（项目级半可信、全局可信）

## 边界

### 允许修改
- crates/shadow-lua/**

### 禁止做
- 不向脚本暴露 `shadow.*` 之外的系统访问通道
- 不关闭沙箱资源限制
- 不把 Lua 运行时依赖注入 core

## 完成条件

### Rule: sandbox — 沙箱

场景: shadow.* 白名单入口（critical）
  标签: critical
  测试:
    过滤: test_shadow_dot_whitelist_entry
    层级: 单元
  假设 一个 `mlua` 沙箱实例，脚本仅通过 `shadow.fs` 等模块访问系统
  当 执行脚本
  那么 访问成功且未触碰白名单之外的 API

场景: 直呼系统 API 被拒
  测试:
    过滤: test_direct_syscall_rejected
    层级: 单元
  假设 脚本尝试直接调用 `os.execute` 或 C API
  当 执行
  那么 调用被拒绝且返回安全错误

场景: 资源超限中止
  测试:
    过滤: test_resource_limit_aborts
    层级: 单元
  假设 脚本超过内存上限或 `timeout`
  当 执行
  那么 沙箱中止且错误进入事件流

### Rule: extension-point — 扩展点

场景: 注册自定义工具
  测试:
    过滤: test_lua_registers_tool
    层级: 集成
  假设 脚本注册一个工具
  当 装载沙箱
  那么 工具进入 ToolRegistry 且可被调用

场景: vendored 运行时一致
  测试:
    过滤: test_vendored_runtime_consistent
    层级: 单元
  假设 三平台构建
  当 检查 Lua 运行时来源
  那么 均来自 `vendored` 内嵌源码而非系统 Lua 开发库

场景: 注册 hook
  测试:
    过滤: test_lua_registers_hook
    层级: 集成
  假设 脚本注册一个 hook
  当 触发对应事件
  那么 hook 与外部命令 hook 同序执行

场景: 插件来源分级
  测试:
    过滤: test_plugin_source_trust_tiering
    层级: 单元
  假设 项目级插件与全局插件同时装载
  当 进入沙箱
  那么 项目级仅白名单工具可用，全局插件可信

## 排除范围

- 跨平台 stdlib 模块实现（合约 016）
- skills / agents 解析（合约 017 / 018）
