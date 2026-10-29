spec: capability
name: "shadow-lua"
tags: [capability]
satisfies: [REQ-SHADOW-012-LUA, REQ-SHADOW-032, REQ-SHADOW-037-LIMITS, REQ-SHADOW-037-MODULES, REQ-SHADOW-037-FSROOTS, REQ-SHADOW-037-LAYOUT, REQ-SHADOW-040-LUA, REQ-SHADOW-043-LUA]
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

场景: shadow.fs.stat 报出元数据（2026-10-24 新增）
  测试:
    过滤: test_fs_stat_reports_mtime_and_size
    层级: 单元
  假设 访问根内有 5 字节文件
  当 调用 `shadow.fs.stat`
  那么 返回 `kind=file`、`size=5`、`mtime` 为 epoch 秒（含小数）、`mtime_ns` 为亚秒部分

场景: shadow.fs.stat 识别目录
  测试:
    过滤: test_fs_stat_reports_dir_kind
    层级: 单元
  假设 访问根内有子目录
  当 调用 `shadow.fs.stat`
  那么 `kind=dir`

场景: shadow.fs.stat 与读面同边界（无存在性 oracle）
  测试:
    过滤: test_fs_stat_rejects_out_of_root_paths
    层级: 单元
  假设 目标为 `..` 穿越路径或根内不存在的名字
  当 调用 `shadow.fs.stat`
  那么 前者返回含 `escapes the sandbox root` 的错误、后者返回 not-found 错误，
    都不是 nil

场景: shadow.hashing.sha256 命中标准向量
  测试:
    过滤: test_hashing_sha256_matches_known_vector
    层级: 单元
  当 对字符串 `abc` 调用 `shadow.hashing.sha256`
  那么 结果为 `ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad`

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

<!-- 来源: shadow-227-lua-sandbox-deadline-class-contract -->
### Rule: deadline-inescapable — deadline 对一切 Lua 执行路径不可逃逸

场景: 协程死循环被 deadline 击杀（critical）
  标签: critical
  测试:
    过滤: test_coroutine_infinite_loop_killed_by_deadline
    层级: 单元
  假设 沙箱 timeout 配置为 200ms
  当 脚本执行 `coroutine.wrap(function() while true do end end)()`
  那么 调用在 5s 内返回 Limit 超时错误（不再永久挂死、不再占死 VM Mutex）

场景: 协程内 pcall 吞噬超时仍被击杀
  测试:
    过滤: test_coroutine_pcall_timeout_swallow_escalated
    层级: 单元
  当 协程体内以 pcall 包裹死循环试图吞掉超时错误
  那么 escalation 升级 per-instruction 后超时错误仍逃出（077 语义逐线程复刻）

场景: 嵌套协程死循环被击杀
  测试:
    过滤: test_nested_coroutine_deadline
    层级: 单元
  当 协程再 resume 子协程死循环
  那么 仍在 deadline 内被杀（hook 覆盖链不因嵌套断裂）

场景: 第二线程 pcall 循环不再逃逸 deadline（评审清偿）
  测试:
    过滤: test_pcall_loop_on_second_thread_still_killed
    层级: 单元
  当 协程先观测到 deadline 并升级后，主线程以 pcall 循环反复捕获 count-hook 超时错误
  那么 主线程在自身下一次 hook 触发时也升级 per-instruction 并被击杀（升级逐线程各自发生，
    调用限 5s 内返回 Limit）

场景: wrap 错误对象保真（评审清偿）
  测试:
    过滤: test_shadowed_wrap_preserves_error_object
    层级: 单元
  当 协程体内 `error({code=42})` 且调用方以 pcall 捕获
  那么 捕获值仍是原 table（`.code == 42`，非 tostring 摊平串）

场景: 协程 shadow 不改 wrap 语义
  测试:
    过滤: test_shadowed_coroutine_wrap_semantics
    层级: 单元
  当 shadow 后的 `coroutine.wrap` 正常 yield、返回与出错
  那么 值透传与错误浮出语义与原生一致（shadow 只加 hook 不改行为）

场景: 结构守卫——协程 shadow 必装 per-thread hook
  测试:
    过滤: test_coroutine_shadow_installs_thread_hooks_structural
    层级: 单元
  当 静态扫描 sandbox.rs 的协程安装面
  那么 `coroutine.create`/`coroutine.wrap` shadow 路径均含 `Thread::set_hook`
    （whitespace-flattened needle）

<!-- 来源: shadow-227-lua-sandbox-deadline-class-contract -->
### Rule: load-root-whitelist — Lua 自身库白名单装载根

场景: io/os/package 从装载根不可达而 require 为受控面（critical）
  标签: critical
  测试:
    过滤: test_load_root_whitelist_excludes_io_os_package
    层级: 单元
  当 脚本触 `os` / `io` / `package` 全局与 `require` 全局
  那么 `os` / `io` / `package` 查得 nil（装载根缺席，非事后摘除）且 `require` 为宿主受控函数
    （2026-10-10 REQ-SHADOW-037-MODULES 修订：require 在位但只从脚本根受控装载，非 C package 系统）

场景: 白名单六库与 14 模块集不回归
  测试:
    过滤: test_load_root_whitelist_keeps_safe_globals
    层级: 单元
  当 检查 `Lua::new_with` 白名单六库的全局面与 shadow.* 14 模块
  那么 全部在位（`test_plugin_source_trust_tiering` 同跑不回归）

场景: 直呼系统 API 仍拒
  测试:
    过滤: test_direct_syscall_rejected
    层级: 单元
  当 脚本执行 `os.execute("echo hi")` 或 `io.open("x", "w")`
  那么 调用被拒（015 场景语义演进：错误形态为全局缺席，修订注入 015）

<!-- 来源: shadow-227-lua-sandbox-deadline-class-contract -->
### Rule: blocking-discipline — 脚本执行不钉死 async worker

场景: 结构守卫——LuaTool::run 必经 spawn_blocking
  测试:
    过滤: test_lua_tool_run_uses_spawn_blocking_structural
    层级: 单元
  当 静态扫描 tool.rs 的 run 实现
  那么 json 转换 + call + 渲染整体在 `spawn_blocking` 闭包内（whitespace-flattened needle）

场景: 长脚本工具不迟滞并发派发
  测试:
    过滤: test_long_script_tool_does_not_stall_concurrent_dispatch
    层级: 集成
  假设 一个长脚本工具与一个内建工具并发派发
  当 长脚本占住自身 VM 至 sandbox timeout
  那么 内建工具在其预算内先完成（async worker 未被钉死）

场景: 运行期 terminal 输出 per-run drain 且字节帽
  测试:
    过滤: test_runtime_terminal_output_drained_and_capped
    层级: 单元
  当 工具运行中脚本 `shadow.terminal.write` 超帽文本
  那么 报告携带帽内截断文本，缓冲不再无限累积

<!-- 来源: shadow-227-lua-sandbox-deadline-class-contract -->
### Rule: host-exposure — RunReport 经 wire v27 落宿主

