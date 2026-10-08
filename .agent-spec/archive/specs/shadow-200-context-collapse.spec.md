spec: task
name: "上下文塌缩（自研设计）"
inherits: project
tags: [core, config, compaction, collapse, done]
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
  且 span 已老化——span 尾之后又有 ≥2 个完成回合组；候选与已 staged 区间**重叠者不再
  入资格集**（[2026-09-25 评审修订 AG-4] 原实现每回合边界对同一 span 重复 stage：
  重复发摘要请求、请求视图多枚 marker、savings 重复计数抬高 `collapse_savings`
  压低 ctx% 拖后 auto 触发点；savings 按去重后的 span 区间求和）
- store 形状变更的坐标维护协议（[2026-09-25 评审修订 AG-3/AG-5 单点化]；
  [2026-09-26 评审修复] helper 两臂化收编全量五路径）：
  **整体替换**的收尾动作收敛单一 helper `finish_store_replacement`——清 collapse
  store、丢 `usage_anchor`、丢 `request_cache`、publish 恒含；头边界与 sent 边界按
  两臂取语义：**Some(len) 重建臂**（手动 `compact_session` /
  `compact_partial_session` / `apply_compaction_outcome`：整份输出即 head，记
  `rebuild_head_len` 并 `mark_sent`）；**None 清场臂**（`clear_session` /
  `restore_messages` / `collapse_drain`：替换后的会话无可派生头边界，
  `rebuild_head_len` 失效为 None，sent 边界由调用方自管）。collapse_drain 原漏失效
  头边界——陈旧长度若仍 ≤ 收缩后 store 长度会被微压缩 filter 接受、错分 drain 后
  形状（吞 marker 或留陈旧段），若超长则退化词法游走弃 173 精确保护；锚同理随替换
  store 丢弃。漏清一处即陈旧 span 投影错内容或越界 panic（原手动 `/compact` 漏
  clear 即此缺陷）；**原地增删**（`ensure_role_alternation` 插入 filler /
  `prune_orphaned_tool_calls` 删除孤儿）经同一单点上报位移——span 坐标随消息增删
  整体平移（插入右移 k、删除左移 k、跨变更点 span 裁边），谁改表谁维护坐标
- 投影对失效 span 的防御：span 坐标越界（起点或终点超过当前 store 长度）时跳过该 span
  并留一条诊断，不 panic（[2026-09-25 评审修订 AG-3] 原投影直接切片，陈旧 span 使
  `build_request` 越界 panic 整个回合；坐标失效从 panic 降级为可观测；
  [2026-09-26 评审修复] skip+钳制收敛 `clamp_span_range` 单源，drain 面与投影面
  同一 helper 消费，策略不再两份手写分叉）
- 摘要生成：staging 在回合边界**同步**执行（单 span 小请求，`fit_tokens` 5k 帽），
  不引入后台任务；模型取 config `compaction.collapse_model`，缺省=当前主模型
  （经 model() 单源注入，零硬编码模型名字面量）；`collapse_model` 与
  `collapse_stage_tokens` 两键经 008 六层合并与安全键白名单注册（042 教训：
  新键必须入白名单层）。
  [2026-10-05 批2修订] staging 收尾共享回合墙钟——收尾用「limit − 回合已耗」
  作剩余预算（记录回合起始 Instant 派生），不得独立取整段 `limit`：
  旧实现单回合实际可达 ~2× turn_timeout，与「sits INSIDE the same whole-turn
  wall clock」注释直接矛盾（第三方复审 C-4，与 core-agent N4 同源一并清）。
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

- [200 修订 2026-10-05 批3b]（第三方复审 C-14）anchor 与 savings 对称：
  usage_anchor 记录其覆盖前缀内已投影的 stage savings，
  `projected_used_tokens` 在有 anchor 时同样减去新 stage 的 savings——stage
  发生在回合收尾之后，不再使 stage 后首个触发点按未投影前缀计价高估（提前
  触发自动压缩的面封死；显示与触发对称，与既有 savings 按去重区间单计数
  决策互补）；配判别测试。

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
  测试:
    过滤: test_span_eligibility_requires_completed_rounds_and_age
    层级: 单元
  假设 存在含未收束 tool_result 的段、以及尾后不足 2 个回合组的新段
  当 评估 staging 资格
  那么 两者均不入资格集，仅完整且老化的回合组段构成 span

场景: span 永不跨越最近保留区
  测试:
    过滤: test_spans_never_cross_recent_keep_region
    层级: 单元
  假设 keep_region 边界内存在老化回合组
  当 评估 staging 资格
  那么 边界内消息不进入任何 span

场景: staging 在回合边界同步生成摘要
  测试:
    过滤: test_staged_summary_computed_at_turn_boundary
    层级: 单元
  假设 回合收束时存在资格 span 且估算过 collapse_stage_tokens
  当 回合边界处理
  那么 collapse store 新增该 span 的 summary 且无后台任务创建

场景: 重复边界不重复 stage 同一区间
  测试:
    过滤: test_repeated_boundaries_stage_span_once
    层级: 单元
  假设 同一资格 span 连续经历 3 个回合边界
  当 每个边界执行 staging 评估
  那么 store 中该区间仅 1 份 span、摘要请求仅发起 1 次且 savings 按区间计 1 次
    （[2026-09-25 AG-4] 原实现 3 边界产出 3 份重复 span）

