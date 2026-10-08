spec: task
name: "shadow-075-m1r8-policy-and-turn-semantics"
inherits: project
tags: [m1, review-fix, execpolicy, core-loop, semantics, done]
depends: [shadow-007-permission-model, shadow-063-m1r7-process-substitution, shadow-002-core-loop, shadow-027-compaction]
estimate: 1d
---
## 意图

处置 M1 第八轮评审发现的两个语义一致性问题。(1) 算术展开拆词不一致（LOW，代码直证）：
`is_command_substitution_byte`（model.rs:413）对 `$((` 有算术豁免并文档声明「arithmetic expansion,
not command substitution, and never splits」，但 `is_control_byte`（model.rs:397）在**裸位置**
对 `$(` 一律命中（无 `$((` 豁免）——同一形态在双引号路径不拆、在裸位置拆，`echo $((1+1))`
被切成 2 段而降级为 ask，与自身文档语义冲突。(2) Compaction 事件 turn id 归属歧义（LOW）：
`compact_session`（agent/mod.rs:286）用 `next_turn_id()` 标记 Compaction 事件但**不递增**
`turn_counter`，下一条真实 turn 的 `UserPrompt` 与 run_turn 事件（turn_counter+1）与 Compaction
共享同一 turn id——audit 投影中压缩与用户 turn 无法区分归属，resume 的 turn_number max 语义
虽未破坏但事件分组歧义。两处均为小修，但修复必须**类级**：拆词豁免单源化、turn id 分配收口。

## 已定决策

- **算术豁免单源化**：`$((` 豁免逻辑收进 `is_control_byte` —— `b'$'` 分支改为
  `next == b'(' && bytes.get(i+2) != Some(&b'(')`（与 `is_command_substitution_byte` 的既有
  豁免**同一判定式**，提取为共享辅助或直接同形，禁止两份漂移的可能）；裸位置 `echo $((1+1))`
  单段、auto-allow 路径不受影响；`$(`（命令替换）在裸位置的拆分保持不变（061 语义）
- **turn id 分配收口**：`compact_session` 分配**专用** turn id：引入 `compaction_turn_id()`
  （如 `compact-{n}` 命名族，n 来自独立计数器或时间戳不可用则用 turn_counter 派生唯一段），
  Compaction 事件不再借用下一个真实 turn 的 id；`user_prompt_event` 与 `run_turn` 的
  turn_counter 语义不变（`turn_number` 解析器对非 `turn-` 前缀返回 0，`max()` 不受影响——
  需在测试中实证 resume 的 last_turn 不回退）
- 两处修复各带正负例测试；已冻结行为 061 拆词矩阵 066 压缩事件字段 零变化

## 边界

### 允许修改
- crates/shadow-execpolicy/src/model.rs（is_control_byte 豁免 + 测试）
- crates/shadow-core/src/agent/mod.rs（compact_session turn id + 测试）
- crates/shadow-core/src/compaction/**（compaction_events 签名按需配合，语义不变）

### 禁止做
- 不改 `is_command_substitution_byte` 的既有豁免与双引号拆词语义（061 冻结）
- 不改 `next_turn_id` / `turn_counter` / `set_turn_counter` 的公开语义（resume 续号依赖）
- 不改 `EventKind::Compaction` 字段（protocol 冻结面；turn_id 值变化不是 schema 变化）
- 不借机重构 split_segments 全函数（只动 `$` 分支判定式）

## 完成条件

### Rule: arithmetic-split-single-source — 算术展开豁免单源一致

场景: 裸位置算术展开不再拆词（critical）
  标签: critical
  测试:
    过滤: test_bare_arithmetic_expansion_not_split
    层级: 单元
  当 对 `echo $((1+1))`、`x=$((2*3))` 求值
  那么 split_segments 返回单段、classify 不因算术降级（echo 前缀保持 Safe 路径判定）

场景: 裸位置命令替换仍拆词（负例，061 不回归）
  测试:
    过滤: test_bare_command_substitution_still_splits
    层级: 单元
  当 对 `echo $(rm -rf /)` 求值
  那么 拆为多段且不放行（命令替换拆词语义不变）

场景: 双引号内行为不回归（负例）
  测试:
    过滤: test_double_quoted_arithmetic_unchanged
    层级: 单元
  当 对 `echo "$((1+1))"` 与 `echo "$(rm x)"` 求值
  那么 前者不拆、后者拆（is_command_substitution_byte 行为零变化）

场景: 两判定式结构一致（守卫）
  测试:
    过滤: test_arithmetic_exemption_single_source
    层级: 单元
  当 检查 is_control_byte 与 is_command_substitution_byte 的 `$` 分支
  那么 `$((` 豁免判定同形（fn_body 提取对比或共享辅助函数被两者调用），
  未来单边改动即失败

### Rule: compaction-turn-id-disjoint — Compaction 事件 turn id 与真实 turn 不相交

场景: Compaction 事件使用专用 turn id（critical）
  标签: critical
  测试:
    过滤: test_compaction_event_has_dedicated_turn_id
    层级: 单元
  假设 turn_counter = N 的 AgentLoop
  当 compact_session 执行
  那么 Compaction 事件的 turn_id 不等于 `turn-{N+1}`（下一个真实 turn 的 id），
  且属于 `compact-*` 命名族

场景: 压缩后下一个真实 turn id 不受影响
  测试:
    过滤: test_turn_id_after_compaction_unaffected
    层级: 单元
  假设 压缩已发生
  当 下一条 prompt 提交并 run_turn
  那么 UserPrompt 与 TurnStarted 仍为 `turn-{N+1}`（计数器不被压缩消耗）

场景: resume 的 last_turn 不因压缩事件回退（回归）
  测试:
    过滤: test_resume_last_turn_ignores_compaction_prefix
    层级: 集成
  假设 会话含 turn-3 的 turn 事件、compact-{x} 压缩事件、turn-4 的 turn 事件
  当 resume 并计算 last_turn（turn_number max）
  那么 last_turn = 4（compact 前缀解析为 0 不参与 max）

场景: 压缩忙时返回错误不静默（错误路径）
  测试:
    过滤: test_compact_busy_returns_error
    层级: 单元
  假设 Compactor 的锁被占用（compact 并发重入）
  当 compact_session 执行
  那么 返回 CompactionFailed（Busy）错误，turn_counter 与消息 store 零变化（失败路径不产生半状态；
  066 压缩事件字段与 061 拆词矩阵零变化 —— 已冻结行为回归锚点）

## 排除范围

- split_segments 引号状态机的其他形态（heredoc `<<`、`<<<` 等）——按 074 提取器一并评估，
  本合约只修 `$` 分支一致性
- 压缩自动触发与 token 阈值（027）
- turn id 的 wire schema 变化（turn_id 是字符串字段，值域扩展非 schema 变化；
  034 契约冻结面不动）