场景: Lua 工具运行后 LuaRunReport 事件落会话（critical）
  标签: critical
  测试:
    过滤: test_lua_run_report_event_lands_in_session
    层级: 集成
  当 一个 Lua 工具成功运行
  那么 会话事件流出 `LuaRunReport`（墙钟 / CPU / 内存字段非零，terminal 文本在帽内）

场景: 异常 run 携带分类错误
  测试:
    过滤: test_lua_run_report_error_face
    层级: 集成
  当 脚本运行超时
  那么 事件错误字段带 Limit 分类（非裸错误串）

场景: 非 Lua 工具零事件且槽位不串线
  测试:
    过滤: test_non_lua_tools_emit_no_report
    层级: 集成
  当 内建工具在 Lua 工具之后运行
  那么 无 LuaRunReport 事件（报告槽每调用先排空，不误挂前一调用）

场景: 失败运行同样出报告且不串线（评审清偿）
  测试:
    过滤: test_failing_lua_tool_emits_run_report
    层级: 单元
  当 脚本工具先 `shadow.terminal.write` 再抛错，随后同沙箱另一工具成功运行
  那么 失败调用报告槽携带 `ok=false`/`error_kind`/帽内 terminal 文本，成功调用只携带自身
    报告（失败路径排水，历史累积不归到后继成功运行）

场景: 报告错误消息字节帽（评审清偿）
  测试:
    过滤: test_lua_report_error_message_capped
    层级: 单元
  当 脚本以超长错误串失败
  那么 报告 `error` 在帽内截断（与 terminal 帽同形，wire 面无无界字符串）

场景: 墙钟采样先于 watchdog join（评审清偿）
  测试:
    过滤: test_wall_sampled_before_watchdog_join_structural
    层级: 单元
  当 静态扫描 sandbox.rs 的 run 收尾面
  那么 ended 取点先于 `finish_run` 且 `finish_run` 不再调 `started.elapsed()`（join 等待不入墙钟）

场景: 子代理来源报告持久化（评审清偿）
  测试:
    过滤: test_lua_run_report_persists_from_child_origin
    层级: 单元
  当 `persists_mid_turn` 收到带子代理 origin 的 `LuaRunReport`
  那么 返回 true（225 FileChangeNotice 同形；audit-in 承诺全场景兑现）

场景: mac CPU FFI 布局字段齐全（评审清偿）
  测试:
    过滤: test_mach_thread_basic_info_layout_structural
    层级: 单元
  当 静态扫描 sandbox.rs 的 macos cfg 臂
  那么 `ThreadBasicInfo` 含 `run_state` 与 `suspend_count` 字段（count 与
    THREAD_BASIC_INFO_COUNT 对齐，防 KERN_INVALID_ARGUMENT 恒败致 CPU 面静默缺席）

场景: per-thread CPU time 平台采样非零
  测试:
    过滤: test_thread_cpu_time_sampling
    层级: 单元
  当 在执行线程采样 CPU time 两次并夹一段真实计算
  那么 差值非零（linux/macos/windows 各自 cfg 臂编译执行）

场景: wire v27 迁移步与探针
  测试:
    过滤: test_wire_v27_migration_and_probe
    层级: 单元
  当 `CURRENT_SESSION_VERSION` 升 27 且 `SESSION_VERSION_LUA_RUN_REPORT` 注册
  那么 迁移步注册、future 探针 28、计数钉三族同步（225 v26 同款仪式）

场景: TUI 渲染报告事件
  测试:
    过滤: test_tui_renders_lua_run_report
    层级: 单元
  当 LuaRunReport 事件到达渲染层
  那么 以 dim 行渲染（FileChangeNotice 通知行同族；失败臂只出 `error_kind` 分类，
    错误原文与 terminal 文本不渲染）

场景: rollout redact 臂清洗脚本面
  测试:
    过滤: test_redact_lua_run_report_sanitizes
    层级: 单元
  当 redact_event 处理带凭证形标记的 LuaRunReport
  那么 错误体与 terminal 文本被清洗、数值面原样（穷尽臂纪律）

场景: 审计 summary 臂只载代价形状
  测试:
    过滤: test_audit_projects_lua_run_report
    层级: 单元
  当 审计投影处理 LuaRunReport
  那么 summary 载 ok/wall/cpu/mem 形状且 terminal 文本不入 summary

场景: 无报告臂同样排水 terminal
  测试:
    过滤: test_take_run_report_none_drains_terminal
    层级: 单元
  假设 一次 run 只写 terminal 未产出报告（排水先于报告取走）或报告已被取走
  当 再次调用 `take_run_report`
  那么 返回 None 且 terminal 缓冲已清空（残留不串入后续报告）

<!-- 来源: shadow-227-lua-sandbox-deadline-class-contract -->
### Rule: hardening-batch — P4 清偿

场景: SandboxError::Path 变体退役
  测试:
    过滤: test_sandbox_error_path_variant_absent
    层级: 单元
  当 全仓扫描 `SandboxError::Path`
  那么 零定义零引用（死变体删除）

场景: watchdog 原子序收敛 Relaxed
  测试:
    过滤: test_watchdog_ordering_relaxed
    层级: 单元
  当 静态扫描 sandbox.rs 的 watchdog 面
  那么 deadline/cancel 旗标 store/load 均 `Relaxed`（正确性由 join happens-before 承载）

场景: LUA_VERSION 与 _VERSION 同源
  测试:
    过滤: test_vendored_runtime_consistent
    层级: 单元
  当 vendored 运行时一致性测试运行
  那么 `_VERSION` 断言拼 `LUA_VERSION` 常量（单一手写点）

场景: http headers 整数键具名拒绝
  测试:
    过滤: test_http_headers_integer_key_rejected
    层级: 单元
  当 `header_pairs` 收到整数键 headers 表
  那么 具名拒绝（mlua 表遍历，string→string 语义收紧）

场景: shadow.json 往返键型限界钉定
  测试:
    过滤: test_json_roundtrip_integer_key_shape
    层级: 单元
  当 `shadow.json` encode 整数键表
  那么 整数键被具名拒绝且 `"10"` 键解码为字符串键（serde 管道限界文档+测试钉定）

<!-- 来源: REQ-SHADOW-037-LIMITS -->
### Rule: resource-limits-config — 限额默认值与可配置面

场景: 默认限额钉定（critical）
  标签: critical
  测试:
    过滤: test_default_limits_thirty_seconds_128_mib
    层级: 单元
  当 以缺省配置构建 `SandboxLimits::default`
  那么 内存上限为 128 MiB 且 deadline 为 30 秒

场景: 配置覆盖默认值
  测试:
    过滤: test_lua_sandbox_settings_defaults_and_overrides
    层级: 单元
  Given shadow.toml 设置 `lua.timeout_secs=120` 与 `lua.memory_mb=256`
  当 配置读取与转换执行
  Then 两 tier 装配收到的 `SandboxLimits` 为 120 秒与 256MB（装配层不再写死 default）

