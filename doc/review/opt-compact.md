目的是检查哪些地方已经接近标准，哪些地方还没完全收口。它不是泛泛而谈，而是针对当前的 compaction 重构状态。

我用三类状态来标记：

- 已达标：说明这部分已经符合统一 pipeline 的方向
- 需要收口：说明有进步，但还没有完全实现最终一致性
- 未完成：说明还没真正做到状态单点写回，风险仍存在

---

# 审计清单：Shadow compaction 重构状态

## 1. Trigger 语义层

### 1.1 CompactionTrigger 已经存在
状态：已达标

说明：
- 你已经显式引入了 trigger 语义
- 这解决了最根本的问题之一：触发条件不再只是“某个 if 命中”
- 它让代码可以用同一语义描述 auto / manual / partial / overflow / time

检查要点：
- 是否所有 compaction 触发点都映射到一个 trigger enum
- 是否没有无类型的隐式触发逻辑

结论：
- 这是正确方向，已经是重构的核心切入点

---

### 1.2 CompactionPlan 已经存在
状态：已达标

说明：
- 计划对象把 trigger 与相关副参数一起收敛
- 这使得 execution 层不需要知道具体分支细节
- 能够统一执行 compactor.compact / compact_partial / micro_compact

检查要点：
- 是否所有分支都通过 plan 进入执行
- 是否没有直接从 trigger if 里跳到 outcome 生成

结论：
- 这是架构上非常关键的一步

---

## 2. Execution 层

### 2.1 执行器已分出
状态：已达标

说明：
- 已经有了执行阶段的抽象
- 这使得 outcome 生成和状态写回被分开

检查要点：
- execution 阶段是否只返回 outcome
- 是否没有任何对 self.messages / self.file_state 的写操作
- 是否没有直接清 request_cache / collapse_store 等状态

结论：
- 这是重构的正确方向

---

### 2.2 仍然有少量分支没完全走统一执行入口
状态：需要收口

说明：
- 部分逻辑仍然保留在旧函数里
- 例如某些 partial / overflow / manual 路径可能依旧携带状态写回操作

检查要点：
- `compact_session` 是否仍然直接改状态
- `compact_partial_session` 是否仍然直接更新 store
- `run_recovery_compaction` 是否仍然直接 apply result 到 self
- `apply_compaction_outcome` 是否还保留直接写回逻辑

结论：
- 这些都是需要收口，否则 pipeline 不是严格闭环

---

## 3. Finalize 层

### 3.1 finalizer 已经形成
状态：已达标

说明：
- 你已经明显抽出状态更新的 finalizer 思路
- 这个是重构真正的关键动作

检查要点：
- 是否所有成功路径都最终走 finalizer
- 是否 state mutation 在 finalizer 中集中执行
- 是否任何成功分支都还能手工写 `self.messages` / `self.file_state`

结论：
- 方向正确，已经迈出了关键一步

---

### 3.2 finalizer 仍然带一些“半手工写回”成分
状态：需要收口

说明：
- 某些函数在最终仍然直接更新状态，或在 finalizer 前插了一些状态补丁
- 这说明 finalizer 还没完全成为唯一状态最终化点

检查要点：
- 是否存在“success path 先修改 self，再进入 finalizer”的情况
- 是否存在“finalizer 前手动改了一次 head_len / request_cache / file_state”
- 是否有任何地方绕过 finalizer 的状态更新

结论：
- 最终目标应该是：所有状态更新都在 finalizer 内，而且只在 finalizer 内

---

### 3.3 `finish_store_replacement` 仍然是潜在风险点
状态：需要收口

说明：
- 它本身是一个好抽象，但它仍然可能被多个分支直接调用
- 这会让它失去“唯一真相源”的性质

检查要点：
- 是否只有 finalizer / 极少数明确 reset path 调用它
- 是否仍有其他代码路径调用它手工重置状态
- 是否 `head_len`, `read_state`, `collapse_store`, `request_cache` 的清理仍然在多个地方重复做

结论：
- 这一步要继续收口，否则状态最终化仍然不严格

---

## 4. 事件层

