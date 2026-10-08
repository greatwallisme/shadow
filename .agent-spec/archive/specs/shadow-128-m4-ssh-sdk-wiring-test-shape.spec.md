spec: task
name: "shadow-128-m4-ssh-sdk-wiring-test-shape"
inherits: project
tags: [m4, review-fix, wiring, sdk, test-shape, class-level, r9, collection-family, sandbox, done]
depends:
  - shadow-121-m4-ssh-production-wiring
  - shadow-124-m4-ssh-tool-gate-boundary-class
  - shadow-126-m4-sandbox-process-tree-kill
  - shadow-127-m4-child-output-cap-drain-semantics
estimate: 1d
---

## 意图

处置 M4 六轮评审对 121 实现的两类缺陷（接线与测试形状，同属「接线断层」主题）：

1. **SDK 支柱无法配置 ssh**——`shadow_sdk::gated_context(_with_model)` 只挂权限门，不设
   `ctx.ssh`（sdk/lib.rs:38-53）：SDK 嵌入方经内置 registry 驱动的会话注册了 ssh 工具
   （builtin_registry 共享）但每次调用恒报「no [ssh] section」——三支柱（CLI/SDK/Remote）
   的 SDK 支柱把 121 能力钉成了死工具。SDK 无 config 通道是既成事实，缺的是**显式注入点**。
2. **生产连接路径测试死角**——`ssh_session_for` 的 `#[cfg(test)]` 缝（tooling/mod.rs:942）在
   任何生产代码运行前短路：`connect_with_key`/`connect_with_agent`、`SshConnectOptions` 装配、
   `LiveSshSession` 适配器（错误翻译、结果组装）全部零执行覆盖，121「生产接线」只被字符串
   grep 守卫（test_ssh_wiring_guard）验证——测试形状≠生产形状（本主题第四次复发）。

**机制维度推演（强制前置③）**：接线正确性 = 注入点存在（SDK 会话可携带 ssh 端点，显式 API
而非隐式 config）+ 生产代码可执行（测试缝只替换 I/O 边界——dial 工厂——适配器映射代码以纯
函数存在并被直接执行）；「缝在整条生产路径之前短路」是本次抓到的半完成形态本体——缝必须收窄。

**R9 修订（吸收 2e59a90 code review 的 10 findings）**：本契约同时治理 R8 提交引入的收集家族/
沙箱缺陷——cap 锁存后不朽生产者挂满整个 tool 期限（F1）、沙箱路径丢弃 cwd（F2）、守卫生产区域
被 SCRIPTED_SSH 缝截断（F3）、lua 恰好 cap 输出误标截断（F4）、收割储备对小期限过量砍半
（F5+F10）、期限错误消息与实际截止不符（F6）、sleep 探针 token 不唯一（F7）、组杀经阻塞子进程
（F8）、测试 teardown 留孤儿进程（F9）。这些与 128 原 scope 同属「修复闭环」主题：接线断层
（cwd 未接线）与测试形状纪律（守卫切分/探针 token/teardown 对称）再度复发，R9 一并收口。

## 已定决策

- **SDK 注入点（显式 API）**：`ToolContext::with_ssh(SshEndpoint)` 构造链是 SDK 侧唯一注入点
  （或等价显式方法）；默认 gated_context 保持不读 config（库纪律：SDK 无 config 通道，端点由
  宿主注入），但文档（doc 注释）指明注入点与 [ssh] 段映射。SDK 嵌入方会话经注入点携带端点
  后，ssh 工具可达。
  （覆盖：`test_sdk_context_with_ssh` / `test_sdk_gated_context_no_config`）
- **dial 工厂单缝（测试形状修复）**：`SshTool` 的会话构建拆为两层——
  (a) **dial 工厂**：`ssh_session_for` 的 `#[cfg(test)]` 缝只存在于该层（缝语义 = 替换
  「连接建立」这一 I/O 边界，连接成功后的对象不可再被短路）；
  (b) **适配器映射**：`LiveSshSession` 的 exec/read_file/write_file 结果映射（错误翻译为
  工具错误文本、`RemoteOutcome` → `(String, i32)`、成功判定）下沉为**无 I/O 纯映射函数**
  （或等价可注入形态），被单元测试直接执行——生产映射代码 100% 有测试覆盖。
