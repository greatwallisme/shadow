spec: task
name: "上下文塌缩（自研设计）"
inherits: project
tags: [core, config, compaction, collapse]
estimate: 2d
---

## 意图

CC 的 context collapse（接口语义实证：read-time projection + staged spans + 溢出
drain，packages/agent/query.ts:391-409/1060-1090；引擎本体两树均不可见）提供了一条
介于 microcompact 与整会话压缩之间的中粒度路径：把老化的完整工具回合组预先塌缩为
摘要，溢出时本地瞬时提交，避免整会话压缩的大往返。用户定夺四项一起立约、塌缩按接口
语义**自研设计**。本合约落实方案（doc/compaction-enhancement-plan.md 第二节）定稿的
设计：span 资格、回合边界同步 staging、请求视图投影、真实 PTL 的一次性 drain、
与 198 恢复臂的 fallthrough 衔接。塌缩仅作用于模型可见面，消息时间线呈现不变。

## 已定决策

- span 单元：连续**完整**的工具回合组（assistant_tool_calls 与其全部配对
  tool_result 均收束的连续消息段）；span 永不跨越最近 keep region（173 双帽边界面
  的既有函数），也不包含未收束调用
- staging 资格：回合边界（回合收束处）估算 token ≥ `collapse_stage_tokens`
  （config 键，缺省=当前 auto 阈值的 70%，经 ContextBudget 单源派生、非散布字面量）
  且 span 已老化——span 尾之后又有 ≥2 个完成回合组
- 摘要生成：staging 在回合边界**同步**执行（单 span 小请求，`fit_tokens` 5k 帽），
  不引入后台任务；模型取 config `compaction.collapse_model`，缺省=当前主模型
  （经 model() 单源注入，零硬编码模型名字面量）；`collapse_model` 与
  `collapse_stage_tokens` 两键经 008 六层合并与安全键白名单注册（042 教训：
  新键必须入白名单层）
- collapse store：per AgentLoop 内存态，元素={seq_range, summary}；**不落盘**
  （重启即失，回退 027 auto-compact 兜底；跨重启持久化为后续合约）
- 请求视图投影：摘要就绪的下一回合起，请求构建把 span 消息序列恒定替换为单条
  user-role 摘要消息（文本前缀 "[collapsed context]"）；消息存储、TUI 时间线、
  rollout 事件**均不改写**；token 估算以投影后数组为准（head_len 与 173 双帽预算
  含投影）；每 span 至多引入一次前缀断裂，经 020 既有 cache_break 机器可观测
- drain：真实溢出（198 错误臂前置触发点）先 drain——将全部 staged span 在**存储内**
  提交式替换为摘要标记消息，本地零模型调用；一次性转移旗标
  `collapse_drained_this_turn` 防同回合二次 drain；drain 不新增任何 rollout 事件
  （与 store 不落盘一致，守卫场景钉）
- fallthrough：drain 后重发仍溢出 → 落 198 恢复臂（整会话压缩），衔接点唯一
- 局部熔断：单 span 摘要生成连败 ≥3 次停 staging（回合级旗标，成功清零）；独立于
  027 全局 `auto_compact_failures`，互不计数
- 作用域：仅主线程 loop 安装；subagent 不启用塌缩
- TUI 零改动：塌缩指示器等呈现面列入排除范围

## 边界

