spec: capability
name: "shadow-sandbox"
tags: [capability]
satisfies: [REQ-SHADOW-010-SANDBOX]
---

## 意图

Linux 沙箱的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-032-linux-sandbox -->
### Rule: sandbox-enforce — 强制

场景: 沙箱内越权访问被拒（critical）
  标签: critical
  测试:
    过滤: test_sandbox_escape_rejected
    层级: 集成
  假设 沙箱已启用
  当 工具进程尝试读写沙箱外路径
  那么 调用被拒绝且不越界（`sandbox_boundary` 立场）

场景: 默认本地直连
  测试:
    过滤: test_default_local_direct
    层级: 单元
  假设 未启用沙箱
  当 工具执行
  那么 走本地子进程直连（`local_direct`，性能优先）

场景: 工具路由到隔离环境
  测试:
    过滤: test_tool_routed_to_isolation
    层级: 集成
  假设 启用工具路由隔离
  当 工具执行
  那么 执行发生在隔离环境（容器 / micro-VM）

场景: exec 挂载注入面——按次声明额外挂载（2026-09-24 评审修订新增）
  测试:
    过滤: test_sandbox_exec_with_extra_mounts
    层级: 单元
  当 以 `exec_with_mounts` 声明额外 rw 与 ro 目录后执行命令
  那么 生效命令参数包含对应挂载项（bwrap --bind/--ro-bind、容器挂载参数
  同形），声明目录在沙箱内按声明读写性可达

场景: 无额外挂载时执行形状不变（2026-09-24 评审修订新增）
  测试:
    过滤: test_sandbox_exec_without_extra_mounts_unchanged
    层级: 单元
  当 不声明任何额外目录调用 exec_with_mounts
  那么 生效命令参数与既有 exec 完全一致（no-op 语义，三实现同判）

场景: 相对路径额外挂载被拒绝（2026-09-24 评审修订新增）
  测试:
    过滤: test_sandbox_extra_mount_rejects_relative_path
    层级: 单元
  当 exec_with_mounts 声明含相对路径的额外目录
  那么 返回显式错误且不执行命令（绝对性校验与构造期同规）

<!-- 来源: shadow-032-linux-sandbox -->
### Rule: sandbox-config — 配置

场景: 启用 / 禁用开关
  测试:
    过滤: test_sandbox_toggle
    层级: 单元
  假设 切换沙箱配置
  当 重载
  那么 启用时隔离生效，禁用时本地直连

场景: 初始化失败显式报错
  测试:
    过滤: test_sandbox_init_failure
    层级: 单元
  假设 `bwrap` 或容器不可用
  当 初始化沙箱
  那么 返回 `init_error` 显式错误且不静默降级

场景: --no-approve 强制
  测试:
    过滤: test_no_approve_intercepts_ask
    层级: 单元
  假设 配置允许批准
  当 以 `--no-approve` 启动
  那么 强制无批准模式且拦截需批准的调用

- [032 修订 2026-10-06 批4a SB-2] `--no-approve` 判定单源归真：sandbox 侧
  `SandboxConfig.no_approve` 字段与 bool 版 `apply_no_approve` 副本退役（生产
  零消费），判定唯一真源=shadow-execpolicy typed 面（`apply_no_approve` over
  `PermissionVerdict`，`evaluate` 经 `set_no_approve` 施加）；场景改绑 execpolicy
  真源测试 `test_no_approve_intercepts_ask`。

<!-- 来源: shadow-126-m4-sandbox-process-tree-kill -->
### Rule: local-direct-group-kill — LocalDirect 超时组杀
场景: 超时路径杀灭进程树（critical）
  测试:
    过滤: test_sandbox_timeout_kills_process_group
    层级: 集成
  假设 沙箱为 LocalDirect 模式且超时参数为 500ms
  当 运行 `sh -c "sleep 1000"`（无输出，触发运行超时）
  那么 返回超时错误（`test_sandbox_timeout_kills_process_group` 断言 `process_group(0)` 组杀）
  并且 pgrep 断言 sleep 与 sh 均已终止（孙进程不孤儿）

场景: 截断后排空阶段超时杀灭进程树
  测试:
    过滤: test_sandbox_drain_timeout_kills_process_group
    层级: 集成
  假设 沙箱为 LocalDirect 模式且超时参数为 500ms（运行超时覆盖排空阶段，见 127 时间上界决策）
  当 运行 `sh -c "yes > /dev/null"`（静默孙进程，无 pipe 输出）
  那么 返回超时/截断错误（`test_sandbox_drain_timeout_kills_process_group` 断言）
  并且 pgrep 断言 yes 与 sh 均已终止

