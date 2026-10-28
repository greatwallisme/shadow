- 这轮重构已经明显推进到“正确方向”
- 关键分层思路已经出现：trigger / outcome / finalize / event
- 但还没有完全完成“所有状态修改都被统一到最终 finalizer”的闭环
- 也就是说：它已经从“散落状态写回”走向了“统一 pipeline”，但还没完全到位

所以结论是：

- 这是“有明显进步的重构”
- 但还没有完全达到“最终收口”的要求
- 现在最需要做的，不是继续扩展功能，而是把最终状态写回单点化，并把行为统一成 clear invariant

---

1. 这轮重构的总体判断

我给它的总体评价是：

- 方向：正确
- 进度：中后期，已经接近最终形态
- 代码质量：明显比之前强
- 稳定性提升：明显
- 最后一道门槛：还没彻底跨过去

说白了：它已经从“各分支各写状态”转向“有统一化倾向”，但还没有完全收敛成“单一状态 finalizer + 统一失败处理”。

---

2. 目前代码里，哪些点已经做对了

下面这些点我认为是已经正确完成的，值得保留：

- 触发语义明确化
  - 你们已经开始把 trigger 作为显式语义对象来处理，而不是靠 if 语句天然感知
- state mutation 的收敛意识已经形成
  - 你们已经在很多注释和代码里强调：
    - “single finalization”
    - “one helper, one invariant”
    - “shared finalization tail”
  - 这说明你们已经意识到，状态写回不能再散在多个地方
- 错误处理和 breaker 已经有明确的设计
  - `auto_compact_failures`
  - breaker open
  - Busy 不记 breaker
  - SummaryFailed / BaseOverBudget 记 breaker
- event / diagnostics 与状态改写已开始拆离
  - 例如 `emit_compaction_failed`, `emit_reactive_diagnostic` 这类方法已经明显偏事件层

这几个点都说明：方向没错，而且你们已经做了大量正确的工程动作。

---

3. 当前最大的未完成点

虽然方向是正确的，但当前文件还存在几个“没有完全收口”的地方。下面这些是核心问题。

3.1 仍然有大量 state mutation 在分支内发生

我还是能看到以下过程在多个分支中出现：

- `self.messages = ...`
- `self.file_state = ...`
- `self.finish_store_replacement(...)`
- `self.request_cache = None`
- `self.collapse_store.clear()`
- `self.last_assistant_at = Some(...)`
- `self.auto_compact_failures += 1`
- `self.end_session_compact(false)`

这些逻辑主要出现于：

- `compact_session`
- `compact_partial_session`
- `run_recovery_compaction`
- `compact_for_turn`
- `restore_unsent`
- `apply_compaction_outcome`
- `collapse_drain`
- `finish_store_replacement`

这里的关键问题不是“这些函数做错了”，而是“这些函数还在直接改 state”。

也就是说，虽然你们已经大量抽取 helper 和 finalizer，但这个文件在结构上还没有完全达到：
- 所有成功路径都只能通过唯一 finalizer
- 所有失败路径都只能走统一 failure handler

这还没有完全锁死。

---

3.2 `finish_store_replacement` 还不够“真 finalizer”
它的名字很好，但它现在仍然担负了过多职责：

- 有时用于 rebuild
- 有时用于 reset
- 有时用于 micro drain
- 有时用于 partial
- 有时用于 clear session

这说明它已经很强，但它仍然不是“唯一真相源”的严格形式。

严格来说，`finish_store_replacement` 这种 helper 是好东西，但它最好是：
- finalizer 的一个内部子步骤
- 而不是多个业务路径中的混用实现

换句话说，现在它已经不是“完全错误”，但还没达到“严格单点收口”的标准。

---

3.3 `apply_compaction_outcome` 这一类 helper 还在承载写状态的职责
这点非常关键。

在最新版本里，`apply_compaction_outcome` 仍然直接做了以下状态修改：

- self.messages = MessageStore::new()
- self.messages.push(...)
- self.finish_store_replacement(...)
- self.file_state = outcome.file_state.clone()

这个函数本质上仍然是“状态写回器”，不是“纯 outcome consumer”。

这就说明：你们已经意识到要统一 finalizer，但还没有完成最终收口。它仍然是 old pattern 的残留。

如果要真正达到最终目标：
- `apply_compaction_outcome` 必须被降级为辅助函数
- 或者直接删掉，吸收到 `finalize_compaction`