- **缝守卫（防半完成，R7 修订）**：源码守卫断言 `SshTool::run` 主体、**`ssh_session_for`（生产
  缓存逻辑）**、结果映射均无 `#[cfg(test)]` 短路——守卫区域必须覆盖到 dial 工厂边界（终点为
  `dial_session` 的声明处），不允许只覆盖 run 主体（缓存逻辑加缝守卫不红的盲区）；测试缝仅允许
  出现在 dial 工厂函数内；`test_ssh_wiring_guard` 的 grep 断言升级为「注册 + 缝位置」双断言。
  （覆盖：`test_ssh_dial_seam_guard`）
- **注入点完整装配（R7 修订）**：`with_ssh` 注入点同时装配会话槽（与 124 同决策）；SDK 注入点
  测试断言端点与会话槽两者齐备——不允许「端点可配但每次调用重拨」的分裂形态。
  （覆盖：`test_sdk_context_with_ssh`）
- **错误翻译单测**：适配器映射单测覆盖 exec 会话错误 → 工具错误文本（含错误信息透传）、
  read/write 错误 → 文本、`RemoteOutcome` exit_code 透传。
- **零回归纪律**：121/124 既有场景原样通过——`test_ssh_tool_registered_in_registry`、
  `test_ssh_tool_output_sanitized`、124 的 `test_ssh_tool_gate_family_table` 等（工具行为不变，
  仅内部结构分层）。
- **post-cap 排空宽限（R9，处置 F1）**：`collect_child_output` 在 cap 锁存后给排空一个宽限窗口
  `POST_CAP_GRACE = min(2s, run_timeout)`；宽限内 EOF → 自然结束（exit/success 真实保留）；宽限内
  无 EOF → 视为不朽生产者置 `timed_out` 中止（组杀权仍归调用方守卫）——有限超量命令仍保真实退出码，
  不朽生产者不再挂满整个 tool 期限。此修订收窄 R8「仅运行期限终止不朽生产者」的副作用（`yes` 从
  挂满 30s 期限降至 cap 锁存 + 2s 宽限）。
  （覆盖：`test_collect_child_output_post_cap_grace_kills_immortal`）
- **沙箱 cwd 接线（R9，处置 F2）**：`run_with_timeout` 增 `cwd: &Path` 参数并 `current_dir(cwd)`；
  `CoreSandboxGate::exec` 把接收的 `cwd` 传透（不再 `_cwd` 丢弃）——沙箱路径与 local 路径
  （`local_shell` 已设 `.current_dir(cwd)`）的 cwd 语义对称。Container 模式 v1 经宿主 current_dir
  传递（容器内 workdir 由镜像决定，同 126 的诚实限制手法）。
  （覆盖：`test_sandbox_gate_honors_cwd`）
- **守卫切分孔（R9，处置 F3）**：family guard 生产区域提取从 `split(...).next()`（第一个
  `#[cfg(test)]`，被 core 生产区 SCRIPTED_SSH 缝截断）改为以**最后一个** `#[cfg(test)]`（trailing
  `mod tests` 之前）为界——`local_shell`/`BashTool::run`/`ProcessGroupGuard`（正是 R8 重构的收集面）
  进入裸收集面扫描；生产区内测试缝是测试支架，其后的生产收集面不允许 cfg(test) 短路。
  （覆盖：`test_family_guard_scans_local_shell`）
- **lua marker 真值（R9，处置 F4）**：`spawn_reader` 报告 `truncated` 标志（`total > CAP` 实际
  丢弃字节才 true），lua `run` 基于标志标 marker——与 core/hooks 严格 `>` 语义一致；恰好 64KiB
  输出不标截断。marker 语义（非仅常量文本）纳入家族一致性。
  （覆盖：`test_shadow_process_output_exact_cap_no_marker`）