场景: 越界与类型错具名拒绝
  测试:
    过滤: test_lua_sandbox_settings_range_and_type_errors_named
    层级: 单元
  当 `lua.timeout_secs=0`、`lua.timeout_secs="x"` 或 `lua.memory_mb=2000`
  Then 配置读取报含键名的错误（缺省形态取默认值不报错）

场景: 配置内存帽实际击杀
  测试:
    过滤: test_configured_memory_limit_enforces_kill
    层级: 单元
  Given 沙箱以配置换算的 16MB 内存上限构建
  当 脚本分配超过 16MB
  Then 运行被 limit 击杀且错误分类为 limit

场景: 两钳位面同源
  测试:
    过滤: test_native_call_deadline_uses_configured_timeout
    层级: 单元
  Given 沙箱以配置换算的有限 timeout 构建
  When 脚本内原生阻塞调用超过该 timeout
  Then 按同一 deadline 钳位（原生调用无独立超时常数）

场景: 双默认同源（评审清偿）
  测试:
    过滤: test_lua_settings_default_matches_runtime_default
    层级: 单元
  When 对比 LuaSandboxSettings::default 与 SandboxLimits::default 的换算值
  Then 内存与 deadline 完全一致（跨 crate 漂移被测试钉死）

<!-- 来源: REQ-SHADOW-037-MODULES -->
### Rule: module-require — 受控 require 模块机制

场景: 模块加载并缓存（critical）
  标签: critical
  测试:
    过滤: test_require_loads_and_caches_module
    层级: 单元
  Given 脚本根下 lib/util.lua 返回计数表
  当 脚本两次 `require("lib.util")`
  Then 拿到同一表且模块顶层代码只执行一次

场景: 嵌套 require 链
  测试:
    过滤: test_require_nested_module_chain
    层级: 单元
  Given a 模块 require b、b 模块 require c
  当 脚本 `require("x.a")`
  Then 整链装载且各层返回值可用

场景: 缺失模块具名报错
  测试:
    过滤: test_require_missing_module_error_names_search_root
    层级: 单元
  当 `require("lib.nope")`
  Then 错误含模块名与脚本根路径

场景: 顶层入口文件拒载
  测试:
    过滤: test_require_rejects_top_level_entry_file
    层级: 单元
  Given 脚本根顶层存在 entry.lua
  当 `require("entry")`
  Then 具名拒绝（顶层文件只作启动装载入口）

场景: 名字形状非法具名拒绝
  测试:
    过滤: test_require_rejects_malformed_names
    层级: 单元
  当 `require("a..b")`、`require("../x")` 或 `require("/abs")`
  Then 具名拒绝且不触碰文件系统

场景: 模块代码受 deadline 钳位
  测试:
    过滤: test_require_module_deadline_inherited
    层级: 单元
  Given 模块顶层含死循环
  当 脚本 require 该模块
  Then 在沙箱 deadline 内被 limit 击杀（同 VM hook 继承）

场景: symlink 越根模块拒载而界内 link 照常（评审清偿）
  测试:
    过滤: test_require_symlink_escape_rejected
    层级: 单元
  Given lib/leak.lua 指向模块根之外、lib/alias.lua 指向界内文件
  当 require("lib.leak") 与 require("lib.alias")
  Then leak 具名拒绝（shadow.fs 对同路径同样拒绝）且 alias 正常装载

场景: 失败装载可重试（评审清偿）
  测试:
    过滤: test_require_failed_load_is_retryable
    层级: 单元
  Given 模块顶层装载期报错
  When 同一 VM 内再次 require，随后修复模块再 require
  Then 失败臂每次报模块自身错误（非 stand-in true），修复臂成功装载

场景: 非法名字回显过帽消毒（评审清偿）
  测试:
    过滤: test_require_invalid_name_error_capped
    层级: 单元
  When require 收到超长或含控制字符的名字
  Then 具名拒绝且回显过帽、控制字符消毒（原始字节不进错误面）

<!-- 来源: REQ-SHADOW-037-FSROOTS -->
### Rule: fs-roots — shadow.fs/shadow.glob 多根访问面

场景: 跨根读项目文件（critical）
  标签: critical
  测试:
    过滤: test_fs_reads_resolve_across_roots
    层级: 单元
  Given 根序列=[脚本目录, 项目根] 且项目根存在文件
  当 脚本 `shadow.fs.read_file` 相对项目根路径
  Then 读到项目根下该文件内容

场景: 已有项目文件就地写
  测试:
    过滤: test_fs_write_existing_file_in_place_across_roots
    层级: 单元
  Given 项目根存在已名文件
  当 脚本 `shadow.fs.write_file` 该相对路径
  Then 原位置文件被更新（不在脚本目录产生副本）

场景: 全新路径落主根
  测试:
    过滤: test_fs_write_new_file_lands_primary_root
    层级: 单元
  当 脚本 `shadow.fs.write_file` 全新相对路径
  Then 文件落在脚本目录（主根）而非项目根

场景: 新文件写在已存在的父目录下（2026-10-28）
  测试:
    过滤: test_fs_write_new_file_lands_in_existing_parent_directory
    层级: 单元
  Given 项目根下存在 `.planning/probe/` 目录
  当 脚本 `shadow.fs.write_file(".planning/probe/task_plan.md", 内容)`
  Then 文件写在项目根下的该父目录内，脚本目录不产生 `.planning/`

场景: 父目录不存在时不隐式创建（2026-10-28）
  测试:
    过滤: test_fs_write_missing_parent_still_fails_without_creating_it
    层级: 单元
  当 脚本 `shadow.fs.write_file("no-such-parent/leaf.txt", 内容)`
  Then 写面不创建父目录，路径仍按主根解析并失败（创建父目录是 mkdir 的职责）

场景: mkdir 多级创建锚定项目根（2026-10-28）
  标签: critical
  测试:
    过滤: test_fs_mkdir_creates_multiple_levels_under_the_project_root
    层级: 单元
  Given 根序列=[脚本目录, 项目根] 且路径任何成分都不存在
  当 脚本 `shadow.fs.mkdir(".planning/2026-10-28-probe")`
  Then 两级目录均建在项目根下，脚本目录不被触碰

场景: mkdir 幂等且拒绝非目录目标（2026-10-28）
  测试:
    过滤: test_fs_mkdir_is_idempotent_and_rejects_a_file_target
    层级: 单元
  Given 项目根下已存在目录 exists 与文件 a-file
  当 脚本分别 `shadow.fs.mkdir("exists")` 与 `shadow.fs.mkdir("a-file")`
  Then 前者成功且后者具名报错「not a directory」

场景: mkdir 逃逸形状仍拒（2026-10-28）
  测试:
    过滤: test_fs_mkdir_rejects_escape_shapes
    层级: 单元
  当 脚本 `shadow.fs.mkdir("../escape")` 或 `shadow.fs.mkdir("/tmp/...")`
  Then 具名拒绝（形状校验未因创建面放宽）

