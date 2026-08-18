# shadow 评审-修复收敛计划（当前周期：M3 八轮 + 115~116 修复）— 全部完成

M3 八轮评审 + shadow-115/116 修复合约实现并验证通过（2026-08-19）。
全 workspace：1002 tests / clippy 零警告 / fmt 通过，
115/116 lifecycle 各 3/3 PASS 零 skip，姊妹合约（100/104/102 等）零回归。

## 本周期状态（M3 R8 评审 + 115~116 修复）

| # | 事项 | 状态 |
|---|------|------|
| 1 | M3 八轮评审（靶标 8432f7d 修复 diff 096~111） | 完成：11 findings（见 R8 记录） |
| 2 | 修复合约 115~118 起草（lint 100% 零警告） | 完成（本周期实现 115~116，117~118 待下周期） |
| 3 | shadow-115 实现（压缩触发零拷贝） | 完成：3/3 lifecycle PASS |
| 4 | shadow-116 实现（warm-up 前缀成本对齐） | 完成：3/3 lifecycle PASS |
| 5 | 提交（含 task_plan/progress 同步） | 完成 |
| 6 | 记忆沉淀 | 完成 |

### 115 压缩触发零拷贝要点

- `compact_for_turn` 的 sent/unsent 从无条件 `to_vec()` 改为**借用切片**，
  借用作用域限定在 micro/threshold 触发调用块内（块返回 outcome 后借用结束，
  `&mut self` 应用在借用之外）；仅 restore 路径在轮触发后 `unsent.to_vec()` 一次。
- 无触发轮（绝大多数）对 messages 零深拷贝；`estimate_tokens_messages` 遍历为借用扫描。
- 结构守卫 `test_compact_for_turn_no_full_copy_when_idle`（函数体 to_vec 恰 2 次且均在
  restore 路径 + 触发传借用切片）+ 功能测试 `test_compact_for_turn_borrow_path_runs_turn`。
- 104 零回归：unsent user 保留语义原样通过。

### 116 warm-up 前缀成本对齐要点

- `warmup_message_prefix` 文档补注：resume 长会话首轮预热发送全量前缀（一次性成本，
  换取后续轮命中）；tool-first 形状下 warm-up marker 落最后 user 消息、真实请求 marker
  落最后消息——user 之后尾部段不预热，文档化接受（截断到最后 user 是唯一合法且
  保持工具对完整的截断）。
- 新增 `test_warmup_prefix_alignment_tool_tail`：tool-first resume 形状下 warm-up body
  与真实请求 body 到最后一 user 为止消息块字节一致（含 system/tools marker），
  工具对不拆散；`test_warmup_prefix_docs_note_cost` 结构守卫钉成本注释。
- 100 零回归：截断语义/降级路径原样通过。

## 下一候选阶段（未开始，等用户指令）

| 阶段 | 内容 | 状态 |
|------|------|------|
| 117~118 合约实现 | M3 八轮其余修复合约（compaction counter 种子化 / review 收尾） | 未开始 |
| pending 遗留 | PRD §6.7 bash shell_command_prefix、§6.8 keyboard-protocol | 未开始 |

## 历史周期归档索引

- M3 R8+R9（112~114 + 复评修复，4baa96a/a42b6fe）→ 完成（见上期 task_plan 归档）