---

3.4 `restore_unsent` 也仍然是“状态副作用”
它现在还会直接 push message 到 `self.messages`，而且还调用 `publish_ctx_snapshot()`。

这个行为本身不一定错，但它已经说明：
- 在当前结构中，属于状态恢复的逻辑仍然散落在多个 helper 中
- 不是全部收束在 finalizer 中

这不是大问题，但它会导致未来新增 trigger 时，很容易再次重复写状态，修复难度会上升。

---

3.5 `run_recovery_compaction` 仍然在直接对状态写回
在当前代码里，`run_recovery_compaction` 里仍然有一段明显的直接状态更新：

- `self.apply_compaction_outcome(&outcome)`
- `self.end_session_compact(false)`
- `self.last_assistant_at = Some(...)`

这属于“状态写回在成功分支中直接发生”的老模式。虽然本质上应该是 recovery 语义，但它还未完全进入 finalizer 统一路径。

这也是你们“已经进步但未完全收口”的典型例子。

---

4. 我对它的总体判断

如果用一句话概括：

- 它已经从“散落式状态写回”进化为“统一 pipeline 设计”
- 但还没有完全到“所有成功路径都只有一个 finalizer”的最稳状态

我给它的阶段判断是：

- 已进入中后期
- 设计已相当成熟
- 但未完全闭环
- 最后收口需要更严格

---

5. 当前最需要做的事

我把它分成优先级排序。

## P0：必须做
### 1. 把成功路径统一到 single finalizer
所有成功分支必须通过：
- `finalize_compaction`

不能再存在：
- `apply_compaction_outcome` 直接写状态
- `restore_unsent` 直接写状态
- `compact_session` 直接写状态
- `compact_partial_session` 直接写状态
- `run_recovery_compaction` 直接写状态

### 2. 失败路径统一到 single failure handler
所有失败分支必须走：
- `handle_compaction_failure`

不能再出现：
- `auto_compact_failures += 1` 直接散落在多个分支中
- `emit_compaction_failed(...)` 与状态更新混在一起
- `Busy` / `SummaryFailed` / `BaseOverBudget` 的处理逻辑分散

### 3. `finish_store_replacement` 只作为 finalizer 内部状态 reset primitive
它不能继续被多个业务分支“半手工”使用。

---

## P1：强烈建议
### 4. 把 `restore_unsent` 降级成 finalizer 内部 helper
不再作为独立状态写回接口。

### 5. `apply_compaction_outcome` 彻底删/合并
让它变成 finalizer 的内部实现，而不是外部的状态落地入口。

### 6. 再次核对 manual / auto / partial / overflow 的状态最终一致性
必须确保：
- 语义不同
- state invariant 相同

---

## P2：建议作为长期工程规范
### 7. 写 invariant tests
至少这些必须测试：
- request_cache reset
- collapse_store clear
- usage_anchor reset
- read_state cleared on rebuild
- unsent restored exactly once
- no duplicate compaction marker
- no stale head_len
- no stale file_state
- failure path leaves state unchanged

---

6. 我对这轮代码的最终判定

结论一句话：

- 这轮重构已经非常接近正确架构
- 但还没有完全锁死最终状态写回
- 当前最大问题不是没功能，而是“状态写回还没完全收口到 finalizer”
- 这类问题，如果继续放着，未来的 trigger 增加会导致状态 drift 和 bug 变得更难追

也就是说：

- 你们已经走到“正确的门口”
- 还差最后一段“单点状态事务”的严格执行

---

7. 最终修改建议（直接执行）

我建议你们下一步用这个清单按顺序改：

1. 定义统一 `CompactionTrigger` / `CompactionPlan`
2. 把所有成功路径统一成：
   - decide -> execute -> finalize
3. 把 `apply_compaction_outcome` 并入 finalizer
4. 把 `restore_unsent` 并入 finalizer
5. 把 `run_recovery_compaction` 改成 only outcome + finalizer
6. 把 `compact_session` / `compact_partial_session` / `compact_for_turn` 改成最终 pipeline
7. 把 `finish_store_replacement` 统一收敛到 finalizer 内部 reset primitive
8. 统一 failure handler
9. 追加 invariant tests

---

8. 一句最实用的结论

- 语义设计已达标
- 架构方向已达标
- 状态统一还没完全达标
- 最后需要做的不是扩展功能，而是收口所有 state mutation 到 finalizer