场景: mkdir 不创建受保护目录（2026-10-28）
  测试:
    过滤: test_fs_mkdir_denies_protected_directories
    层级: 单元
  当 脚本 `shadow.fs.mkdir(".git/hooks")` 或 `shadow.fs.mkdir(".shadow/sessions")`
  Then 分别以 git-execution-surface / evidence-store 具名拒绝，目录未被创建

场景: mkdir 经界外符号链接的祖先被拒（2026-10-28）
  测试:
    过滤: test_fs_mkdir_refuses_through_a_symlinked_ancestor_out_of_bounds
    层级: 单元
  Given 项目根内 link 指向两根之外的目录
  当 脚本 `shadow.fs.mkdir("leak/deeper/still")`
  Then 具名拒绝且界外未创建任何目录

场景: mkdir 中途被拒时回滚已建级（2026-10-28）
  测试:
    过滤: test_fs_mkdir_rolls_back_levels_created_before_a_refusal
    层级: 单元
  当 脚本 `shadow.fs.mkdir(".planning/probe/.git/hooks")`
  Then 受保护成分被拒，且先前已建的 `.planning` 级被回滚移除

场景: mkdir 逐级复验形状守卫（2026-10-28）
  测试:
    过滤: test_structural_native_faces_carry_deadline
    层级: 结构
  Given `stdlib/fs.rs` 源码
  当 检查 `mkdir_entry` 的层级循环
  Then 每级 create 之后 MUST 有 canonicalize 复验，且该复验在循环内（竞态无确定性黑盒触发，故钉结构）

场景: 写面拒绝 git 执行面（2026-10-28）
  标签: critical
  测试:
    过滤: test_fs_write_denies_git_execution_surface
    层级: 单元
  Given 项目根下存在 `.git/config` 与 `.git/hooks/`
  当 脚本 `shadow.fs.write_file` 写入 `.git/config` 或 `.git/hooks/pre-commit`
  Then 以 git-execution-surface 具名拒绝，且 `my.git/config` 一类同名子串仍可写

场景: 写面拒绝凭据与取证存储（2026-10-28）
  标签: critical
  测试:
    过滤: test_fs_write_denies_credential_and_evidence_stores
    层级: 单元
  当 脚本 `shadow.fs.write_file` 写入 `.shadow/vault.enc`、`.shadow.local/shadow.toml`、
     `.shadow/sessions/<id>.jsonl` 或 `.shadow/audit/<id>.jsonl`
  Then 分别以 credential-store / evidence-store 具名拒绝

场景: 敏感路径判定大小写不敏感（2026-10-28）
  测试:
    过滤: test_fs_write_denylist_is_case_insensitive
    层级: 单元
  Given 项目根下存在 `.GIT/hooks/`
  当 脚本 `shadow.fs.write_file(".GIT/hooks/pre-commit", 内容)`
  Then 以 git-execution-surface 具名拒绝（NTFS 大小写不敏感语义）

场景: 敏感路径判定不可经符号链接洗白（2026-10-28）
  测试:
    过滤: test_fs_write_denylist_cannot_be_laundered_through_a_symlink
    层级: 单元
  Given 项目根内 `g` 链接指向同根的 `.git` 目录
  当 脚本 `shadow.fs.write_file("g/config", 内容)`
  Then 以 git-execution-surface 具名拒绝（判定在 canonicalize 之后）

场景: symlink 逐根走查
  测试:
    过滤: test_fs_symlink_escape_rejected_across_roots
    层级: 单元
  Given 脚本目录内 link 指向两根之外文件、项目根内另有正常文件
  当 经 link 读外部文件与直接读项目根文件
  Then link 读取被拒且项目根文件读取成功

场景: glob 跨根展开
  测试:
    过滤: test_glob_expands_across_roots
    层级: 单元
  Given 脚本目录与项目根各含匹配文件
  当 `shadow.glob.expand` 展开模式
  Then 两根下匹配结果均在列（根相对路径形态，跨根同名合并去重）

场景: 逃逸形状仍拒（负例不回归）
  测试:
    过滤: test_fs_escape_shapes_still_rejected_multiroot
    层级: 单元
  当 read_file("../x")、read_file("/etc/passwd") 或盘符前缀路径
  Then 具名拒绝（既有语义不回归）

场景: fs_roots 不存在条目启动即拒（评审清偿）
  测试:
    过滤: test_lua_fs_roots_paths_anchor_and_reject
    层级: 单元
  当 fs_roots 条目解析为不存在的路径
  Then 具名错误（含键名与解析路径），会话构建失败（不静默跳过）

场景: 全根不可读具名报错（评审清偿）
  测试:
    过滤: test_fs_and_glob_name_unreadable_roots
    层级: 单元
  Given 根序列全部不可读（目录被移除）
  当 read_file 与 glob.expand
  Then 均出具名「根不可读」错误（非 not-found、非静默空结果）

<!-- 来源: REQ-SHADOW-037-LAYOUT -->
### Rule: module-layout — 装载布局=每模块一目录一 VM

场景: 子目录模块装载（critical）
  标签: critical
  测试:
    过滤: test_module_layout_loads_subdir_init
    层级: 单元
  Given `.shadow/lua/alpha/init.lua` 经 register_tool 注册工具
  当 装载器扫描 lua 根
  Then 工具注册进 registry 且该 VM 主根=alpha 目录（模块内相对路径 fs 读通）

场景: 顶层散置脚本迁移警告
  测试:
    过滤: test_module_layout_top_level_lua_warns_and_skips
    层级: 单元
  Given lua 根顶层散置 `legacy.lua`
  当 装载器扫描 lua 根
  Then legacy.lua 不装载且出具名迁移警告（逐脚本诊断，不致命）

场景: 无入口子目录具名跳过
  测试:
    过滤: test_module_layout_dir_without_init_skips_named
    层级: 单元
  Given 子目录 beta/ 存在但无 init.lua
  当 装载器扫描 lua 根
  Then beta 不装载且出具名跳过诊断

场景: 跨模块结构性不可达
  测试:
    过滤: test_module_layout_cross_module_unreachable
    层级: 单元
  Given alpha 与 beta 两模块目录
  当 alpha 内 require beta 内模块路径或 fs 读 beta 内文件
  Then 一律具名拒绝（兄弟模块目录不在根序列）

场景: 删目录即删模块
  测试:
    过滤: test_module_layout_removed_dir_leaves_no_trace
    层级: 单元
  Given alpha 模块已注册工具
  When 移除 alpha/ 目录后重新装载
  Then 其工具不再注册且无残留诊断

场景: 跨模块同名工具仲裁不变
  测试:
    过滤: test_module_layout_same_tool_name_arbitration_names_both_entries
    层级: 单元
  Given 两个模块注册同名工具
  When 装载器依次装载
  Then 既有 tier 仲裁语义生效且报告以两个 init.lua 路径具名

场景: 全局目录同规则
  测试:
    过滤: test_module_layout_global_dir_same_rules
    层级: 单元
  Given 全局 lua 根下 gamma/init.lua 存在
  当 global tier 装载
  Then gamma 按同一布局装载并获得 Global 特权模块

