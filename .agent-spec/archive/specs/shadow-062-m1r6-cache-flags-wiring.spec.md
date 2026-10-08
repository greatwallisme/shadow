spec: task
name: "shadow-062-m1r6-cache-flags-wiring"
inherits: project
tags: [m1, review-fix, cache-discipline, done]
depends: [shadow-005-cache-discipline, shadow-020-cache-diagnostics, shadow-027-compaction, shadow-051-m1r4-cache-diagnostics, shadow-054-m1r5-core-loop]
estimate: 1d
---
## 意图

处置 M1 第六轮评审发现的 3 项「机制存在但生产不可达」半接线（全部 CONFIRMED，grep 实证零生产调用者）。
合约 005 要求门闩（latch）把会话内会翻转且影响请求字节的可变旗标首次确定后锁定、`/clear`/`/compact`
才重置（[062 修订 2026-09-12 随 190] 005 已原地修订为「/clear 重置门闩表、/compact 保留不清」——
本合约 `end_session_compact` 的 `clear_latches` 门控即该语义载体，此处为起草时 005 原文引述）；
合约 027/051 要求压缩后冷缓存重热轮排除出稳态命中率窗口。但现状：`Latch::lock`（翻转门闩的
唯一入口）、`ContextManager::rebuild_system_prompt`（工具集变化后重建系统提示）、`AgentLoop::mark_post_compact`
（标记压缩后重热）全仓零生产调用者。后果：latches 指纹字段恒为空哈希常量，`LatchFlipped` 缓存破坏归因
不可达（任何门闩翻转被误归 ServerSide/TtlExpired）；系统提示在工具集变化后永不重建（`set_system_prompt`
二次调用为空操作）；压缩后重热轮仍计入稳态窗口，把命中率假拖向 0.99 门禁。根因是这些机制只在 ContextManager/
CacheDiagnostics 单元级被直接驱动通过 lifecycle，从未接到 AgentLoop 生产会话生命周期上。本合约把三者接到
会话生命周期（`/clear`/`/compact`/会话重置），并补齐绑定 AgentLoop 路径的测试，而非新建 027 压缩驱动器。

## 已定决策

- 新增会话生命周期钩子 `end_session_compact`（带 `clear_latches: bool` 参数，命名可按实现调整）：调用后把下一次
  `run_turn` 记录为 post-compact；`clear_latches=true` 时同时重置门闩（`/clear` 语义）。这是 `/compact`
  与 `/clear` 的统一接线点
- `end_session_compact` 内部委托既有 `mark_post_compact`，使紧随其后的 `run_turn` 记录的
  `TurnUsage.is_post_compact` 为真、`steady_state_hit_rate` 将其排除
- 新增 `set_latch` 生产入口（键/值两参），委托 `ContextManager::latch`（首写锁定语义不变）：门闩可被生产
  会话写入，翻转或重置改变 `latches_hash`，缓存破坏可归因为 `LatchFlipped`
- 工具集变化路径调用 `rebuild_system_prompt`：本会话内工具集字节变化时重建系统提示并复位 schema memo，
  使下一轮 wire 前缀反映新工具表且 `system_prompt` 指纹随之改变（`set_system_prompt` 二次调用仍为空操作）
- 不实现 027 压缩驱动器；不改 `steady_state_hit_rate` 的过滤条件（is_first/is_post_compact 排除逻辑不变）

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/context/mod.rs
- crates/shadow-core/src/diagnostics/mod.rs

### 禁止做
- 不实现 027 压缩驱动器（自动触发/摘要生成/fork 压缩属合约 027 范围，不在本合约）
- 不改变 `Latch` 首写锁定语义（一次会话内 latch 值确定后锁定）
- 不改变 `set_system_prompt` 的会话冻结语义（二次调用仍为空操作；重建仅经 `rebuild_system_prompt`）
- 不放宽 `steady_state_hit_rate` 的过滤条件（is_first/is_post_compact 排除逻辑不变）
- 不把门闩/重建/标记逻辑写入 UI / provider / CLI 层（接线点收口在 AgentLoop）