- **储备有界缩放（R9，处置 F5+F10；2026-09-15 再修订）**：`reap_reserve(run_timeout) = min(500ms, run_timeout) / 2`
  ——R9 曾以「小期限不被砍半」收至 `min(100ms,·)/2`（≤50ms），并把 δ>50ms 残余风险文档化接受；
  workspace 满载实测该风险常态化兑现（组杀+收割的 teardown 墙钟时间在争抢调度下远超 50ms，
  外层裸超时 drop 反超抢先、graceful partial 路径不可达，违反 127 R8 期限权威）。再修订回归 R8 的
  cap 500ms：储备优先保障 teardown 完整性（100ms 预算仍留 50ms 正排水窗；200ms 预算 100/100 分半；
  默认 30s 收割储备 250ms，损失 0.83%），无界储备仍然不设。
  （覆盖：`test_reap_reserve_bounded`）
- **期限消息精度（R9，处置 F6）**：`run_with_timeout` 超时错误消息报告实际生效期限
  （`run_timeout - reserve`）而非名义 `run_timeout`——消息与实际截止一致，不夸大已给时长。
  （覆盖：`test_sandbox_timeout_message_matches_effective_deadline`）
- **探针 token 唯一（R9，处置 F7）**：sleep 探针时长改唯一非整秒值（`sleep 1000/1300/2000/3600` →
  `1733/1483/2207/3719`）——`pgrep -f` 与 ambient 进程无碰撞，唯一 token 纪律从 yes 族统一到
  sleep 族。
  （覆盖：`test_sandbox_timeout_kills_process_group`）
- **组杀非阻塞（R9，处置 F8）**：sandbox 新 `ProcessGroupGuard::drop` 与 core 既有守卫改用
  `libc::kill(-pgid, SIGKILL)` 直发信号，替换 `Command::new("kill").status()` 子进程 spawn——drop
  在 async 路径不阻塞 executor 线程（core 既有守卫同步修正保持一致）。
  （覆盖：`test_sandbox_guard_kills_via_libc_no_subprocess`）
- **teardown 对称（R9，处置 F9）**：daemonize 形状测试命令以 `process_group(0)` 派生，teardown
  组杀 sh 与其 sleep 孙进程——测试不留孤儿进程（同族 sandbox 测试已有组杀形状，core 直接收集
  测试补齐）。
  （覆盖：`test_collect_child_output_daemonize_reap_bounded`）

## 边界

### 允许修改
- crates/shadow-sdk/src/（with_ssh 注入点 + 文档 + 测试）
- crates/shadow-core/src/tooling/mod.rs（dial 工厂/适配器映射分层 + 缝守卫 + R9：post-cap grace
  + 储备缩放 + 组杀 libc + daemonize 测试）
- crates/shadow-core/src/tools/mod.rs（ToolContext::with_ssh 构造链，仅当注入点落于此）
- crates/shadow-sandbox/src/（R9: run_with_timeout cwd 接线 + 组杀 libc + 期限消息精度）
- crates/shadow-sandbox/tests/sandbox.rs（R9：守卫 rfind 切分 + 探针 token 唯一 + cwd 测试）
- crates/shadow-sandbox/Cargo.toml（libc 依赖）
- crates/shadow-lua/stdlib/process.rs（R9：spawn_reader truncated 标志 + run marker 真值）
- crates/shadow-lua/stdlib/tests.rs（R9：exact-cap marker 测试）