<!-- 来源: REQ-SHADOW-040-LUA -->
### Rule: lua-vault-module — lua 插件 vault 模块与不透明 secret

场景: get 返回不透明对象且 tostring 只显引用名
  测试:
    过滤: test_lua_vault_get_opaque_tostring_reference_only
    层级: 单元
    包: shadow-lua
  假设 注入解析器含条目 user/k 且脚本执行 vault.get("vault://user/k")
  当 对返回对象 tostring 并 print
  Then 输出仅含引用名、值字节零出现（输出：print 面可断言）

场景: 拼接与比较拒绝泄漏
  测试:
    过滤: test_lua_vault_concat_compare_rejected
    层级: 单元
    包: shadow-lua
  假设 脚本对 secret 对象执行 `..` 拼接与 `==` 比较
  当 执行
  Then 拼接结果只含引用名、比较不成立且值零出现（输出：两操作面可断言）

场景: http header sink 使用点出值
  测试:
    过滤: test_lua_vault_http_header_sink_resolves
    层级: 单元
    包: shadow-lua
  假设 脚本把 secret 对象传给 http 请求 header
  当 出站构造
  Then header 持解析值且该值不出现在脚本可见输出（输出：出站面持值、脚本面零值）

场景: 未知名与非法名分类错误
  测试:
    过滤: test_lua_vault_unknown_and_invalid_names_rejected
    层级: 单元
    包: shadow-lua
  假设 脚本分别以未知名与缺 scope 的裸名调用 vault.get
  当 执行
  Then 两调用均得含名字的分类错误且不产出对象（输出：错误消息可区分两类）

<!-- 来源: REQ-SHADOW-043-LUA（Lua 命令/hook 注册载荷与宿主适配器面） -->
### Rule: extension-payload-consumption — 扩展注册载荷消费

场景: loader 产出命令载荷
  测试:
    过滤: test_user_tools_load_surfaces_command_bindings
    层级: 集成
  假设 脚本经 `shadow.register_command` 注册一条命令
  当 loader 装载该目录
  Then 结果含该命令载荷且名字一致、可调用（输出：载荷名集合）

场景: loader 产出 hook 载荷
  测试:
    过滤: test_user_tools_load_surfaces_hook_bindings
    层级: 集成
  假设 脚本经 `shadow.register_hook` 注册一条 hook
  当 loader 装载该目录
  Then 结果含该 hook 载荷且事件名一致（输出：载荷事件名集合）

场景: 仓库自带的示例插件给每条 hook 命名
  测试:
    过滤: test_shipped_examples_name_every_hook
    层级: 守卫
  假设 `examples/` 下的每个子目录都是操作者照抄的来源
  当 遍历该目录的每个示例，统计各自 `shadow.register_hook` 的调用与带名字的收尾
  Then 每个示例的数量都相等（未命名的示例会教出无法区分同事件多 hook 的形态；
    planning 与全局安装的 code-quality 都挂在 `post_tool_use` 上，正是名字要解决的
    撞车）。遍历而非固定两文件：固定清单会让新示例带着未命名 hook 入库而守卫仍然
    通过——守卫钉的是「每个示例都命名」这条性质，不是某两个文件；示例目录缺
    `init.lua` 同样判失败，不静默跳过

场景: hook 可带可选名字，供操作者界面区分同模块多条 hook
  测试:
    过滤: test_lua_register_hook_accepts_an_optional_name
    层级: 单元
  假设 脚本在同一事件上注册两条 hook，其中一条传第三个参数 `"second-hook"`
  当 装载该模块
  Then 第一条的 `name` 为 None、第二条逐字记录为 `second-hook`（同一事件上的多条
    hook 否则在任何操作者面上都无法区分）

场景: 诊断收窄为未消费通道
  测试:
    过滤: test_stored_registration_warning_narrowed_to_unconsumed
    层级: 单元
  假设 脚本同时注册命令与 hook 且宿主仅消费命令通道
  当 产诊断
  Then 警告仅点名 hook 通道、不再声称命令被忽略（输出：警告行文本）

场景: 适配器字符串返回投影
  测试:
    过滤: test_lua_hook_callable_returns_text_shape
    层级: 单元
  假设 Lua 函数返回字符串
  当 适配器调用
  Then 结果为退出码 0 且 stdout 即该文本（输出：退出码与 stdout）

场景: 适配器 block 表投影
  测试:
    过滤: test_lua_hook_callable_block_table
    层级: 单元
  假设 Lua 函数返回 `decision = "block"` 的表
  当 适配器调用
  Then 结果为退出码 2 且 stdout 为该表 JSON（输出：退出码与 stdout）

场景: 适配器脚本错误投影为失败
  测试:
    过滤: test_lua_hook_callable_error_fails
    层级: 单元
  假设 Lua 函数抛错
  当 适配器调用
  Then 结果为失败且消息含错误事实（输出：失败消息）

场景: 字符串返回的 lua hook 具备注入面资格
  测试:
    过滤: test_lua_hook_string_return_is_a_prompt_face_injector
    层级: 单元
  假设 脚本 `register_hook("user_prompt_submit", …)` 且返回字符串
  当 装载该模块并从 binding 构建 spec 与适配器
  Then spec 的 command kind 为 `lua`（注入门的匹配标签）且适配器调用得
    退出码 0 + 该文本作 stdout（输出：kind 标签、退出码与 stdout）

场景: 决策表返回的 lua hook 不具注入面资格
  测试:
    过滤: test_lua_hook_block_table_is_not_a_prompt_face_injector
    层级: 单元
  假设 Lua 函数返回 `decision = "block"` 的表
  当 适配器调用
  Then 退出码非 0（注入门只认 exit 0 的 run，故不注入）（输出：退出码）

<!-- 来源: REQ-SHADOW-043-LUA（planning 示例插件：CC planning-with-files 的 lua 移植，2026-10-24） -->
### Rule: planning-example — planning 插件的注入与计划维护

场景: 插件装载面齐全
  测试:
    过滤: test_planning_plugin_loads_clean
    层级: 集成
  假设 把 `examples/planning/` 装进 lua 根并带一个项目根
  当 loader 装载该目录
  Then 零诊断，且注册出 `user_prompt_submit` / `post_tool_use` / `stop` 三条 hook
    与 `plan` 命令（输出：hook 事件集与命令名）

场景: 回合起始注入计划视图
  测试:
    过滤: test_planning_injects_plan_on_prompt_face
    层级: 集成
  假设 项目有 `.planning/<日期-slug>/task_plan.md` 且 `.active_plan` 指向它
  当 `user_prompt_submit` 触发
  Then 输出含定界包裹的计划视图（Goal / Next Step / Current Phase / 阶段计数 /
    首个 in_progress 阶段），且不整段转储原文（输出：注入正文）

场景: 视图未变则不重复注入（缓存纪律）
  测试:
    过滤: test_planning_view_suppression_skips_unchanged_plan
    层级: 集成
  假设 连续两次触发 `user_prompt_submit` 且计划文件未变
  当 第二次触发
  Then 输出为空（不注入），保持 provider 前缀稳定（输出：注入正文字节）

