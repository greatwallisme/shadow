spec: task
name: "shadow-112-m3-role-alternation-timeout-chain"
inherits: project
tags: [m3, review-fix, core, class-level, role-alternation, done]
depends: [shadow-107-m3-placeholder-dedup-any-assistant, shadow-099-m3-role-alternation-after-failure]
estimate: 1d
---

## 意图

处置 M3 八轮评审最高危 finding：**角色交替保证在超时/取消路径断裂**——整轮超时切断工具执行段后，store 尾部为 unsent `assistant_tool_calls`（无 tool_result）；下一轮 CLI 已注入新 prompt 后，`run_turn` 起始的 `prune_orphaned_tool_calls` 移除该 orphan → wire 上 `[user q1, user q2]` 相邻 → Anthropic "roles must alternate" 硬 400；失败轮占位符注入点在 provider 失败 arm，请求已发出救不了。

事实链：超时切断（drive_turn 工具段 await 中 timeout，agent/mod.rs:711）→ store 尾部 unsent assistant_tool_calls（808-811 push 后未 backfill）；CLI 先 `submit_prompt`/`inject`（interactive.rs:363）再 `run_turn`（378）→ `run_turn` 起始 `prune_orphaned_tool_calls`（agent/mod.rs:675，is_orphan=unsent+assistant+tool_calls 非空+backfilled 不足）移除 content-less orphan → 请求带 `[user q1, user q2]`。R6 099 决策（Cancelled/TimedOut 不注入：future 被 drop 到不了注入点）与 R7 107 角色去重（尾部任意 assistant 即跳过）的交互盲区。

**测试形状推导（R8 反思强制前置①）**：107 的既有测试 `test_failure_after_assistant_tool_calls_no_placeholder` 手工 `mark_sent` 构造尾部——该形状不会被 prune（is_orphan 要求 index ≥ sent_count），与真实超时形状（unsent orphan）不符——本合约所有测试必须从真实触发序列（超时切断 → 注入 → run_turn → prune）推导形状，禁止手工构造与触发序列不符的消息状态。

## 已定决策

- **相邻角色补偿（agent 层，不侵入 store）**：实现位置在 `run_turn` 起始（`prune_orphaned_tool_calls` 之后）——检测 store 中相邻同角色对，在**两者之间**插入 assistant 占位符（复用 099 占位符格式并 `mark_sent`）；占位符格式属于 agent 层，`MessageStore`（context crate）不得耦合 099 的占位符文本——相邻角色不变量在**每个 store 修改路径**（prune/inject/占位符注入/压缩 restore）之后成立。
- **超时轮的下轮请求形状守卫**：`run_turn` 起始在 `prune_orphaned_tool_calls` 之后断言/保证 store 最后两条消息不同角色（user,user 或 assistant,assistant 均禁止）——以**角色交替不变量**为类级约束，不依赖具体修复点（prune 补偿或 run_turn 起始注入皆可，实现任选）。
- **测试形状纪律（R8 反思①）**：新测试用 `with_turn_timeout` 极短 + 慢工具/延迟 provider 制造**真实超时切断形状**（unsent orphan），再注入新 prompt 运行下一轮，断言请求（捕获 provider）无同角色相邻——107 的既有 sent 形状测试保留但补注"非真实触发形状，仅测注入点行为"。
- **零回归纪律**：099/107 既有场景原样通过——`test_cancel_and_timeout_do_not_inject_assistant`（超时轮自身不注入的语义保留）、`test_failure_after_assistant_tool_calls_no_placeholder`、`test_failed_turn_injects_assistant_error_message`、`test_failure_injection_deduplicated`。

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs（prune 补偿 / run_turn 起始交替检查 / 测试）
- crates/shadow-core/src/context/mod.rs（若需暴露相邻角色检查辅助，仅当实现需要）
- crates/shadow-core/src/agent/mod.rs 测试

### 禁止做
- 不允许 wire 请求出现 `[user, user]` 或 `[assistant, assistant]` 相邻（角色交替不变量即完成条件）
- 不允许测试用手工 mark_sent 形状替代真实超时切断形状（测试形状必须从触发序列推导）
- 不允许改动 099 的"超时轮自身不注入"语义（占位符是下轮保护，不是超时轮内动作）
- 不允许改动 `prune_orphaned_tool_calls` 的孤儿判定语义（移除对象不变，只补偿交替）

## 完成条件

场景: 超时切断工具段后下轮请求无同角色相邻（critical）
  测试:
    过滤: test_timeout_dropped_tool_segment_next_request_alternates
    层级: 单元
  假设 短整轮超时 + 慢工具执行（真实切断形状）
  假设 注入 q1 并运行第一轮（工具段被超时切断，尾部为 unsent assistant_tool_calls）
  当 注入 q2 并运行第二轮（捕获 provider 请求）
  那么 请求消息无同角色相邻对
  并且 最后一条消息 role 为 user（q2 为最新 prompt）

场景: prune 移除 orphan 后补偿 assistant
  测试:
    过滤: test_prune_orphan_restores_alternation
    层级: 单元
  假设 store 尾部为 unsent content-less assistant_tool_calls（超时切断形状）
  当 注入新 user 消息并运行 run_turn（prune 触发）
  那么 prune 后 store 最后两条消息角色不同
  并且 请求中无同角色相邻对

场景: 超时轮自身不注入保留（零回归）
  测试:
    过滤: test_cancel_and_timeout_do_not_inject_assistant
    层级: 单元
  当 整轮超时发生（既有场景 `test_cancel_and_timeout_do_not_inject_assistant`、`test_failure_after_assistant_tool_calls_no_placeholder`、`test_failed_turn_injects_assistant_error_message`、`test_failure_injection_deduplicated` 原样通过）
  那么 该轮 store 不增加 assistant 消息（占位符是下轮保护）

<!-- lint-ack: external-io-error-strength — 超时/失败路径经 ScriptedProvider 延迟与整轮超时夹具模拟，provider/时钟即被测行为面，无真实外部 I/O -->
<!-- lint-ack: verification-metadata-suggestion — 超时切断形状与请求捕获由脚本化夹具计算验证，无需人工审核 -->
<!-- lint-ack: bdd-rule-grouping — 场景按交替不变量维度平铺 -->

场景: user 尾部失败仍注入占位符（零回归）
  测试:
    过滤: test_failed_turn_injects_assistant_error_message
    层级: 单元
  当 尾部为 user 的轮失败
  那么 追加 assistant 占位符并 mark_sent