## 完成条件

### Rule: post-compact-flag-reachable — 压缩后重热旗标生产可达

场景: 调用压缩钩子后下一轮标记为 post-compact（critical）
  标签: critical
  测试:
    过滤: test_compact_hook_marks_next_turn_post_compact
    层级: 单元
  假设 一个已跑过至少一轮的 AgentLoop（mock provider + fixture）
  当 调用 `end_session_compact(false)` 后再跑一轮 `run_turn`
  那么 该轮的 `TurnUsage.is_post_compact` 为真，且该轮不进稳态命中率窗口

场景: 压缩重热轮不影响稳态命中率
  测试:
    过滤: test_post_compact_turn_excluded_from_steady_rate
    层级: 单元
  假设 AgentLoop 已记录若干稳态轮后调用 `end_session_compact(false)`
  当 压缩后第一轮缓存命中率显著低于稳态
  那么 `steady_state_hit_rate` 排除该轮，不因其低命中而跌破稳态基线

### Rule: latch-flip-attribution-reachable — 门闩翻转归因可达

场景: 生产入口翻转门闩改变指纹（critical）
  标签: critical
  测试:
    过滤: test_agent_latch_flip_changes_fingerprint
    层级: 单元
  假设 一个 AgentLoop（mock provider）
  当 经 `set_latch("effort", "high")` 写入门闩后记录两轮
  那么 第二轮 `prefix_fingerprint.latches` 与首轮不同，且缓存破坏归因可归为 `LatchFlipped`

场景: 清空门闩使指纹回到空哈希
  测试:
    过滤: test_clear_latches_resets_fingerprint
    层级: 单元
  假设 AgentLoop 已写入至少一个门闩
  当 调用 `end_session_compact(true)` 重置门闩
  那么 此后 `latches_hash` 回到空集哈希，`prefix_fingerprint.latches` 与写入前一致

场景: 门闩首写锁定语义保持
  测试:
    过滤: test_latch_first_write_wins_via_agent
    层级: 单元
  当 经 `set_latch("mode", "a")` 后再 `set_latch("mode", "b")`
  那么 `latched("mode")` 仍为 `a`（首写锁定），直至重置

场景: 空键门闩写入被拒绝
  测试:
    过滤: test_set_latch_rejects_empty_key
    层级: 单元
  当 经 `set_latch("", "v")` 写入空键门闩
  那么 返回错误或该写入被忽略且 `latched("")` 仍为空（不产生脏门闩状态）

### Rule: system-prompt-rebuild-on-toolset-change — 工具集变化重建系统提示

场景: 工具集变化后系统提示重建且指纹改变（critical）
  标签: critical
  测试:
    过滤: test_toolset_change_rebuilds_system_prompt_via_loop
    层级: 单元
  假设 AgentLoop 已设系统提示且工具集随后变化
  当 触发工具集变化路径并经 `rebuild_system_prompt` 重建系统提示
  那么 下一轮请求的系统提示字节反映新工具集，且 `prefix_fingerprint.system_prompt` 相应改变

场景: 工具集未变化时系统提示保持冻结
  测试:
    过滤: test_system_prompt_stable_when_toolset_unchanged
    层级: 单元
  假设 AgentLoop 已设系统提示且工具集未变化
  当 跨多轮发起请求
  那么 `system_prompt` 字节不变（冻结语义不被重建路径破坏）

## 排除范围

- 027 压缩驱动器本体（自动压缩触发、摘要生成、fork 共享前缀）——属合约 027，本合约只接通标记钩子
- 缓存命中率 CI 门禁阈值与诊断报告格式（合约 020/051 覆盖）
- provider 侧缓存控制头/断点序列化（合约 021/028 覆盖）
- `/clear`/`/compact` 的 CLI 斜杠命令注册与按键处理（属命令系统合约 014/050，本合约只暴露 AgentLoop 钩子）