场景: 稳态注入携带三份文件的写入时机
  测试:
    过滤: test_planning_steady_state_injection_asks_for_findings_to_be_written
    层级: 集成
  假设 三份计划文件都已存在（无缺失文件，故 SETUP 块不出现），且是新会话首回合
  当 `user_prompt_submit` 触发
  Then 注入体为 task_plan.md / findings.md / progress.md 各给出一条**写**指令及
    其时序（`after each phase` / `after ANY discovery` / `throughout the session`），
    且该措辞由 `templates.CONTRACT` 单源派生
  论证: 2026-10-29 现场缺陷——尾句此前只把 findings.md 放在「读」的位置，已建齐
    三份文件的会话再也收不到「要往里写」的规程，两份计划因此把 findings.md 留成
    与模板逐字节相同的空骨架（890 字节）

场景: 写入时机文案单源化
  测试:
    过滤: test_planning_timing_line_matches_the_contract_table
    层级: 集成
  假设 `lib/templates` 被装载
  当 调用 `templates.timing_line()`
  Then 返回值逐字等于由 `templates.CONTRACT` 三行派生的时机句（每条都带动词、顺序
    与表格一致）；调用点自行改写措辞会使该场景变红

场景: 计划变更后重新注入
  测试:
    过滤: test_planning_changed_plan_reinjects
    层级: 集成
  假设 首次注入后把一个阶段状态改为 complete
  当 `user_prompt_submit` 再次触发
  Then 重新注入且携带更新后的阶段计数（输出：注入正文）

场景: .active_plan 指针优先于字典序最新
  测试:
    过滤: test_planning_active_plan_pointer_wins
    层级: 集成
  假设 存在两个计划目录，且 `.active_plan` 指向字典序较小的那个
  当 解析执行
  Then 选中指针指向的计划而非字典序最新（输出：selected_by 与目录名）

场景: 无指针时选中字典序最新计划
  测试:
    过滤: test_planning_newest_plan_by_name_when_no_pointer
    层级: 集成
  假设 存在两个日期命名的计划目录且无 `.active_plan`
  当 解析执行
  Then 选中字典序最大的那个（日期序等价 mtime 序）（输出：selected_by 与目录名）

场景: 无计划时下发建库规程而非静默
  测试:
    过滤: test_planning_no_plan_injects_setup_not_a_fabricated_view
    层级: 集成
  假设 项目无任何计划文件
  当 `user_prompt_submit` 触发
  Then 输出 SETUP NEEDED 块（含建库规程、`### Phase` 与 `**Status:**` 解析契约、三份骨架），
    且绝不伪造 ACTIVE PLAN 视图；同一会话第二次触发不再重复（指纹抑制）

场景: 缺失的伴随文件逐个上报
  测试:
    过滤: test_planning_missing_companion_files_are_reported_but_absent_ones_only
    层级: 集成
  假设 存在 `task_plan.md` 与 `progress.md`、缺 `findings.md`
  当 `user_prompt_submit` 触发
  Then 正常注入计划视图外加上 SETUP 块，且只附缺失文件的骨架（已存在的文件不重复给骨架）

场景: plan_init 建出可解析且不覆盖的文件
  测试:
    过滤: test_planning_plan_init_creates_parseable_files_without_overwriting
    层级: 集成
  假设 项目无计划目录
  当 调用 `plan_init` 工具（slug 合法）
  Then 目录与三份文件被创建、`.active_plan` 指向该 slug、生成的 task_plan.md 解析出
    5 阶段（1 in_progress / 4 pending）；再次调用保留已有文件不动

场景: plan_init 拒绝不可用 slug
  测试:
    过滤: test_planning_plan_init_rejects_an_unusable_slug
    层级: 集成
  当 以 `../escape`、`a/b`、`.hidden` 调用 `plan_init`
  Then 逐个具名「not usable」拒绝（slug 不得携带路径穿越与分隔符）

场景: 注入列出其它计划以便判断复用还是新建
  标签: critical
  测试:
    过滤: test_planning_injection_lists_other_plans_so_reuse_vs_new_is_decidable
    层级: 集成
  假设 项目内有两个计划目录，`.active_plan` 指向其一
  当 `user_prompt_submit` 触发
  Then 注入体含 `plans under .planning/ (2)` 清单，逐条给出 slug 与阶段计数，
    active 那行标 `<- active`，并声明判据是 Goal 而非完成数

场景: 清单字节跨回合稳定（不读 mtime）
  测试:
    过滤: test_planning_inventory_is_byte_stable_across_turns
    层级: 集成
  假设 计划内容不变、仅文件 mtime 变化
  当 `user_prompt_submit` 再次触发
  Then 不重新注入（指纹只由内容派生；带时间的清单会逐回合切断前缀缓存）

场景: 单计划时省略清单
  测试:
    过滤: test_planning_inventory_is_omitted_for_a_single_plan
    层级: 集成
  假设 项目内只有一个计划目录
  当 `user_prompt_submit` 触发
  Then 注入正常计划视图但不含清单块（单计划无信息量，不花这些字节）

场景: plan_init 不抢占未完成计划的指针（critical）
  标签: critical
  测试:
    过滤: test_planning_plan_init_refuses_to_steal_the_pointer_from_an_open_plan
    层级: 集成
  假设 `.active_plan` 指向一个仍有 pending 阶段的计划
  当 以新 slug 调用 `plan_init`（未传 `switch`）
  Then 具名拒绝并说明当前计划与剩余项，文件照建但指针不动；传 `switch=true` 才移动并报告旧属主

场景: plan_init 在已完成计划上正常切换
  测试:
    过滤: test_planning_plan_init_switches_from_a_finished_plan_without_friction
    层级: 集成
  假设 `.active_plan` 指向的计划所有阶段均已 complete
  当 以新 slug 调用 `plan_init`
  Then 不拒绝，指针切到新计划（已完成的计划不是锁）

场景: plan_init 对当前 slug 幂等
  测试:
    过滤: test_planning_plan_init_is_idempotent_on_the_active_slug
    层级: 集成
  假设 `.active_plan` 已指向该 slug
  当 以同一 slug 调用 `plan_init`
  Then 保留已有文件、不报切换、指针不变

场景: 状态按会话落在项目内且不写安装目录
  测试:
    过滤: test_planning_state_never_lands_in_the_install_directory_or_a_shared_file
    层级: 集成
  假设 同一项目内两个会话各自触发注入
  当 解析插件状态文件
  Then 每个会话一份 `.shadow/pwf-state/<session>.json`，模块安装目录内无任何状态文件

场景: 状态跨进程存活
  测试:
    过滤: test_planning_state_survives_a_process_restart
    层级: 集成
  假设 同一项目与 session_id，插件被重新装载（等价于进程重启）
  当 `user_prompt_submit` 再次触发
  Then 视图抑制仍生效（状态未随进程消失而丢失）

