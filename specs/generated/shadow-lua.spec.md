spec: capability
name: "shadow-lua"
tags: [capability]
satisfies: [REQ-SHADOW-012-LUA, REQ-SHADOW-032, REQ-SHADOW-037-LIMITS, REQ-SHADOW-037-MODULES, REQ-SHADOW-037-FSROOTS, REQ-SHADOW-037-LAYOUT, REQ-SHADOW-040-LUA, REQ-SHADOW-043-LUA]
---
## 意图

Lua 5.4 沙箱运行时与 stdlib（合约 015/016/037/077/081/227）。mlua 必须带 `vendored`（内嵌解释器，
三平台同源）。

**227 的类级不变量：deadline 对一切 Lua 执行路径不可逃逸。** 装在指令 hook 上不够，因为指令 hook
在原生调用里根本不触发，所以每一层都要各自兜住：装载根是白名单（`Lua::new_with(TABLE|STRING|
MATH|COROUTINE|UTF8)`，io/os/package 从根上不存在；`_G` 与 base 是 mlua 无条件装载的，靠 hide-list
兜底；`require` 故意不在 hide-list 上——它是宿主受控模块面，点分名只映射脚本根子目录）；协程经
影子 `coroutine.create`/`wrap` 在**每个新线程**上各自装 hook 并各自升级（一次性共享升级旗标会让
第二线程的 pcall 循环永久逃逸），影子 `wrap` 走 Lua 层 trampoline 以保证 `error(v, 0)` 原值重抛、
错误对象身份跨边界保真；每个原生阻塞面（fs / http / process / compression）都吃同一个 `Deadline`，
没有第二个超时常数；`LuaTool::run` 的转换、调用、渲染、报告排水整段在 `spawn_blocking` 内，不占
async worker。

模块与文件根：布局是「一目录一模块一 VM」——`<mod>/init.lua` 为入口，模块目录即该 VM 的主
fs/require 根，兄弟模块结构性不可达，删目录即删模块，顶层散置 `*.lua` 不装载（具名迁移诊断）。
根序列是「模块目录 → 项目根 → `lua.fs_roots`（安全键）」：读面依序试根（界外统一 not-found，
不作存在性 oracle），写面三分支定落点（已存在就地写 → 父目录存在则写在父目录下 → 其余落主根），
`mkdir` 在无可观察成分时锚定项目根（「就近选根」在全部根都存在时无意义）；越界、`..`、绝对路径、
逐层符号链接、符号链接祖先一律拒，写面另有三级 deny 清单（git 执行面 / 凭据库 / 证据库，大小写
不敏感且不得被根内链接洗白）。

