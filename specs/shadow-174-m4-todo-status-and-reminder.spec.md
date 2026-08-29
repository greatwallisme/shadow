spec: task
name: "shadow-174-m4-todo-status-and-reminder"
inherits: project
tags: [m4, feature, todo, core, prompt]
depends:
  - shadow-158-m4-default-system-prompt-baseline
estimate: 1.5d
---

## 意图

处置 todo 面与参考实现的双差距（用户质询定案升格，doc/reference/
prompt-mechanisms-comparison.md §3 尾部通道）：①条目无状态——现为
Vec&lt;String&gt; 便签，完成无法标记只能 remove，进度不可追踪（CC 为
TaskCreate/TaskUpdate/TaskList 三工具带 pending/in_progress/completed
状态机）；②无提醒机制——todo.json 落盘后模型不再主动 list 时列表
彻底退出注意力，长会话任务追踪中断（CC 每回合尾部 reminder 把列表
拉回，messages.ts:3770-3779 实证）。本合约给 todo 条目加状态机、
todo.json 平滑迁移、并以尾部追加通道实现回合级提醒（与 172/173 同
通道形态）。

## 已定决策

- 条目结构升级：`Vec<String>` → `Vec<TodoItem>`，TodoItem 为
  `{ content: String, status: TodoStatus }`，TodoStatus 三态
  pending/in_progress/completed（CC 状态机同型）；serde 表示为 JSON
  对象数组，渲染回读双向单源
<!-- lint-ack: observable-decision-coverage — 由状态迁移与动作语义场景覆盖 -->
- 动作集扩展：`add`（新条目恒 pending）/`remove`/`list` 既有语义保持；
  新增 `start`（置 in_progress，同列表仅一条 in_progress——开始新条目
  自动把既有 in_progress 归回 pending）/`complete`（置 completed）；
  list 输出每条 `- [status] content` 行（status 原词渲染）
<!-- lint-ack: decision-coverage — 由唯一进行中约束场景覆盖 -->
- todo.json 迁移：读侧遇旧格式（字符串数组）逐条解释为
  `{content, status: "pending"}` 内存升级并写回新格式（平滑迁移零数据
  丢失零用户动作）；新格式写侧原子性维持既有（temp+fsync+rename，043）
<!-- lint-ack: observable-decision-coverage — 由旧格式迁移场景覆盖 -->
- 提醒机制（CC 同构移植）：回合边界检查——todo 列表非空（含至少一条
  非 completed）且距上次 todo 工具触达超过 `TODO_REMINDER_AFTER_TURNS = 3`
  个回合时，对话尾部追加一条 user 位系统提醒消息：CC messages.ts:3750
  原文提醒首句（工具名适配 shadow 的 todo 工具）「The todo tool hasn't
  been used recently. If you're working on tasks that would benefit from
  tracking progress, consider using the todo tool to track progress. ...」
  + CC messages.ts:3752 原文列表引导句 + 当前列表渲染（每条
  `- [status] content`）；触达计数在任何 todo 动作后归零；提醒每回合
  至多一条
<!-- lint-ack: observable-decision-coverage — 由提醒触发与抑制场景覆盖 -->
- 提醒通道与缓存语义：尾部追加 `<system-reminder>` 包裹消息（172 同
  通道同包裹形态），前缀零破坏；已发送对话流不重写
<!-- lint-ack: decision-coverage — 由提醒前缀零破坏场景覆盖 -->
- [174 评审修订] 提醒注入事件化：每次注入经 shadow-protocol 单源发
  `TodoReminderInjected { content }` 事件（content 携带被推送的完整包裹
  体），resume 侧 reconstruct_messages 回放该事件使已发送前缀字节逐字
  保留（172 通道 LazyInstructionInjected 的同构三面：注入事件 + 回放 +
  审计投影 is_audit_event 纳入）；rollout 导出 redaction 臂与 TUI 收敛
  臂同步接线。取代本合约最初的「事件词汇表零扩展」取舍——resume 前缀
  分叉违反缓存第一法则，事件化是提高标准而非降低
