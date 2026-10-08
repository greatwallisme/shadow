spec: task
name: "shadow-110-m3-compaction-inputs-production-wiring"
inherits: project
tags: [m3, review-fix, cli, sdk, core, class-level, wiring, done]
depends: [shadow-102-m3-compaction-production-trigger, shadow-101-m3-subagent-production-wiring]
estimate: 2d
---

## 意图

处置 M3 七轮评审两条 findings：**(a) 压缩输入参数生产恒死**——`wire_runtime_capabilities`（run.rs:493-513）的 `session_summary_path` 与 `file_state` 在全部三个生产调用方（interactive.rs:82、run.rs:670、rpc.rs:49）恒为 `None`/`FileState::default()`——自动压缩的 session-memory 策略与文件状态保留在生产路径完全不可达（仅显式 `/compact` 命令 derive 摘要路径），098 的 session-memory cap 强制在自动路径是死面。(b) **SDK 面同类接线断层残留**——`AgentHarness`（sdk/harness.rs:51）仍裸 `AgentLoop::new`：task 工具恒 `SubagentUnavailable`、无压缩驱动（101/102 修复的缺陷类在 SDK 生产面仍在）。

事实链：`wire_runtime_capabilities(provider, registry, context, None)` ×3；`FileState::default()` ×3（run.rs:511、interactive/rpc 同）；`run_compact_command`（interactive.rs:181-218）是唯一 derive 摘要路径（`.shadow/sessions/{sid}.summary.md`）；SDK harness.rs:51 裸构造；`cli_runtime`（subagent/mod.rs:501-518）在 core，CLI 的 `wire_runtime_capabilities` 在 cli——SDK 无法依赖 cli（依赖方向 core ← sdk）。

**交互推演**：装配函数必须位于 core（CLI 与 SDK 共用），装配点必须在会话 id 已知之后（summary path 依赖会话 id）；file_state 的生产来源 = 会话已持久化事件（可离线重建，不侵入工具层）。修复触碰的既有机制：`AgentLoop::with_compactor`（字段私有，需 setter 或延迟装配）、`cli_runtime`、SDK harness 构造链。

## 已定决策

- **装配单源上移 core**：新增 `shadow_core::subagent::wire_runtime_capabilities(provider, registry, context, session_dir) -> AgentLoop`（或同构），subagent runner + compactor 一次装配；CLI `wire_runtime_capabilities` 删除或改为薄转发；SDK `AgentHarness` 改经同一装配函数——「裸 AgentLoop 生产构造」在 CLI/SDK 全部消灭。
- **summary path 真实派生**：装配点接收会话目录（interactive 的 resume id / run、rpc 在 store 创建后经 `AgentLoop` setter 或重装配补入），存在 `summary.md` 时传 `Some`；`/compact` 的 derive 逻辑（`.shadow/sessions/{sid}.summary.md`）抽为共享辅助（`run::session_summary_path_for` 或 core 侧），杜绝第三处手写。
- **file_state 生产来源（v1）**：装配时从会话已持久化事件重建 `FileState`——`ToolResult` 事件中 `ToolResultRef::Spilled` 的路径记入 `read`（模型确实看过的文件）；`modified` 无生产来源，本合约显式留空并注明 027 扩展点（不在本合约实现）。
- **压缩后请求形状联动**：`with_compactor` 注入的 compactor 与 104 合约的未发送消息语义兼容（同一驱动点，104 先行落地）。
- **零回归纪律**：101/102 既有场景原样通过——`test_production_task_tool_invokes_subagent`、`guard_runtime_capabilities_single_shared_point`（守卫断言随装配函数上移更新为 core 侧断言）、`test_build_agent_wires_compactor`。

## 边界

### 允许修改
- crates/shadow-core/src/subagent/mod.rs（装配函数 + 测试）
- crates/shadow-cli/src/run.rs、interactive.rs、rpc.rs（装配点改 core 单源 + summary 派生）
- crates/shadow-sdk/src/harness.rs（AgentHarness 装配 + 测试）
- crates/shadow-core/src/agent/mod.rs（若需 session_summary_path setter，仅当实现需要）
- crates/shadow-cli/tests/invariant_guards.rs（守卫断言随单源位置更新）

### 禁止做
- 不允许 CLI 或 SDK 生产路径出现绕过装配的裸 `AgentLoop::new`（装配单源即唯一入口）
- 不允许 `session_summary_path`/`file_state` 在生产仍恒为默认（半完成形态：参数存在但生产恒死）
- 不允许 SDK 依赖 shadow-cli（依赖方向 core ← sdk 不变，装配函数必须在 core）
- 不允许第三处手写 summary path 派生逻辑（共享辅助单源）

## 完成条件

场景: CLI 三模式经 core 装配单源（critical）
  测试:
    过滤: test_build_agent_shares_subagent_wiring
    层级: 集成
  当 检查 run.rs/interactive.rs/rpc.rs 生产源码
  那么 三处均调用 core 装配函数（非 cli 本地实现）
  并且 三处不存在裸 AgentLoop::new

场景: SDK AgentHarness 装配 subagent + compactor
  测试:
    过滤: test_sdk_harness_wires_runtime_capabilities
    层级: 单元
  当 构建 AgentHarness
  那么 其内部 AgentLoop 经 core 装配函数构造
  并且 context.subagent 非空（task 工具可用）

场景: summary path 生产派生（resume 会话）
  测试:
    过滤: test_resume_agent_derives_session_summary_path
    层级: 集成
  假设 resume 会话 id 已知且磁盘存在 {sid}.summary.md
  当 构建 agent
  那么 compactor 的 session_summary_path 为 Some(该路径)

场景: file_state 从会话事件重建
  测试:
    过滤: test_file_state_rebuilt_from_session_events
    层级: 单元
  假设 会话事件含 ToolResult 且 reference 为 Spilled{path}
  当 装配时重建 FileState
  那么 FileState.read 包含该 path
  并且 FileState.modified 为空（v1 明确留空）

场景: 无会话目录时降级不崩（异常路径）
  测试:
    过滤: test_agent_without_session_dir_still_wires
    层级: 单元
  当 装配函数收到 None 会话目录
  那么 AgentLoop 正常构建
  并且 session_summary_path 为 None（回退 full 策略）

<!-- lint-ack: verification-metadata-suggestion — summary path 派生与 file_state 重建场景由目录/事件夹具计算验证，无外部 I/O 需人工审核 -->
