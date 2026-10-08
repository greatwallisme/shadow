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

<!-- 来源: shadow-077-m2-lua-plugin-trust-hardening -->
### Rule: env-whitelist — 半可信插件读不到敏感环境变量

场景: Project tier 读凭证环境变量被拒（critical）
  标签: critical
  测试:
    过滤: test_env_get_rejects_credential_vars
    层级: 单元
  假设 进程环境存在 `DEEPSEEK_API_KEY` / `SHADOW_TEST_TOKEN` 等敏感变量
  当 Project-tier 沙箱脚本调用 `shadow.env.get("DEEPSEEK_API_KEY")`
  那么 返回 `nil`（敏感词家族命中即拒，不泄漏值）

场景: 白名单内非敏感变量可读（正例）
  测试:
    过滤: test_env_get_allows_whitelisted_vars
    层级: 单元
  当 脚本调用 `shadow.env.get("PATH")`
  那么 返回该变量值（白名单内非敏感操作变量可读）

场景: 未列入白名单的非敏感变量返回 nil（负例，默认拒绝）
  测试:
    过滤: test_env_get_default_deny_unknown
    层级: 单元
  假设 进程环境存在变量 `SHADOW_UNLISTED_VAR`（不在白名单）
  当 脚本调用 `shadow.env.get("SHADOW_UNLISTED_VAR")`
  那么 返回 `nil`（默认拒绝，不暴露任意变量）

<!-- 来源: shadow-077-m2-lua-plugin-trust-hardening -->
### Rule: timeout-floor — 脚本超时不可逃逸为无界

场景: 负/零/NaN 超时回退沙箱上限而非无界（critical）
  标签: critical
  测试:
    过滤: test_run_with_timeout_negative_falls_back_to_sandbox
    层级: 单元
  假设 沙箱 `SandboxLimits::timeout` 为有限值（如 5s）
  当 脚本调用 `shadow.process.run_with_timeout("sleep 30", -1)`
  那么 调用在沙箱超时内被 kill 并返回超时错误（不无限挂起，约 5s 内返回）

场景: 溢出大值不 panic（负例，1e300 封死）
  测试:
    过滤: test_run_with_timeout_huge_value_no_panic
    层级: 单元
  当 脚本调用 `shadow.process.run_with_timeout("true", 1e300)`
  那么 不 panic，超时被钳到沙箱上限，命令正常完成或超时

场景: 正常有限超时语义不变（正例不回归）
  测试:
    过滤: test_shadow_process_timeout
    层级: 单元
  当 脚本以合法超时运行超时命令
  那么 仍按给定超时 kill（既有 `test_shadow_process_timeout` 语义不回归）

<!-- 来源: shadow-077-m2-lua-plugin-trust-hardening -->
### Rule: tool-collision-guard — 扩展工具不得替换内建

场景: Lua 注册同名内建工具被跳过（critical）
  标签: critical
  测试:
    过滤: test_lua_tool_collision_does_not_overwrite_builtin
    层级: 集成
  假设 注册表已含内建 `read`/`bash` 工具
  当 Lua 脚本 `shadow.register_tool("bash", ...)` 并经 `register_lua_tools` 注册
  那么 内建 `bash` 保持原实现，Lua 同名工具被跳过且记入跳过集合

场景: 非冲突 Lua 工具正常注册（正例）
  测试:
    过滤: test_lua_registers_tool
    层级: 集成
  当 Lua 脚本注册一个不与内建同名的工具
  那么 正常注册可调用（既有 `test_lua_registers_tool` 不回归）

场景: MCP 冲突守卫经单源仍生效（负例不回归）
  测试:
    过滤: test_collision_does_not_overwrite_builtin
    层级: 集成
  当 MCP server 广告 `read` 工具
  那么 内建不被替换（迁入守卫单源后行为不变）

场景: 结构守卫——扩展工具注册必经守卫面
  测试:
    过滤: test_extension_registration_uses_guard
    层级: 单元
  当 静态扫描 `register_lua_tools` 与 `register_mcp_tools` 的实现
  那么 二者均经由 `register_extension` 冲突守卫 API 注册，无对 `register` 的直插调用

场景: 沙箱白名单入口与 14 模块集不增删（负例）
  测试:
    过滤: test_plugin_source_trust_tiering
    层级: 单元
  当 既有 tier 门控用例运行
  那么 `test_plugin_source_trust_tiering` 通过（`process` 特权模块仍 Global-tier 独占，
  stdlib 14 模块集不增删，白名单入口唯一不回归）
