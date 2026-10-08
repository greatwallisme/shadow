spec: task
name: "shadow-070-m1r7-cli-efficiency"
inherits: project
tags: [m1, review-fix, efficiency, done]
depends: [shadow-009-cli-modes, shadow-048-m1r4-cli-modes]
estimate: 1d
---
## 意图

处置 M1 第七轮评审发现的交互 resume 双重读取（CONFIRMED）。resume 的交互启动把同一会话 JSONL
读 + parse 两次：`build_agent` → `seed_from_session` → `SessionStore::resume`（interactive.rs:102-105）载入会话
注入 agent；随后 `restore_events`（interactive.rs:46-54）用**新建的** `SessionStore` 对同一会话再 `resume` 一次
供渲染。长会话（JSONL 可达 MB，上限 512MB）在启动路径付 2× 全文件读 + 2× serde 事件解析 + 2× fork 父链遍历，
恰好是最慢的会话在启动时付出双倍时间到首帧。本合约让 seed 路径把已加载的事件回传给渲染侧，resume 只读一次。

## 已定决策

- `seed_from_store`（shadow-cli/src/run.rs:207）返回已加载的会话事件（现返回 `usize` last_turn；改为返回
  `(usize, Vec<Event>)` 或 `LoadedSession`，命名按实现调整），`seed_from_session` 相应透传
- `build_agent` 把 seed 返回的事件通过出参/返回值交给 `run_tui`，渲染侧直接用该事件集构建 `Model`，删除
  `restore_events` 对 `SessionStore::resume` 的第二次调用（函数删除或不再被调用）
- resume 路径自此单次读文件、单次解析、单次 fork 父链遍历；fresh session（空文件）不再触发第二次 resume
- 渲染事件集与 `store.resume(id).events` 逐项一致（行为不回归）

## 边界

### 允许修改
- crates/shadow-cli/src/interactive.rs（build_agent / run_tui / restore_events 移除）
- crates/shadow-cli/src/run.rs（seed_from_store / seed_from_session 返回值扩展）

### 禁止做
- 不改变 resume 语义：渲染事件必须等于 `store.resume(id).events`（顺序与内容逐项一致）
- 不改变 seed 的 wire 前缀重建（`restore_messages` + `set_turn_counter` 行为不变）
- 不改变 fresh session 的创建路径与持久化行为
- 不引入对会话事件的双重过滤/转换（渲染集与 resume 集同源）

## 完成条件

### Rule: single-read-resume — resume 对同一会话至多一次读+解析（类级）

本规则把「resume 启动对同一会话文件至多一次读 + 一次解析 + 一次重建」作为**一个类**约束：seed 返回已加载
事件、渲染复用同一结果；任何 resume 路径新增第二次 `store.resume` 即违反，结构守卫与行为测试双绑定。

场景: seed 返回的事件与 store.resume 逐项一致（critical）
  标签: critical
  测试:
    过滤: test_seed_returns_events_matching_store_resume
    层级: 单元
  假设 一个含若干事件的会话
  当 seed_from_store 返回该会话
  那么 返回事件集与 `store.resume(id).events` 逐项一致（seq/kind/turn_id 相同）

场景: 渲染侧使用 seed 事件且不再二次 resume（结构约束）
  测试:
    过滤: test_resume_restores_without_second_resume_call
    层级: 集成
  当 解析 interactive.rs 生产源码（非测试段）
  那么 不包含对 `SessionStore::resume` 的调用（restore_events 已移除），
  渲染事件来自 seed 返回值

场景: 一次 resume 启动只读文件一次（行为证明）
  测试:
    过滤: test_resume_startup_reads_file_once
    层级: 集成
  假设 一个含 N 条事件的会话与可计数的读路径（文件读调用计数探针）
  当 完整 resume 启动（seed + 渲染构建）
  那么 读文件次数为 1（非 2），解析次数为 1

### Rule: resume-render-equivalent — 渲染输出不回归

场景: resume 渲染的历史与 store 一致
  测试:
    过滤: test_resume_renders_restored_history
    层级: 集成
  假设 一个含多事件会话（含 UserPrompt/TextDelta/ToolCall/ToolResult）
  当 经 resume 路径构建 Model
  那么 Model 消费的事件序列与 store.resume 事件序列一致（渲染历史完整，不丢不重）

### Rule: resume-error-path-preserved — resume 失败路径保持

场景: 未知/损坏会话的 seed 仍返回错误且不落空渲染
  测试:
    过滤: test_resume_seed_error_surfaces
    层级: 单元
  假设 一个不存在或损坏的会话 id
  当 seed_from_store 加载该会话
  那么 返回错误（非空成功、不吞错），调用方按既有失败路径给出诊断退出；不产生空渲染误以为成功

## 排除范围

- 交互模式提示持久化缺口（合约 065 覆盖）
- 会话读侧的 torn-tail / 迁移 / fork 父链遍历语义（合约 003/046 覆盖）
- TUI 渲染侧每帧效率（合约 071 覆盖）
