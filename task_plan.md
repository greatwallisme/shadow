# shadow 评审-修复收敛计划（当前周期：M3 八轮 + 112~114 修复）— 全部完成

M3 八轮评审 + shadow-112/113/114 修复合约实现并验证通过（2026-08-19）。
全 workspace：996 tests / clippy 零警告 / fmt 通过，
112/113/114 lifecycle 各 4/4 PASS 零 skip，姊妹合约（099/104/105/107 等）零回归。

## 本周期状态（M3 R8 评审 + 112~114 修复）

| # | 事项 | 状态 |
|---|------|------|
| 1 | M3 八轮评审（靶标 8432f7d 修复 diff 096~111，agent≤1 内联 + 唯一 1 sweep agent） | 完成：11 findings（4 CONFIRMED + 7 PLAUSIBLE），最重=超时切断→prune→[user,user]→Anthropic 400 |
| 2 | 修复合约 112~118 起草（类级绑定，lint 100% 零警告） | 完成（本周期实现 112~114，115~118 待下周期） |
| 3 | shadow-112 实现（角色交替超时链） | 完成：4/4 lifecycle PASS |
| 4 | shadow-113 实现（工具轮结果可达性） | 完成：4/4 lifecycle PASS |
| 5 | shadow-114 实现（micro 保留 file-state） | 完成：4/4 lifecycle PASS |
| 6 | 提交（含 task_plan/progress 同步） | 完成 |
| 7 | 记忆沉淀（shadow-m3-review-round8-fixes.md） | 完成 |

### 112 角色交替超时链修复要点

- `run_turn` 起始 prune 之后新增 `ensure_role_alternation`：扫描相邻同角色对——
  `[user, user]` 之间插 assistant gap-filler（复用 099 纯文本形态），
  `[assistant, assistant]` 丢弃 unsent 后成员（prune 已清其 tool_calls 的残留）。
- `MessageStore::mark_prefix_sent(count)` 新增：filler 跨 sent 边界时冻结 filler、
  保留 live prompt unsent（104 unsent 保留语义不受损）。
- 测试形状纪律：新测试从真实触发序列推导（with_turn_timeout 30ms + SlowTool 200ms
  切断工具段 → unsent orphan → prune → 补偿），107 既有 sent 形状测试补注
  「非真实触发形状，仅测注入点行为」。

### 113 工具轮结果可达性修复要点

- `run_child` 回落分支数据源从 `child.messages()` 最后 assistant content（判据成立时
  恒 None 的死源）改为 `cap_events` 之后事件流的 ToolResult 载荷聚合
  （Inline 文本 / Spilled 路径引用），独立预算计费后注入。
- 工具轮子代理（provider 只发 tool_call）迭代耗尽从硬失败改为软完成：
  `ToolIterationsExhausted && !saw_text_delta` → last_events 补入事件流 → 回落聚合。
- 保留测试名 `test_tool_only_turn_final_survives_independent_budget`（097 selector
  引用）只改断言体；新增 summary/budget 两测试；105 文本轮行为零回归。

### 114 micro 压缩保留 file-state 修复要点

- `drop_stale_tails` 不再只保留首条 system：`system_end` 之前全部 leading system
  （summary + file-state 公告）进 kept 前缀，非 system 尾窗 tail_start 语义不动。
- `apply_compaction_outcome` 合并 file_state：outcome 非空（full/session-memory）
  替换 self，为空（micro）保留 self 现值——self 与 outcome 永不脱节。
- 测试构造真实管线：非空 file_state 接线 → 阈值轮放置公告 → 空闲跨
  TIME_BASED_IDLE 触发 micro → 公告与 spilled 路径完好；撤修复必红。

## 下一候选阶段（未开始，等用户指令）

| 阶段 | 内容 | 状态 |
|------|------|------|
| 115~118 合约实现 | M3 八轮其余修复合约（compaction 触发零拷贝 / warm-up 前缀成本对齐 / compaction counter 种子化 / review 收尾） | 未开始 |
| pending 遗留 | PRD §6.7 bash shell_command_prefix、§6.8 keyboard-protocol | 未开始 |

## 历史周期归档索引

- M2 七轮 + 089（b5d7fd9）→ M2 R4-fix 完成（见上期 task_plan 归档）
