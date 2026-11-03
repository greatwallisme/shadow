spec: capability
name: "shadow-sandbox"
tags: [capability]
satisfies: [REQ-SHADOW-010-SANDBOX, REQ-SHADOW-DEBUG]
---
## 意图

沙箱强制边界（合约 032/122/126/127/128/232）。立场是 **sandbox-as-boundary**：启用沙箱时工具进程
真的跑在隔离内，没有「看着安全、其实靠宿主」的半截沙箱，初始化失败一律 `Error::Init` 显式报错，
绝不静默降级到 `LocalDirect`——静默降级比不装沙箱更坏，因为它给出安全错觉。

三模式：`LocalDirect`（默认，纯子进程，性能优先）/ `Bubblewrap`（`bwrap` 挂载+pid+net 命名空间
牢笼，只 bind 工作区，默认只读挂载宿主系统树与逐个 `/etc` 运行时文件——整目录 `/etc` 会把认证
数据库带进牢笼）/ `Container`（路由到 podman/docker）。

**接线是这份 crate 最容易断的地方，历史上断过两次**：CLI 经 run 装配把 gate 挂进 `ToolContext`；
SDK 由嵌入者经 `with_sandbox` 显式附上（`gated_context` 不自动附，SB-4 归真——库不替宿主决定隔离
策略）；subagent 从父上下文克隆同一个 gate，子代理的 bash 逃不出父会话选的隔离。新增入口必须补
gate，否则隔离只对老路径成立。Windows 走 named-pipe agent 路径而非 bwrap，跨平台代码不得假设
Linux 路径。

