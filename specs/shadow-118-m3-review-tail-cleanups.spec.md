spec: task
name: "shadow-118-m3-review-tail-cleanups"
inherits: project
tags: [m3, review-fix, core, cli, sdk, memory, class-level, cleanup]
depends: [shadow-110-m3-compaction-inputs-production-wiring, shadow-109-m3-memory-index-name-coordinates]
estimate: 0.5d
---

## 意图

处置 M3 八轮评审五条低严重度 findings（一次收尾）：(a) micro 压缩后 `last_assistant_at` 未重置——已压缩小会话在下次长空闲轮可能冗余再触发 micro；(b) SDK `AgentHarness` 保存原 context Arc（subagent=None）而内部 agent 运行在 clone+注入的 context——`harness.context()` 与执行上下文不一致；(c) `run()` 的 `attach_compaction_inputs` 对 resume 会话二次 `store.load`（resolve_session 已加载）；(d) `file_state_from_events` 线性 contains 去重 O(n²)；(e) DreamPass 合并写循环遇后续条目的非法名中止时，已写 topic 文件无索引重建（部分写无原子性，103 引入的校验中止叠加在既有 fs 错误部分写上）。

事实链：(a) `compact_for_turn` micro 触发后 `last_assistant_at` 不更新（agent/mod.rs:349-383）；(b) `AgentHarness::new`（harness.rs:52-66）保存传入 Arc、装配内部 clone；(c) `attach_compaction_inputs`（run.rs）内 `store.load`；(d) `file_state_from_events`（compaction/mod.rs:641-657）`read.contains` 线性查找；(e) memory lib.rs:429-438 合并写循环遇 `InvalidName` 中止。

## 已定决策

- **(a) last_assistant_at 重置**：micro 触发（压缩已发生）后 `self.last_assistant_at = Some(self.clock.now())`——已压缩小会话不再因旧时间戳冗余触发；threshold 触发同置。
- **(b) harness context 一致（唯一实现）**：`AgentHarness` 改持内部装配后的 context（`wire_runtime_capabilities` 返回带 runner 的 context 或新增访问器），`context()` 返回执行上下文——不采用"文档化差异"选项（测试无法机械判定文档），实现唯一。
- **(c) 数据源统一**：`attach_compaction_inputs` 改为接收已加载事件——`resolve_session` 改为返回 `LoadedSession`（或 run() 的 resume 分支直接使用 `seed_from_session` 的产物传给 attach），与 interactive resume 分支同源，消除二次 `store.load`。
- **(d) O(n) 去重**：`file_state_from_events` 用 `HashSet` 去重后排序（确定性）——超长会话 O(n)。
- **(e) DreamPass 先校验后写**：合并循环拆为两遍——第一遍校验全部 consolidated 条目的名字（`safe_topic_name` 全量），全部合法才进入第二遍写入+索引行——非法名中止不产生部分写（fs 错误的部分写保留为已文档化残余，不扩大范围）。
- **零回归纪律**：110/109 既有场景原样通过——`test_auto_compaction_fires_in_turn`、`test_sdk_harness_wires_runtime_capabilities`、`test_append_same_topic_dedups_index`、`test_memory_dream_phase_sanitizes_names_too`。

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs（last_assistant_at 重置 + 测试）
- crates/shadow-sdk/src/harness.rs（context 一致 + 测试）
- crates/shadow-cli/src/run.rs（attach 数据源 + 测试）
- crates/shadow-core/src/compaction/mod.rs（HashSet 去重 + 测试）
- crates/shadow-memory/src/lib.rs（DreamPass 先校验后写 + 测试）

### 禁止做
- 不允许压缩后 last_assistant_at 保持旧值（冗余 micro 即半完成形态）
- 不允许 `harness.context()` 与执行上下文不一致（暴露差异即缺陷）
- 不允许 resume 路径二次全量 load（数据源单次）
- 不允许 DreamPass 校验失败后留下无索引的已写文件（先校验后写）

## 完成条件

场景: micro 触发后 last_assistant_at 重置（critical）
  测试: test_micro_compaction_resets_idle_clock
  假设 micro 触发后再次长空闲
  当 下一轮运行
  那么 不因旧时间戳冗余触发 micro（last_assistant_at 已更新）

场景: harness context 与执行一致
  测试: test_sdk_harness_context_matches_execution
  当 构建 AgentHarness
  那么 context() 的 subagent 字段为 Some（持有装配后的执行 context）

场景: resume file_state 数据源单次加载
  测试: test_resume_attach_uses_loaded_events
  当 检查 run.rs 的 attach 调用
  那么 传入 resolve_session 已加载的事件（无二次 store.load）

场景: file_state 去重确定性
  测试: test_file_state_from_events_dedup_deterministic
  当 事件含重复 spilled 路径
  那么 read 列表去重且排序稳定

场景: DreamPass 非法名不部分写（异常路径）
  测试: test_dream_pass_validate_before_write
  假设 consolidated 含 [good-a, bad-name]
  当 运行 dream pass（既有场景 `test_auto_compaction_fires_in_turn`、`test_sdk_harness_wires_runtime_capabilities`、`test_append_same_topic_dedups_index`、`test_memory_dream_phase_sanitizes_names_too` 原样通过）
  那么 返回 InvalidName 且 good-a.md 未落盘（先校验后写）

> **2026-09-02 修订注记（shadow-180）**：纯代码 DreamPass 随 dream LLM 反思
> 升级退役后，「先校验后写」不变量迁移到 LLM pass 的确定性 settle 后置步
> （LLM 产出全部主题名的 safe_topic_name 全量校验通过才落盘 + 重建索引，
> 见 shadow-180 完成条件）。本场景的测试载体随实现迁移，不变量本身不废。

<!-- lint-ack: verification-metadata-suggestion — 去重确定性与先校验后写由事件/文件夹具计算验证，无需人工审核 -->
<!-- lint-ack: bdd-rule-grouping — 场景按五条收尾项维度平铺 -->