报告与注册：每次运行产 `SandboxRunReport`（墙钟在 join watchdog 之前取，否则短脚本会吞掉 poll
延迟；per-thread CPU 时间三平台各自自声明 FFI；used_memory；分类错误；per-run 排水的 terminal
与 error 文本字节帽）→ `ToolContext` 槽 → `EventKind::LuaRunReport`（wire v27）；失败运行同样出
报告，报告槽每次运行被替换。脚本注册的工具/钩子/命令经单源 `register_extension` 家族做同层与
跨层（lua 与 MCP）仲裁，同名不覆盖内建；代价是所有这一切都必须可枚举成诊断，静默跳过一个模块
等于模块消失。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-lua/**：src/{sandbox,modules,register,tool,lib}.rs、stdlib/*.rs、examples/{code-quality,dangerous-caution,planning}/

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁装载 `io` / `os` / `package` 根或重新引入 `require` 之外的宿主逃逸面（`direct syscall` 形态一律拒绝）
- 禁 deadline 可被 pcall/xpcall/协程/嵌套线程吞掉；禁第二条超时常数
- 禁把 Lua 执行放到 async worker 上（必须整段 `spawn_blocking`）
- 禁读帽/写帽绕过：超帽常规文件在读之前按元数据拒绝、gzip 解压输出受同一帽、terminal 缓冲在 写入侧截断、`shadow.process` 与工具输出不超帽
- 禁 `shadow.fs` / `glob` / `require` / `mkdir` 走出根序列（含逐层符号链接、`..`、绝对路径、 符号链接祖先）
- 禁写面触碰 `.git/hooks`、`.git/config`、`vault.enc`、`.shadow.local/`、`.shadow/sessions/`、 `.shadow/audit/`（大小写不敏感、不得被根内符号链接洗白）
- 禁 `shadow.env` 读取 allowlist 之外的名字（凭据族一律 nil）
- 禁 `shadow.http` 重复 Host / Content-Length / Connection（单源自行派生），禁错误里重复拼 URL
- 禁模块布局回归成顶层散置 `*.lua` 装载；禁兄弟模块互相可达；禁同名工具静默覆盖
- 禁规划插件把状态写进安装目录或共享文件（必须会话内项目私有）
- 禁 `plan_init` 覆盖一个仍有未完成阶段的 plan 指针；禁它接受不可用 slug
- 禁通过字节截断切坏多字节字符（CJK 视图越帽后仍须可注入）；禁 `[xX]` 被转义成字面量
- 禁 choke：仓库自带示例插件里出现无名钩子

## 完成条件

### Rule: sandbox-runtime — 装载根、限额与 deadline

场景: 装载根不含 io/os/package 且保留安全全局 等 6 项见证
  测试:
    过滤: test_load_root_whitelist_excludes_io_os_package
    过滤: test_load_root_whitelist_keeps_safe_globals
    过滤: test_shadow_dot_whitelist_entry
    过滤: test_direct_syscall_rejected
    过滤: test_direct_syscall_rejected_227
    过滤: test_vendored_runtime_consistent
    过滤: test_vendored_runtime_consistent_227
    过滤: test_default_limits_thirty_seconds_128_mib
    过滤: test_native_call_deadline_uses_configured_timeout
    过滤: test_resource_limit_aborts
    过滤: test_configured_memory_limit_enforces_kill
  假设 装载根不含 io/os/package 且保留安全全局：一个新沙箱 VM；直接 syscall 形态被拒：脚本尝试直接触达宿主系统调用面；vendored 运行时版本单源：出厂构建；默认限额：`SandboxLimits::default`；配置期限钳制原生阻塞调用：一个把超时配置得很短的全局层沙箱；内存帽与配置帽都真杀：默认帽与配置的最低帽（16 MiB）各一
  当 装载根不含 io/os/package 且保留安全全局：探测全局表；直接 syscall 形态被拒：执行；vendored 运行时版本单源：读取 `_VERSION` 并核对构建特性；默认限额：读取字段；配置期限钳制原生阻塞调用：脚本发起一次会阻塞的原生调用；内存帽与配置帽都真杀：分配爆帽、跑死循环
  那么 以下各条同时成立：
    - 装载根不含 io/os/package 且保留安全全局：io/os/package 缺席，字符串/表/数学/协程/utf8 等安全全局在场，仅用 shadow.* 的脚本可完整运行 白名单模块
    - 直接 syscall 形态被拒：抛出错误而非执行
    - vendored 运行时版本单源：内嵌运行时版本与 crate 的单一版本常量一致，构建确实是 vendored
    - 默认限额：内存帽 128 MiB、超时 30 s
    - 配置期限钳制原生阻塞调用：该调用按配置的期限返回（一个旋钮，没有第二个常数）
    - 内存帽与配置帽都真杀：内存守卫与指令钩子各报超时/内存错误

场景: 超时不可被 pcall 吞掉 等 6 项见证
  标签: critical
  测试:
    过滤: test_timeout_not_bypassable_by_pcall
    过滤: test_coroutine_pcall_timeout_swallow_escalated
    过滤: test_coroutine_infinite_loop_killed_by_deadline
    过滤: test_pcall_loop_on_second_thread_still_killed
    过滤: test_nested_coroutine_deadline
    过滤: test_coroutine_shadow_installs_thread_hooks_structural
    过滤: test_shadowed_coroutine_wrap_semantics
    过滤: test_shadowed_wrap_preserves_error_object
    过滤: test_call_enforces_deadline
    过滤: test_back_to_back_execs_no_stale_deadline
    过滤: test_render_result_binary_return_is_marked_not_corrupted
  假设 超时不可被 pcall 吞掉：脚本用 xpcall 捕获超时后重开循环；协程与嵌套线程同样受期限约束：协程内死循环、主线程 pcall 循环配协程热点、嵌套协程、以及协程影子结构；影子 wrap 语义保真：脚本使用影子的 `coroutine.wrap`；注册工具调用同样受期限约束：一个死循环的已注册工具；背靠背执行不会残留陈旧期限：一个 10 ms 超时的沙箱；二进制返回值显式标注：脚本返回合法 UTF-8 与二进制字符串
  当 超时不可被 pcall 吞掉：执行；协程与嵌套线程同样受期限约束：执行（5 s 内必须返回）；影子 wrap 语义保真：正常 yield/return、抛字符串、抛表、恢复已死协程；注册工具调用同样受期限约束：经 `call` 调用；背靠背执行不会残留陈旧期限：连续执行多次快速 exec；二进制返回值显式标注：渲染成文本
  那么 以下各条同时成立：
    - 超时不可被 pcall 吞掉：deadline 升级为逐指令钩子，超时仍逃出该块，错误文本含「script timed out」
    - 协程与嵌套线程同样受期限约束：每次都被杀、错误分类为超时、VM 事后仍可复用；影子 `coroutine.create`/`wrap` 经结构守卫 确认在每个新线程上装 deadline hook
    - 影子 wrap 语义保真：语义与原生一致；错误对象身份跨 wrap 边界保真（`error(v, 0)` 重抛原值）
    - 注册工具调用同样受期限约束：与 `exec` 同一条 deadline 生效
    - 背靠背执行不会残留陈旧期限：没有任何一次因上一次的期限残留而误判超时
    - 二进制返回值显式标注：合法文本逐字节一致、二进制渲染为显式长度加十六进制而非 U+FFFD 损坏

场景: 报告面采样点与 CPU 时钟 等 3 项见证
  测试:
    过滤: test_wall_sampled_before_watchdog_join_structural
    过滤: test_thread_cpu_time_sampling
    过滤: test_mach_thread_basic_info_layout_structural
    过滤: test_mach_thread_basic_info_size_matches_its_count
    过滤: test_watchdog_ordering_relaxed
    过滤: test_sandbox_error_path_variant_absent
  假设 报告面采样点与 CPU 时钟：一次工具调用与平台 CPU 时钟；错误变体表面：sandbox 源码；mach 布局权威：macOS 的 `thread_basic_info` 绑定
  当 报告面采样点与 CPU 时钟：采样墙钟与 per-thread CPU 时间；错误变体表面：扫描错误枚举；mach 布局权威：读结构与字段数常量
  那么 以下各条同时成立：
    - 报告面采样点与 CPU 时钟：墙钟在 join watchdog 之前取（短脚本不吞 poll 延迟）；CPU 时间随真实工作前进； macOS 的 `THREAD_BASIC_INFO` 结构体只取 libc 绑定、本 crate 不再手写 C 声明；watchdog 面全 Relaxed 且无 SeqCst
    - 错误变体表面：死变体 `SandboxError::Path` 不存在
    - mach 布局权威：`size_of::<thread_basic_info>()` 恰等于 `THREAD_BASIC_INFO_COUNT` 个 `integer_t`，`user_time` 在偏移 0、`system_time` 紧随其后——结构体比常量宽一个整数时内核仍回 KERN_SUCCESS 并只写回前 N 个，多出的字段会读到邻居的值（原缺陷：`freeze_count` 读到内核的 `sleep_time`，真实 `sleep_time` 恒为 0）

### Rule: require-modules — 受控 require

场景: 模块加载并缓存 等 6 项见证
  测试:
    过滤: test_require_loads_and_caches_module
    过滤: test_require_nested_module_chain
    过滤: test_require_missing_module_error_names_search_root
    过滤: test_require_rejects_top_level_entry_file
    过滤: test_require_rejects_malformed_names
    过滤: test_require_invalid_name_error_capped
    过滤: test_require_module_deadline_inherited
    过滤: test_require_symlink_escape_rejected
    过滤: test_require_failed_load_is_retryable
  假设 模块加载并缓存：脚本根下有 `lib/init.lua` 与一条 a→b→c 的模块链；缺失模块点名搜索根：require 一个不存在的模块；顶层入口不可 require、畸形名不触盘：根下存在顶层 `entry.lua`；以及各种畸形名字（含超长与含控制字符）；模块代码继承 deadline：一个模块里写死循环；越界符号链接拒绝、根内链接放行：模块目录里一个链接指向树外文件、另一个指向根内文件；加载失败可重试：一个加载即报错的模块，随后被改写为正常模块
  当 模块加载并缓存：require；缺失模块点名搜索根：执行；顶层入口不可 require、畸形名不触盘：require；模块代码继承 deadline：require；越界符号链接拒绝、根内链接放行：require；加载失败可重试：同 VM 内先 require 失败再 require
  那么 以下各条同时成立：
    - 模块加载并缓存：点分名映射到子目录、模块块只跑一次、整条链在同一 VM 内加载
    - 缺失模块点名搜索根：错误里含模块名与「module root」
    - 顶层入口不可 require、畸形名不触盘：顶层入口结构性不可达（单段名只走 `<root>/<name>/init.lua`）；畸形名给出具名拒绝且不访问 文件系统；拒绝信息被截断并消毒（含 truncated 标记、长度有界、控制字符被替换）
    - 模块代码继承 deadline：同一 VM 的 deadline 钩子杀掉它，VM 事后仍可复用
    - 越界符号链接拒绝、根内链接放行：前者被判越界（canonicalize 后校验），后者正常加载
    - 加载失败可重试：缓存里不留痕迹、第二次成功取回真实值（而不是永远返回占位 true）

### Rule: register-tools — 脚本注册与仲裁

场景: 注册工具进入 registry 且可调 等 6 项见证
  标签: critical
  测试:
    过滤: test_lua_registers_tool
    过滤: test_lua_registers_tool_77
    过滤: test_lua_registers_hook
    过滤: test_lua_register_hook_accepts_an_optional_name
    过滤: test_lua_tool_collision_does_not_overwrite_builtin
    过滤: test_extension_registration_uses_guard
    过滤: test_plugin_source_trust_tiering
    过滤: test_plugin_source_trust_tiering_77
    过滤: test_lua_tool_absent_when_flag_off_no_directory_scan
  假设 注册工具进入 registry 且可调：脚本注册一个 `greet` 工具；注册钩子与可选名字：脚本在同一事件上注册两个钩子，其中一个给了名字；工具名冲突不覆盖内建：脚本注册一个叫 `bash` 的工具；注册路径走单源守卫：workspace 源码；插件源码分层：项目层与全局层沙箱；未启用时不建 VM 不扫目录：一个不存在的 lua 目录
  当 注册工具进入 registry 且可调：装载并入 registry 后调用；注册钩子与可选名字：装载；工具名冲突不覆盖内建：装载；注册路径走单源守卫：扫描 lua 与 MCP 的注册路径；插件源码分层：探测模块；未启用时不建 VM 不扫目录：装载用户工具
  那么 以下各条同时成立：
    - 注册工具进入 registry 且可调：摘要与工具列表含该名，工具可调用并返回脚本生成的文本
    - 注册钩子与可选名字：钩子按注册顺序保留、事件名正确、具名者为 `Some(name)` 而匿名者为 `None` （同一事件多钩子需要名字才能被操作者区分）
    - 工具名冲突不覆盖内建：内建 bash 仍在 registry 且定义未被替换，冲突经单源守卫报告
    - 注册路径走单源守卫：两者都经 `register_extension` 家族（各自层级仲裁），都不含自建 `register` 直调
    - 插件源码分层：白名单模块两层都可用，特权模块（process）只在全局层存在，项目层被拒
    - 未启用时不建 VM 不扫目录：registry 不变且无诊断（零成本臂）

场景: 钩子失败策略由脚本声明 等 2 项见证
  测试:
    过滤: test_lua_register_hook_failure_policy_defaults_to_continue
    过滤: test_lua_register_hook_failure_policy_block_is_recorded
    过滤: test_lua_register_hook_rejects_unknown_option_and_bad_value
  假设 默认与显式声明：三个钩子分别不传第四参数、传 `{ failure = "block" }`、传 `{ failure = "continue", on_timeout = "block" }`；未知键与非法值：第四参数分别写成 `{ fail = "block" }` 与 `{ failure = "blocked" }`
  当 默认与显式声明：注册；未知键与非法值：注册
  那么 以下各条同时成立：
    - 默认与显式声明：默认读作 FailedContinue 且超时放行；`block` 读作 FailedAbort；`on_timeout = "block"` 读作超时阻断
    - 未知键与非法值：注册期响亮报错并点名键或值（绝不静默忽略）——静默忽略会让一个拼错的守卫声明读成「已 fail-closed」，而实际仍是失败即放行

场景: 目录装载与坏模块降级 等 3 项见证
  测试:
    过滤: test_lua_tool_registered_via_flags_and_config_and_invalid_rejected
    过滤: test_lua_invalid_tool_name_rejected_with_diagnostic
    过滤: test_lua_hooks_and_commands_registration_surfaced_and_terminal_collected
    过滤: test_stored_registration_warning_narrowed_to_unconsumed
    过滤: test_user_tools_load_surfaces_command_bindings
    过滤: test_user_tools_load_surfaces_hook_bindings
  假设 目录装载与坏模块降级：三个模块：一个有效、一个语法坏、一个不注册任何东西；另有名字不合形者；以及一个只注册 钩子与命令、并在装载期写 terminal 的模块；注册告警只点名未消费通道：宿主消耗了部分通道；用户工具装载产命令与钩子绑定：模块注册一个命令与一个钩子
  当 目录装载与坏模块降级：装载；注册告警只点名未消费通道：生成告警；用户工具装载产命令与钩子绑定：装载
  那么 以下各条同时成立：
    - 目录装载与坏模块降级：有效工具进入 registry 且端到端可调；坏模块按入口文件具名跳过；不合形名字不进入 registry 与提示词列表并留具名诊断；钩子/命令通道无消费者时留具名诊断，terminal 写入被收进诊断而非 污染进程 stdout
    - 注册告警只点名未消费通道：只点名宿主未消费的通道；全量消费时静默
    - 用户工具装载产命令与钩子绑定：两者各自出现在载荷里，命令绑定的可调用体经其 sandbox 可实际调用并返回结果

### Rule: module-layout — 一目录一模块

场景: 子目录 init.lua 装载且模块目录为主根 等 6 项见证
  测试:
    过滤: test_module_layout_loads_subdir_init
    过滤: test_module_layout_top_level_lua_warns_and_skips
    过滤: test_module_layout_dir_without_init_skips_named
    过滤: test_module_layout_cross_module_unreachable
    过滤: test_module_layout_removed_dir_leaves_no_trace
    过滤: test_module_layout_same_tool_name_arbitration_names_both_entries
  假设 子目录 init.lua 装载且模块目录为主根：一个模块目录含 `init.lua` 与本地 `data.txt`；顶层散置文件告警跳过：根下有一个顶层 `*.lua`；缺 init.lua 的目录具名跳过：一个子目录只有 `helper.lua`；兄弟模块互不可达：三个兄弟模块，甲尝试读/require 乙的文件；删目录即删模块：一个已装载的模块目录被整体删除；同名工具仲裁：两个模块注册同名工具
  当 子目录 init.lua 装载且模块目录为主根：装载；顶层散置文件告警跳过：装载；缺 init.lua 的目录具名跳过：装载；兄弟模块互不可达：装载；删目录即删模块：重扫；同名工具仲裁：装载
  那么 以下各条同时成立：
    - 子目录 init.lua 装载且模块目录为主根：模块注册成功、无诊断、模块内以裸相对路径读到自己的本地文件（主根即模块目录）
    - 顶层散置文件告警跳过：不装载，且留一条指向新形态的迁移诊断
    - 缺 init.lua 的目录具名跳过：零注册且诊断点名该目录
    - 兄弟模块互不可达：跨模块读需 `..`（形状拒绝）、跨模块 require 在错误模块内解析而 miss，两处都具名； 合法兄弟模块自身仍加载
    - 删目录即删模块：工具消失且重扫干净（无陈旧诊断、无部分状态）
    - 同名工具仲裁：先到者胜、后到者被 registry 拒绝，诊断同时点名两条入口路径

场景: 全局根同一布局
  测试:
    过滤: test_module_layout_global_dir_same_rules
  假设 全局 lua 根下一个模块
  当 装载
  那么 布局规则相同，且全局模块保留特权模块（返回 privileged=true）

### Rule: run-report — 运行报告

场景: 终端输出按运行排水并封顶 等 4 项见证
  测试:
    过滤: test_runtime_terminal_output_drained_and_capped
    过滤: test_terminal_buffer_write_side_capped
    过滤: test_failing_lua_tool_emits_run_report
    过滤: test_lua_report_error_message_capped
    过滤: test_take_run_report_none_drains_terminal
    过滤: test_lua_tool_run_uses_spawn_blocking_structural
    过滤: test_long_script_tool_does_not_stall_concurrent_dispatch
  假设 终端输出按运行排水并封顶：一次工具运行里写大量 terminal 文本；失败运行也出报告：一个抛错并写 terminal 的脚本；报告槽每次运行被替换：连续两次运行，第一次报告未被取走；VM 面整段在阻塞池：`LuaTool::run` 的生产源码与一个会自旋的脚本工具
  当 终端输出按运行排水并封顶：运行结束；失败运行也出报告：运行；报告槽每次运行被替换：取报告；VM 面整段在阻塞池：结构扫描并在并发派发下实测
  那么 以下各条同时成立：
    - 终端输出按运行排水并封顶：报告携带被封顶的 terminal 文本、墙钟与内存面都有值；200 MB 洪泛也能完成且报告停在排水帽； 写入侧在帽处截断（结构守卫钉住截断点在写闭包内）
    - 失败运行也出报告：报告 ok=false、错误分类在场、消息逐字含脚本错误，terminal 文本也随本次排水进入报告 （不漏进下一次）；超长错误消息按字节截断
    - 报告槽每次运行被替换：拿到的是最新一次的报告，残留 terminal 被丢弃而不骑到下一份报告上
    - VM 面整段在阻塞池：json 转换、沙箱调用、渲染、报告排水全在 spawn_blocking 闭包内；自旋期间一个独立任务仍能 及时完成（不占 async worker）

### Rule: hook-callable — 脚本钩子结果形状

场景: 字符串返回即一条普通成功 等 3 项见证
  测试:
    过滤: test_lua_hook_callable_returns_text_shape
    过滤: test_lua_hook_callable_block_table
    过滤: test_lua_hook_callable_error_fails
    过滤: test_lua_hook_string_return_is_a_prompt_face_injector
    过滤: test_lua_hook_block_table_is_not_a_prompt_face_injector
  假设 字符串返回即一条普通成功：可调用体返回一个字符串；决策表投影：可调用体分别返回 block 决策表与抛错；注入面资格的两半：一个注册在 user_prompt_submit 上的脚本钩子，分别返回字符串与决策表
  当 字符串返回即一条普通成功：投影成钩子结果；决策表投影：投影；注入面资格的两半：宿主构建 spec 并投影结果
  那么 以下各条同时成立：
    - 字符串返回即一条普通成功：退出码 0、stdout 即该字符串
    - 决策表投影：决策表投影成退出码 2 且 stdout 为承载 decision/reason 的 JSON；抛错则整体失败
    - 注入面资格的两半：命令种类读作 `lua` 且字符串返回投影成 exit 0 + stdout（注入闸门的两个条件同时成立）； 决策表投影成 exit 2、在无 block 杠杆的注入面上被判 Failed 而不注入

场景: 返回值诊断具名 等 4 项见证
  测试:
    过滤: test_lua_hook_non_utf8_return_names_the_encoding_not_a_type_error
    过滤: test_lua_hook_wrong_return_type_names_the_lua_type
    过滤: test_lua_hook_decision_field_must_be_a_string
    过滤: test_lua_hook_table_that_cannot_serialize_names_the_serialization
  假设 非 UTF-8 字符串返回：可调用体返回一个含非法字节的字符串；类型错：可调用体返回数字；decision 非字符串：可调用体返回 `{ decision = true }`；表无法序列化：可调用体返回含函数的表
  当 非 UTF-8 字符串返回：投影；类型错：投影；decision 非字符串：投影；表无法序列化：投影
  那么 以下各条同时成立：
    - 非 UTF-8 字符串返回：失败文本点名字符串不是合法 UTF-8 并带上解析器的原因，绝不报成「返回类型不对」 ——误诊会把排障方向引向插件逻辑，而真因在编码
    - 类型错：失败文本点名实际的 Lua 类型（`number`），而不是只说「另一种类型」
    - decision 非字符串：失败文本点名 `decision` 字段必须是字符串，而不是静默投影成 exit 0 的空操作 ——一张写错的决策表会读成「放行」
    - 表无法序列化：失败文本点名序列化失败及其原因，而不是落回「类型不对」

### Rule: lua-tool-debug-row — 脚本工具的调试行

脚本工具是用户代码，除了工具卡上的总耗时没有任何测量。通道 A（`ToolContext` 携带的 sink）
让本 crate 自己发射，不需要改 `shadow-core`。

场景: 每次脚本调用一行 等 2 项见证
  标签: critical
  测试:
    过滤: test_script_tool_run_emits_one_debug_row
    层级: 单元
  假设 一个装了 `CollectingSink` 的 ToolContext（trace 档）；同一次运行但 sink 是 silent
  当 执行脚本工具
  那么 以下各条同时成立：
    - 恰好一行、通道为 `tools`，消息点名工具与耗时字段
    - silent 档一行都不产：默认会话不付构造成本

### Rule: stdlib-fs — 文件面与根序

场景: 基本读写 等 6 项见证
  标签: critical
  测试:
    过滤: test_shadow_fs_read_write
    过滤: test_fs_reads_resolve_across_roots
    过滤: test_glob_expands_across_roots
    过滤: test_fs_write_existing_file_in_place_across_roots
    过滤: test_fs_write_new_file_lands_primary_root
    过滤: test_fs_write_new_file_lands_in_existing_parent_directory
    过滤: test_fs_write_missing_parent_still_fails_without_creating_it
    过滤: test_fs_symlink_escape_rejected_across_roots
    过滤: test_shadow_fs_symlink_escape_rejected
    过滤: test_shadow_fs_nested_symlink_escape_rejected
    过滤: test_shadow_glob_symlink_leak_rejected
    过滤: test_fs_escape_shapes_still_rejected_multiroot
    过滤: test_fs_mkdir_creates_multiple_levels_under_the_project_root
    过滤: test_fs_mkdir_is_idempotent_and_rejects_a_file_target
    过滤: test_fs_mkdir_rejects_escape_shapes
    过滤: test_fs_mkdir_refuses_through_a_symlinked_ancestor_out_of_bounds
    过滤: test_fs_mkdir_rolls_back_levels_created_before_a_refusal
  假设 基本读写：沙箱内一次写后读；读跨根解析：根序为 [脚本目录, 项目根]，文件在项目根；glob 跨根展开：根序为 [脚本目录, 项目根]，两边各有匹配文件；写面三分支：已存在的项目根文件、全新的路径、父目录已存在于项目根下的新文件、父目录缺失的路径；越界与符号链接全拒：根内符号链接指向树外、根内链接链中第二跳越界、glob 遇到指向树外的目录链接、以及各种形状逃逸；mkdir 锚点与回滚：无任何已存在成分的深层路径、已存在的目录、同名文件、绝对/`..` 形状、经越界符号链接祖先、 以及一条会被保护目录拦在中间的多级链
  当 基本读写：经 shadow.fs；读跨根解析：以项目根相对路径读；glob 跨根展开：调用 glob；写面三分支：写入；越界与符号链接全拒：读/写/glob；mkdir 锚点与回滚：调用 mkdir
  那么 以下各条同时成立：
    - 基本读写：内容逐字往返
    - 读跨根解析：读成功
    - glob 跨根展开：两个根都被展开，结果以根相对形式返回，跨根同名结果合并
    - 写面三分支：第一类就地改写（不复制到脚本目录）、第二类落主根、第三类落该已存在父目录、第四类报 ENOENT 且不隐式建父目录
    - 越界与符号链接全拒：一律拒绝：读给出统一 not-found（不作存在性 oracle）、写不落到外部目标、glob 不列出外部 条目、形状拒绝针对整个根序列而非只第一根
    - mkdir 锚点与回滚：首例锚定会话项目根（不是安装目录）建出整条链且随后新文件落其间；已存在目录幂等成功、同名 文件具名报错；形状逃逸被拒；越界链接祖先不携带创建出界；中途被拒时已建层级回滚

场景: 写面保护清单 等 4 项见证
  测试:
    过滤: test_fs_write_denies_git_execution_surface
    过滤: test_fs_write_denies_credential_and_evidence_stores
    过滤: test_fs_write_denylist_is_case_insensitive
    过滤: test_fs_write_denylist_cannot_be_laundered_through_a_symlink
    过滤: test_fs_mkdir_denies_protected_directories
    过滤: test_fs_and_glob_name_unreadable_roots
    过滤: test_fs_stat_reports_mtime_and_size
    过滤: test_fs_stat_reports_dir_kind
    过滤: test_fs_stat_rejects_out_of_root_paths
    过滤: test_fs_read_file_over_cap_refused
    过滤: test_fs_read_fifo_hits_native_deadline
    过滤: test_gzip_decompress_bomb_capped
    过滤: test_structural_native_faces_carry_deadline
  假设 写面保护清单：目标分别落在 `.git/hooks/`、`.git/config`、`vault.enc`、`.shadow.local/`、`.shadow/sessions/`、 `.shadow/audit/`；以及大小写变体 `.GIT`、指向 `.git` 的根内链接、以及 mkdir 的目标；无可读根时具名报错：所有根都被删除；stat 面：一个文件、一个目录、一个越界路径；读帽与原生期限：超大常规文件、一个由慢写者供料的 FIFO、一个解压后远超帽的炸弹
  当 写面保护清单：写或建目录；无可读根时具名报错：读与 glob；stat 面：stat；读帽与原生期限：读
  那么 以下各条同时成立：
    - 写面保护清单：全部拒绝且文件未被创建；仅名字相像的兄弟文件仍可写；大小写折叠生效；符号链接不洗白清单； 创建同样受限
    - 无可读根时具名报错：两者都点名失效的根，而不是把已删根误报为缺失路径、也不把 glob 降级成空结果
    - stat 面：文件报 kind/size/mtime/mtime_ns（mtime 为秒级且大于 1e9、mtime_ns 为亚秒部分）; 目录报 kind=dir；越界为具名错误而非存在性 oracle
    - 读帽与原生期限：超大文件按元数据在读之前被拒；FIFO 在原生期限处返回（不是指令钩子超时）；解压输出停在 同一读帽；结构守卫确认 stdlib 内不存在无界阻塞读面（`read_to_string` 形态被禁、必须经 Deadline 助手）

### Rule: stdlib-process — 子进程面

场景: 超时杀整棵树 等 5 项见证
  测试:
    过滤: test_shadow_process_timeout
    过滤: test_shadow_process_timeout_77
    过滤: test_shadow_process_grandchild_killed_on_timeout
    过滤: test_process_script_timeout_without_sandbox_deadline
    过滤: test_run_with_timeout_negative_falls_back_to_sandbox
    过滤: test_run_with_timeout_huge_value_no_panic
    过滤: test_shadow_process_output_capped
    过滤: test_shadow_process_output_capped_128
    过滤: test_shadow_process_output_exact_cap_no_marker
    过滤: test_shadow_process_timeout_not_false_positive
    过滤: test_shadow_process_run_failure_surfaces
    过滤: test_shadow_process_child_env_is_cleared_of_credentials
  假设 超时杀整棵树：一个在后台派生孙进程的脚本命令；脚本超时与沙箱期限的关系：沙箱超时为 0 且脚本给有限正超时；沙箱有期限且脚本超时为正/负/1e300；输出帽与截断语义：200 KB 输出、恰好 64 KiB 输出、超过管道缓冲的输出；失败面：非零退出且往 stderr 写字的命令；子进程环境被清空：父进程环境里植入了凭据样名字的变量
  当 超时杀整棵树：超时触发；脚本超时与沙箱期限的关系：运行；输出帽与截断语义：运行；失败面：运行；子进程环境被清空：脚本内探测子进程环境
  那么 以下各条同时成立：
    - 超时杀整棵树：整棵树被杀，调用返回而不是阻塞在读管道上
    - 脚本超时与沙箱期限的关系：无沙箱期限时脚本超时逐字生效；有期限时取二者较小；负值回落到沙箱值；1e300 被钳制且不 panic
    - 输出帽与截断语义：超帽输出被截断并带标记但运行成功；恰好 64 KiB 视为完整、无标记；大输出边跑边排空， 不因管道满而误判超时
    - 失败面：抛出错误且 stderr 内容可见
    - 子进程环境被清空：该变量不存活（子进程只有操作最小值 PATH/HOME）

### Rule: stdlib-http — HTTP 面

场景: POST 体与自定义头真的上线 等 3 项见证
  测试:
    过滤: test_shadow_http_post_with_body_and_headers
    过滤: test_shadow_http_forbidden_headers_rejected
    过滤: test_http_headers_absent_accepted
    过滤: test_http_headers_integer_key_rejected
    过滤: test_http_error_url_prefixed_once
  假设 POST 体与自定义头真的上线：一个本地回声服务；保留头被拒、缺省头被接受、整数键被拒：脚本分别重复 Host/Content-Length/Connection、完全省略 headers、用整数作 header 键；错误文本只带一次 URL：单源已经给传输错误加了 URL 前缀
  当 POST 体与自定义头真的上线：脚本发 POST 带 body 与自定义头；保留头被拒、缺省头被接受、整数键被拒：调用；错误文本只带一次 URL：脚本面包装该错误
  那么 以下各条同时成立：
    - POST 体与自定义头真的上线：服务端确实收到方法与 body、头部到达线上
    - 保留头被拒、缺省头被接受、整数键被拒：保留头在任何字节上线前被具名拒绝；省略即「无头」正常发出；整数键被具名拒绝（不静默 字符串化）
    - 错误文本只带一次 URL：URL 在该消息里恰出现一次

### Rule: stdlib-vault — 不透明引用

场景: 引用值只能回读原文 等 3 项见证
  标签: critical
  测试:
    过滤: test_lua_vault_get_opaque_tostring_reference_only
    过滤: test_lua_vault_concat_compare_rejected
    过滤: test_lua_vault_unknown_and_invalid_names_rejected
    过滤: test_lua_vault_http_header_sink_resolves
  假设 引用值只能回读原文：脚本取一个 vault 引用值；未知与畸形引用：引用指向不存在的条目与畸形引用文本；白名单汇聚点解析：把引用值当 http header 值
  当 引用值只能回读原文：分别 tostring、拼接、与明文比较、用 `find` 探测明文；未知与畸形引用：取值；白名单汇聚点解析：发请求
  那么 以下各条同时成立：
    - 引用值只能回读原文：tostring 得到引用原文；拼接与比较都不泄漏解析值，探测明文返回不存在
    - 未知与畸形引用：未知者错误含引用原文、畸形者报「malformed vault reference」
    - 白名单汇聚点解析：出站构造时解析成真值（mock 断言头部），脚本面始终只见引用

### Rule: stdlib-misc — 其它 stdlib

场景: 全模块可用 等 6 项见证
  测试:
    过滤: test_all_stdlib_modules_available
    过滤: test_all_stdlib_modules_available_81
    过滤: test_same_script_three_platforms
    过滤: test_no_platform_specific_dep
    过滤: test_env_get_rejects_credential_vars
    过滤: test_env_get_allows_whitelisted_vars
    过滤: test_env_get_default_deny_unknown
    过滤: test_env_name_is_sensitive_covers_credential_families
    过滤: test_env_allowlist_contains_no_credential_names
    过滤: test_json_roundtrip_integer_key_shape
    过滤: test_shadow_compression_round_trip
    过滤: test_hashing_sha256_matches_known_vector
    过滤: test_planning_plugin_loads_clean
    过滤: test_code_quality_passes_clean_rust
    过滤: test_dangerous_caution_allows_ordinary_commands
  假设 全模块可用：一个沙箱；跨平台同源：只用 `shadow.fs` 与 `shadow.path` 的脚本；以及 stdlib 源码；环境变量 allowlist：分别读凭据样变量、白名单变量、allowlist 之外但进程里存在的变量；json 整数键：一个带整数键的 Lua 表；压缩与哈希：ASCII 与非 ASCII 内容、一个已知 SHA-256 向量；插件示例随 crate 出厂：出厂示例插件目录
  当 全模块可用：读取模块表并调用代表函数；跨平台同源：在三个平台跑同一脚本并扫描源码；环境变量 allowlist：经 shadow.env；json 整数键：经 serde 管道转换；压缩与哈希：压缩往返、求摘要；插件示例随 crate 出厂：装载
  那么 以下各条同时成立：
    - 全模块可用：各模块类型正确，`os.platform` 与 `time.now` 等返回字符串
    - 跨平台同源：结果一致；stdlib 公共面不含硬编码平台命令或路径（唯一平台分支在 process 的 shell 抽象）
    - 环境变量 allowlist：凭据族与未知名字返回 nil（默认拒绝），白名单可读；凭据族判定覆盖各家族，且 allowlist 自身不含任何凭据族名字
    - json 整数键：按名字拒绝而不是静默字符串化；字符串键正常解码
    - 压缩与哈希：压缩结果是字节串且内容无损；摘要与已知向量逐字一致
    - 插件示例随 crate 出厂：各自加载干净（注册预期事件与命令；干净输入不误报；普通命令不被拦）

场景: 出厂示例的钩子必须具名
  测试:
    过滤: test_shipped_examples_name_every_hook
  假设 examples 下全部示例模块（遍历枚举，不写死清单）
  当 装载并收集注册的钩子
  那么 每个钩子都带名字（操作者标签 `<模块>#<名字>`），未具名的示例形态不得出厂

### Rule: example-code-quality — 代码质量示例插件

场景: 脏 Rust 按 CC 形状拦截 等 6 项见证
  标签: critical
  测试:
    过滤: test_code_quality_blocks_dirty_rust_with_cc_shaped_reason
    过滤: test_code_quality_flags_use_inside_function_body
    过滤: test_code_quality_flags_production_panic
    过滤: test_code_quality_flags_python_pass_and_debug_print
    过滤: test_code_quality_flags_js_debugger_and_comment_marker
    过滤: test_code_quality_allows_panic_inside_test_module
    过滤: test_code_quality_allows_exhaustive_unreachable
    过滤: test_code_quality_ignores_other_tools_and_skipped_paths
    过滤: test_code_quality_scans_fourteen_k_lines_fast
    过滤: test_code_quality_rust_wording_matches_the_cc_script
    过滤: test_code_quality_case_fidelity_matches_the_cc_script
    过滤: test_code_quality_struct_gate_stays_conservative_for_tabs
  假设 脏 Rust 按 CC 形状拦截：一个含 TODO 注释的 Rust 文件与一个干净文件；各类命中：函数体内的 `use`、生产代码的 panic、Python 的 pass/debug print、JS 的 debugger 与注释标记；豁免面：panic 出现在测试模块内、`unreachable!` 在穷举 `_ =>` 臂里；只扫写入面与不跳过的文件：非 write/edit 工具、`.md` 等跳过清单内的路径；性能：一个约 14k 行的文件；CC 措辞与大小写保真：Rust 的 `temporary solution` 与字面 `hard.code`、C/C++ 的大写 ASSERT、Java 的大小写敏感 半边、以及制表符分隔的 `use` 行
  当 脏 Rust 按 CC 形状拦截：钩子扫描；各类命中：扫描；豁免面：扫描；只扫写入面与不跳过的文件：钩子运行；性能：扫描；CC 措辞与大小写保真：扫描
  那么 以下各条同时成立：
    - 脏 Rust 按 CC 形状拦截：脏文件返回 block 且 reason 按 CC 形状带文件行号与命中内容；干净文件不拦
    - 各类命中：各自被拦并点名
    - 豁免面：都不拦
    - 只扫写入面与不跳过的文件：都不扫（退出 0）
    - 性能：在插件内完成且远快于旧 shell 版的 60 s 超时
    - CC 措辞与大小写保真：逐条与 CC shell 脚本同判；制表符后仍开结构门（保守）

### Rule: example-dangerous-caution — 危险命令示例插件

场景: 普通命令不误伤 等 5 项见证
  标签: critical
  测试:
    过滤: test_dangerous_caution_blocks_the_dangerous_shapes
    过滤: test_dangerous_caution_ignores_non_bash_faces
    过滤: test_dangerous_caution_reason_is_actionable_and_bypassable
    过滤: test_dangerous_caution_reason_caps_hits_and_command_echo
    过滤: test_dangerous_caution_reports_a_rule_pattern_that_cannot_compile
  假设 普通命令不误伤：`sort -rn`、`--` 之后的数据、追加重定向、普通搜索、以及非 bash 面；各类危险形态被拦：一批危险命令（含经 xargs 包裹的透明形态）与非 bash 工具的相似字符串；理由可执行且可绕过：一条危险命令与其带完整确认标记的版本、以及只含标记片段的版本；理由截断：一条同时命中全部规则、并带超长命令尾的命令；无法编译的规则必须被点名：一个用 Rust regex 不支持的构造写成的规则（运行期与「无匹配」不可区分）
  当 普通命令不误伤：判定；各类危险形态被拦：判定；理由可执行且可绕过：判定；理由截断：判定；无法编译的规则必须被点名：装载
  那么 以下各条同时成立：
    - 普通命令不误伤：都不拦（数据位置不是命令位置；追加不是截断）
    - 各类危险形态被拦：每条危险形态被拦且 reason 点名对应规则 id；非 bash 面永不失败且 stdout 为空
    - 理由可执行且可绕过：reason 说明触发了什么、代价、替代做法与有意重试的方式；完整标记放行；只给一个词不放行 且 reason 仍点名规则
    - 理由截断：reason 只展示上限条明细并说明抑制了多少条，命令回显也被截断（不淹没工具结果）
    - 无法编译的规则必须被点名：装载期编译闸门把该规则具名报出

场景: 长多字节命令仍被拦且理由是合法 UTF-8 等 2 项见证
  测试:
    过滤: test_dangerous_caution_long_multibyte_command_blocks_with_valid_utf8_reason
    过滤: test_dangerous_caution_declares_fail_closed
  假设 长多字节命令：一条超过命令回显上限、且上限处正好落在汉字中间的 `git restore` 命令；守卫声明：示例插件的 pre_tool_use 钩子绑定
  当 长多字节命令：经生产适配器判定；守卫声明：读取绑定
  那么 以下各条同时成立：
    - 长多字节命令：仍判 blocked（exit 2 且 stdout 是可解析的决策表），reason 是合法 UTF-8，命令回显在字节上限处按字符边界截断并带省略号 ——按字节硬切会把 reason 切成非法序列，宿主只能报成「返回值类型不对」，而命令实际被放行
    - 守卫声明：该钩子声明 fail-closed，因此上述失败形态不会退化成放行

### Rule: example-planning — 规划示例插件

场景: 注入与下一步 等 6 项见证
  测试:
    过滤: test_planning_injects_plan_on_prompt_face
    过滤: test_planning_steady_state_injection_asks_for_findings_to_be_written
    过滤: test_planning_timing_line_matches_the_contract_table
    过滤: test_planning_view_suppression_skips_unchanged_plan
    过滤: test_planning_changed_plan_reinjects
    过滤: test_planning_view_suppression_is_per_session
    过滤: test_planning_inventory_is_byte_stable_across_turns
    过滤: test_planning_active_plan_pointer_wins
    过滤: test_planning_newest_plan_by_name_when_no_pointer
    过滤: test_planning_legacy_root_plan_is_read
    过滤: test_planning_newest_uses_real_mtime_not_lexicographic
    过滤: test_planning_progress_mtime_counts_as_recent_activity
    过滤: test_planning_progress_timestamps_are_normalized
    过滤: test_planning_no_plan_injects_setup_not_a_fabricated_view
    过滤: test_planning_missing_companion_files_are_reported_but_absent_ones_only
    过滤: test_planning_injection_lists_other_plans_so_reuse_vs_new_is_decidable
    过滤: test_planning_inventory_is_omitted_for_a_single_plan
    过滤: test_planning_registers_plan_update_tool
    过滤: test_planning_plan_update_preserves_list_marker
    过滤: test_planning_plan_update_replaces_next_step
    过滤: test_planning_plan_command_expands_without_suppression
    过滤: test_planning_plan_command_puts_arguments_before_the_plan
    过滤: test_planning_plan_command_without_plan_explains
  假设 注入与下一步：一个活跃 plan；视图抑制与刷新：同一 plan 连续两回合、plan 阶段计数变化、两个并发会话、以及仅 mtime 变化的 plan；plan 解析与选择：存在指针、指针缺失、根目录旧式 plan、文件名日期更早但写入更晚、只有 progress.md 更新；无 plan 时的 SETUP 面：完全没有规划文件；以及 plan 存在但缺 findings/progress；plan 清单：多个 plan 目录、以及只有一个 plan；工具与命令面：plan_update 与 /plan 命令
  当 注入与下一步：prompt 面注入；视图抑制与刷新：注入；plan 解析与选择：解析；无 plan 时的 SETUP 面：注入；plan 清单：注入；工具与命令面：更新阶段状态、替换 Next Step、带参调用命令、无 plan 时调用
  那么 以下各条同时成立：
    - 注入与下一步：输出含 ACTIVE PLAN 头、`===END-PWF-DATA===` 数据框、Next Step 段；稳态尾行明确要求写 findings；计时行与模板契约表逐字一致（同源派生）
    - 视图抑制与刷新：未变化时第二次静默（保护前缀）；变化时重新注入；会话 A 的标记不抑制会话 B；清单只由内容 派生（mtime 变化仍抑制）
    - plan 解析与选择：指针优先；无指针取名字最新；根目录旧式 plan 可读；mtime 面取真实写入时间（不是名字）; plan_mtime 取 task_plan 与 progress 的较新者；progress 时间戳被归一化
    - 无 plan 时的 SETUP 面：前例输出 SETUP NEEDED 与三份骨架（不伪造 plan 视图、且不每回合重复）；后例仍注入视图并只 点名真正缺失的文件
    - plan 清单：多 plan 时逐条列出 slug 与阶段计数（事实，不给建议）；单 plan 时省略该块（零信息）
    - 工具与命令面：工具进入 registry；状态改写只动状态字面量（markdown 列表标记保持）；把阶段置为 complete 时同一阶段内的未勾选项翻成 `[x]`，其它阶段的勾选不动；Next Step 被替换； 命令面不做抑制（显式调用总能看 plan）、参数置于 plan 视图之前、无 plan 时给解释

场景: plan_init 等 5 项见证
  测试:
    过滤: test_planning_plan_init_creates_parseable_files_without_overwriting
    过滤: test_planning_plan_init_refuses_to_steal_the_pointer_from_an_open_plan
    过滤: test_planning_plan_init_switches_from_a_finished_plan_without_friction
    过滤: test_planning_plan_init_is_idempotent_on_the_active_slug
    过滤: test_planning_plan_init_rejects_an_unusable_slug
    过滤: test_planning_stop_gate_silent_without_gate_mode
    过滤: test_planning_stop_gate_blocks_incomplete_gated_plan
    过滤: test_planning_stop_gate_allows_complete_plan
    过滤: test_planning_stop_gate_stall_detection_allows_stop
    过滤: test_planning_gate_cap_releases_stop
    过滤: test_planning_regression_guard_reports_lost_progress
    过滤: test_planning_post_tool_nudge_only_for_plan_files
    过滤: test_planning_checked_boxes_are_counted
    过滤: test_planning_cjk_view_past_cap_still_injects
    过滤: test_planning_state_never_lands_in_the_install_directory_or_a_shared_file
    过滤: test_planning_state_survives_a_process_restart
    过滤: test_catchup_no_history_mode_reads_nothing
    过滤: test_catchup_metadata_discloses_counts_only
    过滤: test_catchup_replay_frames_each_message_and_hides_ids
    过滤: test_catchup_needs_two_sessions
    过滤: test_catchup_quarantines_foreign_session_identity
    过滤: test_catchup_no_anchor_is_explained
    过滤: test_catchup_rejects_unknown_mode
    过滤: test_catchup_planning_basename_must_be_exact
  假设 plan_init：一次新建、已有未完成 plan 的指针、已完成 plan 的指针、已激活的同一 slug、含 `..` 或分隔符 的 slug；停止门与回归守卫：未开 gate、未完成 gated plan、已完成 plan、无进展、持续有进展但阶段不动、以及已完成阶段数 下降；工具后置提示与计数：非规划文件写入、勾选框计数、以及超越视图帽的 CJK 正文；状态作用域与持久：两个会话与一次进程重启；catchup 面：默认模式、metadata 模式、三会话回放、只有单会话、文件头与文件名不符、无锚点、未知模式、 以及带后缀的近似文件名
  当 plan_init：调用 plan_init；停止门与回归守卫：stop 钩子运行；工具后置提示与计数：钩子运行；状态作用域与持久：注入；catchup 面：执行 catchup
  那么 以下各条同时成立：
    - plan_init：新建产出可被自身解析器解析的三份文件并写指针；未完成 plan 的指针被拒绝抢占；已完成 plan 可直接切换；同一 slug 幂等且不报切换；不可用 slug 被拒
    - 停止门与回归守卫：未开 gate 时静默；未完成时 block（reason 点名缺失阶段）；完成时放行；无进展时放行（决策 必须是放行而不是伪装成 block 的文本）；达到插件上限也放行；阶段数下降时报警
    - 工具后置提示与计数：提示只对规划文件出现；勾选框按字符类正确计数（`[xX]` 不是字面量）；越帽的 CJK 视图仍能 注入（按字符边界截断，不切坏多字节字符）
    - 状态作用域与持久：每会话各有项目内私有文件、安装目录零写入；重启后同一 session id 仍记得自己的抑制标记
    - catchup 面：默认模式零访问存储；metadata 只披露计数；回放逐条框住消息并隐藏 id、锚点前内容排除、 锚点后纳入；单会话不catchup；外来身份被隔离；无锚点给解释；未知模式报错；规划文件名必须 精确匹配基线名（后缀近似不算）

场景: 完成阶段与勾选同步 等 4 项见证
  测试:
    过滤: test_planning_plan_update_complete_marks_phase_items_done
    过滤: test_planning_post_tool_validation_reports_completed_phase_with_unchecked_items
    过滤: test_planning_checkbox_validation_stops_at_section_boundaries
    过滤: test_planning_steady_state_carries_the_checkbox_rule
  假设 完成阶段与勾选同步：SAMPLE_PLAN 的 Phase 3 仍有一项 `- [ ]`；一次把该阶段置为 complete 的 plan_update；一次 write 后 `task_plan.md` 里出现「阶段 complete 但仍有未勾选项」；`## Notes` 里残留的 `- [ ]`；以及稳态注入
  当 完成阶段与勾选同步：调用工具；写后钩子运行；注入
  那么 以下各条同时成立：
    - 完成阶段与勾选同步：plan_update 把目标阶段内全部 `- [ ]` 翻成 `- [x]` 并在回执里报数，其它阶段的勾选不动；写后钩子对每个「complete 但仍有未勾项」的阶段点名并给出数量与修法（翻成 `[x]` 或回退 in_progress）；阶段块之外的 `- [ ]` 不计入；稳态注入逐字携带同一条勾选规则（与建库规程同源）
