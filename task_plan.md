# shadow 评审-修复收敛计划（当前周期：M3 八轮 + 117~118 修复）— 全部完成

M3 八轮评审 + shadow-117/118 修复合约实现并验证通过（2026-08-19）。
全 workspace：1011 tests / clippy 零警告 / fmt 通过，
117 lifecycle 4/4、118 lifecycle 5/5 PASS 零 skip，姊妹合约（106/110/109 等）零回归。

## 本周期状态（M3 R8 评审 + 117~118 修复）

| # | 事项 | 状态 |
|---|------|------|
| 1 | M3 八轮评审（靶标 8432f7d 修复 diff 096~111） | 完成：11 findings（见 R8 记录） |
| 2 | 修复合约 112~118 起草（lint 100% 零警告） | 完成（112~118 全部实现闭环） |
| 3 | shadow-117 实现（compact counter 种子化） | 完成：4/4 lifecycle PASS |
| 4 | shadow-118 实现（五条收尾） | 完成：5/5 lifecycle PASS |
| 5 | 提交（含 task_plan/progress 同步） | 完成 |
| 6 | 记忆沉淀 | 完成 |

### 117 compact counter 种子化要点

- `set_compact_counter`（与 set_turn_counter 同构）+ `compaction::last_compact_index`
  推导单源（事件流最高 compact-N 数值后缀，非数字忽略，无匹配 0）。
- run.rs resolve_session 与 interactive.rs resume 分支在 set_turn_counter 旁成对种子化。
- 守卫 test_compact_counter_seeding_guard（两文件 setter 成对 + 从 loaded 流推导）。
- 测试坑：种子化后 50 轮各自触发压缩把计数器推到 54——断言改钉「种子化后首个压缩轮」= compact-4。

### 118 五条收尾要点

- (a) micro/threshold 压缩后 last_assistant_at 重置——短间隔不再因旧时间戳冗余触发
  （测试：micro 后短间隔轮无 Compaction）。
- (b) wire_runtime_capabilities 改返回 (AgentLoop, Arc<ToolContext>) 元组——harness
  持装配后 context，context().subagent 为 Some；5 调用点更新；签名 &Arc 避
  needless_pass_by_value（R7 教训复用）。
- (c) resolve_session 返回 (id, events) 元组——attach_compaction_inputs 接收已加载
  事件，消除二次 store.load；守卫 test_resume_attach_uses_loaded_events。
- (d) file_state_from_events 改 HashSet 去重 + 排序（O(n) 确定性）。
- (e) DreamPass 先校验后写两遍——非法名中止不产生部分写；测试用 good-topic.md
  含相对日期，旧实现先重写 good 再失败 → 内容变化必红（topic_files 排序保证次序）。

## 下一候选阶段（未开始，等用户指令）

| 阶段 | 内容 | 状态 |
|------|------|------|
| pending 遗留 | PRD §6.7 bash shell_command_prefix、§6.8 keyboard-protocol | 未开始 |

## 历史周期归档索引

- M3 R8~R11（112~116 + 复评修复，4baa96a/72c7489）→ 完成（见上期 task_plan 归档）