场景: 项目根旧式布局仍可读
  测试:
    过滤: test_planning_legacy_root_plan_is_read
    层级: 集成
  假设 项目根直接有 `task_plan.md`（无 `.planning/`）
  当 `user_prompt_submit` 触发
  Then 以 `scope=root` / `selected_by=legacy_root` 注入（输出：注入头字段）

场景: progress 时间戳归一
  测试:
    过滤: test_planning_progress_timestamps_are_normalized
    层级: 集成
  假设 `progress.md` 含带毫秒与时区偏移的 ISO 时间戳
  当 注入体组装
  Then 时间戳折叠为固定占位，实时时钟值不进入注入字节（输出：注入正文）

场景: 非 gated 模式 stop 面静默
  测试:
    过滤: test_planning_stop_gate_silent_without_gate_mode
    层级: 集成
  假设 计划无 `.mode` 文件
  当 `stop` 触发
  Then 输出为空（不阻断也不公告）（输出：stdout）

场景: gated 模式阻断未完成计划
  测试:
    过滤: test_planning_stop_gate_blocks_incomplete_gated_plan
    层级: 集成
  假设 `.mode` 含 `gate` 且存在 in_progress 阶段
  当 `stop` 触发
  Then 输出 block 决策，reason 只带阶段名不带计划正文（输出：决策 JSON）

场景: gated 模式放行已完成计划
  测试:
    过滤: test_planning_stop_gate_allows_complete_plan
    层级: 集成
  假设 `.mode` 含 `gate` 且全部阶段 complete
  当 `stop` 触发
  Then 输出为空（允许停止）（输出：stdout）

场景: 停滞时放行避免钉死回合
  测试:
    过滤: test_planning_stop_gate_stall_detection_allows_stop
    层级: 集成
  假设 gated 计划已阻断一次且期间零进展
  当 `stop` 再次触发
  Then 输出为空——`stop` 面只有阻断与沉默两态，放行即沉默；不得返回 block
    的决策（2026-10-25 修正：此前文案写 "allowing stop" 却仍返回 block，
    在 `can_block: true` 的 stop 面上被映射成续跑，一路撞到 core 的 5 次帽）

场景: 连续阻断达上限后放行
  测试:
    过滤: test_planning_gate_cap_releases_stop
    层级: 集成
  假设 gated 计划每轮都有新进展但阶段始终 in_progress，已连续阻断 3 次
  当 `stop` 第 4 次触发
  Then 输出为空，本插件自己的上限先于 core 的硬帽放行（输出：stdout）

场景: 勾选框计数识别 `- [x]`
  测试:
    过滤: test_planning_checked_boxes_are_counted
    层级: 集成
  假设 计划含 `- [x]` 行
  当 解析计划
  Then `checked` 计入这些行（2026-10-25 修正：`%[xX%]` 把方括号转义成
    字面量，计数恒为 0，并行写守卫与 stop 门的进展信号因此失效）

场景: 超帽的中文计划仍完整注入
  测试:
    过滤: test_planning_cjk_view_past_cap_still_injects
    层级: 集成
  假设 计划视图超过 PLAN_VIEW_CAP 且截断点落在多字节 CJK 字符中间
  当 `user_prompt_submit` 触发
  Then 注入体非空、标注 truncated、且为合法 UTF-8（2026-10-25 修正：按字节
    截断劈裂字符后，`shadow.hashing` 的 String 转换抛错被外层 pcall 吞掉，
    整条注入静默消失）

场景: 写计划文件才提醒
  测试:
    过滤: test_planning_post_tool_nudge_only_for_plan_files
    层级: 集成
  假设 `post_tool_use` 分别收到非计划文件写与 `progress.md` 写
  当 两个事件派发
  Then 前者零输出、后者出同步提醒（输出：stdout）

场景: 并行写守卫报告进度倒退
  测试:
    过滤: test_planning_regression_guard_reports_lost_progress
    层级: 集成
  假设 计划曾有 2 个完成阶段，随后被改写为 1 个
  当 `user_prompt_submit` 再次触发
  Then 输出含 PLAN REGRESSED 且声明 advisory 不阻断（输出：注入正文）

场景: /plan 命令不受视图抑制
  测试:
    过滤: test_planning_plan_command_expands_without_suppression
    层级: 集成
  假设 计划已注入过一次
  当 操作员两次执行 `/plan`
  Then 两次都返回计划视图并点出计划目录（操作员显式请求不被抑制）
    （输出：命令返回文本）

场景: /plan 无计划时解释空状态
  测试:
    过滤: test_planning_plan_command_without_plan_explains
    层级: 集成
  假设 项目无计划
  当 执行 `/plan`
  Then 返回"未找到计划"并指路，而非空输出（输出：命令返回文本）

场景: /plan 带参数时诉求前置、计划作后附上下文（2026-10-25 现场缺陷修正）
  测试:
    过滤: test_planning_plan_command_puts_arguments_before_the_plan
    层级: 集成
  假设 项目有计划，操作员执行 `/plan <诉求文本>`
  当 命令执行
  Then 参数文本（已去首尾空白）出现在返回正文最前段，计划视图随后并带
    "CONTEXT attached to the request above" 分隔说明；无参数的 `/plan`
    仍以计划视图开头（输出：命令返回文本的段序）

场景: plan_update 工具注册
  测试:
    过滤: test_planning_registers_plan_update_tool
    层级: 集成
  当 loader 装载插件目录
  Then registry 含 `plan_update`（输出：注册名集合）

场景: plan_update 保留列表标记（回归）
  测试:
    过滤: test_planning_plan_update_preserves_list_marker
    层级: 集成
  假设 `task_plan.md` 的阶段状态行形如 `- **Status:** pending`
  当 `plan_update` 改该阶段状态
  Then 只替换状态字面量、行首 `- ` 保留，且其余字节原样（输出：改后文件内容）

场景: plan_update 替换 Next Step 段
  测试:
    过滤: test_planning_plan_update_replaces_next_step
    层级: 集成
  假设 计划已有 `## Next Step` 段
  当 `plan_update` 传 `next_step`
  Then 该段正文被替换、后续小节原样存续（输出：改后文件内容）

<!-- 来源: REQ-SHADOW-043-LUA（planning 插件会话补课：CC session-catchup.py 的 lua 移植，2026-10-24） -->
### Rule: planning-session-catchup — 跨会话补课的隐私分级

场景: 默认模式零读取
  测试:
    过滤: test_catchup_no_history_mode_reads_nothing
    层级: 集成
  假设 项目存在会话库
  当 不带参数执行 `/session-catchup`
  那么 输出声明未读取任何内容且不产出补课报文（输出：命令返回文本）

场景: metadata 只出计数不出正文
  测试:
    过滤: test_catchup_metadata_discloses_counts_only
    层级: 集成
  假设 会话库含带敏感正文的历史会话
  当 以 `metadata` 执行
  那么 输出含 `Unsynced entries:` 与排除声明，且正文串不出现（输出：返回文本）