### 禁止做
- 不允许 SDK 会话的 ssh 工具保持不可达（注入点存在 + 至少一条生产路径设置 ctx.ssh）
- 不允许测试缝位于 dial 工厂之外（run 主体/结果映射不得 cfg(test) 短路——缝守卫必红即回归）
- 不允许生产映射代码（错误翻译/结果组装）无单测执行（测试形状纪律：映射必须被执行）
- 不允许 SDK 读取 shadow.toml（config 通道保持宿主侧，注入点 API 是唯一路径）
- 不允许 cap 锁存后不朽生产者排空无界（必须被宽限或期限中止，不得挂满整个 tool 期限）
- 不允许沙箱路径忽略调用方 cwd（与 local 路径语义对称，gate 必须传透 cwd）
- 不允许守卫生产区域被生产区内测试缝截断（必须以最后一个 cfg(test) 为界）
- 不允许 lua 在未实际丢弃字节时标截断 marker（与 core/hooks 严格 > 语义一致）
- 不允许守卫 Drop 经子进程 spawn 组杀（libc 直发，不阻塞 executor）
- 不允许测试遗留孤儿子进程（daemonize 形状 teardown 必须组杀）
- 不允许收割储备对小期限过量砍半（≤50ms，小期限不被砍半）

## 完成条件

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

### Rule: zero-regression — 121/124 行为不变
场景: 既有场景原样通过
  测试:
    过滤: test_ssh_tool_registered_in_registry
    层级: 单元
  当 运行 121/124 的工具注册/清洗/权限家族场景
  那么 原样通过（`test_ssh_tool_registered_in_registry`、`test_ssh_tool_output_sanitized`、
      `test_ssh_tool_gate_family_table` 不变）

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

### Rule: sandbox-cwd-threaded — 沙箱执行尊重调用方 cwd
场景: gate 传透 cwd
  测试:
    过滤: test_sandbox_gate_honors_cwd
    层级: 集成
  假设 CoreSandboxGate 包装 LocalDirect 沙箱且 cwd=临时目录
  当 以 timeout 与该 cwd 调用 gate.exec("pwd", cwd)
  那么 输出为该 cwd 的规范化路径（沙箱内命令在调用方 cwd 下运行，与 local 路径对称）

### Rule: family-guard-boundary — 守卫以最后一个 cfg(test) 为界
场景: 守卫覆盖 local_shell 区域
  测试:
    过滤: test_family_guard_scans_local_shell
    层级: 集成
  当 检查 core/tooling/mod.rs 生产区域提取
  那么 以最后一个 `#[cfg(test)]`（trailing `mod tests` 之前）为界——SCRIPTED_SSH 缝之后的
      `local_shell`/`BashTool::run`/`ProcessGroupGuard` 均在裸收集面扫描范围内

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

### Rule: reserve-bounded-scale — 收割储备有界且随期限缩放
场景: 储备为封顶减半且小于期限
  测试:
    过滤: test_reap_reserve_bounded
    层级: 单元
  假设 run_timeout 取 {30s, 500ms, 200ms, 100ms}
  当 计算 reap_reserve(run_timeout)
  那么 储备 = min(500ms, run_timeout)/2 且 < run_timeout（2026-09-15 再修订：teardown 完整性优先）

### Rule: deadline-message-accurate — 期限错误消息与实际截止一致
场景: 沙箱超时消息报实际生效期限
  测试:
    过滤: test_sandbox_timeout_message_matches_effective_deadline
    层级: 集成
  假设 LocalDirect 沙箱以 run_timeout=300ms 运行 `sleep <唯一时长>`
  当 超时触发
  那么 超时消息报告实际生效期限 = run_timeout - reap_reserve（`run_with_timeout` 消息与实际
      截止一致，而非名义 run_timeout）

### Rule: probe-token-unique — sleep 探针 token 唯一
场景: sleep 探针唯一时长
  测试:
    过滤: test_sandbox_timeout_kills_process_group
    层级: 集成
  假设 沙箱以 `sh -c "sleep 1733"` 运行
  当 期限触发组杀
  那么 pgrep 以唯一非整秒 token 断言 sleep 已终止（与 ambient 进程无碰撞）

### Rule: group-kill-nonblocking — 组杀不经子进程 spawn
场景: 守卫 Drop 直接 libc kill
  测试:
    过滤: test_sandbox_guard_kills_via_libc_no_subprocess
    层级: 集成
  当 检查 sandbox lib.rs 源码
  那么 `ProcessGroupGuard::drop` 不含 `Command::new("kill")` 子进程（libc::kill 直发信号，不阻塞
      executor）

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
