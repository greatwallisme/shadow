spec: task
name: "shadow-073-m1r8-compact-fork-continuation"
inherits: project
tags: [m1, review-fix, session, compaction, wiring, done]
depends: [shadow-066-m1r7-compaction-fork-wiring, shadow-003-session-persistence, shadow-065-m1r7-interactive-persist]
estimate: 1.5d
---
## 意图

处置 M1 第八轮评审发现的 `/compact` fork 孤儿断层（CONFIRMED，探针实证）。合约 066 已接通
`/compact → store.fork → child 会话写入 Compaction 事件`，但 `run_compact_command` 的返回值只携带
events，fork 出的 **child session id 被丢弃**；交互事件循环持有按值传入的 `session_id` 且无任何
重赋值点（interactive.rs:313 派发处、169-214 实现）。探针实证：`/compact` 后提交下一条 prompt，
`UserPrompt` 落在 **PARENT**（parent 6 事件），child 文件只含 Compaction 事件、永不再被追加。后果：
(a) `resume(parent)` 重放完整未压缩历史，压缩的 token 预算目的在下次 resume 时静默失效；
(b) 每次 `/compact` 留一个死 fork 文件累积；(c) 066 声明的「compacted continuation writes into
the child session」不成立。本合约把「压缩后续写切换到 child」做成**会话指针切换类**修复：压缩命令
必须返回/更新活动会话指针，且该切换被不变量守卫覆盖，未来任何「创建子会话的命令」不得再孤儿化。

## 已定决策

- `run_compact_command` 签名改为借用并更新活动会话指针：`session_id: &mut Option<String>`
  （或返回 `CompactOutcome { events, session_id }` 由调用方回写，二选一以实现自然为准，但
  **调用方必须回写**，不允许返回值丢弃 child id）
- fork 成功且 Compaction 事件已写入 child 后，交互循环的**所有后续持久化**（`persist_user_prompt`、
  turn `append_batch`、失败 turn 的 `persist_failed_turn`、下一次 `/compact` 的 fork 父）一律使用
  child id —— 通过切换后的同一 `session_id` 变量自然达成，不引入第二份会话 id 状态
- 无会话存储（`store == None` / `session_id == None`）时行为不变：内存压缩、无 fork、无持久化
- fork 或 Compaction 事件持久化失败时：错误照旧报给用户，**活动会话指针不切换**（保持 parent），
  且错误信息携带失败的会话 id —— 半切换（child 建了但指针没换 / 指针换了但事件没落盘）是禁止态
- rpc `agent.compact` 无会话存储，不受本合约影响（066 已显式豁免）
- 复用合约 066 既有 fork/fork_point/续号语义，不改 `SessionStore::fork`、`append`、`append_batch`
  的任何 store 语义

## 边界

