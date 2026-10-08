spec: capability
name: "shadow-lua"
tags: [capability]
---

## 意图

Lua 沙箱运行时与 stdlib的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-015-lua-runtime -->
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

<!-- 来源: shadow-015-lua-runtime -->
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

<!-- 来源: shadow-016-lua-stdlib -->
### Rule: module-surface — 模块面

场景: 14 模块全部可用（critical）
  标签: critical
  测试:
    过滤: test_all_stdlib_modules_available
    层级: 集成
  假设 装载沙箱
  当 逐一加载 `shadow.*` 下 `shadow.fs` 至 `shadow.os` 共 14 个模块
  那么 全部加载成功且可调用

场景: shadow.fs 读写
  测试:
    过滤: test_shadow_fs_read_write
    层级: 集成
  假设 一个临时目录
  当 经 `shadow.fs` 写文件再读回
  那么 内容一致且清理临时目录

场景: shadow.http 无头调用形态（评审清偿）
  测试:
    过滤: test_http_headers_absent_accepted
    层级: 单元
  当 以省略可选 headers 参数的形态调用 `shadow.http` 的 `get` / `post` / `request`
  那么 按空 headers 执行而非具名拒绝（缺省与非 table 输入分流）

<!-- 来源: shadow-016-lua-stdlib -->
### Rule: cross-platform — 跨平台

场景: 同一脚本三平台一致
  测试:
    过滤: test_same_script_three_platforms
    层级: 集成
  假设 一个调用 `shadow.fs` 与 `shadow.path` 的脚本
  当 在 linux / macOS / windows 三平台执行同一测试集
  那么 结果一致

场景: 平台特定依赖缺席
  测试:
    过滤: test_no_platform_specific_dep
    层级: 单元
  假设 stdlib 公共 API
  当 检索平台特定命令或路径假设
  那么 不存在硬编码平台分支

<!-- 来源: shadow-016-lua-stdlib -->
### Rule: process-timeout — 进程与超时

场景: shadow.process 超时中止
  测试:
    过滤: test_shadow_process_timeout
    层级: 集成
  假设 一个超时的子进程调用
  当 经 `shadow.process` 执行
  那么 超时后中止且返回明确错误

场景: 零沙箱超水下脚本自带超时按原值生效
  测试:
    过滤: test_process_script_timeout_without_sandbox_deadline
    层级: 集成
  假设 沙箱以 sandbox_timeout=0（Deadline 不限时）构建
  当 脚本以有限正超时运行一个超时子进程
  那么 按脚本超时中止且不落入 sandbox_timeout 钳制算术（非 ~1ns 即时超时也非不限时挂死）
