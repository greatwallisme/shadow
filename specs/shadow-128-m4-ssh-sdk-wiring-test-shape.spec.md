spec: task
name: "shadow-128-m4-ssh-sdk-wiring-test-shape"
inherits: project
tags: [m4, review-fix, wiring, sdk, test-shape, class-level]
depends: [shadow-121-m4-ssh-production-wiring, shadow-124-m4-ssh-tool-gate-boundary-class]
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

## 边界

### 允许修改
- crates/shadow-sdk/src/（with_ssh 注入点 + 文档 + 测试）
- crates/shadow-core/src/tooling/mod.rs（dial 工厂/适配器映射分层 + 缝守卫 + 测试）
- crates/shadow-core/src/tools/mod.rs（ToolContext::with_ssh 构造链，仅当注入点落于此）

### 禁止做
- 不允许 SDK 会话的 ssh 工具保持不可达（注入点存在 + 至少一条生产路径设置 ctx.ssh）
- 不允许测试缝位于 dial 工厂之外（run 主体/结果映射不得 cfg(test) 短路——缝守卫必红即回归）
- 不允许生产映射代码（错误翻译/结果组装）无单测执行（测试形状纪律：映射必须被执行）
- 不允许 SDK 读取 shadow.toml（config 通道保持宿主侧，注入点 API 是唯一路径）

## 完成条件

### Rule: sdk-injection-point — SDK 会话可携带 ssh 端点
场景: 注入点装配 ssh 端点
  测试: test_sdk_context_with_ssh
  假设 SDK 上下文经 with_ssh 注入端点
  当 检查上下文
  那么 ssh 字段为注入的端点（工具可达而非恒报配置错误，`test_sdk_context_with_ssh` 断言
      `ToolContext::with_ssh(SshEndpoint)` 注入点）
  并且 会话槽已装配（`test_sdk_context_with_ssh` 断言注入点完整装配、不每次重拨）

场景: gated_context 不读 config
  测试: test_sdk_gated_context_no_config
  假设 SDK `gated_context` 默认构造
  当 检查上下文
  那么 ssh 字段为空（config 由宿主注入，库不读 shadow.toml，`test_sdk_gated_context_no_config`
      断言）

### Rule: adapter-mapping-covered — 生产映射代码被执行
场景: exec 错误翻译单测
  测试: test_live_session_error_translation
  假设 会话层返回错误
  当 经适配器映射
  那么 翻译为工具错误文本（错误信息透传，不被吞掉）

场景: 结果映射单测
  测试: test_live_session_result_mapping
  假设 会话层返回 RemoteOutcome{exit_code:0/非0, output}
  当 经适配器映射
  那么 exit_code 透传且输出原样保留（映射函数被直接执行）

### Rule: seam-only-at-dial — 缝只在 dial 工厂
场景: 缝位置守卫
  测试: test_ssh_dial_seam_guard
  当 检查 `SshTool::run` 与 `ssh_session_for` 源码（`test_ssh_dial_seam_guard` 断言，守卫区域
      覆盖到 dial 工厂边界）
  那么 run 主体、`ssh_session_for` 与结果映射均无 `#[cfg(test)]` 短路（测试缝仅存在于
      dial 工厂函数内）

场景: 生产路径经映射执行（非字符串 grep）
  测试: test_ssh_production_mapping_executed
  假设 适配器映射单测套已就位
  当 执行 `test_live_session_error_translation` 与 `test_live_session_result_mapping`
  那么 生产映射函数被实际执行（测试名绑定映射函数而非仅断言注册字符串）

### Rule: zero-regression — 121/124 行为不变
场景: 既有场景原样通过
  测试: test_ssh_tool_registered_in_registry
  当 运行 121/124 的工具注册/清洗/权限家族场景
  那么 原样通过（`test_ssh_tool_registered_in_registry`、`test_ssh_tool_output_sanitized`、
      `test_ssh_tool_gate_family_table` 不变）

<!-- lint-ack: verification-metadata-suggestion — 映射/缝位置由单测执行与源码断言计算验证 -->
<!-- lint-ack: bdd-rule-grouping — 场景按机制规则（注入点/映射覆盖/缝守卫/回归）分组 -->