执行面纪律：输出经 `shadow-core` 的封顶收集器（122/127）——上限在收集过程中生效、截断带标记、
有限命令越帽仍自然结束并保留真实退出码（截断不等于失败）；只有运行期限会中止，触发时进程组守卫
用直接 `libc::kill(-pgid)` 杀整棵树（Drop 可能跑在执行器线程上，不得 spawn 子进程），容器模式是
诚实例外：只杀运行时子进程，错误文本不得宣称内层已清理。`CoreSandboxGate` 是 core 工具层的适配
面，并承载会话级额外工作目录（232）的准入与挂载合并——两者必须同源，否则会出现「准入但牢笼内
不可达」的裂缝。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-sandbox/**：src/lib.rs 与 tests/sandbox.rs

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁初始化失败后回退到 `LocalDirect` 或任何较弱模式
- 禁在 `Bubblewrap`/`Container` 模式下放行挂载之外的路径（`Error::Boundary`）
- 禁挂载路径为相对路径（构造期与按次额外挂载同规，命令一律不执行）
- 禁挂载路径非 UTF-8（`render` 的有损转换会挂错路径，必须在入口拒绝）
- 禁把宿主 `/etc` 整目录挂进牢笼（逐文件清单，绝不带上认证数据库）
- 禁在信号/守卫 Drop 路径 spawn `kill` 子进程（执行器线程不得阻塞，用 `libc::kill`）
- 禁绕过封顶收集器直接用 `.output()` / `.wait_with_output()` / 裸 `read_to_end` 收集子进程输出
- 禁把截断当失败（有限超量命令必须保留真实退出码）
- 禁错误消息宣称容器进程树已清理，或宣称未真正到达的期限
- 禁沙箱面孔透过 `SHADOW_MINIMAL`（会话级启动开关必须由共享单源 strip）
- 禁在按次挂载面漏掉会话额外目录（否则出现「准入但不可达」的裂缝）

## 完成条件

### Rule: sandbox-enforce — 边界强制

场景: 沙箱内越权访问被拒 等 6 项见证
  标签: critical
  测试:
    过滤: test_sandbox_escape_rejected
    过滤: test_default_local_direct
    过滤: test_tool_routed_to_isolation
    过滤: test_sandbox_toggle
    过滤: test_sandbox_init_failure
    过滤: test_bwrap_default_system_mounts_reachable
    层级: 集成
  假设 沙箱内越权访问被拒：沙箱已启用（bubblewrap 模式，仅工作区可写）；默认本地直连：未启用沙箱（默认配置）；工具路由到隔离环境：容器模式配真实可写根与镜像；启用 / 禁用开关：切换沙箱配置；初始化失败显式报错：容器模式缺 `image`、bubblewrap 模式给相对挂载路径、或后端（bwrap / podman / docker）不可用；bubblewrap 默认系统挂载可达：bubblewrap 模式且配置中没有任何 readonly 根
  当 沙箱内越权访问被拒：检查挂载内路径与挂载外的 `/etc/passwd`，并以真实牢笼跑 `cat /etc/hostname`、 `cat /etc/shadow` 与牢笼内 `sh -c echo`；默认本地直连：初始化并执行；工具路由到隔离环境：初始化并构建启动命令；启用 / 禁用开关：分别以默认配置与 bubblewrap 配置初始化；初始化失败显式报错：初始化沙箱；bubblewrap 默认系统挂载可达：构建启动命令并真实执行牢笼内 `sh -c echo`
  那么 以下各条同时成立：
    - 沙箱内越权访问被拒：挂载内放行、`/etc/passwd` 返回 Boundary；宿主文件与认证数据库在牢笼内不可读 （退出码非 0），系统树内的命令正常执行；bwrap 缺失时初始化显式失败且边界判定不变
    - 默认本地直连：`is_isolated()` 为假、`wrap_command` 原样返回 argv、`check_path` 放行任意路径， 且真的跑起本地子进程（输出逐字对应）
    - 工具路由到隔离环境：命令首项是 podman 或 docker、含 `--network=none`、镜像引用先于工具 argv、 工作区以卷挂载出现；隔离模式下挂载外路径返回 Boundary；无运行时则初始化显式失败
    - 启用 / 禁用开关：前者不隔离、后者隔离；后端缺失时显式失败而非静默降级
    - 初始化失败显式报错：每种情形均返回 `Error::Init`，文案点出「image」/「absolute」等原因，绝不回退本地
    - bubblewrap 默认系统挂载可达：默认系统目录以 `--ro-bind` 形式先于工具 argv 出现（至少一条），牢笼内命令仍能解析并 执行成功——零配置挂载下工具二进制也必须可达

场景: 配置挂载自愈与容器校验 等 3 项见证
  测试:
    过滤: test_config_mount_selfheal_and_container_validation
    过滤: test_declared_root_missing_at_init_fails_loudly
    过滤: test_non_utf8_mount_path_fails_init
    层级: 单元
  假设 配置挂载自愈与容器校验：一个真实存在的配置根、一个已不存在的配置根、以及容器模式的相对挂载配置；声明的根在初始化时缺失必须响亮失败：bubblewrap 配置声明一个不存在的可写根；非 UTF-8 挂载路径拒绝：bubblewrap 配置含非 UTF-8 字节的可写根
  当 配置挂载自愈与容器校验：分别构建 bubblewrap 命令、初始化容器沙箱、构建含读写两态的容器命令；声明的根在初始化时缺失必须响亮失败：初始化；非 UTF-8 挂载路径拒绝：初始化
  那么 以下各条同时成立：
    - 配置挂载自愈与容器校验：存在的根被 bind、缺失的根被跳过；相对挂载在初始化即失败；readonly 卷带 `:ro,Z` 重标记标志
    - 声明的根在初始化时缺失必须响亮失败：返回 `Error::Init` 并点明「does not exist」——配置笔误在入口暴露， 绝不靠 wrap 面的自愈掩盖
    - 非 UTF-8 挂载路径拒绝：返回 `Error::Init` 且文案含「not valid UTF-8」（禁止有损转换挂错路径）

### Rule: exec-mount-injection — 按次额外挂载

场景: exec 挂载注入面——按次声明额外挂载 等 3 项见证
  测试:
    过滤: test_sandbox_exec_with_extra_mounts
    过滤: test_sandbox_exec_without_extra_mounts_unchanged
    过滤: test_sandbox_extra_mount_rejects_relative_path
    层级: 集成
  假设 exec 挂载注入面——按次声明额外挂载：本地直连与 bubblewrap 两种模式；无额外挂载时执行形状不变：三种模式；相对路径额外挂载被拒绝：本地直连沙箱与一个会被命令创建的标记文件
  当 exec 挂载注入面——按次声明额外挂载：以 `exec_with_mounts` 声明额外 rw 与 ro 目录后执行命令；无额外挂载时执行形状不变：对比 `wrap_command` 与空列表的 `wrap_command_with_mounts`，并对比 `run` 与空声明的 `exec_with_mounts` 的执行结果；相对路径额外挂载被拒绝：分别以相对 rw 与相对 ro 路径调用 `exec_with_mounts`
  那么 以下各条同时成立：
    - exec 挂载注入面——按次声明额外挂载：本地直连为 no-op 且命令照常执行；bubblewrap 下 `--bind`（rw）与 `--ro-bind`（ro） 先于工具 argv 出现，且两个目录在牢笼内真的可达（写入落到宿主、只读源可读）
    - 无额外挂载时执行形状不变：argv 与执行结果逐字一致（no-op 由构造保证：`wrap_command` 委派给挂载面）
    - 相对路径额外挂载被拒绝：返回 `Error::Boundary` 且文案点名该相对路径；标记文件不存在（命令未执行）

### Rule: capped-output — 封顶收集

场景: 无限输出被截断且流进程被杀 等 4 项见证
  测试:
    过滤: test_sandbox_unbounded_output_capped
    过滤: test_sandbox_unbounded_output_capped_126
    过滤: test_sandbox_large_output_success
    过滤: test_local_direct_stderr_combined
    过滤: test_child_collect_spawn_failure_errors
    层级: 集成
  假设 无限输出被截断且流进程被杀：本地直连沙箱、运行期限 500ms、命令为带唯一 token 的无限 `yes`；有限超量输出自然结束：有限命令产出远超帽的输出（约 700 KiB）；本地直连合并 stderr：本地直连沙箱；无法 spawn 时报显式错误：本地直连沙箱
  当 无限输出被截断且流进程被杀：`run_with_timeout` 收集；有限超量输出自然结束：以 10s 期限运行；本地直连合并 stderr：运行同时写 stdout 与 stderr 的命令；无法 spawn 时报显式错误：运行一个不存在的二进制
  那么 以下各条同时成立：
    - 无限输出被截断且流进程被杀：输出不超过帽 + 标记长度、含截断标记、`exit_code` 为 None（中止不冒充成功）， 且 token 进程在期限触发后已被杀（进程组守卫）
    - 有限超量输出自然结束：输出有界且带截断标记，同时保留真实退出码 0（截断不等于失败）
    - 本地直连合并 stderr：输出同时含两者（后端失败在 stderr 上也可诊断）
    - 无法 spawn 时报显式错误：返回 `Error::Exec`（不是挂起、panic 或静默成功）

### Rule: process-tree-kill — 期限与非孤儿

场景: 超时路径杀灭进程树 等 6 项见证
  标签: critical
  测试:
    过滤: test_sandbox_timeout_kills_process_group
    过滤: test_sandbox_timeout_kills_process_group_128
    过滤: test_sandbox_drain_timeout_kills_process_group
    过滤: test_sandbox_daemonize_reap_deadline
    过滤: test_sandbox_daemonize_reap_deadline_127
    过滤: test_sandbox_bwrap_tree_cleanup
    过滤: test_sandbox_container_timeout_honest
    过滤: test_sandbox_guard_kills_via_libc_no_subprocess
    层级: 集成
  假设 超时路径杀灭进程树：本地直连沙箱、期限 500ms、命令 `sh -c "sleep <唯一 token>"`（无输出，只有运行期限会触发）；静默孙进程的排空阶段同样组杀：本地直连沙箱、期限 500ms、命令 `sh -c "yes <token> > /dev/null"`（从不产出管道输出）；收割阶段期限触发同样组杀：本地直连沙箱、期限 300ms、命令关闭 stdout/stderr 后仍存活（EOF 后进程不退出）；bubblewrap 内层随 bwrap 死亡：bubblewrap 模式、期限 500ms、牢笼内 `sleep <token>`；容器模式超时错误不宣称清理完成：容器模式、期限 300ms；组杀不经子进程 spawn：sandbox lib.rs 生产源码
  当 超时路径杀灭进程树：期限触发；静默孙进程的排空阶段同样组杀：期限触发；收割阶段期限触发同样组杀：收割期限触发；bubblewrap 内层随 bwrap 死亡：期限触发；容器模式超时错误不宣称清理完成：期限触发；组杀不经子进程 spawn：提取 `impl Drop for ProcessGroupGuard` 之后的实现
  那么 以下各条同时成立：
    - 超时路径杀灭进程树：返回含「deadline」的 `Error::Exec`，且 token 进程（sleep 与 sh）在 200ms 后均已消失
    - 静默孙进程的排空阶段同样组杀：返回含「deadline」的错误，且 yes 与 sh 均已终止
    - 收割阶段期限触发同样组杀：返回含「deadline」的错误、总耗时远小于命令自身睡眠时长，且 token 进程已被组杀
    - bubblewrap 内层随 bwrap 死亡：返回含「deadline」的错误，且内层 sleep 在 bwrap 退出后不再存活 （`--die-with-parent` 与组杀兜底）；bwrap 缺失时初始化显式失败
    - 容器模式超时错误不宣称清理完成：返回的错误含「deadline」字样，且不含任何宣称容器内进程树已被收拾的英文措辞
    - 组杀不经子进程 spawn：其中不含 spawn 外部进程的形态，而是直接发 libc 信号（Drop 会跑在执行器线程上，不得阻塞）

### Rule: run-timeout — 期限参数化与误差

场景: 超时参数生效 等 3 项见证
  测试:
    过滤: test_sandbox_run_timeout_parameter
    过滤: test_gate_exec_timeout_injectable
    过滤: test_sandbox_timeout_message_matches_effective_deadline
    层级: 集成
  假设 超时参数生效：本地直连沙箱、期限 300ms、命令 `sleep 5`；gate 透传注入的期限：`CoreSandboxGate` 包装本地直连沙箱；超时消息报实际生效期限：本地直连沙箱、期限 300ms、命令 `sleep 5`
  当 超时参数生效：运行；gate 透传注入的期限：以 300ms 期限调用 `exec("sleep 5", …)`；超时消息报实际生效期限：超时触发
  那么 以下各条同时成立：
    - 超时参数生效：返回含「deadline」的错误且总耗时小于 2 秒（不等待完整 5 秒）
    - gate 透传注入的期限：返回错误且总耗时小于 2 秒——工具层配置的期限在沙箱路径上同样生效
    - 超时消息报实际生效期限：消息含实际截止值（期限减收割储备）而非名义期限

### Rule: sandbox-debug-row — 每次运行一行

沙箱路径与 direct 路径的差别（哪个隔离后端真正跑了）在工具卡上看不到。

场景: 每次运行一行 等 1 项见证
  标签: critical
  测试:
    过滤: test_sandboxed_run_emits_one_tools_row
    层级: 集成
  假设 一个装了 `CollectingSink` 的沙箱；一个未装 sink 的默认沙箱
  当 各运行一条命令
  那么 前者恰好一行、通道为 `tools`、message 含隔离模式；后者静默（默认惰性，不 panic）

### Rule: gate-adapter — core 适配面

场景: gate 经沙箱路由 等 3 项见证
  测试:
    过滤: test_core_gate_routes_through_sandbox
    过滤: test_sandbox_gate_honors_cwd
    过滤: test_sandbox_child_env_strips_shadow_minimal
    层级: 集成
  假设 gate 经沙箱路由：`CoreSandboxGate` 包装本地直连沙箱；gate 透传 cwd：gate 包装本地直连沙箱、cwd 为规范化的临时目录；沙箱子进程剥除 SHADOW_MINIMAL：父进程设置了 `SHADOW_MINIMAL=1`，gate 包装本地直连沙箱
  当 gate 经沙箱路由：`exec("echo gate-ok")` 并检查挂载外路径；gate 透传 cwd：`gate.exec("pwd", cwd)`；沙箱子进程剥除 SHADOW_MINIMAL：经 gate 打印该变量
  那么 以下各条同时成立：
    - gate 经沙箱路由：执行成功且输出含标记；本地直连不设路径边界（`check_path` 放行任意路径）
    - gate 透传 cwd：输出规范化后等于该 cwd（沙箱内命令在调用方 cwd 下运行，与本地路径对称）
    - 沙箱子进程剥除 SHADOW_MINIMAL：子进程看到未设置（会话级启动开关由共享单源 strip，沙箱面不泄漏）

### Rule: additional-roots — 会话额外工作目录

场景: check_path 准入额外根 等 6 项见证
  测试:
    过滤: test_sandbox_check_path_admits_additional_root
    过滤: test_sandbox_exec_declares_additional_root_mounts
    过滤: test_sandbox_exec_rides_additional_root_mounts
    过滤: test_exec_skips_additional_root_deleted_mid_session
    过滤: test_wrap_command_with_mounts_self_heals_vanished_extra_root
    过滤: test_local_direct_boundary_unchanged_by_additional_dirs
    层级: 集成
  假设 check_path 准入额外根：隔离沙箱只挂 boot 根，另有一个额外目录；exec_with_mounts 声明额外根挂载：额外根中预置文件、boot 根另有挂载；纯 exec 面同样携带额外根：额外根中预置文件；会话中期删除额外根不拖垮执行：额外根已加入会话，随后在磁盘上被删除；wrap 面对消失的按次挂载自愈：按次声明的额外根在装配 wrap 前已被删除；本地直连不因额外目录长出墙：本地直连沙箱的 gate
  当 check_path 准入额外根：先检查额外目录内路径、加入额外根后再检查、并检查 `/etc/passwd`；exec_with_mounts 声明额外根挂载：`exec_with_mounts` 读取额外根文件（调用方自身挂载声明为空）；纯 exec 面同样携带额外根：以生产 bash 工具真正走的 `exec`（无额外挂载参数）读取该文件；会话中期删除额外根不拖垮执行：执行一条与额外根无关的命令；wrap 面对消失的按次挂载自愈：`wrap_command_with_mounts`；本地直连不因额外目录长出墙：在加入额外根前后各检查一个域外路径
  那么 以下各条同时成立：
    - check_path 准入额外根：加入前为边界违反、加入后放行；`/etc/passwd` 始终不被准入 （牢笼只读挂载的运行时可读不等于 check_path 准入）
    - exec_with_mounts 声明额外根挂载：读取成功且内容逐字对应（额外根随执行进入牢笼）
    - 纯 exec 面同样携带额外根：读取成功——否则会出现「check_path 准入但牢笼内不可达」的裂缝
    - 会话中期删除额外根不拖垮执行：执行仍成功（缺失根降级为「不挂载」，不毒化每次启动）
    - wrap 面对消失的按次挂载自愈：每条 `--bind` / `--ro-bind` 的源与目标都是仍存在的目录（消失项被跳过）
    - 本地直连不因额外目录长出墙：两次都放行——`/add-dir` 既不收紧也不假装收紧

### Rule: family-guard — 收集面与扫描边界

场景: 全部收集面走封顶收集器 等 2 项见证
  测试:
    过滤: test_child_output_collection_guard
    过滤: test_child_output_collection_guard_127
    过滤: test_family_guard_scans_local_shell
    层级: 守卫
  假设 全部收集面走封顶收集器：core / sandbox / hooks 三个生产源文件与 lua 进程面；守卫区域覆盖 local_shell：core 的 `builtin/mod.rs`
  当 全部收集面走封顶收集器：逐行扫描生产区域（以最后一个 `#[cfg(test)]` 为界）并检查 lua 读取面；守卫区域覆盖 local_shell：取最后一个 `#[cfg(test)]` 之前的区域并定位关键符号
  那么 以下各条同时成立：
    - 全部收集面走封顶收集器：无 `let output = Command::new(` 裸收集、无 `.output().await`、无 `.wait_with_output()`、lua 面不走裸 `read_to_end`（一律经封顶收集器）
    - 守卫区域覆盖 local_shell：SSH 测试缝位于该边界之内，且 `local_shell`、`BashTool` 实现、`ProcessGroupGuard` 都在被扫描的生产区域内（守卫不被测试缝提前截断）