场景: 收割阶段期限触发同样组杀（R8）
  测试:
    过滤: test_sandbox_daemonize_reap_deadline
    层级: 集成
  假设 沙箱为 LocalDirect 模式且超时参数为 300ms
  当 运行 `sh -c "exec >&- 2>&-; sleep 1300"`（EOF 后进程仍存活，收割期限触发）
  那么 返回 deadline 错误（timed_out 路径，见 127 收割储备决策）
  并且 pgrep 断言 sleep 已被进程组守卫终止（收割触发点与排空触发点同守卫覆盖）

<!-- 来源: shadow-126-m4-sandbox-process-tree-kill -->
### Rule: bwrap-tree-cleanup — Bubblewrap 内层随死
场景: bwrap 内层进程随 bwrap 死亡
  测试:
    过滤: test_sandbox_bwrap_tree_cleanup
    层级: 集成
  假设 沙箱为 Bubblewrap 模式
  当 运行 `sh -c "sleep 1000"` 且超时触发
  那么 bwrap 被终止后内层 sleep 一并终止（--die-with-parent 语义 + 组杀兜底，
      `test_sandbox_bwrap_tree_cleanup` 断言）

<!-- 来源: shadow-126-m4-sandbox-process-tree-kill -->
### Rule: run-timeout-param — 超时显式可注入
场景: 超时参数生效
  测试:
    过滤: test_sandbox_run_timeout_parameter
    层级: 集成
  假设 沙箱为 LocalDirect 模式且超时参数为 300ms
  当 运行 `sleep 5`
  那么 返回超时错误而非等待 5 秒（`test_sandbox_run_timeout_parameter` 断言
      `SANDBOX_RUN_TIMEOUT` 参数化）

场景: Container 模式超时错误不宣称清理完成
  测试:
    过滤: test_sandbox_container_timeout_honest
    层级: 集成
  假设 沙箱为 Container 模式且超时参数为 300ms
  当 运行 `sleep 5`
  那么 返回超时错误（`test_sandbox_container_timeout_honest` 断言）
  并且 错误文本不宣称容器内进程树已清理

<!-- 来源: shadow-126-m4-sandbox-process-tree-kill -->
### Rule: zero-regression — 032/122 行为不变
场景: 既有场景原样通过
  测试:
    过滤: test_sandbox_unbounded_output_capped
    层级: 集成
  当 运行 032/122 的流式 cap 与 wrap/合并输出场景
  那么 原样通过（`test_sandbox_unbounded_output_capped`、`test_sandbox_wrap_command`、
      `test_local_direct_stderr_combined` 不变）

<!-- lint-ack: bdd-rule-grouping — 场景按机制规则（组杀/随死/超时参数/回归）分组 -->
<!-- lint-ack: verification-metadata-suggestion — 进程树死亡由 pgrep 探针与超时错误计算验证 -->
<!-- lint-ack: decision-coverage — Windows 零警告纪律无法以 linux 测试进程内的 cargo test 场景表达，由 CI 交叉编译检查（cargo check --target x86_64-pc-windows-gnu）验证 -->
<!-- lint-ack: observable-decision-coverage — 同上：交叉编译零警告即该决策的可观测验证 -->
<!-- lint-ack: output-mode-coverage — 本合约对象是进程树杀灭机制而非输出模式，输出断言已由 127 的 cap 场景承载 -->

<!-- 来源: shadow-128-m4-ssh-sdk-wiring-test-shape -->
### Rule: sdk-injection-point — SDK 会话可携带 ssh 端点
场景: 注入点装配 ssh 端点
  测试:
    过滤: test_sdk_context_with_ssh
    层级: 单元
  假设 SDK 上下文经 with_ssh 注入端点
  当 检查上下文
  那么 ssh 字段为注入的端点（工具可达而非恒报配置错误，`test_sdk_context_with_ssh` 断言
      `ToolContext::with_ssh(SshEndpoint)` 注入点）
  并且 会话槽已装配（`test_sdk_context_with_ssh` 断言注入点完整装配、不每次重拨）

场景: gated_context 不读 config
  测试:
    过滤: test_sdk_gated_context_no_config
    层级: 单元
  假设 SDK `gated_context` 默认构造
  当 检查上下文
  那么 ssh 字段为空（config 由宿主注入，库不读 shadow.toml，`test_sdk_gated_context_no_config`
      断言）