### 允许修改
- crates/shadow-cli/src/interactive.rs（run_compact_command 签名 + event_loop 会话指针切换 + 测试）
- crates/shadow-cli/tests/invariant_guards.rs（新增孤儿化守卫，见完成条件）
- crates/shadow-core/** 与 crates/shadow-rollout/** **仅在**守卫需要生产侧可测入口时做最小暴露
  （如 run.rs 已有 `reconstruct_for_guards` 先例）；不得改 store 语义

### 禁止做
- 不改 `SessionStore::fork` / `append` / `append_batch` / resume 的语义与续号规则（066/003 冻结）
- 不引入「双会话并行写」：切换后 parent 不再接收任何事件（除下一次 fork 以 parent 为父时读取）
- 不把会话指针切换逻辑复制到 rpc/serve（rpc 无会话存储；serve 侧接入属 029 范围）
- 不做自动压缩触发（027 范围）、不做 `/clear`（014 范围）
- 不新建第二个 fork 包装函数绕过既有 `store.fork`

## 完成条件

### Rule: compact-switches-active-session — 压缩后活动会话指针切换到 child（类级）

「创建子会话的命令必须切换活动指针」按类约束：任何产生新会话 id 的路径（当前仅 /compact fork，
未来含 fork 类命令）修复后必须让后续持久化落到新会话；守卫按类扫描，不按命令名枚举。

场景: /compact 后下一条 prompt 写入 child 会话（critical）
  标签: critical
  测试:
    过滤: test_compact_switches_session_and_next_prompt_writes_child
    层级: 集成
  假设 交互路径含 store 与父会话（父会话已有若干事件）
  当 先执行 /compact（fork 成功、Compaction 事件写入 child），再提交一条新 prompt
  那么 UserPrompt 事件落在 child 会话文件（parent 不再增长），且 child 的 resume
  返回 父前缀 + Compaction + UserPrompt，seq 全链无碰撞

场景: 压缩后的后续 turn 事件批量写入 child
  测试:
    过滤: test_post_compact_turns_append_to_child
    层级: 集成
  假设 /compact 已完成切换（活动指针为 child）
  当 运行一个完整 turn（成功路径 append_batch）与一个失败 turn（persist_failed_turn）
  那么 两类事件的 seq 均从 child 的 fork_point + own_events + 1 续号，parent 文件字节不变

场景: 连续两次 /compact 形成 fork 链
  测试:
    过滤: test_repeated_compact_forks_from_child
    层级: 集成
  假设 第一次 /compact 后活动指针为 child1
  当 第二次 /compact 执行
  那么 第二次 fork 以 child1 为父（不是最初 parent），fork 链 resume 端到端
  （祖先后缀无过度包含），无孤儿文件残留（每个中间 child 都被自己的后续写活跃或为链节点）

场景: fork 失败时指针不切换且错误可见（错误路径）
  测试:
    过滤: test_compact_fork_failure_keeps_parent_session
    层级: 单元
  假设 store.fork 将失败（如父会话文件损坏）
  当 执行 /compact
  那么 错误报给用户、活动指针保持 parent、后续 prompt 仍写 parent、无半切换状态

场景: Compaction 事件持久化失败时指针不切换（错误路径）
  测试:
    过滤: test_compact_event_persist_failure_no_half_switch
    层级: 单元
  假设 fork 成功但 append_batch(child, compaction_events) 将失败
  当 执行 /compact
  那么 返回错误、活动指针保持 parent（child 文件已存在但不再被引用）、后续持久化仍写 parent

场景: 无会话存储时行为不变（负例）
  测试:
    过滤: test_compact_without_store_compacts_in_memory
    层级: 单元
  假设 store 为 None（或 session_id 为 None）
  当 执行 /compact
  那么 仅内存压缩生效（消息被替换、Compaction 事件返回给渲染层），无文件操作、无指针语义

场景: rpc agent.compact 豁免不回归（负例，066 豁免决策的覆盖）
  测试:
    过滤: test_rpc_compact_stores_no_session
    层级: 单元
  假设 rpc 模式（无会话存储）的 agent.compact 处理
  当 触发压缩
  那么 不做 fork、不写任何会话文件（rpc 豁免语义保持，本合约的指针切换不适用于 rpc）

### Rule: no-orphaned-session-fork — 会话 fork 孤儿化不变量守卫（072 常驻类）

本规则进 `invariant_guards.rs` 常驻：按**类**检测「创建子会话但调用方未消费返回的 id」，
与命令名解耦（未来任何 fork 类命令自动被覆盖）。

场景: 守卫抓回本断层（守卫有效，阳性证明）
  标签: critical
  测试:
    过滤: test_guard_detects_dropped_fork_session_id
    层级: 单元
  假设 守卫对生产源码（非测试段）扫描 fork 调用点与其返回值消费
  当 对修复前的形态（fork 返回值被丢弃、session_id 无重赋值）运行守卫
  那么 该调用点被标记违反（证明守卫能抓本类断层，非空转）

场景: 修复后守卫通过（阴性证明）
  测试:
    过滤: test_guard_fork_session_id_consumed_after_fix
    层级: 单元
  当 对修复后的 interactive.rs 生产源码运行同一守卫
  那么 无违反报告

场景: 切换语义被结构性约束（指针切换不可绕过）
  测试:
    过滤: test_compact_command_signature_requires_session_slot
    层级: 单元
  当 检查 run_compact_command（或等价入口）的签名与非测试调用点
  那么 签名含可变会话指针（&mut Option<String> 或等价回写通道），且每个非测试调用点
  在 fork 成功路径上回写 —— 源码级结构断言（沿 072 non_test.contains 手法）

## 排除范围

- rpc/serve 模式的压缩会话切换（rpc 无会话存储；serve 属 029 演进）
- 自动压缩触发与压缩阈值（合约 027）
- fork 链的 GC / 死 child 文件清理策略（文件即状态，003 边界；本合约只保证不再**产生**孤儿）
- store 层 fork/resume 语义改动（003/066 冻结）