场景: 手动压缩重置 collapse store
  测试:
    过滤: test_manual_compact_resets_collapse_store
    层级: 单元
  假设 store 存在 staged span 且执行手动 `/compact`（`compact_session`）
  当 会话以压缩结果重建
  那么 collapse store 清空、派生计量（usage_anchor/request_cache/rebuild_head_len）
    经单一收尾 helper 丢弃，下一请求视图无陈旧 span（与 `clear_session` 同型；
    [2026-09-25 AG-3] 原路径漏 clear 致静默丢内容或投影越界 panic）

场景: 收缩 drain 失效头边界与锚（2026-09-26 修订）
  测试:
    过滤: test_collapse_drain_invalidates_rebuild_head_bound
    层级: 单元
  假设 `rebuild_head_len` 已记录且 store 存在 staged span
  当 `collapse_drain` 以 marker 整体替换收缩 store
  那么 头边界失效为 None、`usage_anchor` 丢弃、store 无陈旧 span（微压缩不再接受
    陈旧边界错分 drain 后形状；None 清场臂与 `clear_session`/`restore_messages`
    同型）

场景: 原地增删平移 span 坐标
  测试:
    过滤: test_in_place_mutation_shifts_span_coordinates
    层级: 单元
  假设 store 存在 staged span 且回合开头发生角色交替 filler 插入（右移 k）
    或孤儿 tool_call 删除（左移 k）
  当 位移经单点上报
  那么 全部 span 坐标随动平移、跨变更点 span 裁边，投影替换区间与原内容对齐
    （[2026-09-25 AG-5] 原实现不维护坐标致 marker 错位静默换错内容）

场景: 投影跳过越界 span 并留诊断
  测试:
    过滤: test_projection_skips_out_of_range_span_with_diagnostic
    层级: 单元
  假设 store 存在坐标越过当前消息数的失效 span
  当 构建请求视图
  那么 该 span 被跳过且留诊断，请求构建不 panic（[2026-09-25 AG-3 防御臂]）

场景: 投影不改写存储与时间线
  测试:
    过滤: test_collapse_projection_leaves_storage_untouched
    层级: 单元
  假设 collapse store 存在已就绪 span
  当 构建请求视图
  那么 请求中 span 被摘要消息替换而消息存储与事件序列逐条不变

场景: 投影计入预算估算
  测试:
    过滤: test_projection_counts_into_token_budget
    层级: 单元
  假设 span 已被投影为摘要
  当 计算 head_len 与双帽预算
  那么 估算基于投影后数组且摘要计入阈值

场景: 真实溢出触发一次性 drain
  测试:
    过滤: test_real_ptl_drains_staged_spans_once
    层级: 单元
  假设 主请求返回类型化 PromptTooLong 且 store 存在 staged span
  当 错误臂前置触发点处理
  那么 全部 staged span 在存储内替换为摘要并重发，同回合第二次溢出不再 drain

场景: drain 不新增 rollout 事件
  测试:
    过滤: test_drain_adds_no_rollout_events
    层级: 单元
  假设 drain 已执行
  当 检查事件流
  那么 drain 步骤本身零新增事件（后续回合事件照常）

场景: drain 不足落恢复臂
  测试:
    过滤: test_drain_insufficient_falls_through_to_recovery
    层级: 单元
  假设 drain 后重发仍返回溢出
  当 错误臂继续处理
  那么 进入 198 整会话压缩恢复且不重复 drain

场景: 投影断裂经既有机器可观测
  测试:
    过滤: test_projection_break_emits_cache_break_alert
    层级: 单元
  假设 某 span 首次被投影替换
  当 请求前缀变化被既有探测面观察到
  那么 产出 020 cache_break alert 且后续回合不再重复该 span 的断裂

场景: collapse_model 单源配置
  测试:
    过滤: test_collapse_model_config_single_source
    层级: 守卫
  假设 配置含 compaction.collapse_model 与缺省两形态
  当 构造 span 摘要请求
  那么 模型分别取配置值与主模型单源注入，且全库无硬编码模型名字面量

场景: span 摘要连败局部熔断
  测试:
    过滤: test_span_summary_failure_local_breaker
    层级: 单元
  假设 同一资格评估点连续 3 次 span 摘要失败
  当 第四次评估到达
  那么 停止 staging 且 span 保留原文；一次成功即清零计数

场景: 重启丢失塌缩回退自动压缩
  测试:
    过滤: test_collapse_store_ephemeral_on_restart
    层级: 单元
  假设 会话重启重建 loop
  当 检查 collapse store
  那么 store 为空且后续压力由 027 auto-compact 兜底

场景: subagent 不启用塌缩
  测试:
    过滤: test_collapse_disabled_in_subagent
    层级: 单元
  假设 子代理 loop（truncating compactor 装配）
  当 回合边界处理
  那么 无 staging 执行且 store 不存在

场景: 塌缩不改时间线渲染
  测试:
    过滤: test_tui_timeline_unchanged_with_staged_collapse
    层级: 单元
  假设 collapse store 存在已就绪 span
  当 渲染时间线
  那么 TUI 零改动：渲染输出与无 staged 基线一致（塌缩指示器等呈现面不变，
    塌缩仅作用于模型可见面）

场景: anchor 计入 stage savings（2026-10-05 批3b修订新增）
  测试:
    过滤: test_projected_tokens_counts_stage_savings_with_anchor
    层级: 单元
  当 stage 落账后带 usage_anchor 的下一回合计算 projected_used_tokens
  那么 估算减去该 stage 的 savings（与无 anchor 路径同式，触发点不前移）