<!-- 来源: shadow-128-m4-ssh-sdk-wiring-test-shape -->
### Rule: adapter-mapping-covered — 生产映射代码被执行
场景: exec 错误翻译单测
  测试:
    过滤: test_live_session_error_translation
    层级: 单元
  假设 会话层返回错误
  当 经适配器映射
  那么 翻译为工具错误文本（错误信息透传，不被吞掉）

场景: 结果映射单测
  测试:
    过滤: test_live_session_result_mapping
    层级: 单元
  假设 会话层返回 RemoteOutcome{exit_code:0/非0, output}
  当 经适配器映射
  那么 exit_code 透传且输出原样保留（映射函数被直接执行）

<!-- 来源: shadow-128-m4-ssh-sdk-wiring-test-shape -->
### Rule: seam-only-at-dial — 缝只在 dial 工厂
场景: 缝位置守卫
  测试:
    过滤: test_ssh_dial_seam_guard
    层级: 守卫
  当 检查 `SshTool::run` 与 `ssh_session_for` 源码（`test_ssh_dial_seam_guard` 断言，守卫区域
      覆盖到 dial 工厂边界）
  那么 run 主体、`ssh_session_for` 与结果映射均无 `#[cfg(test)]` 短路（测试缝仅存在于
      dial 工厂函数内）

场景: 生产路径经映射执行（非字符串 grep）
  测试:
    过滤: test_ssh_production_mapping_executed
    层级: 单元
  假设 适配器映射单测套已就位
  当 执行 `test_live_session_error_translation` 与 `test_live_session_result_mapping`
  那么 生产映射函数被实际执行（测试名绑定映射函数而非仅断言注册字符串）

<!-- 来源: shadow-128-m4-ssh-sdk-wiring-test-shape -->
### Rule: zero-regression-128 — 121/124 行为不变
场景: 既有场景原样通过
  测试:
    过滤: test_ssh_tool_registered_in_registry
    层级: 单元
  当 运行 121/124 的工具注册/清洗/权限家族场景
  那么 原样通过（`test_ssh_tool_registered_in_registry`、`test_ssh_tool_output_sanitized`、
      `test_ssh_tool_gate_family_table` 不变）

<!-- 来源: shadow-128-m4-ssh-sdk-wiring-test-shape -->
### Rule: post-cap-grace — cap 锁存后排空有界（不朽生产者不挂满期限）
场景: 不朽生产者宽限中止
  测试:
    过滤: test_collect_child_output_post_cap_grace_kills_immortal
    层级: 单元
  假设 `yes` 无限输出且 run_timeout=10s
  当 经 collect_child_output 收集
  那么 cap 锁存后宽限（min(2s, run_timeout)）内无 EOF → timed_out=true（组杀由调用方守卫）
  并且 返回有界部分输出+截断 marker（≤cap+marker）且总耗时 << run_timeout
      （不朽生产者不再挂满整个 tool 期限）

场景: 有限超量命令宽限内自然结束（回归护栏）
  测试:
    过滤: test_collect_child_output_drain_discards
    层级: 单元
  假设 有限 ~390KiB 命令（awk）且 run_timeout=10s
  当 经 collect_child_output 收集
  那么 宽限内 EOF 到达 → 未中止（exit_code=0、success=true、含截断 marker——截断 ≠ 失败）

<!-- 来源: shadow-128-m4-ssh-sdk-wiring-test-shape -->
### Rule: sandbox-cwd-threaded — 沙箱执行尊重调用方 cwd
场景: gate 传透 cwd
  测试:
    过滤: test_sandbox_gate_honors_cwd
    层级: 集成
  假设 CoreSandboxGate 包装 LocalDirect 沙箱且 cwd=临时目录
  当 以 timeout 与该 cwd 调用 gate.exec("pwd", cwd)
  那么 输出为该 cwd 的规范化路径（沙箱内命令在调用方 cwd 下运行，与 local 路径对称）

<!-- 来源: shadow-128-m4-ssh-sdk-wiring-test-shape -->
### Rule: family-guard-boundary — 守卫以最后一个 cfg(test) 为界
场景: 守卫覆盖 local_shell 区域
  测试:
    过滤: test_family_guard_scans_local_shell
    层级: 集成
  当 检查 core/builtin/mod.rs 生产区域提取
  那么 以最后一个 `#[cfg(test)]`（trailing `mod tests` 之前）为界——SCRIPTED_SSH 缝之后的
      `local_shell`/`BashTool::run`/`ProcessGroupGuard` 均在裸收集面扫描范围内