- 常量单源：TODO_REMINDER_AFTER_TURNS 命名常量（shadow-core 常量家族），
  禁生产字面量；提醒渲染复用 list 的行格式单源函数
- 会话作用域：触达计数与提醒状态为会话内存态（不入 todo.json）；
  resume 会话计数从零起（v1 不持久化计数）

## 边界

### 允许修改
- crates/shadow-core/src/tooling/**
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/context/**
- [174 评审修订] crates/shadow-protocol/src/event.rs（TodoReminderInjected
  单源扩展）、crates/shadow-cli/src/run.rs（resume 回放臂）、
  crates/shadow-rollout/src/store.rs（导出 redaction 臂）、
  crates/shadow-audit/src/lib.rs（审计投影臂）、
  crates/shadow-tui/src/render/mod.rs（事件收敛臂）

### 禁止做
- 不拆分三工具（CC TaskCreate/TaskUpdate/TaskList 形态不做——单工具
  action 参数保持，schema additive 除 status 相关外零破坏）
- 不把 todo 列表或提醒写进 system 前缀（提醒是尾部通道，前缀恒定）
- 不做提醒的用户可见开关配置（v1 恒开，配置面待需求实证）
- 不持久化提醒触达计数（会话内存态）
- 不引入 emoji 或图形符号进 status 渲染（纯文本原词）
- [174 评审修订] 提醒边界（未过权限门的 harness 侧）不得写 todo.json：
  旧格式迁移写回只存在于过 gate_permission 的工具路径，边界读一律
  read_todos_pure 纯读
- [174 评审修订] add 拒绝重名：条目以 name 寻址，重名副本使状态机
  永久不可达（name IS the address）

## 排除范围

- TaskCreate/TaskUpdate/TaskList 三工具拆分与 agent 并行任务面板
  （CC isTodoV2Enabled 双形态不做）
- todo 跨会话共享与团队协作面
- 提醒频率用户配置与禁用开关
- todo.json 之外的存储后端

## 完成条件

### Rule: status-machine — 状态机与动作

场景: start 置进行中且互斥（critical）
  标签: critical
  测试:
    过滤: test_start_marks_in_progress_exclusive
    层级: 单元
  假设 列表含条目 A（in_progress）与 B（pending）
  当 对 B 执行 start
  那么 B 为 in_progress、A 归回 pending（同列表恰一条进行中）

场景: complete 置完成
  测试:
    过滤: test_complete_marks_completed
    层级: 单元
  当 对某 pending 条目执行 complete
  那么 该条目为 completed 且其余条目状态不变

场景: add 恒为 pending
  测试:
    过滤: test_add_always_pending
    层级: 单元
  当 列表已有各状态条目时执行 add
  那么 新条目 status=pending（add 不接受 status 参数）

场景: list 渲染状态行
  测试:
    过滤: test_list_renders_status_lines
    层级: 单元
  假设 三条目分别处于三种状态
  当 执行 list
  那么 输出三行 `- [pending|in_progress|completed] content` 原词渲染

场景: 对 completed 条目 start 的错误路径
  测试:
    过滤: test_start_completed_returns_usage_error
    层级: 单元
  当 对 completed 条目执行 start
  那么 返回 InvalidArguments 类错误点名该条目（不得复活已完成条目，
  提示改用 add 重建）

场景: 未知动作既有拒绝保持
  测试:
    过滤: test_unknown_action_rejected
    层级: 单元
  当 执行 action=foo
  那么 返回既有 unknown action 错误（043 语义不回归）

### Rule: migration — 格式迁移

场景: 旧格式字符串数组平滑迁移（critical）
  标签: critical
  测试:
    过滤: test_legacy_string_array_migrated_in_place
    层级: 单元
  假设 fixture 临时目录的 todo.json 为旧格式 `["a","b"]`（真实落盘文件）
  当 首次 list 或任意写动作执行
  那么 两项读为 pending 新结构、盘上文件已写回新对象格式、零条目丢失

场景: 新格式幂等回读
  测试:
    过滤: test_new_format_roundtrip
    层级: 单元
  假设 todo.json 为新格式含三态条目（真实落盘）
  当 读取并写回
  那么 内容逐字段往返不变（serde 双向单源）

场景: 腐损文件既有语义保持
  测试:
    过滤: test_corrupt_file_semantics_preserved
    层级: 单元
  假设 todo.json 为既非旧格式也非新格式的 JSON
  当 读侧与写侧分别执行
  那么 读侧报 corrupt 错误、写侧降级重建（043 双侧语义零回归）

### Rule: reminder — 尾部提醒

场景: 三回合未触达触发提醒（critical）
  标签: critical
  测试:
    过滤: test_reminder_after_three_idle_turns
    层级: 集成
  假设 列表非空且最后触达后已过 3 个无 todo 动作的回合
  当 驱动下一回合
  那么 该回合消息尾部含 system-reminder 包裹的提醒消息且含当前列表
  渲染（每条含 status）

场景: 触达后计数归零抑制提醒
  测试:
    过滤: test_todo_touch_resets_counter
    层级: 集成
  假设 提醒已临近触发
  当 模型执行任意 todo 动作后驱动后续回合
  那么 后续 3 回合内无提醒消息（触达归零）

场景: 全完成或空列表零提醒
  测试:
    过滤: test_all_completed_no_reminder
    层级: 集成
  假设 列表为空或全部 completed 且多回合未触达
  当 驱动多回合
  那么 无任何提醒消息（提醒只服务未完任务）

场景: 提醒前缀零破坏
  测试:
    过滤: test_reminder_prefix_unchanged
    层级: 集成
  当 提醒发生与未发生的相邻回合对比 wire_prefix
  那么 system 指纹与既有对话前缀字节一致（仅尾部追加）

场景: 每回合至多一条提醒
  测试:
    过滤: test_at_most_one_reminder_per_turn
    层级: 单元
  当 单回合内提醒条件多次满足
  那么 恰追加一条提醒消息（不重复堆叠）

场景: [174 评审修订] 失败的 todo 调用不重置触达窗口
  测试:
    过滤: test_failed_todo_call_does_not_touch_counter
    层级: 集成
  假设 同一工具回合内 todo 调用失败而其他工具成功
  当 驱动后续回合越过阈值
  那么 提醒照常触发（逐对判定，任何他工具的成功不洗白失败的 todo 调用）

场景: [174 评审修订] 提醒注入发出事件供 resume 回放
  测试:
    过滤: test_reminder_emits_event_for_resume_replay
    层级: 集成
  当 提醒触发
  那么 回合流含恰一条 TodoReminderInjected 事件、携带被推送消息的逐字
  字节、turn_id 为当前回合

场景: [174 评审修订] resume 重建回放提醒事件
  测试:
    过滤: test_reconstruct_replays_todo_reminder_event
    层级: 单元
  假设 会话事件流含 TodoReminderInjected
  当 reconstruct_messages 重建消息序列
  那么 提醒以 user 角色逐字节回放（resume 前缀零分叉）

场景: [174 评审修订] add 拒绝重名条目
  测试:
    过滤: test_add_duplicate_name_refused
    层级: 单元
  当 对已存在同名条目执行 add
  那么 返回 InvalidArguments 点名冲突且磁盘零写入（name IS the address）

场景: [174 评审修订] 边界纯读不写盘
  测试:
    过滤: test_read_todos_pure_never_writes
    层级: 单元
  假设 todo.json 为旧格式字符串数组
  当 read_todos_pure 读取
  那么 条目在内存升级为 pending 且文件字节零改动（未过权限门不落盘）

场景: 提醒阈值命名常量结构守卫
  测试:
    过滤: test_reminder_threshold_named_constant_structural
    层级: 守卫
  假设 shadow-core 生产段源码
  当 扫描提醒回合阈值数值来源
  那么 TODO_REMINDER_AFTER_TURNS 经命名常量单点定义、无生产字面量