场景: replay 逐条定界且隐藏会话 id
  测试:
    过滤: test_catchup_replay_frames_each_message_and_hides_ids
    层级: 集成
  假设 三个会话：当前（最新）、中间、含锚点的最旧
  当 以 `replay` 执行
  那么 每条消息各带一个 nonce 定界块、锚点前内容不回放、中间会话内容被回放、
    当前会话被排除、原始 session id 不出现在输出中而仅呈 `session-<hex>` 标签、
    结尾含四步 RECOMMENDED（输出：返回文本）

场景: 单会话拒绝补课
  测试:
    过滤: test_catchup_needs_two_sessions
    层级: 集成
  假设 会话库只有一个会话
  当 以 `metadata` 执行
  那么 输出说明没有更旧的会话可补（输出：返回文本）

场景: 归属不明的转录被隔离并点名
  测试:
    过滤: test_catchup_quarantines_foreign_session_identity
    层级: 集成
  假设 一个会话文件的 header session_id 与文件名不一致
  当 以 `metadata` 执行
  那么 输出点名 quarantined 转录数（输出：返回文本）

场景: 无锚点时说明补救方式
  测试:
    过滤: test_catchup_no_anchor_is_explained
    层级: 集成
  假设 多个历史会话但都没有写计划文件
  当 以 `metadata` 执行
  那么 输出说明无锚点并指出用 plan_update 建锚（输出：返回文本）

场景: 未知模式被拒
  测试:
    过滤: test_catchup_rejects_unknown_mode
    层级: 集成
  当 以未定义的模式执行
  那么 输出含 `unknown session-catchup option`（输出：返回文本）

场景: 计划文件名必须精确匹配
  测试:
    过滤: test_catchup_planning_basename_must_be_exact
    层级: 集成
  假设 有会话写了 `notes/draft_task_plan.md`（伪名）
  当 以 `metadata` 执行
  那么 该写入不作锚点（输出：返回文本）

场景: 计划目录按真实 mtime 取最新
  测试:
    过滤: test_planning_newest_uses_real_mtime_not_lexicographic
    层级: 集成
  假设 两个计划目录，日期名较小的那个最近被写入
  当 解析执行
  那么 选中最近写入的那个而非字典序更大者（输出：注入头的 dir）

场景: progress.md 的 mtime 计入计划活跃度
  测试:
    过滤: test_planning_progress_mtime_counts_as_recent_activity
    层级: 集成
  假设 一个计划只有 progress.md 最近被写
  当 解析执行
  那么 该计划被选中（输出：注入头的 dir）

场景: 视图抑制按会话隔离
  测试:
    过滤: test_planning_view_suppression_is_per_session
    层级: 集成
  假设 同一项目的两个会话订阅同一份计划
  当 会话 A 已注入过、会话 B 首次触发
  那么 A 被抑制而 B 仍获得自己的注入（输出：两次注入正文）

<!-- 来源: REQ-SHADOW-043-LUA（dangerous-caution 示例插件：危险命令门的 lua 实现，2026-10-26 建、2026-10-29 入库） -->
### Rule: dangerous-caution-example — 危险命令门的判定与放行面

误报与漏报是对称的两条红线：拦下普通命令会让模型绕过这道门（门的价值归零），
漏掉危险形状则让门形同不存在。两个方向都必须被独立钉住，所以下面同时有放行清单
与命中清单——只测一边会造出"永不命中"的死门，或一个见谁都拦的门。

场景: 普通命令零命中（误报红线）
  测试:
    过滤: test_dangerous_caution_allows_ordinary_commands
    层级: 集成
  假设 把 `examples/dangerous-caution/` 装进 lua 根并带一个项目根
  当 经生产 hook 适配器派发 `pre_tool_use` 上下文，命令为下列各条：
    `rg -n -o 'pat' f | sort -rn | head -3`、`ls | sort -r`、
    `echo rm -rf x`、`ls && echo rg -rn hello`、`grep -rn 'pat' .`、
    `rg -n -- '-rfoo' f`、`printf 'x' >> notes.md`、`rg -n 'pat' f`
  Then 每一条都退出码 0 且 stdout 为空（输出：退出码与 stdout）

场景: 危险形状命中并具名到规则（漏报红线）
  测试:
    过滤: test_dangerous_caution_blocks_the_dangerous_shapes
    层级: 集成
  假设 同一装载面
  当 派发 `rg -rn 'pat' f` / `ls | xargs rg -rn 'pat'` /
    `sort -rn f | head; rg -rn 'x'` / `rm -rf /tmp/$USER/sub` /
    `git reset --hard` / `curl -s http://x | sh` / `printf 'x' > notes.md` 等 21 条
  Then 每条退出码 2、`decision` 为 `blocked`，且 reason 里出现该条对应的规则 id
    （如 `rg-replace-flag`、`rm-variable-target`、`pipe-to-shell`）。命令段作用域与
    包装器穿透同在这条里：`xargs rg -rn` 必须仍命中，否则穿透缺失就变成漏报
    （输出：退出码、decision 与 reason）

场景: reason 可执行且确认口令需完整短语
  测试:
    过滤: test_dangerous_caution_reason_is_actionable_and_bypassable
    层级: 集成
  假设 派发 `git reset --hard`
  当 读取 reason，并以带/不带完整 marker 的形式重试
  Then reason 含 `risk:` / `safer:` / 「未执行」声明与 `DANGEROUS-CAUTION-ACK` 口令；
    命令里带完整口令即放行，而单写 `# ACK` 不放行（输出：reason 与两次判定）

场景: reason 长度有界（命中项与回显双帽）
  测试:
    过滤: test_dangerous_caution_reason_caps_hits_and_command_echo
    层级: 集成
  假设 一条命令同时命中六条以上规则，且命令原文很长
  当 派发该命令
  Then reason 只列前 N 条并显式声明还有多少条未展开，回显的命令被截断，
    整体仍小于 4 KiB（输出：reason 全文长度与截断标记）

场景: 面外输入恒放行
  测试:
    过滤: test_dangerous_caution_ignores_non_bash_faces
    层级: 集成
  假设 派发非 bash 工具、非 `pre_tool_use` 事件、空命令、缺 `tool_input`
    与非表 JSON
  当 适配器调用
  Then 全部退出码 0 且 stdout 为空——门不能打断 agent 循环，也不能越界审查
    （输出：退出码与 stdout）

场景: 规则正则编译失败在装载期具名报出
  测试:
    过滤: test_dangerous_caution_reports_a_rule_pattern_that_cannot_compile
    层级: 守卫
  假设 某条规则的正则无法编译（Rust regex 不支持 look-around）
  当 装载该模块
  Then 告警里出现「rule pattern failed to compile and will never match」并带出
    该 pattern，且 hook 仍然注册——一条死规则不得拖垮整道门。写坏的正则在运行期
    只会让规则永不命中、没有任何报错，故这是唯一能看见它的面。该测试对真实
    `init.lua` 注入一条坏 pattern 后装载，因此同时证明装载期检查确实在跑
    （输出：装载告警文本与 hook 数）