<!-- 来源: shadow-128-m4-ssh-sdk-wiring-test-shape -->
### Rule: lua-marker-truthful — lua 截断 marker 仅实际丢弃字节时标注
场景: 恰好 64KiB 不标截断
  测试:
    过滤: test_shadow_process_output_exact_cap_no_marker
    层级: 单元
  假设 lua 脚本运行输出恰好 65536 字节的命令（awk printf）且成功
  当 经 shadow.process 运行
  那么 返回完整输出且不含截断 marker（实际丢弃字节才标注，与 core/hooks 严格 > 一致）

场景: 超 cap 仍标截断（回归护栏）
  测试:
    过滤: test_shadow_process_output_capped
    层级: 单元
  假设 lua 脚本运行输出 200KB 的有限命令
  当 经 shadow.process 运行成功
  那么 含截断 marker 且输出有界（≤ cap + marker）

<!-- 来源: shadow-128-m4-ssh-sdk-wiring-test-shape -->
### Rule: reserve-bounded-scale — 收割储备有界且随期限缩放
场景: 储备为封顶减半且小于期限
  测试:
    过滤: test_reap_reserve_bounded
    层级: 单元
  假设 run_timeout 取 {30s, 500ms, 200ms, 100ms}
  当 计算 reap_reserve(run_timeout)
  那么 储备 = min(500ms, run_timeout)/2 且 < run_timeout（2026-09-15 再修订：teardown 完整性优先）

<!-- 来源: shadow-128-m4-ssh-sdk-wiring-test-shape -->
### Rule: deadline-message-accurate — 期限错误消息与实际截止一致
场景: 沙箱超时消息报实际生效期限
  测试:
    过滤: test_sandbox_timeout_message_matches_effective_deadline
    层级: 集成
  假设 LocalDirect 沙箱以 run_timeout=300ms 运行 `sleep <唯一时长>`
  当 超时触发
  那么 超时消息报告实际生效期限 = run_timeout - reap_reserve（`run_with_timeout` 消息与实际
      截止一致，而非名义 run_timeout）

<!-- 来源: shadow-128-m4-ssh-sdk-wiring-test-shape -->
### Rule: probe-token-unique — sleep 探针 token 唯一
场景: sleep 探针唯一时长
  测试:
    过滤: test_sandbox_timeout_kills_process_group
    层级: 集成
  假设 沙箱以 `sh -c "sleep 1733"` 运行
  当 期限触发组杀
  那么 pgrep 以唯一非整秒 token 断言 sleep 已终止（与 ambient 进程无碰撞）

<!-- 来源: shadow-128-m4-ssh-sdk-wiring-test-shape -->
### Rule: group-kill-nonblocking — 组杀不经子进程 spawn
场景: 守卫 Drop 直接 libc kill
  测试:
    过滤: test_sandbox_guard_kills_via_libc_no_subprocess
    层级: 集成
  当 检查 sandbox lib.rs 源码
  那么 `ProcessGroupGuard::drop` 不含 `Command::new("kill")` 子进程（libc::kill 直发信号，不阻塞
      executor）

<!-- 来源: shadow-128-m4-ssh-sdk-wiring-test-shape -->
### Rule: teardown-clean — 测试不留孤儿进程
场景: daemonize 形状测试组杀收割
  测试:
    过滤: test_collect_child_output_daemonize_reap_bounded
    层级: 单元
  假设 测试命令 `exec >&- 2>&-; sleep 2` 以 process_group(0) 派生
  当 测试 teardown
  那么 组杀 sh 与其 sleep 孙进程（无孤儿残留）

<!-- lint-ack: verification-metadata-suggestion — 映射/缝位置由单测执行与源码断言计算验证 -->
<!-- lint-ack: bdd-rule-grouping — 场景按机制规则（注入点/映射覆盖/缝守卫/回归）分组 -->
<!-- lint-ack: bdd-rule-count — R9 扩容到 13 规则 16 场景，均为可执行机制覆盖，非叙事填充 -->
<!-- lint-ack: decision-coverage — R9 场景按决策一一绑定（探针 token/teardown 对称为测试内部分支，由既有测试实例承载） -->
<!-- lint-ack: error-path — 宽限中止/超时消息/孤儿 teardown 均为失败路径，覆盖异常形状 -->