### Allowed Changes
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/compaction/**
- crates/shadow-core/src/context/**
- crates/shadow-core/src/prompt/**
- crates/shadow-config/src/**
- specs/shadow-200-context-collapse.spec.md

### 禁止做
- 不改 wire 事件词汇与 `CURRENT_SESSION_VERSION`（store 不落盘 ⇒ 零持久化面）
- 不改消息存储的时间线呈现（TUI 渲染面零 diff）
- 不改 027 auto 触发阈值与 173 双帽帽值语义
- 不引入后台任务/线程（staging 恒在回合边界同步执行）
- 模型名零硬编码（collapse_model 缺省必须经单源注入）

## 排除范围

- collapse store 跨重启持久化（后续合约）
- TUI 塌缩指示器 / 折叠段落呈现
- 塌缩与 partial compact 的相互感知（199 的选择器以存储原文为准）
- drain/投影与 193 rewind、194 facts sidecar 的交互感知（沿各自现状，drain 后
  rewind 行为不属本约）
- 投影内容的审计投影特化（沿用既有 sanitize/redact 面）

## 完成条件

场景: span 资格要求回合组完整且老化
  测试: test_span_eligibility_requires_completed_rounds_and_age
  假设 存在含未收束 tool_result 的段、以及尾后不足 2 个回合组的新段
  当 评估 staging 资格
  那么 两者均不入资格集，仅完整且老化的回合组段构成 span

场景: span 永不跨越最近保留区
  测试: test_spans_never_cross_recent_keep_region
  假设 keep_region 边界内存在老化回合组
  当 评估 staging 资格
  那么 边界内消息不进入任何 span

场景: staging 在回合边界同步生成摘要
  测试: test_staged_summary_computed_at_turn_boundary
  假设 回合收束时存在资格 span 且估算过 collapse_stage_tokens
  当 回合边界处理
  那么 collapse store 新增该 span 的 summary 且无后台任务创建

场景: 投影不改写存储与时间线
  测试: test_collapse_projection_leaves_storage_untouched
  假设 collapse store 存在已就绪 span
  当 构建请求视图
  那么 请求中 span 被摘要消息替换而消息存储与事件序列逐条不变

场景: 投影计入预算估算
  测试: test_projection_counts_into_token_budget
  假设 span 已被投影为摘要
  当 计算 head_len 与双帽预算
  那么 估算基于投影后数组且摘要计入阈值

场景: 真实溢出触发一次性 drain
  测试: test_real_ptl_drains_staged_spans_once
  假设 主请求返回类型化 PromptTooLong 且 store 存在 staged span
  当 错误臂前置触发点处理
  那么 全部 staged span 在存储内替换为摘要并重发，同回合第二次溢出不再 drain

场景: drain 不新增 rollout 事件
  测试: test_drain_adds_no_rollout_events
  假设 drain 已执行
  当 检查事件流
  那么 drain 步骤本身零新增事件（后续回合事件照常）

场景: drain 不足落恢复臂
  测试: test_drain_insufficient_falls_through_to_recovery
  假设 drain 后重发仍返回溢出
  当 错误臂继续处理
  那么 进入 198 整会话压缩恢复且不重复 drain

场景: 投影断裂经既有机器可观测
  测试: test_projection_break_emits_cache_break_alert
  假设 某 span 首次被投影替换
  当 请求前缀变化被既有探测面观察到
  那么 产出 020 cache_break alert 且后续回合不再重复该 span 的断裂

场景: collapse_model 单源配置
  测试: test_collapse_model_config_single_source
  假设 配置含 compaction.collapse_model 与缺省两形态
  当 构造 span 摘要请求
  那么 模型分别取配置值与主模型单源注入，且全库无硬编码模型名字面量

场景: span 摘要连败局部熔断
  测试: test_span_summary_failure_local_breaker
  假设 同一资格评估点连续 3 次 span 摘要失败
  当 第四次评估到达
  那么 停止 staging 且 span 保留原文；一次成功即清零计数

场景: 重启丢失塌缩回退自动压缩
  测试: test_collapse_store_ephemeral_on_restart
  假设 会话重启重建 loop
  当 检查 collapse store
  那么 store 为空且后续压力由 027 auto-compact 兜底

场景: subagent 不启用塌缩
  测试: test_collapse_disabled_in_subagent
  假设 子代理 loop（truncating compactor 装配）
  当 回合边界处理
  那么 无 staging 执行且 store 不存在

场景: 塌缩不改时间线渲染
  测试: test_tui_timeline_unchanged_with_staged_collapse
  假设 collapse store 存在已就绪 span
  当 渲染时间线
  那么 TUI 零改动：渲染输出与无 staged 基线一致（塌缩指示器等呈现面不变，
    塌缩仅作用于模型可见面）