### 4.1 事件抽离趋势明显
状态：已达标

说明：
- event emission 已经不像之前那样和 state mutation 缠在一起
- 这说明抽离的方向是对的

检查要点：
- 是否 event 层只输出，不修改 state
- 是否事件发射和 breaker 更新仍然混在同一函数里

结论：
- 已达标，但仍要坚持“event 不写 state”

---

### 4.2 event 与 state 仍可能有耦合
状态：需要收口

说明：
- 某些分支可能在 emit event 前轮流更新状态
- 这会导致事件发射依赖状态，因此测试和审计都更复杂

检查要点：
- 是否 event 依赖 state 的中间值
- 是否分支先 mutate，再 emit
- 是否事件层仍然参与状态清理

结论：
- 最终要求是：event 只消费 outcome，不写 state，不依赖临时状态副作用

---

## 5. breaker / failure handling

### 5.1 breaker 计数已经更明确
状态：已达标

说明：
- 已经清楚意识到自动 compaction breaker 是一个独立状态维度
- 这大大降低了“重复失败导致无穷 compaction”的风险

检查要点：
- 是否所有失败分支最终都走同一计数逻辑
- 是否 Busy 仍然被错误当成 failure
- 是否状态更新与 event 仍然混在一起

结论：
- 已达到较好级别

---

### 5.2 失败计数还有可能分散
状态：需要收口

说明：
- 自动 breaker 的更新仍有可能出现在多个分支里
- 如果这些路径不统一，就可能出现“同一失败被计数两次”的问题

检查要点：
- `auto_compact_failures += 1` 是否仅在统一 failure handler 中出现
- 是否同时存在成功分支和失败分支各自改计数器的情况
- 是否 Busy / BaseOverBudget / SummaryFailed 的处理顺序统一

结论：
- 这是必须收口的一条线

---

## 6. state invariant

### 6.1 这部分已经形成意识
状态：已达标

说明：
- 你已经开始意识到需要维护 invariant，例如：
  - request cache reset
  - collapse store clear
  - read ledger clear
  - head_len valid
  - file state consistent

这非常重要。

---

### 6.2 但 invariant 还未完全统一成一组强约束
状态：需要收口

说明：
- 仍然有可能某个分支忽略一条 invariant
- 这时只有测试能证明，代码审查可能漏

检查要点：
- 是否每个 compaction 分支都必须满足：
  - request_cache == None
  - collapse_store cleared
  - usage_anchor reset
  - rebuild_head_len valid
  - file_state consistent
  - unsent restored exactly once
  - no duplicate compaction marker
- 是否存在“只在注释中说明”的 invariant

结论：
- 这一部分必须继续写测试，并把最终值作为强制规范

---

## 7. 一致性风险聚焦点

### 7.1 最高风险：state mutation still spread across branches
状态：需要收口

这是当前最重要的风险点：

- `compact_session`
- `compact_partial_session`
- `compact_for_turn`
- `run_recovery_compaction`
- `apply_compaction_outcome`
- `finish_store_replacement`

这些都是潜在的“状态 mutation 同时存在点”。

真正的目标应该是：
- 只有 finalizer 负责写状态
- 其他函数只负责 plan / outcome / event

结论：
- 这是当前最大的收口重点

---

## 8. 结论总评

### 总体评价
状态：已在正确方向上，仍未完全闭环

### 判断
- 方向：正确
- 是否明显提升：是
- 是否已达到稳定工程要求：还没有完全
- 是否需要进一步收口：是

### 最终建议
下一轮重点不是再增加抽象，而是继续收紧这几条：

1. 所有状态写回只允许发生在 finalizer
2. `finish_store_replacement` 只作为 finalizer 的最终 state sink
3. 所有 breaker 更新统一走 failure handler / counter handler
4. 所有 event 只发事件、不做状态修改
5. 测试必须严格锁定 invariant

---

# 最终结论一句话

你已经从“散落状态写回”转向“统一 pipeline”的正确道路，但还没完全完成最后一层收口；最关键的下一步是把最终状态写回完全收敛到单一 finalizer，并把 invariant 测试固化成工程规则。

