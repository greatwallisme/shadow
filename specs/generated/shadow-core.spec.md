spec: capability
name: "shadow-core"
tags: [capability]
satisfies: [REQ-SHADOW-001, REQ-SHADOW-002-CORE, REQ-SHADOW-006, REQ-SHADOW-008, REQ-SHADOW-015-RUN, REQ-SHADOW-019, REQ-SHADOW-033-INJECT, REQ-SHADOW-034, REQ-SHADOW-036-CORE, REQ-SHADOW-038-CORE, REQ-SHADOW-039-CORE, REQ-SHADOW-041-CORE, REQ-SHADOW-042-CORE, REQ-SHADOW-044-CORE, REQ-SHADOW-050-CORE, REQ-SHADOW-054-CORE, REQ-SHADOW-056, REQ-SHADOW-056-CORE]
---

## 意图

UI-free 的 agent 主循环与工具编排（合约 002/005/006/020/027/149/155/176/213）。TUI、headless CLI、
remote control、SDK 全是它的**投影**——所以这个 crate 里不能有任何一处为某个入口写特例。

它保证的是三件彼此耦合的事：

1. **缓存前缀稳定是第一法则。** 系统提示、工具表、模型名、旗标集合一旦进入稳定前缀就禁止变异
   （latch）。所有注入面——记忆召回、lazy 指令、LSP 诊断、steer 队列、技能激活——都必须**追加**
   而不是改写；`/cd` 是唯一允许重采集的入口，整库替换只有 `replace_store` 一处。破了这条，命中率
   会从 99% 掉到缓存全灭，而症状只表现为「变慢、变贵」，不会报错。
2. **回合必须有界、可中断、失败可读。** 每个退出路径走同一个 finalizer；取消要真能中断工具段；
   失败回合注入一条分类的 assistant 错误消息（否则会话停在「用户说完就没了」）；超时/中断/错误
   都要**收割已产生的部分事件**——已经发生的事实不能因为结局不好就丢掉。
3. **子代理是父会话的受限投影。** 深度、注册表、沙箱、额外目录、stream retry 预算从父继承，
   工具表与父**字节镜像**（裁剪会在请求 tools 段打断前缀缓存）；受限面在执行层而不是表面。
   子事件实时转发、按 parent_call_id 归属、父排水后不倒退。

状态被切成六个平面（Deps / PrefixState / BudgetState / TurnPolicy / Reminders / CompactionState），
`AgentLoop` 只剩 10 个字段且全私有——这是为了防止「再加一个字段」慢慢长成上帝对象。改这里之前先
读 `agent/planes` 的归属规则。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-core/**：：；`agent/`（`mod.rs` 门面 + `events.rs` 事件投影单点发射 + `hooks.rs` 钩子派发 + `compaction.rs`；`compaction/`（`mod.rs`、`collapse.rs`、`llm.rs`、`restore.rs`）；`context/`（前缀稳定纪律与预算 latch）；`diagnostics/`（缓存诊断与 CI 守卫）；`filehistory/`（`mod.rs`、`fs.rs`、`restore.rs`、`sweep.rs`）；`memory/`（`mod.rs`、`activity_log.rs`、`child_shell.rs`）；`prompt/`（`mod.rs` 的 `compose_system_prompt` 单源、`environment.rs`、`texts.rs`）；`subagent/`（`mod.rs`、`run_log.rs`）；`toolkit/`（`mod.rs` 注册表、`orchestrator.rs` 编排咽喉点、`park.rs`、`approval_park.rs`、；各模块的内联 `tests.rs` 与 `tests/`（`proxy_web.rs`）

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁在 UI-free 的 core 里依赖任何表现层 crate（tui / cli 的渲染面）——TUI 只渲染不决策，core 只做编排与决策；反过来让 core 知道「怎么显示」就再也拆不开
- 禁让稳定前缀发生变异——记忆召回、lazy 指令、LSP 诊断、steer 队列、技能激活只能追加；`/cd` 是唯一重采集入口，整库替换只有 `replace_store` 一处
- 禁二次派生事件追加点（`events.push` 只能有一处）——多处追加就意味着有人绕过投影、去重与 debug seq
- 禁旁路 `compose_system_prompt` 自行拼装系统提示（所有入口必经这一处，输出字节稳定）
- 禁让自定义基线跳过占位符规范化直接进入组合器（工具段缺失或字面标记泄漏都会静默产生能力残缺的会话）
- 禁对内置基线资产做规范化修补（内置资产按严格口径由组合器拒绝，修补会掩盖资产损坏）
- 禁让子代理的工具表与父表不同（裁剪在请求 `tools` 段打断前缀缓存，fork 会冷预填全会话）； 受限必须落在执行层
- 禁让挂起门在回退臂放行——`ParkSlot` / `ParkQuestionGate` / `DialogApprovalGate` / `ParkApprovalGate` 的所有回退都是 Deny（153「绝不静默放行」）
- 禁让回合有悬空路径：每个退出触发必须走同一 finalizer；取消要真中断工具段
- 禁在超时/中断/错误时丢弃已产生的事件（必须收割部分结果）
- 禁让失败回合不留痕迹（必须注入一条分类的 assistant 错误消息，且按角色去重，取消与整轮超时除外）
- 禁让压缩的决策层修改状态（只回答「该不该压」）；禁压缩前后混用前缀
- 禁在稳态检测热路径分配 vec；禁让 CI 守卫对空 transcript 通过（空转的守卫是假守卫）
- 禁让写前不读（`read_state` 账本：没读过就拒写，新建除外）；禁用 mtime 当内容（mtime 陈旧但 内容未变必须通过）
- 禁让检查点删除未被见证的文件、跟随符号链接、或对畸形 hash 做路径穿越
- 禁在咽喉点的封顶之后做清洗（清洗可能放大内容）；禁让外部输出的错误路径不经清洗
- 禁让生命周期事件因排队拥塞被丢弃（`flush` 等空位，不 shed）
- 禁让工具迭代有上限（143 已删除该上限，不得复活制品）
- 禁在模型可见文本里出现 CJK 或 emoji（结构守卫钉死）；禁让文本面出现中文

## 完成条件

### Rule: agent-loop — 主循环

场景: 读改验证闭环 等 4 项见证
  标签: critical
  测试:
    过滤: test_full_loop_read_edit_verify
    过滤: test_deterministic_replay
    过滤: test_inject_user_message
    过滤: test_no_external_harness_dependency
    层级: 单元
  假设 读改验证闭环：mock provider 与 fixture 转录返回 read → edit → 验证工具调用序列；事件流确定性回放：同一 fixture 转录输入 core 两次；注入新消息：会话处于等待状态；无外部 agent 运行时依赖：shadow-core 的依赖清单
  当 读改验证闭环：主循环处理该请求；事件流确定性回放：执行两轮完整会话；注入新消息：控制面发出 `inject` 一条用户消息；无外部 agent 运行时依赖：检索外部 agent harness 依赖
  那么 以下各条同时成立：
    - 读改验证闭环：会话事件流包含 `turn_started`、`tool_call`、`tool_result`、`text_delta` 事件且顺序正确
    - 事件流确定性回放：两次产生的事件流逐字节相同
    - 注入新消息：下一轮处理包含该消息
    - 无外部 agent 运行时依赖：不存在外部 harness 依赖

### Rule: failure-handling — 错误处理

场景: provider 错误不崩溃 等 4 项见证
  测试:
    过滤: test_provider_error_emits_event
    过滤: test_cancel_timeout_aborts_turn
    过滤: test_cancel_interrupts_provider_connect
    过滤: test_invalid_inject_rejected
    层级: 单元
  假设 provider 错误不崩溃：mock provider 与 fixture 转录返回 5xx 状态；cancel 超时中止：一个超过超时阈值的回合；连接挂起时 cancel 即断：provider 连接相位无限挂起（不可达端点形状）；无效注入被拒绝：会话收到格式非法的 `inject` 载荷
  当 provider 错误不崩溃：主循环处理；cancel 超时中止：控制面发出 `cancel` 或超时触发；连接挂起时 cancel 即断：回合已进入连接 await 且控制面发出 `cancel`；无效注入被拒绝：控制面处理
  那么 以下各条同时成立：
    - provider 错误不崩溃：会话不崩溃且错误进入事件流
    - cancel 超时中止：回合中止且事件流包含中断标记
    - 连接挂起时 cancel 即断：回合在秒级内以 Cancelled 终止，而非等连接自身报错
    - 无效注入被拒绝：返回错误且不进入主循环

### Rule: prefix-stability — 前缀稳定

场景: 跨轮前缀字节一致 等 4 项见证
  标签: critical
  测试:
    过滤: test_wire_requests_prefix_bytes_stable_across_turns
    过滤: test_system_prompt_frozen_in_session
    过滤: test_toolset_change_rebuilds_request_schema
    过滤: test_latch_locks_flags
    层级: 单元
  假设 跨轮前缀字节一致：一个活动会话与 mock provider 及 fixture 转录；系统提示会话内冻结：工具集未变化；工具集变更触发前缀重建：工具集发生变更；门闩锁定可变旗标：会话内一个功能开关首次确定为开启
  当 跨轮前缀字节一致：连续三轮请求（ScriptedProvider 逐轮捕获真实请求）；系统提示会话内冻结：跨多轮发起请求；工具集变更触发前缀重建：`toolset_changed_rebuild` 后发起下一轮请求（捕获真实请求）；门闩锁定可变旗标：会话内试图翻转 `latch`
  那么 以下各条同时成立：
    - 跨轮前缀字节一致：每轮请求的 `messages[0]`（system）与 `tools` 段逐字节一致 （[005 修订 2026-09-26 CTX-3] 改绑真实请求面：原绑定 `ContextManager::wire_prefix` 生产零调用且字节语义与真实请求不同构（无分隔符拼接、current_date 不进 wire），该函数 降级为 introspection helper，005 不再以其为证据面）
    - 系统提示会话内冻结：`system_prompt` 字节不变且 `currentDate` 不漂移
    - 工具集变更触发前缀重建：请求 `tools` 段与系统提示按新工具集重建，`schema_bytes()` 与指纹 `tool_schema` 节随之变化且变更归因可诊断 （[005 修订 2026-09-26 CTX-3] 同 critical 场景改绑真实请求面）
    - 门闩锁定可变旗标：请求字节保持不变，直至门闩表重置（/clear 触发；/compact 保留不清——190 决策）

### Rule: budget-and-immutability — 预算与不可变

场景: 工具 schema 序列化缓存 等 4 项见证
  测试:
    过滤: test_tool_schema_serialized_once
    过滤: test_assistant_message_immutable
    过滤: test_prune_partial_backfill_keeps_wellformed
    过滤: test_context_over_threshold_compacts
    层级: 单元
  假设 工具 schema 序列化缓存：同一工具集；消息不可变：一条已发送的 assistant 消息；部分回填孤儿修剪保持 wire 合法：unsent 公告 assistant(calls=a,b) 其后仅 tool(a) 已回填（hook 拒绝已落、 批量被整轮超时丢掉），公告有正文与无正文两形态；另 tool(a) 重复落地两份的 重复结果形态；上下文超过阈值压缩无异常：上下文接近 `autocompactThreshold`
  当 工具 schema 序列化缓存：跨轮序列化工具 schema；消息不可变：尝试改动其存储内容；部分回填孤儿修剪保持 wire 合法：`prune_orphaned_tool_calls`；上下文超过阈值压缩无异常：继续处理请求
  那么 以下各条同时成立：
    - 工具 schema 序列化缓存：schema 字节不变且 `JSON` key 顺序固定
    - 消息不可变：禁止生效且存储字节不变
    - 部分回填孤儿修剪保持 wire 合法：公告 `tool_calls` 改写为已回填子集 [a]（有正文保正文），不存在任何失去 assistant `tool_calls` 承载的 `tool` 消息；重复结果形态同样改写为 [a] （已回填 id 按 DISTINCT 计数，重复 tool(a) 不得掩盖悬空的 b）；输出满足配对不变量：任何 `tool_calls` 非空的 assistant 消息，其后紧邻 `tool` 消息段覆盖其全部 call_id（064 同款类级不变量） （[005 修订 2026-09-26 CTX-1] 原实现对部分回填形态只删/清公告、留下失配 `tool` 消息（wire 非法且 store 不自愈）；仅 backfilled == 0 才维持删消息/清 calls； unsent-only 语义不变。 [005 修订 2026-09-26 复审随车 F5/F4] 配对不变量承诺限定在执行段产出的连续 `tool` 段形状——被非 tool 消息隔开的结果不在此修复域（生产推送路径不产出该 形状）；prune 扫描仅克隆 id，完整 `ToolCall` 载荷（含 arguments）只在部分 回填改写臂取，消每回合 O(store × payload) 克隆抖动）
    - 上下文超过阈值压缩无异常：触发压缩事件且无异常中断

### Rule: tool-registry — 注册与 schema

场景: 内建工具集注册 等 3 项见证
  标签: critical
  测试:
    过滤: test_builtin_tools_registered_in_order
    过滤: test_registration_order_stable
    过滤: test_read_edit_verify_loop
    层级: 单元
  假设 内建工具集注册：一个新建的 ToolRegistry；注册顺序跨轮稳定：同一会话连续两轮；读改验证闭环：模型依次请求 `read` → `edit` → `bash` 验证
  当 内建工具集注册：完成默认激活集注册；注册顺序跨轮稳定：序列化工具表；读改验证闭环：工具系统执行三步
  那么 以下各条同时成立：
    - 内建工具集注册：注册顺序为 15 位固定插入序（`read` 至 `TaskList` 前缀含 `ssh` + 尾部 `AskUserQuestion`，web 两件按 156 条件追加其后）
    - 注册顺序跨轮稳定：字节逐一相同（内建 → 扩展 → MCP）
    - 读改验证闭环：每步 `tool_result` 正确回填且闭环完成

### Rule: task-schema-denies-terminal-delivery — 带 schema 的派发在执行层拒绝交付工具

场景: 带 schema 派发的子代理执行层拒绝 round-terminating 工具 等 2 项见证
  标签: critical
  测试:
    过滤: test_schema_dispatch_denies_terminal_delivery_tool
    过滤: test_plain_dispatch_keeps_terminal_delivery_tool
  层级: 集成
  假设 带 schema 派发：一次携带 `schema` 的 `task` 调用，其子代理注册表原本含 `report_findings`（round-terminating，调用即结束子代理）；不带 schema 派发：同一次运行里的普通 `task` 调用
  当 带 schema 派发：该子代理调用 round-terminating 工具；不带 schema 派发：该子代理调用同一工具
  那么 以下各条同时成立：
    - 带 schema 派发的子代理执行层拒绝 round-terminating 工具：调用返回**失败**结果、不产出交付正文、不终止回合，且失败文本指明该次派发要求文本作答；子代理随后以文本作答，父侧按 schema 校验该文本
    - 不带 schema 派发保持原样：调用照常返回交付正文并终止（既有 finder 交付路径零变化）

  说明（为什么在执行层拒绝，不是从工具表剔除）：`shadow-core` 的边界禁止"让子代理的工具表与父表不同"——裁剪会在请求 `tools` 段打断缓存前缀，fork 会冷预填全会话；受限面必须落在执行层。既有范式即 `memory/mod.rs` 的 `ChildDeniedTool`：definition 原样保留、`run` 拒绝。
  说明（为什么必须拒绝）：round-terminating 工具一旦被**成功**调用就结束子代理，它在物理上剥夺了子代理再产出文本答案的机会；而 schema 校验读的恰好是文本答案。两者同处一个子代理身上，失败是结构性的、必然的，不是模型偶尔写错格式。2026-11-15 实测：两个 finder 各跑 1.3 / 2.3 小时，交付正文以 `15 findings reported:` 开头，父侧按 schema 解析在 `line 1 column 4` 报 `trailing characters`，完整的 15 / 12 条产物被判失败。交付工具的输出前缀是 TUI 契约（`report_findings` 的 `test_count_line_faces` 钉死），不能为了迎合 schema 去改它。

### Rule: task-description-param — task 工具 description 必填参数面（REQ-SHADOW-038-CORE）

场景: schema 声明 description 必填 等 4 项见证
  测试:
    过滤: test_task_tool_schema_requires_description
    过滤: test_task_tool_schema_declares_agent
    过滤: test_task_tool_missing_description_rejected
    过滤: test_task_tool_envelope_still_dispatches
    层级: 单元
  假设 schema 声明 description 必填：task 工具的 ToolDefinition；schema 声明 agent 可选：task 工具的 ToolDefinition；缺失 description 运行时硬错：一次只携带 prompt 的 task 调用；JSON-in-prompt 信封保持兼容：一次 prompt 为 JSON 对象（agent+prompt 信封）且携带 description 的调用
  当 schema 声明 description 必填：读取 input_schema；schema 声明 agent 可选：读取 input_schema；缺失 description 运行时硬错：工具执行；JSON-in-prompt 信封保持兼容：工具执行
  那么 以下各条同时成立：
    - schema 声明 description 必填：properties 含 description 字符串属性且 required 含 description 与 prompt
    - schema 声明 agent 可选：properties 含 agent 字符串属性且 agent 不在 required
    - 缺失 description 运行时硬错：返回工具错误且错误面指明 description 缺失
    - JSON-in-prompt 信封保持兼容：按 agent 名派发且 description 不影响派发语义

### Rule: tool-orchestration — 编排

场景: 并行准入门控 等 3 项见证
  测试:
    过滤: test_concurrency_admission_gate
    过滤: test_ordered_result_backfill
    过滤: test_write_tools_serialized
    层级: 单元
  假设 并行准入门控：模型请求并行调用一个 `isConcurrencySafe` 只读工具与一个写工具；保序回填：并行发出 3 个工具调用；写工具串行：两个写工具并发触发
  当 并行准入门控：`orchestrator` 层执行；保序回填：结果就绪；写工具串行：经串行队列执行
  那么 以下各条同时成立：
    - 并行准入门控：只读工具并行、写工具串行
    - 保序回填：按 `original_order` 回填，而非完成顺序
    - 写工具串行：任一时刻仅一个写工具在运行

### Rule: tool-limits — 预算与中断

场景: 单结果超限落盘 等 6 项见证
  测试:
    过滤: test_single_result_over_limit
    过滤: test_aggregate_over_limit
    过滤: test_interrupt_timeout_aborts
    过滤: test_block_vs_cancel_behavior_difference
    过滤: test_extension_channel_arbitrates_by_tier
    过滤: test_execute_invalid_original_order_named_error
    层级: 单元
  假设 单结果超限落盘：一个输出 60K 字符的工具；聚合超限降级：一轮内多个工具结果合计超 200K 字符；取消超时中止：一个超过超时阈值的工具调用且 `interruptBehavior` 为 `cancel`；Block 行为不施加每调用超时：同一超时阈值下 `interruptBehavior` 为 `block` 与 `cancel` 的两个调用都在执行；扩展通道按层仲裁非注册序：通用扩展入口 `register_extension` 以 `LuaGlobal` 层注册占名， 另一 `LuaProject` 层同名工具随后经同一条通道注册（反向序亦然）；original_order 越界与重复具名拒绝：批内一个调用 `original_order` 越界（≥ 调用数）、另一批两调用共用同一槽位
  当 单结果超限落盘：处理其结果；聚合超限降级：聚合；取消超时中止：超时触发；Block 行为不施加每调用超时：阈值已过；扩展通道按层仲裁非注册序：层仲裁裁决；original_order 越界与重复具名拒绝：`execute` 组装返回向量
  那么 以下各条同时成立：
    - 单结果超限落盘：内容落盘到临时目录且回填路径预览
    - 聚合超限降级：触发降级且不越过绝对上限
    - 取消超时中止：调用中止且错误回填事件流
    - Block 行为不施加每调用超时：`cancel` 臂被中止回填错误，`block` 臂继续执行直到自身完成 （067 定案：Block 直接 await，两臂行为差异即本场景断言面）
    - 扩展通道按层仲裁非注册序：高层替换低层且被报告（仲裁结果 `Replaced` 携带被替层标签）、 低层撞名被拒并点名在位层——赢家与注册顺序无关（通道即仲裁单源， 164 第四修订；[2026-09-27 复审修订 V-3] 报告面精确化：替换经 `Replaced` 载荷与 MCP 接线警告/具名诊断上报，不再静默）
    - original_order 越界与重复具名拒绝：每个调用恰有一条具名错误 outcome（不 panic、不静默丢调用）， `assistant_tool_calls` 与 `tool_result` 保持逐调用配对（044）

场景: hook 拒绝不毒化批内后继调用 等 5 项见证
  测试:
    过滤: test_pre_tool_use_hook_deny_keeps_surviving_batch
    过滤: test_interrupt_salvage_respects_aggregate_budget
    过滤: test_guard_exec_timeout_single_sourced
    过滤: test_guard_outer_timeout_key_declared_not_name_matched
    过滤: test_unknown_tool_rejected
    层级: 单元
  假设 hook 拒绝不毒化批内后继调用：同批两个调用且 PreToolUse hook 只拒绝前一个；中断救援回填受聚合预算：一批各返回近单结果帽内容的调用在收束前被中断（witness 持有降级前的真实结果）；执行超时常量单源无字面量漂移：全 workspace 生产源码（非测试代码）中 `DEFAULT_EXEC_TIMEOUT` 与 `MAX_EXEC_TIMEOUT` 单源；外层预算参数键声明于工具定义：bash 工具定义声明了 `outer_timeout_arg` 外层预算参数键；未知工具调用被拒绝：模型请求一个未注册的工具名
  当 hook 拒绝不毒化批内后继调用：幸存调用提交编排层；中断救援回填受聚合预算：救援回填组装注入向量；执行超时常量单源无字面量漂移：结构守卫扫描 `from_secs(120)` 与 `from_secs(600)` 超时字面量；外层预算参数键声明于工具定义：结构守卫扫描工具名字符串特判（`.name` 与 `eq(` 同行组合）；未知工具调用被拒绝：`router` 路由
  那么 以下各条同时成立：
    - hook 拒绝不毒化批内后继调用：幸存调用重编号 0..n 照常执行，不被槽位守卫误拒为无效槽位
    - 中断救援回填受聚合预算：注入总量不越过聚合帽：头部已完成调用保持真实结果、超帽尾部降级、 未起跑调用保持「interrupted by user」标签（不计帽、不降级，V-2 修订； 006 绝对上限禁止条对救援面同等生效，197 修订注同车）
    - 执行超时常量单源无字面量漂移：零命中——任何字面量回归（第二个真源）守卫即红
    - 外层预算参数键声明于工具定义：零命中且该声明值为 bash 的 timeout 毫秒参数键——外层预算键只从定义声明读取
    - 未知工具调用被拒绝：返回错误且不执行任何处理器

### Rule: tool-file-faces — 文件工具行尾/行范围/排序/边界语义（2026-09-27 评审修订）

场景: apply_patch 行级保真不抹平整文件行尾 等 6 项见证
  测试:
    过滤: test_apply_line_patch_preserves_crlf_line_endings
    过滤: test_read_line_range_window
    过滤: test_read_oversize_text_preflight_rejected
    过滤: test_read_char_device_rejected
    过滤: test_ls_sorted_lexicographic
    过滤: test_file_tool_symlink_target_sandbox_rechecked
    层级: 单元
  假设 apply_patch 行级保真不抹平整文件行尾：CRLF 文件含未触及行（含 CRLF/LF 混合行尾形态）；read 行范围窗口：文件含多行文本；read 超帽文本 preflight 拒绝：文本文件体积超过与图片面同族的 preflight 体积帽；read 字符设备显式拒绝：目标路径是字符设备（/dev/zero 形态）；ls 输出字典序排序：目录含多个以非字典序创建的条目；文件工具符号链接目标复检：沙箱内符号链接指向沙箱外文件
  当 apply_patch 行级保真不抹平整文件行尾：apply_patch 只改写其中一行；read 行范围窗口：以 `offset` 与 `limit` 请求行范围；read 超帽文本 preflight 拒绝：read 全量请求该文件；read 字符设备显式拒绝：read 该路径；ls 输出字典序排序：ls 该目录；文件工具符号链接目标复检：read 该符号链接（沙箱 gate 仅批准沙箱内前缀）
  那么 以下各条同时成立：
    - apply_patch 行级保真不抹平整文件行尾：未触及行的原行终止符逐字节保留（混合行尾亦不被归一）、 patch 新增行沿用相邻行行尾
    - read 行范围窗口：返回该行窗口的原始内容（1 起始行号、有界内存流式切片）、 全量读取路径行为不变
    - read 超帽文本 preflight 拒绝：元数据层先拒（不整读进内存）且报错提示可用行范围分段读取
    - read 字符设备显式拒绝：显式报错拒绝（不进专用读线程——线程泄漏与无界内存形态禁绝）； FIFO 可取消读取路径行为不变
    - ls 输出字典序排序：输出按文件名字典序排列（与 read_dir 交付序无关）
    - 文件工具符号链接目标复检：`canonicalize` 后的解析目标被 `SandboxGate::check_path` 复检拒绝 （与 grep/glob 根路径边界语义一致）； write 对沙箱内不存在的新建目标行为不变（父目录 canonicalize 复检通过）

场景: 状态工具 Ask 放行入约 等 5 项见证
  测试:
    过滤: test_state_tools_ask_verdict_proceeds
    过滤: test_write_dangling_symlink_target_boundary
    过滤: test_file_tools_keep_lexical_path_for_rules_and_hooks
    过滤: test_read_line_window_byte_budget
    过滤: test_read_image_rejects_line_window_args
    层级: 单元
  假设 状态工具 Ask 放行入约：权限策略对 edit/write/apply_patch/todo 目标判定为 Ask；悬空 symlink 目标边界追链：沙箱内存在目标在沙箱外的悬空符号链接（目标文件不存在）；边界复检不迁移词法拼写：沙箱内目录符号链接 `weblink -> inner`，deny 规则按词法拼写 `edit <cwd>/weblink/f.txt` 书写，LSP edit-sync 钩子已装；read 行范围窗口字节预算：磁盘流式窗口读取带字节预算（生产面=体积帽同族常量）；read 图片分支窗口参数拒绝：目标路径按扩展名路由进图片分支且请求携带 `offset`/`limit`
  当 状态工具 Ask 放行入约：状态类文件工具执行；悬空 symlink 目标边界追链：write 该链接路径；边界复检不迁移词法拼写：edit 以 `weblink/f.txt` 拼写调用（无 deny 时放行）；read 行范围窗口字节预算：offset 单参（读到 EOF）或单行未终止内容超预算；read 图片分支窗口参数拒绝：read 该图片文件
  那么 以下各条同时成立：
    - 状态工具 Ask 放行入约：调用放行不 park（deny-only 面合约立场）；bash 同判定仍 park 到审批门
    - 悬空 symlink 目标边界追链：追链后的真实目标被 `SandboxGate::check_path` 拒绝且界外不落盘； 指向沙箱内的悬空链接照常写穿（追链判定目标父目录在界内，create 跟随链接落在界内目标）
    - 边界复检不迁移词法拼写：词法 deny 规则命中（canonical 拼写失配＝绕过，禁绝）； 放行臂上钩子收到的路径与模型书写拼写逐字一致
    - read 行范围窗口字节预算：超预算显式报错（提示收窄 `offset`/`limit`），不整读进内存； 预算内的窗口内容不变，预算恰好在 EOF 落地不算超支
    - read 图片分支窗口参数拒绝：显式 `InvalidArguments` 拒绝（窗口参数不适用于图片），静默丢弃禁绝

### Rule: hit-rate — 命中率度量

场景: 稳态命中率 ≥ 99% 等 2 项见证
  标签: critical
  测试:
    过滤: test_steady_state_hit_rate
    过滤: test_first_requests_excluded
    层级: 集成
  假设 稳态命中率 ≥ 99%：活动会话 + mock provider + fixture 转录，无超时 idle 间隙；剔除首请求与压缩后首请求：会话含首请求、压缩后首请求与稳态请求
  当 稳态命中率 ≥ 99%：按会话滚动窗口计算；剔除首请求与压缩后首请求：计算命中率
  那么 以下各条同时成立：
    - 稳态命中率 ≥ 99%：稳态命中率大于等于 0.99
    - 剔除首请求与压缩后首请求：前两者不计入稳态窗口

### Rule: diagnostics — 诊断

场景: 破缓存告警归因 等 2 项见证
  测试:
    过滤: test_cache_break_detection
    过滤: test_status_shows_hit_rate
    层级: 单元
  假设 破缓存告警归因：命中率跌 >5% 且绝对跌 ≥ 2000 tok；/status 显示命中率：会话进行中
  当 破缓存告警归因：诊断；/status 显示命中率：执行 `/status`
  那么 以下各条同时成立：
    - 破缓存告警归因：发出告警且归因到系统提示变 / 工具变 / 模型变 / 门闩翻转 / TTL 过期 / idle 间隙 / 服务端之一
    - /status 显示命中率：输出含缓存命中率与诊断信息（interactive 面为底部模态面板逐行渲染 `status_text`，面板开合/占位/路由行为族钉于 190 场景）

### Rule: ci-guard — CI 守卫

场景: wire 前缀字节一致断言 等 2 项见证
  测试:
    过滤: test_ci_wire_prefix_consistency
    过滤: test_hit_rate_below_threshold_fails
    层级: 集成
  假设 wire 前缀字节一致断言：录制转录 + mock provider；命中率低于阈值失败：fixture 命中率低于 99%
  当 wire 前缀字节一致断言：运行缓存 CI 守卫；命中率低于阈值失败：运行缓存 CI 守卫
  那么 以下各条同时成立：
    - wire 前缀字节一致断言：跨轮 wire 前缀字节一致断言通过
    - 命中率低于阈值失败：守卫失败且退出码非 0

### Rule: spawn — 生成

场景: 子上下文共享附加目录槽 等 3 项见证
  标签: critical
  测试:
    过滤: test_child_context_sees_additional_dirs
    过滤: test_task_spawns_by_name
    过滤: test_result_capped_1000
    层级: 单元
  假设 子上下文共享附加目录槽：父上下文含附加目录集；Task 按名 spawn：已注册的 agent 定义；结果 cap 双预算：子代理返回超长结果
  当 子上下文共享附加目录槽：`child_context_for` 构建子上下文；Task 按名 spawn：`Task` 工具按名 spawn；结果 cap 双预算：结果注入主线
  那么 以下各条同时成立：
    - 子上下文共享附加目录槽：`additional_dirs`/`additional_context` 双槽以 Arc 共享父现值 （与 sandbox 门同款继承；断言对象=经 `child_context_for` 构建的 子上下文本身，第三方复审 SB-7——四处同源一并清）
    - Task 按名 spawn：子代理以该定义启动且事件流含 `subagent_start`
    - 结果 cap 双预算：以 tool 角色 tool_result 呈现且载荷 token 数不超过 `1000`（报告另受 8000 帽， [2026-09-25 评审修订] 原「user 角色消息」断言随 AG-6 归真）

### Rule: subagent-lifecycle — 生命周期

场景: subagent_stop 事件 等 6 项见证
  测试:
    过滤: test_subagent_stop_event
    过滤: test_subagent_error_handled
    过滤: test_restricted_permission_blocks
    过滤: test_no_parallel_fanout
    过滤: test_builtin_spec_carries_description
    过滤: test_child_spawn_fails_when_identity_and_tools_empty
    层级: 单元
  假设 subagent_stop 事件：子代理完成；子代理错误处理：子代理执行失败；受限权限执行被阻断：子代理尝试危险操作；并行扇出不实现：v1 主循环；identity 与工具全空 spawn 硬失败：spec 无自定义 system_prompt 且其工具过滤后子注册表为空
  当 subagent_stop 事件：回主线；子代理错误处理：回主线；受限权限执行被阻断：权限管线处理；并行扇出不实现：检查子代理调度；内建 general-purpose 携带描述：取内建默认 spec 渲染 agents 清单；identity 与工具全空 spawn 硬失败：`compose_child_prefix` 组合降级路径遇到空前缀并发起 spawn
  那么 以下各条同时成立：
    - subagent_stop 事件：事件流含 `subagent_stop` 且结果注入
    - 子代理错误处理：错误进入事件流且主循环不崩溃
    - 受限权限执行被阻断：操作被阻断（嵌入方权限门不对称评审备案 Obs3：`RestrictedGate` 一律 Deny）
    - 并行扇出不实现：不存在 `fanout` 并行扇出路径
    - 内建 general-purpose 携带描述：description 非空且清单整行为 `- general-purpose: General-purpose delegate for research, file search, and multi-step subtasks.`（无尾随分隔符残留）
    - identity 与工具全空 spawn 硬失败：以类型化 `SubagentError::FailedWithRecords` 失败且携带恰一条终末 stop(ok:false) 记录（无系统提示词无工具的 158 禁绝形态不再静默空转， 会话树不吞被拒 spawn 的生命周期事实）

场景: 空注册表纯推理形态放行且诊断可观测 等 6 项见证
  测试:
    过滤: test_child_empty_registry_diagnostic_not_silent
    过滤: test_child_prefix_date_follows_parent_snapshot
    过滤: test_child_prefix_shares_parent_date_slot
    过滤: test_child_registry_carries_extension_tier
    过滤: test_child_prefix_lists_dispatchable_agents
    过滤: test_child_prefix_carries_project_context
    层级: 单元
  假设 空注册表纯推理形态放行且诊断可观测：spec 带自定义 system_prompt 且子注册表为空；子注册表复制携带扩展层来源：父注册表存在一个扩展层来源工具且 spec 的 `allowed_tools` 包含其名；子代理前缀携带可派发代理清单：max_depth>=2 且子注册表携真 task 工具（深度 1 可再 spawn）；子代理继承项目指令渲染进子前缀：宿主把项目指令冻结快照写入共享槽（[2026-09-27 复审 F-2] 生产装配单点的 真实冻结由 023 场景 `test_assembly_freezes_project_context_for_children` 钉定；本场景钉渲染面）
  当 空注册表纯推理形态放行且诊断可观测：发起 spawn；子代理前缀日期随父会话快照：组合子代理前缀时日期取冻结的会话日期槽（本地日历日）而非 `clock.now()`；子代理消费装配安装的父日期槽：经 `install_session_date_slot` 装入预填已知日期的槽后组合前缀；子注册表复制携带扩展层来源：构建子代理注册表；子代理前缀携带可派发代理清单：组合该子代理前缀；子代理继承项目指令渲染进子前缀：组合子代理前缀
  那么 以下各条同时成立：
    - 空注册表纯推理形态放行且诊断可观测：spawn 照常派生（identity 非空的纯推理形态）且诊断输出点名空注册表 （静默降级形态禁绝）
    - 子代理前缀日期随父会话快照：前缀日期行等于槽携带的本地日历日（子代理前缀日期同源，第三日期源退役）
    - 子代理消费装配安装的父日期槽：前缀日期行等于槽内冻结值（runtime 消费装配安装的父槽而非自身 构造时刻的时钟读——跨午夜装配序不再产生父子日期分歧）
    - 子注册表复制携带扩展层来源：该工具在子注册表 `is_builtin` 为假（层随名携带），内建工具仍为真 （206 提醒边界不在子代理误触发）
    - 子代理前缀携带可派发代理清单：前缀含 available_agents 清单段（与父面同一 agents_listing_layer 单源， 同名同描述）；注册表剔除 task 的各臂（深度越顶、默认 max_depth=1、 [2026-09-27 复审 F-3] spec 白名单不含 task）前缀均无该段；[2026-10-22] 同一注册表门控也管辖基线的能力措辞——剔除 task 的臂前缀不含 「delegating subtasks」，保留 task 的臂仍含；四个 main_agent_only 任务 工具的规划条目在所有子前缀缺席
    - 子代理继承项目指令渲染进子前缀：前缀 project_context 层携带同源冻结串；未注入的直构 runtime 该段缺席； memory/skills 层保持缺席（[2026-09-27 复审 F-11] 组合公式「其余层保持空」钉定）

场景: 保留列表按块折叠流式片段 等 6 项见证
  测试:
    过滤: test_retained_events_scale_with_blocks_not_deltas
    过滤: test_parent_retains_no_child_fragments_in_fanout
    过滤: test_run_log_written_producer_side_in_order
    过滤: test_delivered_report_survives_multi_turn_agent
    过滤: test_spilled_delivery_reads_the_report_back
    过滤: test_stalled_writer_sheds_batches_instead_of_growing
    层级: 单元
  假设 保留列表按块折叠流式片段：provider 一轮推送 100 个 Reasoning 片段与工具调用、下一轮推送 100 个 Text 片段；父回合不保留子代理流式片段：父回合三路并发委派、每个子代理流出数百个推理与文本片段；子代理运行日志由生产侧单写者按序写成：子代理流出 200 个推理片段与 200 个文本片段、runtime 装配会话运行日志写者；多轮子代理成功交付后不再续轮、交付不被后续轮错误推翻：max_turns 为 3 的子代理首轮先流出文本再成功调用终结轮工具，其后任何请求都回空流；溢出落盘的交付以内容而非溢出标记送达：终结轮工具结果为 Spilled 引用且文件可读；运行日志写者队列有界、积压时丢批并计数而完成屏障不丢：写者停滞、队列容量为 2，连续送入 5 批
  当 保留列表按块折叠流式片段：core 跑完该回合；父回合不保留子代理流式片段：父回合跑完；子代理运行日志由生产侧单写者按序写成：委派返回；多轮子代理成功交付后不再续轮、交付不被后续轮错误推翻：委派运行；溢出落盘的交付以内容而非溢出标记送达：取交付正文；运行日志写者队列有界、积压时丢批并计数而完成屏障不丢：送入完成
  那么 以下各条同时成立：
    - 保留列表按块折叠流式片段：返回列表与生产侧 mirror 各仅含一条推理块与一条文本块、文本为片段按序拼接、seq 保持位置连续；广播逐片段送达且同块片段共享该块 seq
    - 父回合不保留子代理流式片段：父返回列表与父 mirror 均不含任何带 origin 的文本或推理事件；三个子代理的 subagent_stop 均到达父列表，且子片段仍经实时总线送达
    - 子代理运行日志由生产侧单写者按序写成：运行日志此刻已完整落盘：首行 subagent_start、末行 subagent_stop、推理与文本各恰一行、seq 自 1 稠密、全部行归属该 spawn
    - 多轮子代理成功交付后不再续轮、交付不被后续轮错误推翻：父收到交付内容而非失败，且 provider 仅被调用一次
    - 溢出落盘的交付以内容而非溢出标记送达：返回文件内容；文件不可读时回退为溢出引用文本；内联结果原样返回
    - 运行日志写者队列有界、积压时丢批并计数而完成屏障不丢：队列至多 2 批、其余 3 批被计数丢弃；完成屏障在队列腾出空间后仍被送达并确认（test_flush_barrier_waits_for_room_instead_of_dropping）

场景: 三路扇出峰值内存不随片段数增长 等 2 项见证
  测试:
    过滤: test_three_child_fanout_peak_memory_is_flat_in_fragments
    过滤: test_terminal_delivery_is_the_product_even_after_narration
    层级: 集成
  假设 三路扇出峰值内存不随片段数增长：三个子代理各流出 2×30000 个片段、父侧有实时消费者；终止类工具成功即为委派产物：子代理每轮先流出叙述文本再调用声明为终止的交付工具且调用成功
  当 三路扇出峰值内存不随片段数增长：父回合跑完；终止类工具成功即为委派产物：委派返回
  那么 以下各条同时成立：
    - 三路扇出峰值内存不随片段数增长：进程峰值 RSS 增量不超过 48 MiB，且全部片段经实时总线送达
    - 终止类工具成功即为委派产物：父拿到的结果包含交付工具的结果正文，而非叙述文本

### Rule: compaction-run — 压缩轮

场景: 自动触发压缩 等 4 项见证
  标签: critical
  测试:
    过滤: test_auto_compaction_trigger
    过滤: test_threshold_round_lights_compaction_active_flag
    过滤: test_summary_cap_20k
    过滤: test_session_memory_first
    层级: 单元
  假设 自动触发压缩：上下文接近 `autocompactThreshold`；阈值轮点亮活体压缩标志：一个阈值算术退化（必然触发）的会话与延迟响应的摘要 provider；摘要上限 20k：一个超长上下文；session-memory 优先：存在磁盘 summary.md 且可保留 ≥10k tok
  当 自动触发压缩：继续处理请求；阈值轮点亮活体压缩标志：阈值轮驱动期间并发采样活体标志；摘要上限 20k：生成摘要；session-memory 优先：触发压缩
  那么 以下各条同时成立：
    - 自动触发压缩：触发压缩轮且事件流含 `pre_compact` / `post_compact`；027 换装驱动层后压缩算术不变——驱动是新的一层，压缩语义原样
    - 阈值轮点亮活体压缩标志：标志在摘要请求期间为真、轮后为假（成功臂清位）；轮产生 Compaction 事件（采样非空转）
    - 摘要上限 20k：摘要 token 数不超过 `20k`
    - session-memory 优先：先尝试 session-memory 压缩而非全量

### Rule: cache-friendly — 缓存友好

场景: 摘要请求形态 等 6 项见证
  测试:
    过滤: test_llm_summary_request_carries_instruction_and_skip_cache_write
    过滤: test_llm_summary_preserves_role_structure
    过滤: test_compact_summary_prompt_asset_shape
    过滤: test_compaction_summary_strips_analysis_and_formats
    过滤: test_llm_summary_prompt_too_long_precise_retry
    过滤: test_llm_summary_ptl_fallback_drops_twenty_percent
    层级: 单元
  假设 摘要请求形态：全量压缩触发且带操作者焦点文本；摘要请求不拍平：可摘要会话含 user 与 assistant 交替多条；摘要 prompt 资产逐字形态：prompt/assets 的摘要 prompt 资产；摘要正文后处理：生成正文含 `<analysis>` 草稿块与 `<summary>` 结构块；PTL 精确丢头有界重试：摘要请求遇类型化 `PromptTooLong { used, limit }`；PTL gap 解析失败回退丢 20%：类型化错误缺 used 或 limit 字段
  当 摘要请求形态：LLM 摘要生成器发起一次性请求；摘要请求不拍平：预算预截断或直接构建摘要请求；摘要 prompt 资产逐字形态：构建 `getCompactPrompt` 等价物（含与不含操作者指令两形态）；摘要正文后处理：正文进入重建；PTL 精确丢头有界重试：精确计算丢量自最旧整条丢弃重试；PTL gap 解析失败回退丢 20%：进入重试
  那么 以下各条同时成立：
    - 摘要请求形态：请求显式 `skip_cache_write`，尾部指令携带摘要指令与焦点文本
    - 摘要请求不拍平：请求保留原 role 逐条消息、尾部摘要指令、无任何拍平单条 user 形态
    - 摘要 prompt 资产逐字形态：含禁工具前言与尾注、9 段结构头、指令中位插入；生产常量与资产逐字一致
    - 摘要正文后处理：analysis 块剥离、summary 块改写为 `Summary:` 标题形态
    - PTL 精确丢头有界重试：丢弃量覆盖 gap、保留尾部消息、总次数不超过 `MAX_SUMMARY_ATTEMPTS`
    - PTL gap 解析失败回退丢 20%：自最旧丢弃 20% 可摘要消息且至少 1 条、不超过总数减 1

场景: PTL 非类型化 400 不再折半 等 6 项见证
  测试:
    过滤: test_llm_summary_non_ptl_error_surfaces_immediately
    过滤: test_auto_compact_circuit_breaker_after_consecutive_failures
    过滤: test_manual_compact_not_gated_by_auto_breaker
    过滤: test_auto_compact_breaker_resets_on_success
    过滤: test_auto_compact_failures_and_trip_are_observable
    过滤: test_llm_summary_generators_share_eligibility_rule
    层级: 单元
  假设 PTL 非类型化 400 不再折半：摘要请求遇非 PTL 错误（如 401 / 429 / 网络错误）；auto 压缩连续失败熔断：auto 触发的压缩轮连续失败达 `MAX_AUTO_COMPACTION_FAILURES`；熔断后 manual /compact 不受限：熔断已开；任一轮成功重置熔断计数：熔断计数已有累计失败；失败与停转全观测：auto 压缩连续失败并达到熔断；摘要资格过滤单属主：会话含系统/工具载荷/旧摘要/真实轮次
  当 PTL 非类型化 400 不再折半：处理；auto 压缩连续失败熔断：下一回合达到阈值；熔断后 manual /compact 不受限：操作者手动 `/compact`；任一轮成功重置熔断计数：一轮 auto 压缩成功；失败与停转全观测：失败发生与熔断达成；摘要资格过滤单属主：过滤可摘要消息
  那么 以下各条同时成立：
    - PTL 非类型化 400 不再折半：立即上抛不重试不折半
    - auto 压缩连续失败熔断：不发起 provider 调用直接跳过且回合正常继续
    - 熔断后 manual /compact 不受限：压缩轮照常执行
    - 任一轮成功重置熔断计数：计数归零且后续失败须重新累计
    - 失败与停转全观测：每次失败发 `compaction_failed` 事件且熔断达成发一次性 `compaction_breaker_open` 事件、成功轮后旗标复位
    - 摘要资格过滤单属主：仅真实轮次存活且生成器侧辅助与 `compact()` 用同一谓词

场景: 摘要正文落盘 等 5 项见证
  测试:
    过滤: test_anti_pollution
    过滤: test_mark_post_compact_resets_cache_baseline
    过滤: test_file_state_preserved
    层级: 单元
  假设 摘要正文落盘：全量压缩完成；摘要正文落盘：全量压缩完成；反污染：一次性内部请求（内部检索 / 一次性摘要）；压缩后缓存基线重置：压缩完成；压缩后文件状态保留：压缩前已读 / 已改若干文件
  当 摘要正文落盘：构造 Compaction 事件；摘要正文落盘：构造 Compaction 事件；反污染：发起；压缩后缓存基线重置：经 `mark_post_compact` 重置缓存基线；压缩后文件状态保留：压缩后重建上下文
  那么 以下各条同时成立：
    - 摘要正文落盘：事件携带摘要正文且正文可逆重建摘要消息
    - 摘要正文落盘：事件携带摘要正文且正文可逆重建摘要消息
    - 反污染：显式 `skip_cache_write` 且不污染主缓存命名空间
    - 压缩后缓存基线重置：合法降幅不被误报为破缓存
    - 压缩后文件状态保留：`file_state` 文件清单保留且模型无需重新探测

### Rule: micro-compaction — 微压缩

场景: 时间基微压缩占位旧工具输出 等 7 项见证
  标签: critical
  测试:
    过滤: test_time_based_micro_compaction
    过滤: test_micro_compaction_elides_old_tool_output
    过滤: test_micro_compaction_keeps_operator_instructions_verbatim
    过滤: test_micro_compaction_elides_image_tool_parts
    过滤: test_micro_compaction_keeps_recent_tool_rounds_verbatim
    过滤: test_micro_compaction_second_idle_round_is_noop
    过滤: test_compaction_failure_fallback
    层级: 单元
  假设 时间基微压缩占位旧工具输出：距上次助手消息超过 `TIME_BASED_IDLE`；消息条数与角色序不变：会话含 8 个完整工具轮组且组间夹有操作者指令；操作者指令逐字存活：操作者的 user 消息位于被占位的工具轮之间；图像工具结果整体占位：旧工具轮的结果消息携带 `content_parts` 图像部件；最近工具轮原文保留：会话末尾有 3 个完整工具轮组；重复空闲轮幂等：同一会话连续两轮越过空闲阈值；压缩失败回退全量：session-memory 压缩失败
  当 时间基微压缩占位旧工具输出：触发微压缩；消息条数与角色序不变：应用微压缩结果；操作者指令逐字存活：应用微压缩结果；图像工具结果整体占位：应用微压缩结果；最近工具轮原文保留：应用微压缩结果；重复空闲轮幂等：第二轮触发微压缩；压缩失败回退全量：处理
  那么 以下各条同时成立：
    - 时间基微压缩占位旧工具输出：时间基微压缩优先短路后续 `cache_edits` / API 层阶段，且不发起任何 provider 请求（纯本地）
    - 消息条数与角色序不变：产物消息条数、逐条角色与被处理前完全一致，只有 `role: "tool"` 消息的内容被替换为占位符——删除任何一条消息都是本规则禁止的形状
    - 操作者指令逐字存活：每条被占位工具轮之间的 user 消息内容与被处理前逐字节相同，`assistant` 文本消息同样逐字节相同——唯一允许变形的角色是 `tool`
    - 图像工具结果整体占位：被占位工具结果的 `content_parts` 一并清空，产物中不存在任何残留的旧图像部件（只清 `content` 会留下更贵的图像载荷）
    - 最近工具轮原文保留：最近 `MICRO_KEEP_TOOL_ROUNDS` 个完整工具轮组的内容逐字节不变，未被误占位
    - 重复空闲轮幂等：第二轮不产生任何深拷贝以外的改变并返回 `None`——调用方因此不 emit 事件、不标记 post-compact、不重置空闲锚；重复占位会让每次空闲都制造一个假事件
    - 压缩失败回退全量：回退全量压缩且无异常中断

### Rule: permission-events — 权限决策事件

场景: ask 决策产生 permission_request 事件 等 3 项见证
  标签: critical
  测试:
    过滤: test_ask_decision_emits_permission_request_event
    过滤: test_deny_decision_emits_permission_denied_event
    过滤: test_allowed_decision_emits_no_permission_event
    层级: 集成
  假设 ask 决策产生 permission_request 事件：会话事件流为空
  当 ask 决策产生 permission_request 事件：bash 工具对一条命令返回 `ask` 决策；deny 决策产生 permission_denied 事件：bash 工具对一条命令返回 `deny` 决策；放行决策不产生权限事件：bash 工具对一条命令返回 `allow` 决策
  那么 以下各条同时成立：
    - ask 决策产生 permission_request 事件：事件流出现一条 `PermissionRequest` 事件且携带工具名与决策值
    - deny 决策产生 permission_denied 事件：事件流出现一条 `PermissionDenied` 事件
    - 放行决策不产生权限事件：事件流不出现任何权限决策事件

### Rule: bash-platform-portability — bash 工具平台适配

场景: 非 unix 平台明确报错
  测试:
    过滤: test_bash_tool_reports_unsupported_without_sh
    层级: 单元
  假设 运行平台非 unix（cfg 分支）
  当 调用 bash 工具
  那么 返回明确的不支持错误且不尝试执行 `sh`

### Rule: turn-timeout-covers-tools — 超时覆盖整轮

场景: 工具执行计入 turn 超时 等 2 项见证
  标签: critical
  测试:
    过滤: test_turn_timeout_covers_tool_execution
    过滤: test_phase_timeout_still_applies
    层级: 单元
  假设 工具执行计入 turn 超时：turn_timeout 为 100ms 且脚本化 provider 每 phase 立即返回一个耗时 200ms 的慢工具调用；单次 phase 超时兜底保留：turn_timeout 为 1s 且 provider phase 挂起超过 stream_idle
  当 工具执行计入 turn 超时：运行一个 turn；单次 phase 超时兜底保留：运行一个 turn
  那么 以下各条同时成立：
    - 工具执行计入 turn 超时：turn 在 100ms 内以 `TimedOut` 结束且事件流含错误事件
    - 单次 phase 超时兜底保留：turn 以 `TimedOut` 结束

### Rule: unbounded-tool-iterations — 主循环无工具轮次上限

场景: 主循环无工具轮次上限 等 3 项见证
  标签: critical
  测试:
    过滤: test_tool_iterations_unbounded_beyond_legacy_cap
    过滤: test_no_tool_iteration_ceiling_artifacts
    过滤: test_text_turn_terminates_normally
  层级: 单元
  假设 超过旧帽值的工具迭代持续执行：脚本化 provider 连续返回超过旧帽值（10）次数的工具调用后返回纯文本；生产段无迭代帽残留：agent 模块生产代码段；正常文本结束不受影响：脚本化 provider 首次 phase 即返回纯文本
  当 超过旧帽值的工具迭代持续执行：`run_turn` 运行至终局；生产段无迭代帽残留：对 agent 模块生产代码段做结构检查；正常文本结束不受影响：运行一个 turn
  那么 以下各条同时成立：
    - 超过旧帽值的工具迭代持续执行：全部工具调用被执行、无 `tool_iterations_exhausted` 错误事件且以正常文本结束（15 轮调用一轮不漏，不出现耗尽终止事件）
    - 生产段无迭代帽残留：不存在 `MAX_TOOL_ITERATIONS` 常量、`ToolIterationsExhausted` 变体与 `tool_iterations_exhausted` 字面量
    - 正常文本结束不受影响：turn 正常结束且不出现耗尽错误事件

### Rule: event-seq-single-source — seq 单源分配

场景: 全部事件经单源构造器分配 seq 等 2 项见证
  测试:
    过滤: test_event_seq_single_source
    过滤: test_drained_subagent_events_seq_contiguous
    层级: 单元
  假设 全部事件经单源构造器分配 seq：一个 turn 产生 TurnStarted、TextDelta、ToolResult 混合事件；子代理事件重标后 seq 连续：子代理 drain 出的事件已带旧 seq 与旧 turn_id
  当 全部事件经单源构造器分配 seq：检查事件流；子代理事件重标后 seq 连续：汇入父 turn 事件流
  那么 以下各条同时成立：
    - 全部事件经单源构造器分配 seq：每个事件的 seq 严格等于前一个 seq 加一且无跳号
    - 子代理事件重标后 seq 连续：重标后所有事件的 turn_id 为父 turn 且 seq 与父流连续

### Rule: context-manager-wired — AgentLoop 经 ContextManager 构建前缀

场景: 请求经 ContextManager 单源构建 等 3 项见证
  标签: critical
  测试:
    过滤: test_agent_loop_uses_context_manager_wire_prefix
    过滤: test_schema_cache_hit_no_rebuild
    过滤: test_schema_cache_invalidates_on_toolset_change
    层级: 集成
  假设 请求经 ContextManager 单源构建：AgentLoop 已装配 ContextManager；schema 会话内缓存生效：同一 toolset 下连续两轮请求；工具集变化使缓存失效：注册新工具改变 toolset
  当 请求经 ContextManager 单源构建：运行一个 turn 并检查请求构建路径；schema 会话内缓存生效：比较两轮的 schema 序列化调用次数；工具集变化使缓存失效：请求 schema
  那么 以下各条同时成立：
    - 请求经 ContextManager 单源构建：schema 字节与消息前缀均来自 `ContextManager` 且 agent/mod.rs 无独立重建
    - schema 会话内缓存生效：第二次调用命中缓存不重新序列化
    - 工具集变化使缓存失效：返回新的 schema 字节且前缀随之变化 <!-- 2026-10-06 批4b CTX-10 随迁注：上两场景判别机制改绑 `tool_schema` 缓存字节面 （「前缀随之变化」= 请求前缀面，由 prefix-stability 规则的请求捕获场景承载）； 原经 `ContextManager::wire_prefix` 的对比随该死面退役（测试选择器名不变）。 「wire prefix」措辞的三场景（跨轮稳定 / fingerprint 一致 / 单源构建）已于 005 修订 CTX-3 改绑真实请求面，测试本体不再消费 wire_prefix。-->

### Rule: prefix-stable-across-turns — 前缀跨轮稳定

场景: wire prefix 跨轮字节稳定 等 2 项见证
  测试:
    过滤: test_wire_prefix_stable_across_turns
    过滤: test_fingerprint_matches_wire_prefix
    层级: 集成
  假设 wire prefix 跨轮字节稳定：同一会话连续两轮无任何变化；fingerprint 与 wire prefix 一致：一轮请求完成
  当 wire prefix 跨轮字节稳定：比较两轮的 wire prefix 与指纹；fingerprint 与 wire prefix 一致：比较 prefix_fingerprint 与 wire_prefix 的哈希
  那么 以下各条同时成立：
    - wire prefix 跨轮字节稳定：字节完全相同
    - fingerprint 与 wire prefix 一致：指纹与 wire_prefix 内容一致且经同一实现计算

### Rule: message-immutability-enforced — 消息不可变生效

场景: 发送后 assistant 消息不可变
  测试:
    过滤: test_sent_assistant_message_immutable_in_loop
    层级: 集成
  假设 一轮已把 assistant 消息标记为已发送
  当 尝试修改该消息
  那么 返回 `SentMessageImmutable` 错误且内容不变

### Rule: meaningful-assertions — 断言真实有效

场景: 子代理事件重标断言有效（critical）
  标签: critical
  测试:
    过滤: test_drained_event_turn_id_retagged
    层级: 单元
  假设 子代理 drain 事件原 turn_id 为 `child`
  当 汇入父 turn（turn_id 为 `turn-1`）事件流
  那么 每个事件被断言 turn_id 等于 `turn-1`，事件自身取值不再参与断言

### Rule: temp-cleanup — 测试临时目录自动清理

场景: 测试目录经 guard 清理 等 2 项见证
  测试:
    过滤: test_temp_dir_guard_cleans_on_drop
    过滤: test_no_unguarded_temp_dir_in_tests
    层级: 单元
  假设 测试目录经 guard 清理：经 guard 创建临时目录并写入文件；全部测试 temp 目录经 guard 创建：shadow-core 测试模块存在若干 `temp_dir()` 调用
  当 测试目录经 guard 清理：guard 被 drop（含 panic unwind）；全部测试 temp 目录经 guard 创建：扫描这些调用的清理机制
  那么 以下各条同时成立：
    - 测试目录经 guard 清理：目录与文件被删除且不留残留
    - 全部测试 temp 目录经 guard 创建：每处创建均伴随 Drop guard 或等价清理机制

### Rule: task-store-resilience — 会话任务库数据韧性（[2026-09-24 质询修订] 原 todo.json 韧性规则随 174 工具族修订迁移）

场景: 损坏任务库边界读不覆盖 等 2 项见证
  标签: critical
  测试:
    过滤: test_task_store_corrupt_read_never_writes
    过滤: test_task_store_valid_json_roundtrip
    层级: 单元
  假设 损坏任务库边界读不覆盖：会话伴生库文件内容为非法 JSON；合法任务库正常读写：任务库含两条任务
  当 损坏任务库边界读不覆盖：提醒边界纯读路径读取；合法任务库正常读写：读取后新增一条再写回
  那么 以下各条同时成立：
    - 损坏任务库边界读不覆盖：按空库处理且文件字节零改动
    - 合法任务库正常读写：文件含三条任务且原两条内容不变

### Rule: sandbox-boundary-everywhere — 沙箱边界覆盖全部文件工具

场景: 越界 grep 被拦截 等 2 项见证
  标签: critical
  测试:
    过滤: test_grep_blocks_out_of_sandbox_path
    过滤: test_file_tools_work_inside_sandbox
    层级: 集成
  假设 越界 grep 被拦截：配置了隔离沙箱（bwrap/container 模式）
  当 越界 grep 被拦截：通过 grep/glob/ls/edit/write/apply_patch 访问边界外路径 `../../etc/shadow` 且目标路径未经 `ctx.sandbox.check_path` 校验放行；边界内文件工具正常：通过 grep/edit/write 访问边界内路径，且 bash 命令经 `sandbox.exec` 在边界内执行
  那么 以下各条同时成立：
    - 越界 grep 被拦截：工具返回边界错误且不触达该路径
    - 边界内文件工具正常：工具正常执行

### Rule: blocking-io-off-async — 阻塞 IO 不占异步线程

场景: 阻塞读可被超时抢占 等 2 项见证
  标签: critical
  测试:
    过滤: test_blocking_read_preempted_by_timeout
    过滤: test_normal_read_latency_unchanged
    层级: 集成
  假设 阻塞读可被超时抢占：存在阻塞式读取目标（FIFO 或慢文件）
  当 阻塞读可被超时抢占：调用 read 工具且工具超时设置为短值；常规读延迟不劣化：读取小文件
  那么 以下各条同时成立：
    - 阻塞读可被超时抢占：超时生效返回 `tool timed out` 且 tokio worker 未被占用
    - 常规读延迟不劣化：返回内容且无额外显著延迟

### Rule: child-process-cleanup — 超时终止子进程

场景: bash 超时后子进程被终止（critical）
  标签: critical
  测试:
    过滤: test_bash_timeout_kills_child
    层级: 集成
  假设 调用 bash 执行 `sleep 3600` 且工具超时为 200ms
  当 超时触发
  那么 返回 `tool timed out` 且 `sh`/`sleep` 进程不再存活

### Rule: spill-path-safe — spill 路径防穿越

场景: 恶意 call_id 不逃逸 spill 目录（critical）
  标签: critical
  测试:
    过滤: test_spill_path_blocks_traversal_call_id
    层级: 单元
  假设 provider 返回 tool_call id 为 `../../var/tmp/x`
  当 结果超限触发 spill
  那么 spill 文件位于 spill_dir 内且不写 `spill_dir/../../var/tmp/x.result.txt`

### Rule: bounded-concurrency — 并行准入有界

场景: 大量并行调用不无限扇出（critical）
  标签: critical
  测试:
    过滤: test_parallel_gate_respects_semaphore_limit
    层级: 集成
  假设 provider 单批发出 200 个只读工具调用
  当 执行该批
  那么 并发任务数不超过上限（≤8）且全部完成

### Rule: batch-order-preserved — 混合批次保序

场景: 写读依赖同批可见（critical）
  标签: critical
  测试:
    过滤: test_write_then_read_same_batch_consistent
    层级: 集成
  假设 单条 assistant 消息含 [write X, read X] 且 `original_order` 已声明
  当 执行该批
  那么 read 工具结果反映 write 之后的内容（非旧内容）

### Rule: serialized-panic-guard — 串行工具 panic 不拖垮整轮

场景: 状态变更工具 panic 回填错误
  测试:
    过滤: test_serialized_tool_panic_backfills_error
    层级: 集成
  假设 一个状态变更工具实现 panic
  当 执行该批
  那么 该工具结果回填 `tool panicked` 且整轮继续

### Rule: aggregate-budget-counts-spilled — 聚合预算计入 spill

场景: 全 spill 结果仍触发聚合降级（critical）
  标签: critical
  测试:
    过滤: test_aggregate_budget_counts_spilled_results
    层级: 集成
  假设 5 个工具各返回 60K 结果（单结果限制 50K，全 spill）
  当 执行该批并应用聚合预算
  那么 聚合累计计入 spill 大小且超出 200K 时降级

### Rule: task-store-atomic-write — 会话任务库原子写（[2026-09-24 质询修订] 原 TodoTool 原子写规则随 174 工具族修订迁移到 TaskStore）

场景: 损坏任务库可被写侧重建 等 2 项见证
  测试:
    过滤: test_task_store_rebuilds_corrupt_file
    过滤: test_task_store_write_is_atomic
    层级: 单元
  假设 损坏任务库可被写侧重建：会话伴生库文件内容为非法 JSON
  当 损坏任务库可被写侧重建：调用 TaskCreate；崩溃不残留截断文件：写入任务库
  那么 以下各条同时成立：
    - 损坏任务库可被写侧重建：文件被原子重建为含新任务的合法 JSON（腐损内容按空库起步，不保留坏数据）
    - 崩溃不残留截断文件：目标路径要么是旧完整内容要么是新完整内容（无中间截断态）且无 .tmp 残留

### Rule: freeze-after-tool-results — 工具结果回填后才冻结

场景: 整轮超时后对话可恢复 等 2 项见证
  标签: critical
  测试:
    过滤: test_timeout_mid_execute_leaves_recoverable_store
    过滤: test_sent_assistant_immutable_after_mark_sent
    层级: 集成
  假设 整轮超时后对话可恢复：整轮超时在 `mark_sent()` 后的工具执行中途触发
  当 整轮超时后对话可恢复：检查 MessageStore 状态；已发送 assistant 消息不可变：对已 mark_sent 的 assistant 消息调用 try_mutate
  那么 以下各条同时成立：
    - 整轮超时后对话可恢复：不存在"冻结 assistant_tool_calls 且零 tool 消息"状态，或存在重建路径使下轮请求合法
    - 已发送 assistant 消息不可变：返回 `SentMessageImmutable`

### Rule: resume-freeze-boundary — 恢复会话保持冻结边界

场景: 恢复的已发送消息被冻结（critical）
  标签: critical
  测试:
    过滤: test_restored_sent_assistant_immutable
    层级: 集成
  假设 `restore_messages` 载入含已发送 assistant 消息的历史
  当 立即对恢复的 assistant 消息调用 try_mutate
  那么 返回 `SentMessageImmutable`
### Rule: timeout-kind-consistent — 超时事件标签一致

场景: 流空闲超时事件 kind 为 timeout 等 2 项见证
  测试:
    过滤: test_stream_idle_timeout_kind_is_timeout
    过滤: test_whole_turn_timeout_kind_is_interrupted
    层级: 集成
  假设 流空闲超时事件 kind 为 timeout：provider 流空闲超过 stream_idle
  当 流空闲超时事件 kind 为 timeout：记录终端事件；整轮超时事件 kind 为 interrupted：整轮超时触发
  那么 以下各条同时成立：
    - 流空闲超时事件 kind 为 timeout：事件 kind 为 `timeout`（或整轮统一的 `interrupted`），非 `provider`
    - 整轮超时事件 kind 为 interrupted：事件 kind 为 `interrupted`

### Rule: provider-identity — TurnStarted 携带真实 provider 名

场景: TurnStarted.provider 为真实适配器名（critical）
  标签: critical
  测试:
    过滤: test_turn_started_provider_is_real_adapter
    层级: 集成
  假设 分别用 deepseek/openai/anthropic provider 运行
  当 检查每个 turn 的首事件
  那么 `provider` 字段分别为对应适配器名，非占位符 `"provider"`

### Rule: post-compact-flagged — 压缩预热轮排除出稳态

场景: 压缩后首轮标记 is_post_compact 等 2 项见证
  标签: critical
  测试:
    过滤: test_post_compact_turn_flagged
    过滤: test_post_compact_excluded_from_steady_state
    层级: 集成
  假设 压缩后首轮标记 is_post_compact：compaction 已触发；压缩预热轮不计入稳态命中率：稳态窗口内包含一个 is_post_compact 轮
  当 压缩后首轮标记 is_post_compact：记录压缩后下一轮 TurnUsage；压缩预热轮不计入稳态命中率：计算稳态命中率
  那么 以下各条同时成立：
    - 压缩后首轮标记 is_post_compact：`is_post_compact` 为 true
    - 压缩预热轮不计入稳态命中率：该轮被排除

### Rule: fingerprint-cause-accuracy — 指纹归因准确

场景: schema 变化归因为 ToolChanged 等 2 项见证
  标签: critical
  测试:
    过滤: test_schema_change_attributed_tool_changed
    过滤: test_conversation_drift_attributed
    层级: 单元
  假设 schema 变化归因为 ToolChanged：两轮仅 tool schema 字节不同；会话内容变化被归因：会话消息被修改（如 resume 丢消息）
  当 schema 变化归因为 ToolChanged：attribute 归因；会话内容变化被归因：attribute 归因
  那么 以下各条同时成立：
    - schema 变化归因为 ToolChanged：原因为 `ToolChanged`（非 SystemPromptChanged）
    - 会话内容变化被归因：原因为会话相关原因，而非落入 IdleGap/ServerSide 兜底

### Rule: fingerprint-doc-sound — 指纹文档与强度一致

场景: 文档不声称字节等价 等 3 项见证
  测试:
    过滤: test_fingerprint_doc_no_byte_equality_claim
    过滤: test_fingerprint_empty_prefix_no_panic
    过滤: test_compaction_notify_missing_is_safe
    层级: 单元
  假设 指纹计算遇空前缀不崩溃：系统提示为空且 schema 为空字节；compaction 通知在未接线时安全降级：AgentLoop 未装配 Compactor
  当 文档不声称字节等价：检查 PrefixFingerprint 文档；指纹计算遇空前缀不崩溃：计算 prefix_fingerprint；compaction 通知在未接线时安全降级：触发 compaction 通知路径
  那么 以下各条同时成立：
    - 文档不声称字节等价：措辞为变更检测用途，不声明"指纹相等 ⇒ 字节相同"
    - 指纹计算遇空前缀不崩溃：返回确定的指纹值且不 panic
    - compaction 通知在未接线时安全降级：不 panic，且后续轮次 is_post_compact 为 false（不破坏记录）

### Rule: edit-input-validation — Edit 输入校验

场景: 空 old_string 被拒绝 等 2 项见证
  标签: critical
  测试:
    过滤: test_edit_rejects_empty_old_string
    过滤: test_edit_rejects_ambiguous_old_string
    层级: 单元
  假设 空 old_string 被拒绝：文件内容为 "abc"；非唯一 old_string 返回歧义错误：文件内容为 "foo bar foo"
  当 空 old_string 被拒绝：调用 edit { old_string: "", new_string: "X" }；非唯一 old_string 返回歧义错误：调用 edit { old_string: "foo", new_string: "baz" }
  那么 以下各条同时成立：
    - 空 old_string 被拒绝：返回错误且文件内容保持 "abc"
    - 非唯一 old_string 返回歧义错误：返回歧义错误且文件内容保持 "foo bar foo"

### Rule: state-tools-gated — 状态变更工具过权限

场景: 全部状态变更工具在 Deny 下被拦截 等 2 项见证
  标签: critical
  测试:
    过滤: test_all_state_tools_honor_deny
    过滤: test_write_honors_permission_allow
    层级: 集成
  假设 全部状态变更工具在 Deny 下被拦截：权限模型配置为对目标路径 Deny，且目标为各工具对应的合法参数；权限 Allow 时 write 正常执行：权限模型配置为 Allow
  当 全部状态变更工具在 Deny 下被拦截：分别调用 `write`、`edit`、`apply_patch`、`TaskUpdate`（状态变更工具集）；权限 Allow 时 write 正常执行：调用 write { path, content }
  那么 以下各条同时成立：
    - 全部状态变更工具在 Deny 下被拦截：每个均返回权限拒绝结果且无文件/状态变更
    - 权限 Allow 时 write 正常执行：文件内容写入成功

### Rule: blocking-read-cancellable — 阻塞读超时释放线程

场景: FIFO 无写端读超时不泄漏线程（critical）
  标签: critical
  测试:
    过滤: test_fifo_read_timeout_releases_thread
    层级: 集成
  假设 目标为无写端的 FIFO 且工具超时为短值
  当 调用 read 触发超时
  那么 返回 `tool timed out` 且阻塞池线程可复用（后续工具调用仍可调度）

### Rule: shell-output-bounded — 命令输出捕获有界

场景: 无限输出在 OOM 前被截断（critical）
  标签: critical
  测试:
    过滤: test_shell_infinite_output_truncated
    层级: 集成
  当 经 `local_shell` 调用 bash 执行 `cat /dev/zero` 且工具超时为 1s
  那么 返回截断结果（字节上限内）而非进程 OOM，且子进程被终止

### Rule: spill-size-correct — spill 计量正确

场景: 编码路径 spill 计入聚合预算 等 2 项见证
  标签: critical
  测试:
    过滤: test_spill_encoded_path_counted_in_aggregate
    过滤: test_aggregate_budget_unit_consistent
    层级: 集成
  假设 编码路径 spill 计入聚合预算：spill 目录路径含空格（生成 `%20` 编码的 file:// URL）；聚合预算内联 spill 同单位计量：内联结果与 spill 结果内容等长
  当 编码路径 spill 计入聚合预算：单个结果超限 spill 且应用聚合预算；聚合预算内联 spill 同单位计量：应用聚合预算
  那么 以下各条同时成立：
    - 编码路径 spill 计入聚合预算：spill 文件字节数计入聚合累计
    - 聚合预算内联 spill 同单位计量：两者按同一单位计量（不出现 chars/bytes 混用）

### Rule: spill-name-collision-safe — spill 命名去重

场景: 空 call_id 与重复 call_id 不互写同一文件（critical）
  标签: critical
  测试:
    过滤: test_spill_name_unique_for_duplicate_call_ids
    层级: 单元
  假设 同批两个结果的 call_id 均为空或相同
  当 两者都超限触发 spill
  那么 生成两个不同文件且各结果引用各自文件

### Rule: test-spill-dir-clean — 测试 spill 目录清理

场景: spill 测试不残留临时文件（critical）
  标签: critical
  测试:
    过滤: test_orchestrator_temp_ctx_cleans_spill_dir
    层级: 单元
  当 运行 spill/aggregate 相关测试后检查临时目录
  那么 `shadow-orch-tests-<pid>` 目录被清理（无残留 .result.txt）

### Rule: post-compact-flag-reachable — 压缩后重热旗标生产可达

场景: 调用压缩钩子后下一轮标记为 post-compact 等 2 项见证
  标签: critical
  测试:
    过滤: test_compact_hook_marks_next_turn_post_compact
    过滤: test_post_compact_turn_excluded_from_steady_rate
    层级: 单元
  假设 调用压缩钩子后下一轮标记为 post-compact：一个已跑过至少一轮的 AgentLoop（mock provider + fixture）；压缩重热轮不影响稳态命中率：AgentLoop 已记录若干稳态轮后调用 `end_session_compact(false)`
  当 调用压缩钩子后下一轮标记为 post-compact：调用 `end_session_compact(false)` 后再跑一轮 `run_turn`；压缩重热轮不影响稳态命中率：压缩后第一轮缓存命中率显著低于稳态
  那么 以下各条同时成立：
    - 调用压缩钩子后下一轮标记为 post-compact：该轮的 `TurnUsage.is_post_compact` 为真，且该轮不进稳态命中率窗口
    - 压缩重热轮不影响稳态命中率：`steady_state_hit_rate` 排除该轮，不因其低命中而跌破稳态基线

### Rule: latch-flip-attribution-reachable — 门闩翻转归因可达

场景: 生产入口翻转门闩改变指纹 等 4 项见证
  标签: critical
  测试:
    过滤: test_agent_latch_flip_changes_fingerprint
    过滤: test_clear_latches_resets_fingerprint
    过滤: test_latch_first_write_wins_via_agent
    过滤: test_set_latch_rejects_empty_key
    层级: 单元
  假设 生产入口翻转门闩改变指纹：一个 AgentLoop（mock provider）；清空门闩使指纹回到空哈希：AgentLoop 已写入至少一个门闩
  当 生产入口翻转门闩改变指纹：经 `set_latch("effort", "high")` 写入门闩后记录两轮；清空门闩使指纹回到空哈希：调用 `end_session_compact(true)` 重置门闩；门闩首写锁定语义保持：经 `set_latch("mode", "a")` 后再 `set_latch("mode", "b")`；空键门闩写入被拒绝：经 `set_latch("", "v")` 写入空键门闩
  那么 以下各条同时成立：
    - 生产入口翻转门闩改变指纹：第二轮 `prefix_fingerprint.latches` 与首轮不同，且缓存破坏归因可归为 `LatchFlipped`
    - 清空门闩使指纹回到空哈希：此后 `latches_hash` 回到空集哈希，`prefix_fingerprint.latches` 与写入前一致
    - 门闩首写锁定语义保持：`latched("mode")` 仍为 `a`（首写锁定），直至重置
    - 空键门闩写入被拒绝：返回错误或该写入被忽略且 `latched("")` 仍为空（不产生脏门闩状态）

### Rule: system-prompt-rebuild-on-toolset-change — 工具集变化重建系统提示

场景: 工具集变化后系统提示重建且指纹改变 等 2 项见证
  标签: critical
  测试:
    过滤: test_toolset_change_rebuilds_system_prompt_via_loop
    过滤: test_system_prompt_stable_when_toolset_unchanged
    层级: 单元
  假设 工具集变化后系统提示重建且指纹改变：AgentLoop 已设系统提示且工具集随后变化；工具集未变化时系统提示保持冻结：AgentLoop 已设系统提示且工具集未变化
  当 工具集变化后系统提示重建且指纹改变：触发工具集变化路径并经 `rebuild_system_prompt` 重建系统提示；工具集未变化时系统提示保持冻结：跨多轮发起请求
  那么 以下各条同时成立：
    - 工具集变化后系统提示重建且指纹改变：下一轮请求的系统提示字节反映新工具集，且 `prefix_fingerprint.system_prompt` 相应改变
    - 工具集未变化时系统提示保持冻结：`system_prompt` 字节不变（冻结语义不被重建路径破坏）

### Rule: definition-fields-consumed — 每个 ToolDefinition 字段都被编排器消费（类级）

场景: ToolDefinition 全部字段在编排路径被读取 等 2 项见证
  标签: critical
  测试:
    过滤: test_tool_definition_fields_all_consumed
    层级: 单元
  假设 编排器执行路径源码与 ToolDefinition 六字段全表（name / description / input_schema / is_concurrency_safe / interrupt_behavior / external_output）；同一慢工具分别以 `interrupt_behavior=Block` 与 `interrupt_behavior=Cancel` 声明
  当 ToolDefinition 全部字段在编排路径被读取：扫描编排器执行路径对 ToolDefinition 各字段（name / description / input_schema / is_concurrency_safe / interrupt_behavior / external_output）的读取点；Block/Cancel 行为差异：同一慢工具分别以 `interrupt_behavior=Block` 与 `interrupt_behavior=Cancel` 声明并执行
  那么 以下各条同时成立：
    - ToolDefinition 全部字段在编排路径被读取：每个字段至少有一个执行路径读取点（零读取即失败；interrupt_behavior 经本合约接入 run_one）
    - Block/Cancel 行为差异：Block 得真实结果、Cancel 得「tool timed out」（行为差异证明字段被实际消费，非仅结构存在）

### Rule: block-runs-to-completion — Block 工具运行到完成

场景: 慢 Block 工具在每调用超时内未完成仍得到真实结果 等 2 项见证
  标签: critical
  测试:
    过滤: test_block_tool_runs_to_completion_on_slow
    过滤: test_cancel_tool_times_out_on_slow
    层级: 单元
  假设 慢 Block 工具在每调用超时内未完成仍得到真实结果：注册一个 `interrupt_behavior=Block`、实际耗时 > ctx.timeout（如 60ms vs 10ms）的工具；同参数 Cancel 工具仍超时：注册一个 `interrupt_behavior=Cancel`、实际耗时 > ctx.timeout 的工具
  当 慢 Block 工具在每调用超时内未完成仍得到真实结果：orchestrator.execute 单个该调用；同参数 Cancel 工具仍超时：orchestrator.execute 单个该调用
  那么 以下各条同时成立：
    - 慢 Block 工具在每调用超时内未完成仍得到真实结果：返回该工具的真实输出（ok=true），而非「tool timed out」
    - 同参数 Cancel 工具仍超时：返回「tool timed out」错误结果（Cancel 语义不变）

### Rule: block-serializes-following-calls — Block 阻塞后续调用

场景: Block 在途调用解决前后续调用不启动（critical）
  标签: critical
  测试:
    过滤: test_block_tool_blocks_subsequent_calls
    层级: 单元
  假设 注册 [Block 慢工具, Cancel 快工具]，二者共享一个记录 start/end 时刻的原子结构
  当 orchestrator.execute([block_call, cancel_call])
  那么 第二个调用的 start 不早于第一个调用的 end（Block 在途解决后才进入下一调用）

### Rule: spill-meter-no-disk-roundtrip — 聚合预算计量不读盘（类级）

场景: 计量路径不调用整文件读取 等 2 项见证
  标签: critical
  测试:
    过滤: test_aggregate_budget_no_disk_read
    过滤: test_spilled_bytes_counted_without_reading_file
    层级: 单元
  假设 spill 文件删除后聚合预算仍正确计量：工具产出超单结果上限的大文本并 spill；spill 后立即删除 spill 文件
  当 计量路径不调用整文件读取：扫描 apply_aggregate_budget 及 spilled 计数读取路径；spill 文件删除后聚合预算仍正确计量：orchestrator.execute 后 apply_aggregate_budget
  那么 以下各条同时成立：
    - 计量路径不调用整文件读取：该路径不调用 `std::fs::read`（或等价整文件读取），计数来自 outcome 携带的内存值
    - spill 文件删除后聚合预算仍正确计量：聚合预算仍按溢出文本字符数计量（后续结果按序降级），不因文件缺失而跳过计量

### Rule: spilled-count-carried — 溢出结果计数不再读盘

场景: spill 文件删除后聚合预算仍正确计量 等 2 项见证
  标签: critical
  测试:
    过滤: test_spilled_count_matches_char_count
    层级: 单元
  假设 spill 文件删除后聚合预算仍正确计量：工具产出超单结果上限的大文本并 spill；spill 后立即删除 spill 文件；携带计数与字符数一致：工具产出含多字节字符（如中文/emoji）的超限文本并 spill
  当 spill 文件删除后聚合预算仍正确计量：orchestrator.execute 后 apply_aggregate_budget；携带计数与字符数一致：execute 返回 outcome
  那么 以下各条同时成立：
    - spill 文件删除后聚合预算仍正确计量：聚合预算仍按溢出文本字符数计量（后续结果按序降级），不因文件缺失而跳过计量
    - 携带计数与字符数一致：携带的计数等于 `text.chars().count()`（字符数而非字节数）

### Rule: request-body-incremental — 请求体增量与全量一致

场景: 多阶段请求消息序列与全量重建逐字节一致 等 2 项见证
  标签: critical
  测试:
    过滤: test_request_body_matches_full_rebuild_across_phases
    过滤: test_request_body_cache_resets_per_turn
    层级: 单元
  假设 多阶段请求消息序列与全量重建逐字节一致：一个多阶段 turn（阶段间工具结果回填、正文追加）的 AgentLoop；请求体缓存跨 turn 不残留：两个独立 turn 的 AgentLoop
  当 多阶段请求消息序列与全量重建逐字节一致：每阶段构建请求；请求体缓存跨 turn 不残留：第二个 turn 的首阶段构建请求
  那么 以下各条同时成立：
    - 多阶段请求消息序列与全量重建逐字节一致：每阶段请求 messages 与「从 store 全量重建」逐字节一致（系统提示置顶、工具消息顺序、正文顺序均相同）
    - 请求体缓存跨 turn 不残留：请求含第二个 turn 的提示与历史，不含第一个 turn 遗留的尾部消息（增量缓存随 turn 重置）

### Rule: last-events-error-only — last_events 错误路径专用

场景: 成功 turn 不克隆 last_events 等 2 项见证
  标签: critical
  测试:
    过滤: test_successful_turn_does_not_grow_last_events
    过滤: test_failed_turn_last_events_contains_error
    层级: 单元
  假设 成功 turn 不克隆 last_events：一个已记录的失败 turn 后运行成功 turn；失败 turn 后 last_events 含错误事件：failing provider
  当 成功 turn 不克隆 last_events：成功 turn 完成；失败 turn 后 last_events 含错误事件：运行失败 turn
  那么 以下各条同时成立：
    - 成功 turn 不克隆 last_events：last_events() 不再含成功轮的事件（保持失败轮内容或清空，不随成功轮增长）
    - 失败 turn 后 last_events 含错误事件：last_events() 含该轮的 `Error` 事件（错误路径读者行为不变）

### Rule: diagnostics-bounded — 诊断记录有界

场景: 记录数封顶 等 2 项见证
  测试:
    过滤: test_diagnostics_records_bounded
    过滤: test_diagnostics_window_rate_and_break_correct
    层级: 单元
  假设 记录数封顶：CacheDiagnostics 记录超过 CACHE_WINDOW_MAX 条；窗口内稳态命中率与破坏检测仍正确：窗口内含稳态轮与一次命中率下降
  当 记录数封顶：持续 record；窗口内稳态命中率与破坏检测仍正确：计算 steady_state_hit_rate 与 detect_cache_break
  那么 以下各条同时成立：
    - 记录数封顶：records().len() 不超过窗口上限，最旧记录被淘汰
    - 窗口内稳态命中率与破坏检测仍正确：稳态命中率按窗口内非首轮/非压缩后轮计算，破坏检测在窗口内仍能定位并归因（告警经 record 结果预捕获，窗口随即折叠到破坏行）

### Rule: compaction-turn-id-disjoint — Compaction 事件 turn id 与真实 turn 不相交

场景: Compaction 事件使用专用 turn id 等 3 项见证
  标签: critical
  测试:
    过滤: test_compaction_event_has_dedicated_turn_id
    过滤: test_turn_id_after_compaction_unaffected
    过滤: test_compact_busy_returns_error
    层级: 单元
  假设 Compaction 事件使用专用 turn id：turn_counter = N 的 AgentLoop；压缩后下一个真实 turn id 不受影响：压缩已发生；压缩忙时返回错误不静默：Compactor 的锁被占用（compact 并发重入）
  当 Compaction 事件使用专用 turn id：compact_session 执行；压缩后下一个真实 turn id 不受影响：下一条 prompt 提交并 run_turn；压缩忙时返回错误不静默：compact_session 执行
  那么 以下各条同时成立：
    - Compaction 事件使用专用 turn id：Compaction 事件的 turn_id 不等于 `turn-{N+1}`（下一个真实 turn 的 id）， 且属于 `compact-*` 命名族
    - 压缩后下一个真实 turn id 不受影响：UserPrompt 与 TurnStarted 仍为 `turn-{N+1}`（计数器不被压缩消耗）
    - 压缩忙时返回错误不静默：返回 CompactionFailed（Busy）错误，turn_counter 与消息 store 零变化（失败路径不产生半状态； 066 压缩事件字段与 061 拆词矩阵零变化 —— 已冻结行为回归锚点）

### Rule: prefix-clone-eliminated — 每 phase 复制量降为增量

场景: 命中路径不再全量克隆 等 4 项见证
  标签: critical
  测试:
    过滤: test_request_cache_hit_no_full_prefix_clone
    过滤: test_incremental_request_matches_full_rebuild
    过滤: test_request_cache_invalidation_rebuilds
    过滤: test_ci_guard_steady_state_prefix_stable
    层级: 单元
  假设 命中路径不再全量克隆：已建立 request_cache（前缀 P 条消息）的循环，同一 turn 内 store 又追加 k 条；增量与全量重建字节等价：多 phase turn（工具 backfill 追加消息）场景；缓存失效路径正确重建：缓存已建立后 store 发生 mutation（revision 变化）
  当 命中路径不再全量克隆：第二次 build_request 执行；增量与全量重建字节等价：分别用增量路径与禁用缓存的重建路径构造请求；缓存失效路径正确重建：下一次 build_request；wire 字节稳定门禁不回归：运行 020 的 run_ci_guard 回放（既有 CI 门禁）
  那么 以下各条同时成立：
    - 命中路径不再全量克隆：产生的请求消息 = 前缀 P + 尾部 k（内容等价断言），且新分配的消息对象数与 k 同阶 （用计数分配器或 Arc 指针相等断言前缀段为同一份：Arc::ptr_eq 于前缀切片）
    - 增量与全量重建字节等价：两者序列化字节完全一致（沿 068 既有 test_request_body_matches_full_rebuild 手法扩展）
    - 缓存失效路径正确重建：走重建路径且包含全部消息与系统提示（不残留旧前缀尾巴）
    - wire 字节稳定门禁不回归：跨轮 wire-prefix 字节稳定断言继续通过（命中率门禁不受影响）

### Rule: prompt-submission-single-entry — prompt 提交单点收口（类型级不变量）

场景: submit_prompt 语义 = inject + 事件构造 等 2 项见证
  测试:
    过滤: test_submit_prompt_injects_and_builds_event
    过滤: test_submit_prompt_rejects_empty
    层级: 单元
  假设 submit_prompt 语义 = inject + 事件构造：空 AgentLoop
  当 submit_prompt 语义 = inject + 事件构造：submit_prompt("帮我重构")；空 prompt 拒绝语义保持：submit_prompt("   ")（空白）
  那么 以下各条同时成立：
    - submit_prompt 语义 = inject + 事件构造：消息 store 增加一条 user 消息（等价 inject），返回事件的 kind 为 UserPrompt 且 turn_id = next_turn_id（与后续 run_turn 对齐）
    - 空 prompt 拒绝语义保持：返回 InvalidInject 错误（沿 inject 既有语义） <!-- lint-ack: external-io-error-strength — 本场景是纯内存参数校验（无外部 I/O 边界），mock provider 即真实边界 -->

### Rule: context-window-single-source — 窗口解析链单源

场景: AgentLoop 与 Compactor 共享同一解析窗口 等 2 项见证
  测试:
    过滤: test_resolved_window_single_source_guard
    过滤: test_budget_default_unchanged
    层级: 守卫
  假设 预算推导路径零回归：005/066 修复后的预算基线
  当 AgentLoop 与 Compactor 共享同一解析窗口：守卫扫描 context/compaction/agent 非测试源码与 capability 表；预算推导路径零回归：`ContextBudget::new(128_000)` 以显式值构造
  那么 以下各条同时成立：
    - AgentLoop 与 Compactor 共享同一解析窗口：core 侧不存在 `DEFAULT_CONTEXT_WINDOW` 常量、也不存在独立窗口字面量（字面量仅存于 shadow-provider capability 表），且两装配点同源
    - 预算推导路径零回归：effective_window 与 autocompact_threshold 数值与既有推导完全一致（128_000 - 20_000 - 13_000 路径）

### Rule: dead-surface-removed — 死公共面清除

场景: collect_final_text 不复存在 等 2 项见证
  测试:
    过滤: test_collect_final_text_removed
    过滤: test_event_text_capped_to_result_budget
    层级: 单元
  假设 subagent 结果面仍经 ResultBudget：026 修复后的预算守卫基线
  当 collect_final_text 不复存在：守卫扫描 shadow-core 源码；subagent 结果面仍经 ResultBudget：既有 ResultBudget 场景执行
  那么 以下各条同时成立：
    - collect_final_text 不复存在：`collect_final_text` 符号不存在（生产与测试均无定义/引用）
    - subagent 结果面仍经 ResultBudget：事件与 final_text 共享预算的原样通过（删除死 API 不影响预算面）

### Rule: cjk-weighted-estimate — CJK 加权估算

场景: 纯拉丁估算逐值零回归 等 3 项见证
  标签: critical
  测试:
    过滤: test_estimate_tokens_ascii_unchanged
    过滤: test_estimate_tokens_cjk_weighted
    过滤: test_estimate_tokens_mixed_script
    层级: 单元
  假设 纯拉丁估算逐值零回归：输入集合 {"hello world", "" + 长拉丁文本, "a"}；纯 CJK 估算 1 char/token：输入为 100 个 CJK 表意字符；混排文本分段加权：输入为 50 个拉丁字符 + 30 个 CJK 字符
  当 纯拉丁估算逐值零回归：`estimate_tokens` 执行；纯 CJK 估算 1 char/token：`estimate_tokens` 执行；混排文本分段加权：`estimate_tokens` 执行
  那么 以下各条同时成立：
    - 纯拉丁估算逐值零回归：每项结果等于 chars/4 向上取整（与改造前逐值相等）
    - 纯 CJK 估算 1 char/token：结果为 100（不是 25）
    - 混排文本分段加权：结果为 ceil(50/4) + 30

### Rule: single-charge-budget — 每字节恰好计费一次，final 为已计费用的视图

场景: final 来自截断后事件流，不重复计费 等 4 项见证
  标签: critical
  测试:
    过滤: test_final_text_derived_from_capped_events_not_double_charged
    过滤: test_tool_only_turn_final_survives_independent_budget
    过滤: test_result_budget_charges_bytes_once
    层级: 单元
  假设 final 来自截断后事件流，不重复计费：一个产出 4000 字符 assistant 文本的子代理（≈1000 token）；纯 tool 无文本 → final 独立回退预算可达：子代理某轮仅发出 tool 调用、无文本 delta
  当 final 来自截断后事件流，不重复计费：run 该子代理并注入 final 到父会话；纯 tool 无文本 → final 独立回退预算可达：注入 final（回退路径）；每字节一次守卫：同一文本先后经 cap_events（其 TextDelta）与 final 注入；026 结果封顶零回归：5000 字符拉丁输入经 ResultBudget 处理
  那么 以下各条同时成立：
    - final 来自截断后事件流，不重复计费：注入的 [subagent result] 含完整（或按 1000-token 预算截断的）内容而非空；事件流 TextDelta 与注入 final 合计 ≤ 1000 token 预算（不双计）
    - 纯 tool 无文本 → final 独立回退预算可达：final 经独立预算仍完整到达（不被同预算先前事件耗尽而清空）
    - 每字节一次守卫：总消耗 ≤ 该文本单次 token 计费（不对同一字节双扣）
    - 026 结果封顶零回归：截断到约定 token 帽对应长度（拉丁 4 字符/token 语义不变）

### Rule: cjk-weighted-budget — 预算按 CJK 加权 token 计费

场景: CJK 子代理结果不 4× 欠收 等 3 项见证
  标签: critical
  测试:
    过滤: test_cjk_result_budget_weighted
    过滤: test_latin_result_budget_unchanged
    过滤: test_truncation_stays_on_char_boundary
    层级: 单元
  假设 CJK 子代理结果不 4× 欠收：一个产出 3600 汉字（≈3600 token）的子代理；截断不切断多字节字符：含 CJK/emoji/组合字符的文本
  当 CJK 子代理结果不 4× 欠收：其事件流与 final 经 ResultBudget 处理；拉丁输入预算语义零回归：5000 字符纯拉丁输入经 ResultBudget 处理；截断不切断多字节字符：take 截断到剩余预算
  那么 以下各条同时成立：
    - CJK 子代理结果不 4× 欠收：注入父会话的合计 ≤ 1000 token 预算（按 CJK 1 token/字截断） 而不是 3600 字符全量注入
    - 拉丁输入预算语义零回归：截断行为与原 chars/4（3600 字符=900 token）语义一致 （CJK 加权对非 CJK 输入不可见）
    - 截断不切断多字节字符：结果始终为合法 UTF-8（字符边界处切断，不产生孤立 continuation byte）

### Rule: truncate-cjk-weighted — 摘要截断按 estimate_tokens 加权口径执行

场景: 纯 CJK 摘要截断到 cap 等 3 项见证
  标签: critical
  测试:
    过滤: test_truncate_tokens_cjk_capped
    过滤: test_truncate_tokens_latin_unchanged
    过滤: test_truncate_tokens_char_boundary
    层级: 单元
  假设 纯 CJK 摘要截断到 cap：一个 `"中".repeat(80_000)` 的纯 CJK 文本（≈80_000 token，旧口径 20k 帽全量 进入）；截断不切断多字节字符：含 CJK/emoji 的文本
  当 纯 CJK 摘要截断到 cap：truncate_tokens(text, 20_000)；拉丁输入截断零回归：纯拉丁文本经 truncate_tokens(text, cap)；截断不切断多字节字符：truncate_tokens 截断
  那么 以下各条同时成立：
    - 纯 CJK 摘要截断到 cap：结果 ≤ 20_000 字符（≈20_000 token，CJK 1 字/token）；estimate_tokens(截断结果) ≤ 20_000 （不再 80_000 token 全量进入，cap 在 CJK 下真实生效）
    - 拉丁输入截断零回归：截断长度与旧 `cap*4` 字符规则完全相同（CJK 加权对非 CJK 不可见）
    - 截断不切断多字节字符：结果为合法 UTF-8（字符边界截断）

### Rule: session-memory-applies-cap — session-memory 与 full 策略上限一致

场景: session-memory 摘要施加 SUMMARY_CAP_TOKENS 等 3 项见证
  标签: critical
  测试:
    过滤: test_session_memory_summary_capped
    过滤: test_session_memory_min_gate_before_truncate
    过滤: test_session_memory_and_full_share_cap
    层级: 单元
  假设 session-memory 摘要施加 SUMMARY_CAP_TOKENS：磁盘 summary.md 远大于 20k token（如 500k 字节拉丁文本）；最小保真门在截断前判定：磁盘 summary 超最小保真门（≥10k / ≥5 行）但内容可超 cap
  当 session-memory 摘要施加 SUMMARY_CAP_TOKENS：compact() 走 session-memory 策略；最小保真门在截断前判定：compact() 判定采用 session-memory；session-memory cap 一致性守卫：同一超 cap 摘要分别经 session-memory 与 full 策略
  那么 以下各条同时成立：
    - session-memory 摘要施加 SUMMARY_CAP_TOKENS：进入上下文的 summary ≤ 20_000 token（按 estimate_tokens 计量） 而不是整份 500k 原样携带（压缩后上下文 > 压缩前）
    - 最小保真门在截断前判定：因超最小门而被采用，且随后截断到 cap （保真门与上限是两个正交判定，顺序为先门后 cap）
    - session-memory cap 一致性守卫：两策略进上下文的 summary token 均 ≤ SUMMARY_CAP_TOKENS （两分支上限一致，不出现一个截断一个不截断）

### Rule: compact-cap-single-source — 摘要 cap 单源

场景: compaction 仅摘要帽一处独立 20k 字面量 等 2 项见证
  标签: critical
  测试:
    过滤: test_compaction_cap_single_source
    层级: 单元
  假设 compaction 非测试源码段；一个 200 轮拉丁长会话
  当 compaction 仅摘要帽一处独立 20k 字面量：结构守卫扫描 compaction 非测试源码；摘要 cap 20k 零回归：200 轮拉丁长会话经 compact()
  那么 以下各条同时成立：
    - compaction 仅摘要帽一处独立 20k 字面量：与 SUMMARY_CAP_TOKENS 分离的第二处独立 `20_000` 摘要 cap 字面量不存在 （172 的 `COMPACT_KEEP_TOKENS` 是保留预算的语义槽、非摘要帽，其与摘要帽 合计受 173 的 COMPACT_BASE_MAX_TOKENS 上限约束——两常量各钉各的语义， 守卫允许恰好两处且必须各自出现在具名 const 定义行，防第三处漂移）
    - 摘要 cap 20k 零回归：摘要 token ≤ SUMMARY_CAP_TOKENS（按 estimate_tokens 计量）

### Rule: failure-injects-assistant — 失败轮次注入 assistant 错误消息维持交替

场景: provider 失败后下轮 user 上方有 assistant 等 2 项见证
  标签: critical
  测试:
    过滤: test_failed_turn_injects_assistant_error_message
    过滤: test_empty_response_injects_assistant
    层级: 集成
  假设 provider 失败后下轮 user 上方有 assistant：一个必失败的 provider（第 1 轮返回 provider 错误）；EmptyResponse 也注入：一个返回空流（无文本无工具）的 provider
  当 provider 失败后下轮 user 上方有 assistant：第 1 轮 run_turn 失败，随后第 2 轮 inject(user) 并 run_turn；EmptyResponse 也注入：该轮 run_turn
  那么 以下各条同时成立：
    - provider 失败后下轮 user 上方有 assistant：第 2 轮请求的 messages 中 user(B) 之前存在一条 role=assistant 文本消息；该 assistant 消息内容含失败描述 （无 `[user, user]` 相邻）
    - EmptyResponse 也注入：注入 assistant 错误消息（EmptyResponse 亦为失败态）

### Rule: no-inject-guard — 取消/超时路径不注入

场景: Cancelled / whole-turn 超时不注入
  测试:
    过滤: test_cancel_and_timeout_do_not_inject_assistant
    层级: 单元
  当 外部 cancel 或 whole-turn 超时终止 drive_turn
  那么 messages 不被追加 assistant 错误占位 （drive_turn future 被 drop 不执行到注入点；注入路径仅覆盖 drive_turn 内可达的 失败返回） <!-- lint-ack: external-io-error-strength — Cancelled/whole-turn 超时是调度层取消语义（future drop）而非传输 I/O 失败，行为钉定在 drive_turn 注入点，假 provider 即真实 seam -->

### Rule: dedup-and-sent — 注入去重且标记 sent

场景: drive_turn 注入去重 等 2 项见证
  测试:
    过滤: test_failure_injection_deduplicated
    过滤: test_injected_assistant_marked_sent
    层级: 单元
  假设 drive_turn 注入去重：drive_turn 在注入点被多次触发（防御重入）
  当 drive_turn 注入去重：注入 assistant 错误消息；注入消息标记 sent 进入下一轮请求：失败注入后检查 MessageStore 状态
  那么 以下各条同时成立：
    - drive_turn 注入去重：末条已是同轮注入的占位时不重复追加
    - 注入消息标记 sent 进入下一轮请求：注入的 assistant 消息已被标记 sent（005 不变性：进入下一轮 wire 前缀）

### Rule: auto-compaction-trigger — 自动压缩在生产轮次触发

场景: 超阈值上下文自动压缩 等 3 项见证
  标签: critical
  测试:
    过滤: test_auto_compaction_fires_in_turn
    过滤: test_auto_compaction_once_per_turn
    过滤: test_auto_compaction_busy_skips_not_aborts
    层级: 集成
  假设 超阈值上下文自动压缩：一个估算 token 超 autocompact_threshold 的会话与注入的 default Compactor；单轮一次压缩上限：超阈值且压缩后摘要仍高于阈值
  当 超阈值上下文自动压缩：run_turn 起始驱动；单轮一次压缩上限：同轮自动压缩；压缩失败尽力而为不中止轮：Compactor mutex 忙（Busy）或摘要生成失败
  那么 以下各条同时成立：
    - 超阈值上下文自动压缩：先跑一次 compact()，messages 被压缩摘要替换；产生 Compaction 事件与 post-compact 标记（下一轮排除出稳态窗）
    - 单轮一次压缩上限：**回合头**至多一次（不重复压同轮，避免无界循环）；回合内另有一次判定点，
      其轮数由 `MAX_MID_TURN_ROUNDS` 单独封顶（见「回合中途越阈也压缩」场景），两者不叠加成无界循环
    - 压缩失败尽力而为不中止轮：跳过自动压缩，正式 provider 请求继续（不中止整轮）

场景: 回合中途越阈也压缩
  标签: critical
  测试:
    过滤: test_mid_turn_compaction_fires_before_the_next_request
    过滤: test_mid_turn_compaction_is_bounded_per_turn
    过滤: test_mid_turn_compaction_does_not_retry_after_failure
    层级: 集成
  假设 一个回合起步时未达门槛、却在回合内的工具轮里越过的会话（单次响应可花掉模型的整个输出上限，
    且工具轮无轮数上限，故单回合增长不可预估）；另有同一回合内反复越阈与压缩失败的会话
  当 每构建一次 provider 请求之前判定一次；连续驱动多个工具轮；摘要生成失败后仍有后续工具轮
  那么 以下各条同时成立：
    - 在请求发出之前完成一轮阈值压缩并产生 Compaction 事件，不等到下一回合头；判定与回合头共用同一
      门槛（`effective_window - 13_000`）与同一压缩实现（`run_threshold_round`），两处判定不得各自实现
    - 同一回合至多 `MAX_MID_TURN_ROUNDS` 轮，超出后不再发起摘要请求（重建基座已封顶，重复轮只可能
      来自尺寸算术缺陷）
    - 一轮压缩失败后本回合不再重试：失败的回合不改写 store，下一次判定仍会越阈，若重试则一个坏回合
      会烧光整个会话的三次失败预算并打开熔断（其后所有自动压缩停止）；失败只计入一次

### Rule: micro-compaction-trigger — 时间基微压缩在生产触发

场景: 空闲超时微压缩触发 等 5 项见证
  标签: critical
  测试:
    过滤: test_micro_compaction_fires_in_turn
    过滤: test_micro_compaction_short_circuits_auto
    过滤: test_micro_compaction_never_orphans_tool_results
    过滤: test_micro_compaction_event_carries_cleared_overview
    过滤: test_alternation_filler_drift_never_dangles_across_micro_rounds
    层级: 集成
  假设 空闲超时微压缩触发：最后 assistant 消息在 TIME_BASED_IDLE 之前且注入的 Compactor；微压缩事件携带清理概览：生产回合触发时间基微压缩；修复与微压缩多轮组合后 wire 良构：头块保护多call工具组且追加轮含注入提醒 user 簇
  当 空闲超时微压缩触发：run_turn 起始驱动；微压缩短路自动压缩：微压缩已触发（返回 Some）；微压缩孤儿工具结果守卫：时间基微压缩在工具交换边界触发；微压缩事件携带清理概览：读取该回合的 Compaction 事件；修复与微压缩多轮组合后 wire 良构：反复角色修复与两轮空闲微压缩
  那么 以下各条同时成立：
    - 空闲超时微压缩触发：先跑 micro_compact 用其 messages 替换会话并标记 post-compact；消息条数与角色序不变，被占位区间外的内容逐字节存活（本规则不删任何消息）
    - 微压缩短路自动压缩：同轮不再跑自动压缩（顺序：微压缩先行并短路）
    - 微压缩孤儿工具结果守卫：不产生孤儿 tool_result —— 本规则不删除任何消息，因此该守卫由构造保证（占位只改内容，不移动边界）
    - 微压缩事件携带清理概览：事件的 `cleared` 字段携带被占位工具消息条数、其余消息条数与释放的 token 数，且 `summary` 保持 `None`（概览不得复用 `summary`：TUI 见到 `summary` 就会折叠时间线）
    - 修复与微压缩多轮组合后 wire 良构：每个 announcer 的全部 call id 均被紧随 tool 消息应答
### Rule: validate-before-dial — 拨号前完成参数校验

场景: 未知动作零拨号 等 2 项见证
  测试:
    过滤: test_ssh_tool_unknown_action_no_dial
    过滤: test_ssh_tool_missing_arg_no_dial
    层级: 单元
  假设 未知动作零拨号：测试缝计数拨号次数；缺参零拨号：测试缝计数拨号次数
  当 未知动作零拨号：调用 `SshTool::run` 传入未知动作 "foobar"；缺参零拨号：调用 ssh 工具传入动作 "read" 且无 path 字段
  那么 以下各条同时成立：
    - 未知动作零拨号：返回参数错误（点名未知动作，`test_ssh_tool_unknown_action_no_dial` 断言）；拨号计数为 0
    - 缺参零拨号：返回参数错误（点名缺失键 "path"，`test_ssh_tool_missing_arg_no_dial` 断言）；拨号计数为 0

### Rule: full-action-gate — 三动作全过同一权限管线

场景: read 被拒绝规则拦截 等 3 项见证
  测试:
    过滤: test_ssh_tool_read_permission_pipeline
    过滤: test_ssh_tool_gate_family_table
    过滤: test_ssh_tool_write_permission_text
    层级: 单元
  假设 read 被拒绝规则拦截：权限门拒绝 "ssh read" 目标；三动作家族全表：权限门对 "ssh" 前缀命令全部拒绝；write 评估文本同构：权限门捕获评估文本
  当 read 被拒绝规则拦截：调用 ssh 工具传入动作 "read" 与受限路径；三动作家族全表：依次调用 exec/read/write 三动作；write 评估文本同构：调用 ssh 工具传入动作 "write" 与路径 "/tmp/x"
  那么 以下各条同时成立：
    - read 被拒绝规则拦截：返回权限拒绝错误（`PermissionGate` 评估与 exec 同管道，`test_ssh_tool_read_permission_pipeline` 断言）
    - 三动作家族全表：三动作均返回权限拒绝错误（无一绕过，`test_ssh_tool_gate_family_table` 断言）
    - write 评估文本同构：评估文本等于 "ssh write /tmp/x"（无伪造占位，`test_ssh_tool_write_permission_text` 断言）

### Rule: sandbox-boundary-refusal — 沙箱激活即显式拒绝

场景: 沙箱激活时拒绝执行
  测试:
    过滤: test_ssh_tool_rejects_when_sandbox_active
    层级: 单元
  假设 上下文挂载沙箱门
  当 调用 ssh 工具任意动作
  那么 返回明确错误（点名 sandbox 与 ssh 互斥并给出指导）
  并且 拨号计数为 0

### Rule: session-reuse — 上下文内会话复用

场景: 同上下文多次调用复用会话 等 6 项见证
  测试:
    过滤: test_ssh_tool_session_reused
    过滤: test_ssh_tool_session_failure_not_cached
    过滤: test_ssh_tool_session_evicted_on_exec_error
    过滤: test_ssh_context_with_ssh_wires_slot
    过滤: test_subagent_context_carries_ssh
    过滤: test_wire_assembly_child_context_carries_inherited_faces
    层级: 单元
  假设 同上下文多次调用复用会话：测试缝计数拨号次数；拨号失败不缓存：测试缝首次拨号失败、后续成功；连接中断丢弃缓存：测试缝首次拨号成功、exec 返回连接错误、后续拨号成功；subagent 子上下文复制 ssh：父上下文携带 ssh 端点与会话槽；生产装配的子上下文携带全部继承面：父上下文经生产装配点（interactive/run/rpc/serve/SDK 共用的 `wire_runtime_capabilities_tuned`）完整装配 ssh/ssh_session/web_search/ file_history/lsp_edit/approval
  当 同上下文多次调用复用会话：同上下文内连续调用 exec/read/write；拨号失败不缓存：第一次调用返回连接错误后再次调用；连接中断丢弃缓存：第一次 exec 返回连接错误后再次调用；with_ssh 注入点完整装配：经 `with_ssh` 注入端点；subagent 子上下文复制 ssh：构造 subagent 子上下文；生产装配的子上下文携带全部继承面：经该装配构造 runtime 并取 `child_context_for`
  那么 以下各条同时成立：
    - 同上下文多次调用复用会话：拨号计数为 1（`test_ssh_tool_session_reused` 断言会话槽缓存）
    - 拨号失败不缓存：第二次调用重新拨号并成功（`test_ssh_tool_session_failure_not_cached` 断言）
    - 连接中断丢弃缓存：第二次调用重新拨号并成功（`test_ssh_tool_session_evicted_on_exec_error` 断言缓存槽已清空）
    - with_ssh 注入点完整装配：上下文同时携带端点与会话槽（`test_ssh_context_with_ssh_wires_slot` 断言槽存在）
    - subagent 子上下文复制 ssh：子上下文 ssh 端点与父相同（`test_subagent_context_carries_ssh` 断言复制纪律）
    - 生产装配的子上下文携带全部继承面：子上下文逐面携带上述继承字段（[2026-09-25 评审修订 AG-1] 原装配把 base 裁成 6 字段，继承断言只有直连 `SubagentRuntime::new` 的测试覆盖、生产路径全绿假象； base 改父上下文整体副本形态，本场景走生产装配钉住「字段映射」之外的「装配」层； 156 web 继承 / 193 子代理编辑进检查点 / 169 共享审批门 同受益于此守卫）

### Rule: eval-text-shape — 评估文本形态与单行化

场景: exec 评估文本带工具前缀 等 2 项见证
  测试:
    过滤: test_ssh_tool_exec_permission_text
    过滤: test_ssh_tool_path_singlelined_in_evaluation
    层级: 单元
  假设 exec 评估文本带工具前缀：权限门捕获评估文本；换行 path 单行化：权限门捕获评估文本
  当 exec 评估文本带工具前缀：调用 ssh 工具传入动作 "exec" 与命令 "ls"；换行 path 单行化：调用 ssh 工具传入动作 "read" 与含换行的 path
  那么 以下各条同时成立：
    - exec 评估文本带工具前缀：评估文本等于 "ssh exec ls"（`test_ssh_tool_exec_permission_text` 断言前缀形态）
    - 换行 path 单行化：评估文本为单行（控制字符替换为空格，`test_ssh_tool_path_singlelined_in_evaluation` 断言）

### Rule: zero-regression — 121 行为不变

场景: 121 既有场景原样通过
  测试:
    过滤: test_ssh_tool_permission_pipeline
    层级: 单元
  当 运行 121 的 `test_ssh_tool_registered_in_registry` / `test_ssh_tool_without_config_errors` / `test_ssh_tool_permission_pipeline` / `test_ssh_tool_output_sanitized` / `test_ssh_wiring_guard` 场景
  那么 全部原样通过（注册可达、无配置错误、exec 管道、清洗管道、接线守卫不变）

### Rule: finite-large-output-succeeds — 有限大输出自然结束成功

场景: 输出超限的有限命令自然完成（critical）
  测试:
    过滤: test_local_shell_large_output_success
    层级: 单元
  假设 命令输出 200KiB 后自然结束（`awk 'BEGIN{for(i=0;i<100000;i++)print "line " i}'`）
  当 经 local_shell 收集
  那么 返回 success=true
  并且 exit_code 为 0
  并且 输出 ≤ cap + marker 长度且含截断 marker

### Rule: deadline-authority — 期限权威与收割有界

场景: 生产路径内层期限先于外层 drop 等 2 项见证
  测试:
    过滤: test_bash_deadline_inner_returns_partial
    过滤: test_collect_child_output_daemonize_reap_bounded
    层级: 单元
  假设 生产路径内层期限先于外层 drop：orchestrator 以 ctx.timeout=500ms 执行 bash `yes`（带唯一 token）；daemonize 形状收割有界：命令关闭自身 stdio 后继续运行（`exec >&- 2>&-; sleep 2`）且 run_timeout=300ms
  当 生产路径内层期限先于外层 drop：工具执行完成；daemonize 形状收割有界：经 collect_child_output 收集
  那么 以下各条同时成立：
    - 生产路径内层期限先于外层 drop：结果为携带截断 marker 的有界错误输出（非 Inline "tool timed out"——`REAP_RESERVE` 使内层期限先于外层触发，部分输出得以返回）；pgrep 断言流式进程已经组杀终止
    - daemonize 形状收割有界：timed_out=true（EOF 后收割受 `timeout_at` 期限约束）；总耗时 < 1s（收集总时长 ≤ run_timeout - REAP_RESERVE + 误差）

### Rule: streaming-bounded-by-run-timeout — 流式命令经运行超时终止

场景: 流式命令有界返回且最终被杀灭 等 2 项见证
  测试:
    过滤: test_local_shell_streaming_run_timeout
    过滤: test_collect_child_output_drain_discards
    层级: 单元
  假设 流式命令有界返回且最终被杀灭：命令无限输出（`yes`）且工具超时为 500ms；截断后继续排空的输出量不回流：命令先输出 200KiB 再输出 200KiB（有限，`awk 'BEGIN{for(i=0;i<200000;i++)print}'`）
  当 流式命令有界返回且最终被杀灭：经 local_shell 收集；截断后继续排空的输出量不回流：经 collect_child_output 收集
  那么 以下各条同时成立：
    - 流式命令有界返回且最终被杀灭：返回 success=false；输出 ≤ cap + marker 长度且含截断 marker；pgrep 断言 yes 已终止（经超时路径组杀）
    - 截断后继续排空的输出量不回流：返回输出 ≤ cap + marker 长度（排空阶段数据被丢弃，不回流缓冲）；success=true、exit_code=0

### Rule: zero-regression-127 — 122/043 行为不变（目标行为更新除外）

场景: 122 既有场景原样通过 等 2 项见证
  测试:
    过滤: test_local_shell_output_capped
    层级: 单元
  假设 122 的三个流式 cap 场景基线；一个以 200ms 外层超时执行的 bash `sleep 3600`
  当 122 既有场景原样通过：运行 122 的流式 cap 场景；043 超时组杀期望更新为目标行为：orchestrator 以 200ms 超时执行 bash `sleep 3600`
  那么 以下各条同时成立：
    - 122 既有场景原样通过：原样通过（`test_local_shell_output_capped`、`test_shell_infinite_output_truncated`、 `test_sandbox_unbounded_output_capped` 有界返回与死亡断言不变）
    - 043 超时组杀期望更新为目标行为：结果为优雅超时路径（错误输出而非 Inline "tool timed out"）；pgrep 断言 sleep 孙进程已被组杀（043 孤儿纪律不回归）

### Rule: prefix-prepended — 配置前缀后命令拼接执行

场景: 前缀保留 shell 环境 等 2 项见证
  测试:
    过滤: test_bash_command_prefix_sources_env
    过滤: test_bash_no_prefix_default
    层级: 单元
  假设 前缀保留 shell 环境：`tools.bash.command_prefix` = `. /tmp/prefix_rc && export SHADOW_PREFIX=1`（prefix_rc 含 alias/env）；无配置零回归：未配置 `tools.bash.command_prefix`
  当 前缀保留 shell 环境：bash 工具执行 `echo "$SHADOW_PREFIX"` 且 sandbox 为 LocalDirect；无配置零回归：bash 工具执行命令
  那么 以下各条同时成立：
    - 前缀保留 shell 环境：输出含 `1`（prefix 真实进入 shell 执行——非拼接字符串断言，是 shell 内环境实证）；拼接形态为 `{prefix}\n{command}` 同一 `sh -c` 输入（无转义包裹）
    - 无配置零回归：命令原样执行（prefix 默认空；既有 bash 场景原样通过）

### Rule: prefix-trusted-not-classified — 前缀不参与用户命令启发式分类

场景: 启发式仅对模型命令
  测试:
    过滤: test_bash_command_prefix_permission_scope
    层级: 单元
  假设 模型 command 含危险关键词、prefix 为普通环境加载语句
  当 权限门评估该次 bash 调用
  那么 判定（allow/deny/ask）仅基于模型 command——prefix 不放大也不掩盖 command 的分类 （启发式输入 = 拼接前的 command）

### Rule: sandbox-consistent — 拼接后整体受沙箱约束

场景: 沙箱内前缀受限
  测试:
    过滤: test_bash_command_prefix_sandbox_boundary
    层级: 集成
  假设 沙箱启用（Bubblewrap）且前缀尝试读取沙箱外路径（如 `/etc/shadow`）
  当 bash 工具执行
  那么 该读取失败（prefix 不绕过 contract 032 边界；沙箱执行拼接后整体命令）

### Rule: output-surface-unchanged — 拼接不改输出管道

场景: 拼接后输出面回归护栏
  测试:
    过滤: test_bash_command_prefix_output_surface
    层级: 单元
  假设 配置前缀使 bash 工具输出超 cap（或含未清洗的外部内容）
  当 bash 工具执行
  那么 截断 marker / sanitize / 退出码语义与无前缀完全一致（contract 122/126/127/033 输出 家族行为不变——本合约只改输入拼接，不改输出管道）

### Rule: deadline-anchored — 排空 deadline 锚定于 spawn 之前

场景: inner deadline 不随 spawn 后移 等 6 项见证
  测试:
    过滤: test_collect_child_output_deadline_anchored_before_spawn
    过滤: test_collect_child_output_post_cap_grace_kills_immortal
    层级: 单元
  假设 inner deadline 不随 spawn 后移：`collect_child_output` 的 `deadline: tokio::time::Instant` 锚定为 now + 100ms （200ms run_timeout 减 100ms reserve，2026-09-15 再修订公式）；inner deadline 不随 spawn 后移：子进程命令为 `sh -c "sleep 3719"`（长时间存活、无输出）；慢 spawn 下 graceful 路径仍胜：ctx.timeout=500ms 且 spawn 延迟 ≥ 50ms（本机实测 62~196ms，任何 reserve 被吃光的机器； 预算须清过 spawn 延迟——spawn 阻塞 async worker，inner 在 spawn 完成前无法触发）；慢 spawn 下 graceful 路径仍胜：工具命令为 `sh -c "sleep 3719"`（唯一性探针 token，pgrep 不误配环境）；慢 spawn 下截断 marker 仍胜：ctx.timeout=500ms 且 spawn 延迟 ≥ 50ms；慢 spawn 下截断 marker 仍胜：工具命令为 `sh -c "yes 127auth-tk"`（immortal 流式生产者）；既有 128 期限语义不回归：守护化命令（stdio 立即 EOF 但进程存活）且 run_timeout=300ms；既有 128 grace 语义不回归：10s 期限下 immortal 生产者 `yes`
  当 inner deadline 不随 spawn 后移：以真实 `sh -c "sleep 3719"` 子进程 spawn，随后 sleep 80ms（本机实测 spawn 延迟量级）再收集；慢 spawn 下 graceful 路径仍胜：orchestrator 执行该命令；慢 spawn 下截断 marker 仍胜：orchestrator 执行该命令；既有 128 期限语义不回归：以 spawn 前锚定的 deadline 收集；既有 128 grace 语义不回归：以 spawn 前锚定的 deadline 收集；既有 cap 排空语义不回归：以 spawn 前锚定的 deadline（10s）收集有限超量命令
  那么 以下各条同时成立：
    - inner deadline 不随 spawn 后移：collect 在 ≈100ms（锚定时刻）返回 timed_out=true——deadline 不被 spawn 延迟后移， 返回时刻不受注入延迟影响（断言窗口宽松：< 600ms 且不早于锚定前）
    - 慢 spawn 下 graceful 路径仍胜：结果不含「tool timed out」（inner graceful 先于 outer drop），ok=false，组杀后 `pgrep sleep 3719` 无残留（断言原样保留）
    - 慢 spawn 下截断 marker 仍胜：结果含截断 marker、不含「tool timed out」（graceful partial-output 路径可达）， 组杀无残留（断言原样保留）
    - 既有 128 期限语义不回归：timed_out=true 且总耗时 < 1s（reap 仍受同一 deadline 约束，不悬挂）
    - 既有 128 grace 语义不回归：post-cap grace（2s 窗口）仍先于 run deadline 中止、truncated=true（grace 时序不变）
    - 既有 cap 排空语义不回归：退出码保留（Ok(0)）、截断 marker 盖章、drained 字节不重入 buffer（127 断言原样）
### Rule: turn-timeout-opt-in — 整轮超时默认关闭

场景: 默认构造无整轮超时 等 2 项见证
  标签: critical
  测试:
    过滤: test_default_agent_loop_has_no_turn_timeout
    层级: 单元
  假设 默认构造无整轮超时：`AgentLoop::new` 默认构造且 provider phase 持续缓慢流式；显式 opt-in 超时仍生效：`with_turn_timeout(100ms)` 且脚本化 provider 每 phase 返回耗时 200ms 的慢工具调用
  当 默认构造无整轮超时：检查 `turn_timeout` 并运行超过旧默认时长（2 分钟语义等价物）的 turn；显式 opt-in 超时仍生效：运行一个 turn
  那么 以下各条同时成立：
    - 默认构造无整轮超时：`turn_timeout` 为 `None` 且 turn 不被整轮墙钟终止
    - 显式 opt-in 超时仍生效：turn 以 `TimedOut` 结束且事件流含错误事件

### Rule: config-override — config 覆盖生效

场景: config 设置后 deepseek 下发 max_tokens 等 3 项见证
  测试:
    过滤: test_config_max_output_tokens_reaches_deepseek_wire
    过滤: test_default_omits_max_tokens_wire
    过滤: test_budget_reserve_follows_max_output
    层级: 单元
  假设 config 设置后 deepseek 下发 max_tokens：配置 `[provider.deepseek] max_output_tokens = 65536`；未设置时 deepseek/openai 不下发 max_tokens：无 `[provider.*] max_output_tokens` 配置；预算预留随输出上限缩放：分别以 deepseek（384k 输出）与 openai（16_384 输出）的 resolved 值构建 ContextBudget
  当 config 设置后 deepseek 下发 max_tokens：构建 DeepSeek 请求体；未设置时 deepseek/openai 不下发 max_tokens：分别构建 DeepSeek 与 OpenAI 请求体；预算预留随输出上限缩放：检查 reservedForSummary 与 autocompact_threshold
  那么 以下各条同时成立：
    - config 设置后 deepseek 下发 max_tokens：请求体 JSON 含 `"max_tokens": 65536`
    - 未设置时 deepseek/openai 不下发 max_tokens：两请求体均不含 `max_tokens` 键
    - 预算预留随输出上限缩放：deepseek 触发 20k 帽（1M 窗 threshold 967_000 不变），openai 128k 窗 threshold 为 98_616（reserved = 16_384）

### Rule: min-window-floor — 最低窗口硬下限

场景: 窗口/输出 builder 顺序无关
  测试:
    过滤: test_budget_builders_commute_on_resolved_pair
    层级: 单元
  假设 同一 loop 分别以 output-first 与 window-first 两种顺序应用覆盖
  当 检查 manager 预算与已装 compactor
  那么 两序终态同为 resolved 对（reserve 随输出覆盖缩、window 一致）；仅设 output 不设 window 时 manager 预算仍随覆盖缩（capability 半边残留禁绝）

### Rule: assembly-window-plumbing — resolved 窗口贯通压缩驱动

场景: 装配后 manager 与 auto-compactor 同窗 等 2 项见证
  标签: critical
  测试:
    过滤: test_wire_runtime_shares_resolved_window
    过滤: test_no_window_literal_in_core_production
    层级: 单元
  假设 装配后 manager 与 auto-compactor 同窗：以 resolved 窗口 500000 走 wire_runtime_capabilities 生产装配
  当 装配后 manager 与 auto-compactor 同窗：检查返回 loop 的 manager 预算与其内置 auto-compactor 预算；core 生产段零窗口字面量：扫描 shadow-core 全 crate 非测试源码
  那么 以下各条同时成立：
    - 装配后 manager 与 auto-compactor 同窗：两者 context_window 均为 500000 且 autocompact_threshold 按 500000 推导
    - core 生产段零窗口字面量：不存在 DEFAULT_CONTEXT_WINDOW 名与 128_000/128000 窗口字面量

### Rule: child-boundary-inheritance — child 边界参数继承族

场景: child 继承 resolved 窗口与压缩驱动 等 4 项见证
  标签: critical
  测试:
    过滤: test_child_loop_inherits_resolved_window_and_compactor
    过滤: test_child_loop_inherits_turn_timeout
    过滤: test_child_loop_inherits_max_output_tokens
    过滤: test_subagent_child_bare_construction_guard
    层级: 单元
  假设 child 继承 resolved 窗口与压缩驱动：父装配链以 resolved 窗口 500000 与同参 compactor 构造 SubagentRuntime；child 继承 opt-in 整轮超时：父会话显式启用 turn_timeout=1s 且脚本化 provider 每 phase 耗时超限；child 继承输出上限覆盖：limits 的 max_output_tokens 为 Some(4096)
  当 child 继承 resolved 窗口与压缩驱动：驱动一个 child 任务并检查其内部 loop；child 继承 opt-in 整轮超时：child 运行；child 继承输出上限覆盖：child 发起 provider 请求；裸构造无边界形态禁绝：对 subagent 生产段做结构检查
  那么 以下各条同时成立：
    - child 继承 resolved 窗口与压缩驱动：child 的 context_window 为 500000 且装有同参 auto-compactor
    - child 继承 opt-in 整轮超时：child 以 TimedOut 结束而非无限执行
    - child 继承输出上限覆盖：请求 max_tokens 为 4096
    - 裸构造无边界形态禁绝：child loop 构造全部经过单一继承路径（不存在未经边界参数应用的裸 AgentLoop::new 形态）

### Rule: soft-completion-discrimination — 软完成判别与终止

场景: 软完成后终止驱动不耗尽剩余轮次 等 3 项见证
  标签: critical
  测试:
    过滤: test_soft_completion_stops_turn_driving
    过滤: test_zero_product_empty_response_fails_delegation
    过滤: test_aggregation_excludes_failure_placeholder
    层级: 单元
  假设 软完成后终止驱动不耗尽剩余轮次：max_turns=3 且 tool-only child 在第 1 轮产出工具结果后安静收工；零产物空响应仍为失败：child 首个 phase 即返回无文本无工具调用的空响应；聚合产物不含失败占位：child 经历一次失败态（历史含 "[assistant error:" 占位）后以工具结果收工
  当 软完成后终止驱动不耗尽剩余轮次：委派运行；零产物空响应仍为失败：委派运行；聚合产物不含失败占位：软完成聚合
  那么 以下各条同时成立：
    - 软完成后终止驱动不耗尽剩余轮次：provider 恰被请求 2 次（1 工具轮 + 1 收工相）且父可见产物为聚合工具结果
    - 零产物空响应仍为失败：返回 SubagentError::Failed 且事件流含错误事件
    - 聚合产物不含失败占位：父可见产物不含该占位文本

### Rule: spec-text-consistency — 合约文本与实现一致

场景: spec 099 决策列表无耗尽残留（结构守卫）
  测试:
    过滤: test_spec_099_exhaustion_residue_removed
    层级: 单元
  当 对 spec 099 源做结构检查
  那么 已定决策段不存在 ToolIterationsExhausted 注入断言

### Rule: provider-usage-chain — 真值全链接线

场景: Usage chunk 携带输出 token 等 3 项见证
  标签: critical
  测试:
    过滤: test_usage_chunk_carries_completion_tokens
    过滤: test_turn_usage_event_emitted_with_diagnostics_record
    过滤: test_versioning_registers_turn_usage_event
    层级: 单元
  假设 Usage chunk 携带输出 token：deepseek/openai/anthropic 三适配器的 usage 帧样例
  当 Usage chunk 携带输出 token：解析为 ProviderChunk::Usage；TurnUsage 事件发射与诊断记录同点：驱动一回合收到 Usage chunk；事件 schema 版本登记：读取会话 schema 版本常量与 TurnUsage serde 序列化形态
  那么 以下各条同时成立：
    - Usage chunk 携带输出 token：三家的 completion_tokens 均为帧内真实输出计量而非 0
    - TurnUsage 事件发射与诊断记录同点：事件流含 TurnUsage 事件（三字段与 Usage chunk 相等）且 diagnostics 记录同回合各一次、数值一致
    - 事件 schema 版本登记：TurnUsage 以 snake_case 事件种类 roundtrip 且 core 侧版本断言与 live 常量一致（起草时 v4；此后 169 占 v5、155 占 v6，现断言 CURRENT_SESSION_VERSION=6——v6 头由新写入端产生，旧读取端以 VersionTooNew 拒绝）

### Rule: ask-suspension — Ask 挂起与裁决

场景: Ask 判定挂起工具调用 等 4 项见证
  标签: critical
  测试:
    过滤: test_ask_suspends_tool_until_decision
    过滤: test_allow_resumes_execution
    过滤: test_deny_fails_with_permission_required
    过滤: test_cancel_settles_gate_as_deny
    层级: 单元
  假设 Ask 判定挂起工具调用：bash 调用被 execpolicy 判为 Ask 且审批回调未决；取消以 deny 收场不泄漏：审批门挂起中
  当 Ask 判定挂起工具调用：工具执行启动；allow 放行执行：挂起中的审批回调返回 Allow；deny 以权限错误收场：挂起中的审批回调返回 Deny；取消以 deny 收场不泄漏：回合取消信号到达
  那么 以下各条同时成立：
    - Ask 判定挂起工具调用：工具 future 未完成、PermissionRequest 事件已发出且目标命令未运行
    - allow 放行执行：命令执行继续且 PermissionGranted 事件发出
    - deny 以权限错误收场：工具以 PermissionRequired 失败（错误形态与现 Ask 行为一致）且 PermissionDenied 事件发出
    - 取消以 deny 收场不泄漏：门以 deny 收场、无挂起 future 泄漏且 PermissionDenied 事件照常发出

### Rule: ask-headless-default — headless 缺省 Deny

场景: SDK 缺省 Deny 立即失败
  测试:
    过滤: test_sdk_default_approval_denies_immediately
    层级: 单元
  假设 AgentHarness 未注入审批回调
  当 Ask 判定的工具调用执行
  那么 立即以 PermissionRequired 失败（无等待）且 PermissionDenied 事件发出

### Rule: decision-events — 裁决事件链

场景: PermissionGranted schema 登记
  测试:
    过滤: test_versioning_registers_permission_granted
    层级: 单元
  当 读取会话 schema versioning 登记
  那么 PermissionGranted 以新增事件种类字面量登记且旧读取端跳过不报错

### Rule: key-gating — 密钥门控启用语义

场景: 错误路径有界且经清洗（critical）
  标签: critical
  测试:
    过滤: test_web_search_error_detail_bounded_and_sanitized
    层级: 单元
  假设 mock 回放 500 + 超长错误响应体（内嵌 U+202E 不可见文本）
  当 web_search 执行
  那么 错误消息含 http 500 分类前缀、detail 截断至 512 字符边界、 经 orchestrator chokepoint 后无 U+202E 且带数据边界包裹 <!-- lint-ack: external-io-error-strength — mock 即本地 TcpListener HTTP 桩（零外呼真实边界），非 memory-mock -->

### Rule: provider-wire — 两家适配器请求/响应形状

场景: Tavily 请求与解析形状 等 6 项见证
  标签: critical
  测试:
    过滤: test_tavily_adapter_wire_shape
    过滤: test_bocha_adapter_wire_shape
    过滤: test_web_search_auth_failure_classified
    过滤: test_web_search_rate_and_quota_classified
    过滤: test_web_search_count_clamped_per_provider
    过滤: test_web_results_sanitized_with_boundary_wrap
    层级: 单元
  假设 Tavily 请求与解析形状：本地 mock 服务记录请求并回放官方文档 200 形状；博查请求与解析形状：本地 mock 服务记录请求并回放 Bing 兼容 data.webPages.value 形状；结果反污染边界：mock 结果正文内嵌指令样式文本
  当 Tavily 请求与解析形状：web_search 经 tavily 适配器执行查询；博查请求与解析形状：web_search 经博查适配器执行查询；认证失败分类：mock 分别回放 Tavily 401 与博查无效 key 形状；限频与余额分类：mock 回放两家 429 与博查 403；count 各家上限钳制：请求 count=100 分别经两家适配器；结果反污染边界：结果进入 ToolOutput
  那么 以下各条同时成立：
    - Tavily 请求与解析形状：请求为 POST base_url、Bearer 头、body 含 query/max_results/ search_depth=basic/topic=general，且结果行逐条带 title/url/摘要
    - 博查请求与解析形状：请求为 POST 默认端点、Bearer 头、body 含 query/count/summary=true/ freshness=noLimit，且 value[] 的 name/url/snippet 映射为结果行
    - 认证失败分类：两者的错误消息均含认证类前缀与供应商名，非 panic 且非空结果成功态
    - 限频与余额分类：错误分别归入限频类与余额类前缀
    - count 各家上限钳制：发出的 max_results/count 分别为 20 与 50（官方文档上限）
    - 结果反污染边界：文本先经清洗且输出携带数据边界标注，可疑发现以 `[suspicious content stripped: …]` 前缀可观测（2026-10-04 批1修订： SuspiciousContent 事件退役，前缀即单源面）

### Rule: fetch-tool — 网页抓取行为

场景: HTML 页面转正文 等 6 项见证
  标签: critical
  测试:
    过滤: test_web_fetch_html_extracts_text
    过滤: test_web_fetch_cap_and_timeout
    过滤: test_web_fetch_rejects_non_http_scheme
    过滤: test_registry_appends_web_tools_order_stable
    过滤: test_web_fetch_rejects_binary_content_type
    过滤: test_web_fetch_http_error_short_circuits
    层级: 单元
  假设 HTML 页面转正文：mock 返回 text/html 页面且 script 与 style 段内嵌标记文本；体量截断与超时：本地 HTTP 桩服务分别回放超大响应体与慢响应两种形态；HTTP status 先行于 Content-Type 与响应体：mock 回放 502 + application/octet-stream（代理错误页常见形态）
  当 HTML 页面转正文：web_fetch 抓取该地址；体量截断与超时：web_fetch 抓取桩服务地址；非 http(s) scheme 拒绝：url 参数为 file:///etc/passwd；注册序追加字节稳定：构建完整注册表并两次序列化工具表；非文本响应拒绝：mock 回放 application/octet-stream 响应体；HTTP status 先行于 Content-Type 与响应体：web_fetch 抓取
  那么 以下各条同时成立：
    - HTML 页面转正文：输出为去标签正文且 script/style 内容不出现、边界标注在场
    - 体量截断与超时：前者截断至预算并带 truncated 标记，后者按 ToolContext.timeout 产生 超时类错误
    - 非 http(s) scheme 拒绝：返回参数类错误且本地文件系统零读取发生
    - 注册序追加字节稳定：既有内建工具顺序与字节形态不变，web_search/web_fetch 紧随 TaskList（任务工具族末位）之后， 会话内重复构建完全相等
    - 非文本响应拒绝：返回分类错误且输出零乱码字节
    - HTTP status 先行于 Content-Type 与响应体：立即返回 http error 分类（真实原因不被「unsupported content type」错误掩盖），响应体零读取

场景: 缺失 Content-Type 头独立分类 等 3 项见证
  测试:
    过滤: test_web_fetch_missing_content_type_classified
    过滤: test_web_fetch_cancel_flag_aborts_stream
    过滤: test_web_search_filters_url_less_rows
    层级: 单元
  假设 取消旗中止流读：慢速响应流送达首个 chunk 后挂起且取消旗已翻转；缺 url 条目过滤：mock 回放 results 含非对象元素与缺 url 条目混合
  当 缺失 Content-Type 头独立分类：mock 回放无 Content-Type 头的 200 响应；取消旗中止流读：web_fetch 在流读循环中；缺 url 条目过滤：web_search 解析结果
  那么 以下各条同时成立：
    - 缺失 Content-Type 头独立分类：返回 missing-content-type 分类错误（报错点名缺头，非空反引号 空洞形态） <!-- lint-ack: bdd-implementation-detail-step — 'type ' 命中来自测试选择器 test_web_fetch_missing_content_type_classified 的函数名（须与测试逐字匹配不可改写），非 UI 过程步骤 -->
    - 取消旗中止流读：立即返回取消错误，不等待 30s 超时
    - 缺 url 条目过滤：仅有效 url 条目渲染为行，零空三行组进入输出

### Rule: recursive-kernel — 递归搜索内核行为

场景: 目录递归多文件命中 等 6 项见证
  标签: critical
  测试:
    过滤: test_grep_recursive_multifile_matches
    过滤: test_grep_include_glob_filters_files
    过滤: test_grep_respects_gitignore_and_hidden
    过滤: test_grep_skips_binary_files
    过滤: test_grep_single_file_legacy_shape_unchanged
    过滤: test_grep_no_match_empty_success
    层级: 单元
  假设 目录递归多文件命中：临时目录树两文件各含一行目标样式文本；include glob 过滤：目录树同时含 rs 与 md 文件且两者均有命中行；gitignore 与隐藏文件跳过：目录树含被 .gitignore 忽略的子目录与点前缀隐藏目录且二者均含命中
  当 目录递归多文件命中：path 指向该目录执行 pattern 检索；include glob 过滤：include 仅给 rs 样式；gitignore 与隐藏文件跳过：递归检索；二进制文件跳过：目标树含内嵌 NUL 字节的文件且其字节流恰含样式串；单文件路径向后兼容：path 指向单个文件执行检索；无匹配空输出成功态：全树检索无任何命中
  那么 以下各条同时成立：
    - 目录递归多文件命中：输出逐行含 相对路径:行号:行文本 且全部命中无一遗漏
    - include glob 过滤：输出仅含 rs 文件命中且 md 文件不入结果
    - gitignore 与隐藏文件跳过：两处命中均不出现在结果中（walker 默认语义即产品语义）
    - 二进制文件跳过：该文件不入结果、输出无乱码行、检索正常收场
    - 单文件路径向后兼容：输出行保持 行号: 行文本 形态与既有实现逐字节一致
    - 无匹配空输出成功态：返回成功且输出为空字符串（非错误非 panic）

场景: 取消旗中止遍历 等 6 项见证
  测试:
    过滤: test_grep_cancel_flag_aborts_walk
    过滤: test_grep_unreadable_file_skipped_not_fatal
    过滤: test_grep_collection_budget_stops_with_note
    过滤: test_grep_tree_wide_budget_stops_across_files
    过滤: test_skip_note_truncates_on_char_boundary
    过滤: test_grep_symlink_root_resolved_and_sandbox_rechecked
    层级: 单元
  假设 不可读文件跳过不致命：树内含一个读取必然失败的 regular 文件（/proc/self/mem 经 include 白名单钉入）；收集预算止损带标记：单文件含远超预算字符数的命中行；多文件全树预算止损：目录树多个文件各含中等命中面（单文件均远不触预算）；跳过尾注截断字符边界安全：聚合尾注含多字节字符且体量超 cap/4 截断点；符号链接根解析与沙箱复检：沙箱内符号链接指向沙箱外目录且外目录含命中文件
  当 取消旗中止遍历：以已翻转的取消旗构造上下文执行递归检索；不可读文件跳过不致命：递归检索；收集预算止损带标记：检索；多文件全树预算止损：目录模式检索使跨文件累计命中字符到达预算额度；跳过尾注截断字符边界安全：尾注收编进结果预算截断；符号链接根解析与沙箱复检：以该符号链接为 path 检索（沙箱 gate 仅批准沙箱内前缀）
  那么 以下各条同时成立：
    - 取消旗中止遍历：工具在进入遍历后立即中止并返回取消错误，不做全量扫描
    - 不可读文件跳过不致命：搜索以成功态收场、其余可读文件命中保留、尾注 [grep skipped: …] 点名跳过项；跳过条目携带错误成因摘要（2026-09-27 TL-7 修订：非仅 unreadable 标签， 与 walker 臂 `(walk) {err}` 对称）
    - 收集预算止损带标记：命中收集在预算处停止、输出尾注 TRUNCATION_NOTE、总输出字符数有界
    - 多文件全树预算止损：收集在额度处整树停止、输出尾注 TRUNCATION_NOTE、总输出字符数有界；任一单文件的命中量都不足独立触发止损（证明止损来自全树累计而非单文件耗尽）
    - 跳过尾注截断字符边界安全：截断落在字符边界（不 panic、不切半字符），帽内尾注原样保留
    - 符号链接根解析与沙箱复检：canonicalize 后的解析目标被 check_path 复检拒绝（边界错误）； 无沙箱时合法符号链接根检索行为不受影响（解析后正常报命中）

场景: CRLF 锚点 parity 等 5 项见证
  测试:
    过滤: test_grep_crlf_dollar_anchor_parity
    过滤: test_grep_anchor_adaptation_table
    过滤: test_grep_include_malformed_is_invalid_arguments
    过滤: test_grep_newline_pattern_rejected_readable
    过滤: test_grep_invalid_utf8_single_file_errors_dir_mode_skips
    层级: 单元
  假设 CRLF 锚点 parity：树内同时含 CRLF 与 LF 文件且首行均为样式串；无效 UTF-8 双模式：树内含无效 UTF-8 文件与正常文件
  当 CRLF 锚点 parity：以 needle$ 与 ^needle 分别检索；锚点改写表：对锚点改写纯函数施加表驱动断言（行尾锚/类内字面量/转义/多锚/类内转义右括号/ 成对反斜杠后行尾锚 `\\$`——2026-09-27 TL-4 修订新增形态）；include 形状错误明确报错：include 分别传字符串标量/数字/含非字符串元素数组/布尔元素数组；换行 pattern 可读拒绝：pattern 含 \n；无效 UTF-8 双模式：单文件模式检索该无效文件 / 目录模式检索整树
  那么 以下各条同时成立：
    - CRLF 锚点 parity：两种行尾的 $ 锚命中一致（旧 str::lines 语义）；字符类内 [a$] 与 转义 \$ 的字面量 $ 不被改写
    - 锚点改写表：每一输入形态的改写输出与表逐项一致 <!-- lint-ack: bdd-implementation-detail-step — 纯函数表驱动断言，断言对象即改写算法本身，无 UI 层可折射 -->
    - include 形状错误明确报错：一律 InvalidArguments 报错（非静默退化）；null 与合法数组仍通过
    - 换行 pattern 可读拒绝：InvalidArguments 报错且文案点名 newline 限制
    - 无效 UTF-8 双模式：单文件报含 UTF-8 的错误（旧语义）；目录模式正常文件命中保留、 无效文件进跳过尾注、输出无 U+FFFD 替换字符

### Rule: kernel-guard — 内核依赖与系统二进制禁令

场景: ripgrep 库内核接线守卫 等 3 项见证
  标签: critical
  测试:
    过滤: test_grep_uses_ripgrep_library_kernel_structural
    过滤: test_no_system_grep_spawn_structural
    过滤: test_grep_output_budget_via_existing_pipeline
    层级: 守卫
  假设 ripgrep 库内核接线守卫：crates/shadow-core/src/builtin/mod.rs 生产段源码；系统二进制禁令结构守卫：crates/shadow-core/src/builtin/mod.rs 生产段源码
  当 ripgrep 库内核接线守卫：扫描 GrepTool 执行路径；系统二进制禁令结构守卫：扫描进程 spawn 形态；结果预算走既有管线：构造超预算的海量命中树并经编排层检索
  那么 以下各条同时成立：
    - ripgrep 库内核接线守卫：存在对 ignore 遍历与 grep-searcher/grep-regex 匹配内核的使用 （纯 regex 整文件读入的旧实现形态不存在于递归路径）
    - 系统二进制禁令结构守卫：不存在对系统 grep 或 rg 二进制的任何调用形态（sh -c 包裹同罪）
    - 结果预算走既有管线：全树累计止损在源头把输出钉在 SINGLE_RESULT_LIMIT_CHARS 预算内并带 TRUNCATION_NOTE 标记，结果经编排层既有管线 inline 承载、零 spill 文件 （工具止损帽与编排层单结果限同族同值，不自建第二套 cap）

### Rule: dispatch — 事件派发与决策

场景: pre_tool_use deny 阻止工具执行 等 6 项见证
  标签: critical
  测试:
    过滤: test_pre_tool_use_hook_deny_blocks_tool
    过滤: test_pre_tool_use_rewrite_is_wire_visible
    过滤: test_observability_hook_runs_and_records
    过滤: test_hook_failure_and_timeout_nonblocking
    过滤: test_session_start_hook_fires_once_per_session
    过滤: test_permission_denied_hook_receives_tool_matcher
    层级: 集成
  假设 pre_tool_use deny 阻止工具执行：配置一个返回 deny 的 command hook 于 pre_tool_use
  当 pre_tool_use deny 阻止工具执行：模型发起 bash 调用；pre_tool_use rewrite 以改写参数执行且 wire 可见：pre_tool_use hook 输出 {"decision":"rewrite","input":{...}}；观测类事件全量留痕：配置 user_prompt_submit 观测 hook 并经 submit_prompt 驱动一回合；hook 失败与超时不阻塞回合：分别配置挂起超 timeout_ms 与非零退出的 command hook；session_start 每会话一次：同一会话两次派发 TurnStarted 面；permission 面 matcher 载荷可达：permission_denied 事件携带 tool 字段且钩子声明 matcher
  那么 以下各条同时成立：
    - pre_tool_use deny 阻止工具执行：工具被拒绝且错误说明 hook 名、bash 进程零启动
    - pre_tool_use rewrite 以改写参数执行且 wire 可见：同 call_id 补发携带改写参数的 ToolCall 事件且工具以改写后参数执行
    - 观测类事件全量留痕：hook 真实执行且诊断记录含事件名/耗时/退出态
    - hook 失败与超时不阻塞回合：回合照常完成、failure_policy=continue 时结果不影响流程、留痕可见
    - session_start 每会话一次：session_start hook 仅首次执行、第二次直通
    - permission 面 matcher 载荷可达：matcher 作用域钩子真实匹配执行

场景: 十六事件映射全表 等 3 项见证
  测试:
    过滤: test_event_kind_to_hook_event_mapping_complete
    过滤: test_hook_face_tool_covers_five_faces_structural
    过滤: test_tool_result_carries_tool_name
    层级: 单元
  假设 EventKind 全变体集合；matcher 载荷函数源码；ToolResult 的两形态（含 None 的旧记录）
  当 十六事件映射全表：对 EventKind 全变体查派发表；matcher 载荷五面覆盖结构守卫：扫描 matcher 载荷函数体；ToolResult 携带工具名：ToolResult 变体携带 tool_name（含 None 的旧记录形态）
  那么 以下各条同时成立：
    - 十六事件映射全表：每个 HookEvent 至少一个来源且未知变体走默认臂不 panic
    - matcher 载荷五面覆盖结构守卫：五个工具/许可面逐一在臂内（回归三面臂即失败）
    - ToolResult 携带工具名：protocol tool_name() 单源正确解析两形态

### Rule: closure-guards — 暗坑排除守卫

场景: 派发锚结构守卫 等 3 项见证
  标签: critical
  测试:
    过滤: test_hooks_dispatched_at_emit_anchor_structural
    过滤: test_emit_event_zero_overhead_bypass_structural
    过滤: test_hook_runner_has_production_consumer_structural
    层级: 守卫
  假设 派发锚结构守卫：shadow-core agent 生产段源码
  当 派发锚结构守卫：扫描 emit_event 函数体；零开销直通结构守卫：扫描 emit_event 函数体；孤儿复扫归零守卫：扫描 HookRunner 的外部生产引用
  那么 以下各条同时成立：
    - 派发锚结构守卫：存在 hook 派发调用且 Vec+广播结构未被改动（P-03 排除机械化）
    - 零开销直通结构守卫：EventKind 克隆位于 hooks.is_some() 守卫之后（禁止做 #4 机械化）
    - 孤儿复扫归零守卫：core/cli 生产段存在真实调用点

### Rule: ask-timeout-exempt — ask 挂起豁免执行预算

场景: ask 挂起撑过执行预算 等 3 项见证
  标签: critical
  测试:
    过滤: test_ask_park_outlives_the_exec_timeout
    过滤: test_ask_gated_call_is_exempt_from_per_call_timeout
    层级: 单元
  假设 ask 挂起撑过执行预算：一个永不裁决的审批门挂起中、ctx.timeout 压到 50ms；豁免按 ask 标记键控：同一慢 Cancel 工具、ctx.timeout=10ms；execute 原签名零改动委托空集：既有 `execute` 调用点（无 ask 集参数，原签名）
  当 ask 挂起撑过执行预算：回合运行 400ms；豁免按 ask 标记键控：命中 ask 集的调用与未命中的调用分别执行；execute 原签名零改动委托空集：经 `execute` 执行 Block 与 Cancel 慢工具
  那么 以下各条同时成立：
    - ask 挂起撑过执行预算：回合仍挂起（未失败）且事件流无 `tool timed out` 回填
    - 豁免按 ask 标记键控：前者返回真实结果（60ms 慢工具存活）、后者照旧超时回填
    - execute 原签名零改动委托空集：既有调用点零改动即行为与既往一致（Block 真实结果、Cancel 超时回填）， 空 ask 集委托 `execute_asked` 不改变非 ask 路径

### Rule: lazy-inject — 触发与注入

场景: read 子目录文件触发下一回合注入 等 2 项见证
  标签: critical
  测试:
    过滤: test_read_subdir_triggers_next_turn_injection
    过滤: test_lazy_never_duplicates_eager_layers
    层级: 集成
  假设 read 子目录文件触发下一回合注入：cwd 下 crates/demo/ 含 AGENTS.md 且项目受信；cwd 与链上已 eager 文件零重复：159 已将 git root→cwd 链文件注入 system 层
  当 read 子目录文件触发下一回合注入：模型 read crates/demo/src/lib.rs 后驱动下一回合；cwd 与链上已 eager 文件零重复：read 链上目录内文件（如 git root 直属文件）
  那么 以下各条同时成立：
    - read 子目录文件触发下一回合注入：该回合请求的消息尾部含 `<system-reminder>` 包裹的 Contents of {crates/demo/AGENTS.md 绝对路径} 全文消息
    - cwd 与链上已 eager 文件零重复：无任何 lazy 注入发生（链上内容已在 eager 层，cwd 本身不触发）

### Rule: dedup-and-cache — 去重与缓存零破坏

场景: 重复读取零重复注入 等 4 项见证
  标签: critical
  测试:
    过滤: test_repeated_read_no_duplicate_injection
    过滤: test_tail_injection_prefix_unchanged
    过滤: test_dedup_set_non_evicting_structural
    过滤: test_compaction_clears_dedup_set
    层级: 集成
  假设 重复读取零重复注入：crates/demo/AGENTS.md 已被 lazy 注入过一次；去重集非逐出结构守卫：shadow-core 生产段源码；压缩清空去重集：crates/demo/AGENTS.md 已注入且随后压缩发生
  当 重复读取零重复注入：再次 read crates/demo/ 另一文件并驱动下一回合；尾部注入前缀零破坏：lazy 注入发生的回合与未发生的相邻回合对比 wire_prefix；去重集非逐出结构守卫：扫描已注入集合定义；压缩清空去重集：压缩后 re-read crates/demo/ 文件并驱动下一回合
  那么 以下各条同时成立：
    - 重复读取零重复注入：无第二条该文件注入消息（非逐出去重集命中）
    - 尾部注入前缀零破坏：system 指纹与既有对话前缀字节完全一致（仅消息尾追加）
    - 去重集非逐出结构守卫：无 LRU/容量上限/逐出逻辑存在于该集合（纯增长集）
    - 压缩清空去重集：该文件重新注入一次（集合已清空）且压缩摘要不含此前注入内容

### Rule: gates — 信任门控与错误路径

场景: 不可信项目零触发（critical）
  标签: critical
  测试:
    过滤: test_untrusted_project_zero_lazy_injection
    层级: 集成
  假设 项目不受信且子目录含指令文件
  当 read 子目录文件并驱动多回合
  那么 全程无任何 lazy 注入消息（零读取零注入）

### Rule: revision-2026-09-23 — 断链、信任结构承载与头部显示面

场景: 模型落盘目录断链（集成）
  测试:
    过滤: test_model_written_directory_never_injects
    层级: 集成
  假设 `write` 落盘 mod/other.rs 后 `read` 同目录另一文件
  当 驱动多回合
  那么 mod/AGENTS.md 永不注入且 `LazyInstructionSkipped` 事件上浮（denial 注明规则）

### Rule: review-fixes — 评审修复定案（2026-08-27 七 findings 处置）

场景: 逃逸路径端到端不触发 等 3 项见证
  标签: critical
  测试:
    过滤: test_dotdot_read_path_never_arms_above_cwd
    过滤: test_lazy_injection_emits_events_and_survives_resume_shape
    过滤: test_seed_lazy_injected_from_events_resumes_dedup
    层级: 集成
  假设 逃逸路径端到端不触发：会话 cwd 为 tempdir 子目录、escape 目标与 AGENTS.md 位于 tempdir 根（cwd 之上）且 read 参数含 a/.././../outside.rs；注入产事件且跳过上浮：read 回合命中正常目录与超帽目录各一；resume 重建 dedup 集：会话曾注入 mod/AGENTS.md 且以其事件流 seed 新 loop
  当 逃逸路径端到端不触发：read 成功执行并驱动下一回合；注入产事件且跳过上浮：下一回合注入执行；resume 重建 dedup 集：恢复会话再次 read mod/ 并驱动下一回合
  那么 以下各条同时成立：
    - 逃逸路径端到端不触发：零触发零注入（canonicalize 后 starts_with 门拒绝），cwd 之上文件 从未被读取
    - 注入产事件且跳过上浮：恰一条 LazyInstructionInjected 事件（content 与 store 内 reminder 逐字节相同）+ 恰一条 LazyInstructionSkipped 事件（超帽文件）， read 回合自身零注入事件
    - resume 重建 dedup 集：零新注入（seed 集命中，无重复 reminder）

### Rule: summary-role — 摘要角色与引导语

场景: 摘要落在 user 消息位 等 5 项见证
  标签: critical
  测试:
    过滤: test_compact_summary_is_user_role
    过滤: test_compact_summary_leading_sentence
    过滤: test_file_state_stays_system_role
    过滤: test_keep_region_after_summary_old_to_new
    过滤: test_session_memory_path_same_shape
    层级: 单元
  假设 file state 维持 system 位：送入压缩的会话含非空 file_state；session-memory 路径同形态：磁盘摘要满足最低保真门
  当 摘要落在 user 消息位：驱动一次全量压缩；引导语形态：检查摘要消息正文；file state 维持 system 位：重建完成；保留区排位为摘要之后旧到新：检查重建输出顺序；session-memory 路径同形态：session-memory 策略产出
  那么 以下各条同时成立：
    - 摘要落在 user 消息位：重建消息含 user 角色摘要（无 system 位摘要消息），摘要 user 消息 早于保留区全部消息；当 file_state 非空时唯一 system 消息是 file state、 且位于该 user 摘要之前
    - 引导语形态：标记行 `[compacted session summary]` 之后紧跟 CC 原文引导语「This session is being continued from a previous conversation」、摘要正文随后
    - file state 维持 system 位：`[file state]` 消息仍为 system 角色且位于重建输出首条（leading 区）、 内容形态不变——rebuild 输出形如 [system: [file state], user: 摘要, verbatim 保留区…]；agent 请求组装在 index 0 前置 frozen prompt 后， file state 与 frozen prompt 同属 leading system 连续段、全部进入 anthropic system blocks。禁止落位到 user 摘要或保留区之后的中部位（Messages API 合法消息角色仅 user/assistant，中部 system 原样透传必 400）
    - 保留区排位为摘要之后旧到新：首个 user 角色消息为摘要（索引 = leading system 数），其后保留区按 旧→新排列直至存储末尾（装填方向新→旧仅是预算紧缩时丢弃远端， 不改变最终序）——D8 图画法以本排位为准
    - session-memory 路径同形态：摘要消息同样 role=user 含同一引导语（两策略形态一致）

### Rule: verbatim-keep — 近期消息逐字保留

场景: 预算内近期消息逐字保留 等 4 项见证
  标签: critical
  测试:
    过滤: test_recent_messages_kept_verbatim_within_budget
    过滤: test_keep_budget_fills_new_to_old
    过滤: test_tool_messages_excluded_from_keep
    过滤: test_keep_tokens_named_constant_structural
    层级: 单元
  假设 预算内近期消息逐字保留：末尾三条 user/assistant 纯文本消息合计在保留预算内；预算耗尽从新到旧截断：近期消息总量超保留预算；工具消息不进保留区：末尾存在 tool 调用与 tool 结果消息；保留帽为命名常量：shadow-core 生产段源码
  当 预算内近期消息逐字保留：压缩重建；预算耗尽从新到旧截断：重建选取；工具消息不进保留区：重建选取；保留帽为命名常量：扫描保留预算数值来源
  那么 以下各条同时成立：
    - 预算内近期消息逐字保留：三条消息逐字节出现且顺序旧→新、全部位于摘要 user 消息之后
    - 预算耗尽从新到旧截断：最新消息优先完整保留、次新按 truncate_tokens 截断、更旧的 不保留（从新到旧装填）
    - 工具消息不进保留区：保留区无任何 role=tool 消息与 assistant 工具调用载荷
    - 保留帽为命名常量：COMPACT_KEEP_TOKENS 经命名常量单点定义、无生产字面量

### Rule: prefix-survival — 前缀存活与预算

场景: 压缩后 system 前缀原样存活 等 6 项见证
  标签: critical
  测试:
    过滤: test_prefix_survives_compaction_unchanged
    过滤: test_compact_base_within_budget_cap
    过滤: test_unsent_tail_restore_after_reassembly
    过滤: test_corrupt_disk_summary_falls_back_to_full
    过滤: test_lazy_reminders_not_in_keep_region
    过滤: test_user_text_mentioning_tag_kept
    层级: 集成
  假设 压缩后 system 前缀原样存活：会话已装配 158 七层前缀并完成一次压缩；unsent 尾巴恢复语义不变：压缩回合存在未发送的当前用户消息；磁盘摘要腐损拒绝采用并降级全量：session_summary_path 指向的文件内容为非法 UTF-8 腐损字节；lazy 注入消息不占保留预算：压缩前尾部存在 172 的 system-reminder 注入消息；含标签字面的用户正文照常保留：用户消息正文含有 `<system-reminder>` 字面子串但不匹配注入包装形态
  当 压缩后 system 前缀原样存活：驱动压缩后下一请求；压缩后基座不超上限：摘要帽与保留帽同时打满的重建；unsent 尾巴恢复语义不变：重建完成；磁盘摘要腐损拒绝采用并降级全量：压缩执行；lazy 注入消息不占保留预算：重建选取；含标签字面的用户正文照常保留：重建选取
  那么 以下各条同时成立：
    - 压缩后 system 前缀原样存活：请求 system 字段与压缩前逐字节相同（层内容零丢失、无双重注入）
    - 压缩后基座不超上限：三者合计 token 不超 COMPACT_BASE_MAX_TOKENS 且断言在位 （叠加不逼近阈值窗口）
    - unsent 尾巴恢复语义不变：unsent 尾巴仍为存储末尾且语义与 104 一致（live prompt 保留）
    - 磁盘摘要腐损拒绝采用并降级全量：session-memory 策略拒绝采用、全量策略产出且重建成功（腐损磁盘 摘要不中断压缩、不进上下文）
    - lazy 注入消息不占保留预算：保留区不含该消息（预算全部留给真实对话）
    - 含标签字面的用户正文照常保留：该消息逐字进入保留区（字面子串不触发排除，防误杀）

场景: 多轮压缩旧摘要不回流保留区 等 5 项见证
  测试:
    过滤: test_previous_summary_excluded_from_keep_region
    过滤: test_auto_compaction_base_over_budget_emits_error_event
    过滤: test_file_state_from_events_caps_read_paths
    过滤: test_partial_summary_request_filters_ineligible
    过滤: test_session_memory_gate_token_and_segments
    层级: 单元
  假设 多轮压缩旧摘要不回流保留区：store 内已含上一轮 `[compacted session summary]` user 消息且其落在 预算窗口内；基座断言失败可观测：file_state 文本足以把重建基座推过 COMPACT_BASE_MAX_TOKENS 且 auto 触发成立；file state 路径数上限：会话事件累计 spilled 读超过 FILE_STATE_MAX_PATHS 条不同路径
  当 多轮压缩旧摘要不回流保留区：二次压缩重建选取；基座断言失败可观测：compact_for_turn 收到 BaseOverBudget；file state 路径数上限：file_state_from_events 产出；partial 摘要请求过滤不合格消息：片段压缩视图中含工具消息、系统记录与旧 marker 时发起摘要请求；保真门按 token 与消息分段计数：磁盘摘要仅 5 行标题（token 量低于门）时走 session-memory 策略
  那么 以下各条同时成立：
    - 多轮压缩旧摘要不回流保留区：该消息不进保留区也不消耗预算（新摘要覆盖旧摘要，零自我复制）
    - 基座断言失败可观测：回合事件流出现 EventKind::Error kind="compaction_failed" 且存储保持 压缩前形态、回合本身不中断
    - file state 路径数上限：read 列表恰好截取前 FILE_STATE_MAX_PATHS 条（排序序）且文档标注该帽 （无上限的路径列表会把基座总帽断言推入永久失败）
    - partial 摘要请求过滤不合格消息：请求视图仅含过 keep_eligible 的合格消息（与 full 路径同一单源）
    - 保真门按 token 与消息分段计数：保真门拒绝、回退全量策略（行数不再冒充消息数）

### Rule: store — 会话任务库

场景: 会话伴生文件落盘形状 等 5 项见证
  标签: critical
  测试:
    过滤: test_task_store_session_file_shape
    过滤: test_task_tools_require_session_identity
    过滤: test_task_store_resume_restores
    过滤: test_task_store_carries_over_continuation_forks
    过滤: test_task_store_not_carried_over_clear
    层级: 单元
  假设 会话伴生文件落盘形状：ToolContext 携带 session_id="s1" 且以临时目录为 cwd；未接线会话身份分类错误零写盘：ToolContext 无 session_id；resume 同会话恢复清单：s1 的库文件含三态任务各一；延续型 fork 迁移任务库：旧会话库含未完成任务且发生延续型换代（/compact、pivot、/rewind、 /resume 四点共用 carry_over 单源）；/clear 换代不迁移清单：旧会话库含未完成任务且用户执行 /clear（fork 换代）
  当 会话伴生文件落盘形状：TaskCreate 提交 subject="ship it"；未接线会话身份分类错误零写盘：TaskCreate 执行；resume 同会话恢复清单：以同 session_id 新建 TaskStore 读取；延续型 fork 迁移任务库：换代完成；/clear 换代不迁移清单：换代完成
  那么 以下各条同时成立：
    - 会话伴生文件落盘形状：`.shadow/sessions/s1.todo.json` 落盘 `{"next_id":2,"tasks":[{"id":"1","subject":"ship it","status":"pending"}]}` 且无 .tmp 残留
    - 未接线会话身份分类错误零写盘：返回分类错误且 `.shadow/sessions/` 零新增文件
    - resume 同会话恢复清单：清单逐字段恢复（id/subject/status/active_form）
    - 延续型 fork 迁移任务库：新会话 id 下清单逐字段在场、旧 id 文件按清扫纪律处置
    - /clear 换代不迁移清单：新会话任务库为空（清屏语义，旧文件由 30 天清扫回收）

### Rule: tools — 四工具语义

场景: TaskCreate 恒 pending 并返回 id 等 6 项见证
  标签: critical
  测试:
    过滤: test_task_create_pending_with_id
    过滤: test_task_update_fields_and_status
    过滤: test_task_update_deleted_removes
    过滤: test_task_update_unknown_id_error
    过滤: test_task_list_renders_id_status_subject
    过滤: test_task_get_full_details
    层级: 单元
  假设 TaskUpdate 局部改字段与状态：库含任务 #1（pending）；TaskUpdate deleted 移除条目且 id 不复用：库含任务 #1 与 #2；TaskList 汇总行渲染：库含三态任务各一；TaskGet 返回含 description 全量：库含任务 #1 带 description
  当 TaskCreate 恒 pending 并返回 id：TaskCreate 提交 subject 与 description；TaskUpdate 局部改字段与状态：TaskUpdate 提交 task_id=1、active_form 与 status=in_progress；TaskUpdate deleted 移除条目且 id 不复用：TaskUpdate 提交 task_id=1、status=deleted 后再 TaskCreate；TaskUpdate 未知 id 分类错误：TaskUpdate 提交不存在的 task_id；TaskList 汇总行渲染：TaskList 执行；TaskGet 返回含 description 全量：TaskGet 提交 task_id=1
  那么 以下各条同时成立：
    - TaskCreate 恒 pending 并返回 id：返回分配 id、库内条目 status=pending、active_form 缺省不落字段
    - TaskUpdate 局部改字段与状态：仅 active_form 与 status 变化，subject/description 保持
    - TaskUpdate deleted 移除条目且 id 不复用：库内为 #2 与新任务、新任务 id 为 "3"（next_id 水位不回退）
    - TaskUpdate 未知 id 分类错误：返回分类错误点名该 id 且盘上零写入
    - TaskList 汇总行渲染：输出三行 `#<id> [<status>] <subject>` 按 id 升序（completed 也在列）
    - TaskGet 返回含 description 全量：输出含 subject/description/status/active_form 全字段

场景: 不强制单进行中互斥 等 6 项见证
  测试:
    过滤: test_task_update_allows_parallel_in_progress
    过滤: test_task_tools_main_agent_only
    过滤: test_task_store_rejects_invalid_session_identity
    过滤: test_task_store_default_starts_at_one
    过滤: test_task_update_deleted_reports_ignored_fields
    过滤: test_task_update_active_form_clears_on_null
    层级: 单元
  假设 不强制单进行中互斥：库含 #1、#2 均 pending；子代理工具面不见任务工具：子代理按 allowed/disallowed 规则自父注册表派生工具面；[2026-09-25 评审修订] 身份 id 字符集校验零写盘：ToolContext 携带含路径穿越字符的 session id；[2026-09-25 评审修订] deleted 臂点名被忽略字段：库含任务 #1；[2026-09-25 评审修订] active_form 显式 null 清除：库含任务 #1 带 active_form
  当 不强制单进行中互斥：先后置 #1、#2 为 in_progress；子代理工具面不见任务工具：枚举子代理可见工具与父会话可见工具；[2026-09-25 评审修订] 身份 id 字符集校验零写盘：TaskCreate 执行；[2026-09-25 评审修订] 默认构造从 1 起步：TaskStoreFile::default() 构造；[2026-09-25 评审修订] deleted 臂点名被忽略字段：TaskUpdate 同发 status=deleted 与 subject；[2026-09-25 评审修订] active_form 显式 null 清除：TaskUpdate 提交 active_form=null（缺省不触）
  那么 以下各条同时成立：
    - 不强制单进行中互斥：两条均保持 in_progress（无自动降级，软纪律）
    - 子代理工具面不见任务工具：四任务工具在子代理面全部缺席、在父会话面照常在场（main_agent_only=true）
    - [2026-09-25 评审修订] 身份 id 字符集校验零写盘：返回分类错误且 sessions 根内外零新增文件
    - [2026-09-25 评审修订] 默认构造从 1 起步：next_id 为 1（手写 Default，禁派生零值起步）
    - [2026-09-25 评审修订] deleted 臂点名被忽略字段：条目删除且回包含「ignored fields: subject」
    - [2026-09-25 评审修订] active_form 显式 null 清除：active_form 清空

场景: [2026-09-25 评审修订] 零字段更新不重写库 等 3 项见证
  测试:
    过滤: test_task_update_noop_skips_write
    过滤: test_task_update_same_values_is_noop
    过滤: test_task_create_rides_approval_orchestration
    层级: 单元
  假设 [2026-09-25 评审修订] 零字段更新不重写库：库含任务 #1；[2026-09-25 第三战役清偿] 同值更新与清除已空值均为 no-op：库含任务 #1（subject/description/status 为既有值、无 active_form）；[2026-09-25 评审修订] 任务工具过审批编排不问路径门：ApprovalPolicy=Ask 且规则文件为空、身份已接线
  当 [2026-09-25 评审修订] 零字段更新不重写库：TaskUpdate 仅提交 task_id；[2026-09-25 第三战役清偿] 同值更新与清除已空值均为 no-op：TaskUpdate 重提交同值字段，再对无 active_form 的任务提交 null 清除；[2026-09-25 评审修订] 任务工具过审批编排不问路径门：TaskCreate 执行
  那么 以下各条同时成立：
    - [2026-09-25 评审修订] 零字段更新不重写库：回包 unchanged 且库文件字节不变（mtime 判据不被动）
    - [2026-09-25 第三战役清偿] 同值更新与清除已空值均为 no-op：两次均回包 unchanged、库文件字节与 mtime 不变（同值重提交不刷新保留清扫判据）
    - [2026-09-25 评审修订] 任务工具过审批编排不问路径门：照常创建零审批滞留（走 006 管道、不经路径字符串门）

### Rule: autoclear — 自动清库

场景: 全完成驻留满 5 秒清库、未满保留 等 3 项见证
  标签: critical
  测试:
    过滤: test_all_completed_sweep_after_dwell
    过滤: test_open_tasks_survive_session_close
    过滤: test_completed_tasks_cleared_on_session_close
    层级: 单元
  假设 全完成驻留满 5 秒清库、未满保留：库内全部任务 completed；未完成任务会话关闭保留：库含 pending 任务；全完成会话关闭清库：库内全部 completed 且驻留已满
  当 全完成驻留满 5 秒清库、未满保留：驻留不足 5 秒时执行回合末 sweep，随后驻留满 5 秒再执行；未完成任务会话关闭保留：会话关闭臂执行；全完成会话关闭清库：会话关闭臂执行
  那么 以下各条同时成立：
    - 全完成驻留满 5 秒清库、未满保留：第一次文件保持原内容、第二次清空为空库（tasks=[] 且 next_id 保持水位）
    - 未完成任务会话关闭保留：文件保留（resume 可恢复）
    - 全完成会话关闭清库：文件清空

### Rule: events — TodoUpdated 事件

场景: 成功任务调用发全量快照事件 等 2 项见证
  标签: critical
  测试:
    过滤: test_task_call_emits_todo_updated
    过滤: test_failed_task_call_emits_nothing
    层级: 集成
  假设 一个空的会话任务库；一次成功的 TaskCreate 或 TaskUpdate；一次指向未知 id 的 TaskUpdate
  当 成功任务调用发全量快照事件：TaskCreate 或 TaskUpdate 成功；失败任务调用零事件：TaskUpdate 因未知 id 失败
  那么 以下各条同时成立：
    - 成功任务调用发全量快照事件：回合流含恰一条 TodoUpdated、tasks 为全量快照、turn_id 为当前回合、 仅含 id/subject/status/active_form 字段，且事件不入审计投影（is_audit_event 为假）
    - 失败任务调用零事件：回合流不含 TodoUpdated

### Rule: retention — 归档与清扫

场景: 项目级旧文件归档退役零迁移读 等 3 项见证
  测试:
    过滤: test_legacy_todo_json_archived_no_migration
    过滤: test_retention_sweep_scopes_todo_files
    过滤: test_retention_sweep_skips_session
    层级: 单元
  假设 项目级旧文件归档退役零迁移读：cwd 存在旧 `.shadow/todo.json`（任意内容）；30 天清扫只删过期伴生文件：`.shadow/sessions/` 含 31 天前的 `<id>.todo.json`、31 天前的 `<id>.jsonl`、1 天前的 `<id2>.todo.json`；[2026-09-25 第三战役清偿] 清扫跳过指定会话自身伴生文件：`.shadow/sessions/` 含 31 天前的 `<live>.todo.json` 与 31 天前的 `<old>.todo.json`
  当 项目级旧文件归档退役零迁移读：四工具任一执行；30 天清扫只删过期伴生文件：清扫执行；[2026-09-25 第三战役清偿] 清扫跳过指定会话自身伴生文件：清扫执行并携带 skip=<live>
  那么 以下各条同时成立：
    - 项目级旧文件归档退役零迁移读：旧文件不被读取不迁移（归档属部署步骤非运行时路径），任务库从会话文件独立起步
    - 30 天清扫只删过期伴生文件：仅过期的 todo 伴生文件被删除，会话正文与新伴生文件零触碰
    - [2026-09-25 第三战役清偿] 清扫跳过指定会话自身伴生文件：`<old>.todo.json` 被删除、`<live>.todo.json` 保留（常驻 serve 的每时 janitor 不删自身活库）

### Rule: reminder — 请求头尾注提醒

场景: 十轮未触达触发提醒 等 6 项见证
  标签: critical
  测试:
    过滤: test_reminder_after_ten_idle_rounds
    过滤: test_reminder_interval_floor_suppresses
    过滤: test_todo_touch_resets_counter
    过滤: test_reminder_disabled_by_config
    过滤: test_all_completed_no_reminder
    过滤: test_reminder_prefix_unchanged_and_single_per_window
    层级: 集成
  假设 十轮未触达触发提醒：会话任务库非空且最后一次成功任务动作后已过 10 个无任务动作的 provider 请求轮（轮 = 一次请求组装，一条用户输入可含多轮）；间隔下限抑制重复提醒：提醒刚在 5 轮前发生过；触达后计数归零抑制提醒：提醒已临近触发；配置开关关闭零提醒：`todo.reminder_enabled=false` 且库非空多轮未触达；全完成或空库零提醒：库为空或全部 completed 且多轮未触达
  当 十轮未触达触发提醒：驱动下一请求轮；间隔下限抑制重复提醒：触达窗口再次越过阈值；触达后计数归零抑制提醒：模型执行成功的 TaskCreate/TaskUpdate 后驱动后续轮；配置开关关闭零提醒：驱动多轮；全完成或空库零提醒：驱动多轮
  那么 以下各条同时成立：
    - 十轮未触达触发提醒：该请求的消息尾部含 system-reminder 包裹的提醒消息且含当前列表渲染（每条 `#<id> [<status>] <subject>`，与 TaskList 行同源）
    - 间隔下限抑制重复提醒：距上次提醒不足 10 轮内无新提醒（间隔下限由同一窗口蕴含）
    - 触达后计数归零抑制提醒：后续 10 轮内无提醒消息（触达归零）
    - 配置开关关闭零提醒：无任何提醒消息（其余工具面不受影响）
    - 全完成或空库零提醒：无任何提醒消息（提醒只服务未完任务）
    - 提醒前缀零破坏：system 指纹与既有对话前缀字节一致（仅尾部追加）

场景: 长回合内按窗口触发 等 5 项见证
  标签: critical
  测试:
    过滤: test_reminder_fires_mid_turn_before_the_next_request
    过滤: test_reminder_window_repeats_inside_one_turn
    过滤: test_at_most_one_reminder_per_window
    过滤: test_reminder_emits_event_for_resume_replay
    过滤: test_failed_task_call_does_not_touch_counter
    层级: 集成
  假设 单回合长任务内触发：一条用户输入驱动超过 10 个 provider 请求轮且库内有未完任务；窗口重置后可再次触发：首次提醒发出后模型不触达并继续驱动 10 轮；每窗口至多一条：同一窗口内条件持续满足；失败任务调用不重置：某轮 TaskUpdate 指向不存在 id 而其余工具成功；事件可回放：提醒触发
  当 单回合长任务内触发：在一次 run_turn 内驱动到第 11 个请求轮；窗口重置后可再次触发：继续驱动到第 20 个请求轮；每窗口至多一条：单窗口内连续满足条件；失败任务调用不重置：驱动后续轮越过阈值；事件可回放：提醒触发
  那么 以下各条同时成立：
    - 单回合长任务内触发：回合流在终局 assistant 文本之前含恰一条 TodoReminderInjected，提醒消息先于该请求发出（长回合不再静默）
    - 窗口重置后可再次触发：同一回合内恰两条提醒，两条之间至少 10 轮（不堆叠、不吞并）
    - 每窗口至多一条：每 10 轮窗口恰追加一条提醒消息
    - 失败任务调用不重置：提醒照常按轮窗口触发（逐对判定，任何他工具的成功不洗白失败的任务调用）
    - 事件可回放：回合流含 TodoReminderInjected 事件、携带被推送消息的逐字字节、turn_id 为当前回合

场景: 提醒边界保持纯读 等 5 项见证
  测试:
    过滤: test_reminder_boundary_read_never_writes
    过滤: test_reminder_boundary_is_pure_read_structural
    过滤: test_reminder_evaluated_at_request_head_structural
    过滤: test_dwell_clear_emits_empty_snapshot
    过滤: test_reminder_threshold_named_constant_structural
    层级: 单元
  假设 腐损任务库边界读不覆盖：会话伴生库文件为腐损 JSON；纯读结构守卫：turn 源码中提醒边界函数体；请求头结构守卫：turn 源码中 `run_turn` 与 `drive_turn` 函数体；驻留清库发空快照事件：库内全部任务 completed 且驻留已满 5 秒；阈值命名常量结构守卫：shadow-core 生产段源码
  当 腐损任务库边界读不覆盖：提醒边界读取；纯读结构守卫：扫描其存储访问；请求头结构守卫：扫描提醒调用点所在函数体；驻留清库发空快照事件：回合末驱动执行清库；阈值命名常量结构守卫：扫描提醒轮阈值数值来源
  那么 以下各条同时成立：
    - 腐损任务库边界读不覆盖：库按空处理且文件字节零改动（未过权限门不落盘；驻留清改由 回合末与任务操作后驱动）
    - 纯读结构守卫：无 sweep 调用、仅纯读 load（驻留满亦不写，写臂全部位于 任务操作后/回合末/关停臂三位点）
    - 请求头结构守卫：`run_turn` 体内零提醒调用，`drive_turn` 体内每轮请求头调用提醒边界（长回合不再静默，且调用点不会被搬回回合头）
    - 驻留清库发空快照事件：回合流含恰一条空 tasks 的 TodoUpdated、文件清空（显示面随空快照收起）
    - 阈值命名常量结构守卫：TODO_REMINDER_AFTER_ROUNDS 经命名常量单点定义、无生产字面量（间隔下限由同窗口蕴含，第二计数器已退役）

场景: [2026-09-24 评审修订] 任务工具不经执行策略字符串门 等 1 项见证
  测试:
    过滤: test_task_create_subject_not_policy_gated
    层级: 单元
  假设 [2026-09-24 评审修订] 任务工具不经执行策略字符串门：执行策略配置 deny 前缀 "rm" 且会话身份已接线
  当 [2026-09-24 评审修订] 任务工具不经执行策略字符串门：TaskCreate 提交 subject 含 "; rm" 切段敏感词
  那么 以下各条同时成立：
    - [2026-09-24 评审修订] 任务工具不经执行策略字符串门：任务照常创建（subject 是自由文本非命令面，不触发 PermissionRequired）

### Rule: clear-command — /clear 全套语义

场景: core 清空后上下文归零且后续回合正常 等 3 项见证
  测试:
    过滤: test_clear_session_then_turn_runs_fresh
    过滤: test_clear_session_resets_conversation_state
    过滤: test_restore_messages_replaces_conversation_and_drops_anchor
    层级: 单元
  假设 core 清空后上下文归零且后续回合正常：AgentLoop 有在途对话；清空后 ctx 快照不锚在清空前的用量上：AgentLoop 带有上一回合遗留的 usage 锚点与在途对话；换脸装入新会话替换旧对话且清锚：活跃 loop 带有旧会话消息与遗留 usage 锚点
  当 core 清空后上下文归零且后续回合正常：clear_session 后 inject 并 run_turn；清空后 ctx 快照不锚在清空前的用量上：clear_session 复位；换脸装入新会话替换旧对话且清锚：restore_messages 装入另一会话的历史
  那么 以下各条同时成立：
    - core 清空后上下文归零且后续回合正常：provider 请求不含任何清空前内容，ctx 快照归零
    - 清空后 ctx 快照不锚在清空前的用量上：usage 锚点一并清除、ctx 快照归零、turn 计数重启
    - 换脸装入新会话替换旧对话且清锚：装入的历史替换旧对话而非追加、usage 锚点随被置换的对话清除、 ctx 快照按新会话自行计量

### Rule: post-compact-restore — 压缩后文件恢复

场景: 压缩后自动恢复最近读过的文件 等 6 项见证
  标签: critical
  测试:
    过滤: test_post_compact_restores_recent_files
    过滤: test_post_compact_restore_budget_caps
    过滤: test_post_compact_restore_skips_missing_files
    过滤: test_post_compact_restore_not_on_micro_round
    过滤: test_post_compact_restore_sanitized
    过滤: test_post_compact_restore_resolves_file_urls
    层级: 单元
  假设 压缩后自动恢复最近读过的文件：`FileState.read` 集合有 3 个现存文件；文件数帽与预算帽：`FileState.read` 集合有 6 个文件且其中一个内容超过 `POST_COMPACT_RESTORE_TOKENS_PER_FILE`；读取失败跳过不阻断：`FileState.read` 集合中一个文件已不存在（读取失败）；micro 轮不触发恢复：时间基微压缩轮完成；恢复内容过 sanitize 包裹：恢复文件内容含注入模式文本；`file://` 溢出路径解码后读取：`FileState.read` 集合为生产形状的 `file://` 百分号编码 URL（含空格路径）
  当 压缩后自动恢复最近读过的文件：全量压缩轮完成；文件数帽与预算帽：恢复执行；读取失败跳过不阻断：恢复执行；micro 轮不触发恢复：处理；恢复内容过 sanitize 包裹：注入重建上下文；`file://` 溢出路径解码后读取：恢复读取执行
  那么 以下各条同时成立：
    - 压缩后自动恢复最近读过的文件：重建消息尾部出现 3 条恢复消息且路径与顺序符合最近使用序；每条恢复消息头部为 `Contents of <path> (restored after compaction):` 形态
    - 文件数帽与预算帽：至多 `POST_COMPACT_RESTORE_MAX_FILES` 个文件注入、超帽文件截断、 `POST_COMPACT_RESTORE_TOKEN_BUDGET` 预算外文件跳过
    - 读取失败跳过不阻断：该文件跳过、其余文件照常注入、压缩轮正常完成
    - micro 轮不触发恢复：无恢复消息注入
    - 恢复内容过 sanitize 包裹：内容经 shadow-sanitize 数据边界包裹后进入消息
    - `file://` 溢出路径解码后读取：URL 解码回真实文件并成功读回正文（解码与 `file_url` 编码互逆）

场景: manual /compact 同权恢复 等 2 项见证
  测试:
    过滤: test_manual_compact_restores_recent_files
    过滤: test_post_compact_restore_counts_toward_threshold
    层级: 单元
  假设 manual /compact 同权恢复：`FileState.read` 集合有一个现存文件；恢复消息计入 auto 阈值判定：恢复注入了若干文件（不占 `SUMMARY_CAP_TOKENS`、独立计费）
  当 manual /compact 同权恢复：手动 `/compact` 轮完成；恢复消息计入 auto 阈值判定：下回合 auto 阈值判定
  那么 以下各条同时成立：
    - manual /compact 同权恢复：重建消息尾部出现恢复消息（与 auto 轮同一 `restore_messages` 应用）
    - 恢复消息计入 auto 阈值判定：used_tokens 含恢复消息估算值

### Rule: read-image-branch — read 图片分支与门控

场景: 多模态模型下 read 图片返回图片块与 meta 行 等 6 项见证
  标签: critical
  测试:
    过滤: test_read_image_returns_image_part
    过滤: test_read_image_oversize_resizes_with_meta
    过滤: test_read_image_over_byte_cap_downgrades
    过滤: test_read_image_jpeg_source_reports_jpeg_media_type
    过滤: test_read_image_preflight_byte_cap
    过滤: test_read_image_rejected_on_text_only_model
    层级: 单元
  假设 多模态模型下 read 图片返回图片块与 meta 行：多模态模型（能力位含 Image）会话中存在 png 文件；read 图片尺寸超帽等比缩放并附 meta 行：存在 3000x2000 的 png（原始字节不超 3.75MB）；read 图片字节超帽 JPEG 逐级降质：存在字节超 3.75MB 的 1500x1500 png；JPEG 源未降质时 media_type 与字节格式一致：存在小于 3.75MB 的 jpg 文件（走源格式重编码路径）；图片读取入口前置读取帽：存在原始字节超 64MiB 读取帽的图片扩展名文件；非多模态模型读图显式报错：deepseek 线会话（能力位仅 Text）
  当 多模态模型下 read 图片返回图片块与 meta 行：read 该 png；read 图片尺寸超帽等比缩放并附 meta 行：read 该 png；read 图片字节超帽 JPEG 逐级降质：read 该 png；JPEG 源未降质时 media_type 与字节格式一致：read 该 jpg；图片读取入口前置读取帽：read 该文件；非多模态模型读图显式报错：read 一个 png
  那么 以下各条同时成立：
    - 多模态模型下 read 图片返回图片块与 meta 行：工具输出含 image content part（base64 与 media_type）与 meta 文本行；provider 请求中该 tool 结果消息携带 image content part 与 meta 文本；图片 tool 消息经完整回合后消息面 meta 行非空（模型可见来源与尺寸）；meta 行为受信清洗后文本（2026-09-27 TL-10 修订：不可见字符/尖括号 已在构造点中和，无 `<external-data>` 包裹）
    - read 图片尺寸超帽等比缩放并附 meta 行：输出图片 part 尺寸不超 2000x2000；meta 行携带 original 与 displayed 两组尺寸；工具调用不报错
    - read 图片字节超帽 JPEG 逐级降质：输出 part 为 JPEG 重编码且输出字节不超 3.75MB；降质后仍不超帽时不报错
    - JPEG 源未降质时 media_type 与字节格式一致：输出 part 的 media_type 为 image/jpeg（quality_note 空 ≠ png）；wire 声明与 base64 解码后的实际字节格式一致
    - 图片读取入口前置读取帽：元数据层先拒（错误面显式），零整读进内存；超线帽但未超读取帽的文件仍走降质阶梯（阶梯不失活）
    - 非多模态模型读图显式报错：工具输出 is_error 为 true 且消息含「不支持图片输入」字样；消息历史零图片 part 进入

场景: 非图片二进制文件 read 应答字节计数事实 等 2 项见证
  测试:
    过滤: test_read_binary_non_image_answers_byte_count_fact
    过滤: test_read_image_extension_mime_mismatch_rejected
    层级: 单元
  假设 非图片二进制文件 read 应答字节计数事实：存在非图片二进制文件（如 .so）；扩展名与 magic bytes 不一致被拒：存在扩展名为 .png 但内容为纯文本的文件
  当 非图片二进制文件 read 应答字节计数事实：read 该文件；扩展名与 magic bytes 不一致被拒：read 该文件
  那么 以下各条同时成立：
    - 非图片二进制文件 read 应答字节计数事实：应答为字节计数事实（含 "not valid UTF-8 text"）且零原始字节进入回复
    - 扩展名与 magic bytes 不一致被拒：工具输出 is_error 为 true 且消息含「不是有效图片」字样

### Rule: wire-and-capability — 协议 wire、迁移与审计

场景: capability 单源门控不读厂商名 等 4 项见证
  测试:
    过滤: test_gate_reads_modalities_not_vendor
    过滤: test_audit_and_event_frames_image_bytes_absent
    过滤: test_uploaded_images_persist_and_resume_replays_parts
    层级: 单元
  假设 审计面图片脱敏三面 base64 零出现：一轮含图片 tool result 的会话；WS 事件帧对图片 reference 投影摘要零 base64：ToolResult 事件的 reference 为 Image 形态；上传图片持久化且 resume 后原样重放：vision 会话经 submit_prompt_with_images 提交文本加一张 png
  当 capability 单源门控不读厂商名：适配器声明含 Image 时 read 图片分支放行、声明仅 Text 时报错；审计面图片脱敏三面 base64 零出现：产出审计记录、事件帧、TUI 时间线文本三面；WS 事件帧对图片 reference 投影摘要零 base64：ServerFrame 序列化该事件；上传图片持久化且 resume 后原样重放：回合落盘后 resume 该会话并推进回合
  那么 以下各条同时成立：
    - capability 单源门控不读厂商名：门控判定路径只读 input_modalities 字段，无厂商名分支
    - 审计面图片脱敏三面 base64 零出现：三面输出均不含任何 base64 图片字节片段（审计红线）；审计记录图片仅以 {media_type, byte_len} 表达；断言遍历含图片回合的全部事件（非空集合，防 last_events 空真）
    - WS 事件帧对图片 reference 投影摘要零 base64：帧内 reference.data 为摘要行（display_text 单源）而非 base64；帧序列化产物零 base64 图片字节
    - 上传图片持久化且 resume 后原样重放：UserPrompt 事件携带 additive images 字段（media_type 与 base64 原样）；resume 重建的 user 消息为 parts 面且图片字节与提交时一致

### Rule: regression — 估算面与全局回归

场景: ctx 快照按 usage 锚定加尾部估算 等 6 项见证
  标签: critical
  测试:
    过滤: test_ctx_snapshot_anchored_on_provider_usage
    过滤: test_ctx_estimate_counts_image_bytes
    过滤: test_read_image_dimensions_survive_protocol_roundtrip
    过滤: test_image_dimensions_roundtrip_resume
    过滤: test_usage_anchor_covers_assistant_reply
    过滤: test_auto_compact_trigger_uses_anchored_total
    层级: 单元
  假设 ctx 快照按 usage 锚定加尾部估算：一个已发送多回合的会话（provider 已回报 usage）与新注入的未发送消息；图片按分辨率公式计价：一条消息携带携带尺寸的图片 part（w×h 已知）；图片尺寸经协议走全程：多模态会话 read 一张已知尺寸的 png；resume 后图片尺寸原样重放：含尺寸的图片 tool result 已落会话 JSONL（version 8）；锚界前移零双计 completion：一个 usage 回报后 assistant 回复恰好入史；压缩触发与 ctx 快照同源锚定总量：会话锚定 provider 实报（远低于全量文本重估值）
  当 ctx 快照按 usage 锚定加尾部估算：发布 ctx 快照；图片按分辨率公式计价：估算该消息 token；图片尺寸经协议走全程：工具结果经 finish_outcome 进协议 reference 并回填消息历史；resume 后图片尺寸原样重放：resume 该会话并重建消息；锚界前移零双计 completion：发布 ctx 快照；压缩触发与 ctx 快照同源锚定总量：锚定总量越过 auto-compact 阈值
  那么 以下各条同时成立：
    - ctx 快照按 usage 锚定加尾部估算：锚 = 最近 provider 回报的 hit+miss+completion（图片含在实报内）；尾部 = 锚后未发送增量的文本粗估加图片公式计价；读图回合的 ctx% 与 provider 实报同量级（base64 字符计费零出现）；compaction 重建后锚已废（快照回落全量粗估直至下次 usage 回报）
    - 图片按分辨率公式计价：图片计 (w×h)/750（CC vision 官方公式）；无尺寸图片回落保守常数 2000；keep_region 与触发估算同口径（同一公式）
    - 图片尺寸经协议走全程：协议 ToolResultRef::Image 携带与解码产物一致的 width/height；历史回填的消息图片 part 尺寸与协议一致（分辨率公式真实生效）；provider 请求 JSON 零该二字段（adapter 面），JSONL 落盘含已知尺寸、 未知尺寸零新增字节（skip-None，旧形态逐字节不变）
    - resume 后图片尺寸原样重放：重建的图片 part 尺寸与落盘时一致（缺字段旧会话反序列化为 None）
    - 锚界前移零双计 completion：锚界把该 assistant 消息含入覆盖面（尾部零重复估算同一份回复）；失败与空响应路径不前移锚界
    - 压缩触发与 ctx 快照同源锚定总量：压缩触发读锚定总量（与 ctx 快照同一数字）；全量本地重估不再参与触发判定（旧双轨禁绝）

场景: gap-filler 插入重置锚界 等 4 项见证
  测试:
    过滤: test_alternation_repair_drops_usage_anchor
    过滤: test_image_result_excluded_from_aggregate_budget
    过滤: test_image_message_immutable_in_history
    过滤: test_image_after_text_overflow_survives
    层级: 单元
  假设 gap-filler 插入重置锚界：锚活跃时 ensure_role_alternation 在边界下插入 gap-filler；图片结果不计入回合聚合文本预算：单回合一个图片 tool 结果（base64 超过聚合文本上限）
  当 gap-filler 插入重置锚界：修复重建 store；图片结果不计入回合聚合文本预算：apply_aggregate_budget 结账该回合；历史内图片消息不可变：图片消息已入历史后再触发缩放类操作；文本击穿聚合帽后图片存活：同批先读若干大文本合计击穿 200K 聚合帽、再读一张图片
  那么 以下各条同时成立：
    - gap-filler 插入重置锚界：锚已重置（快照回落全量粗估，不再按旧锚界切片）
    - 图片结果不计入回合聚合文本预算：图片结果零计费、零 degrade（照常 ok=true 携带完整 base64）；其后同回合的文本结果不受该图挤占（图片与文本经济隔离）；纯文本结果仍受同一聚合上限约束（文本预算语义不变）
    - 历史内图片消息不可变：历史内字节零变化（005/044 不可变边界延续）
    - 文本击穿聚合帽后图片存活：图片 outcome 不被降级（像素保留、ok=true），其后的文本结果仍按 degrade 语义降级

### Rule: bounded-fanout — 有界扇出

场景: 默认并发 4 内全并行 等 5 项见证
  标签: critical
  测试:
    过滤: test_fanout_four_concurrent
    过滤: test_fanout_fifth_queues
    过滤: test_queue_time_counts_toward_timeout
    过滤: test_queued_child_keeps_full_run_budget
    过滤: test_concurrency_from_config
    层级: 单元
  假设 默认并发 4 内全并行：父单批发出 4 个 task 调用且子任务各耗时 ~200ms；第 5 路排队等待：5 个 task 调用且 SUBAGENT_LIMIT=4；排队限时独立运行预算不扣减：并发闸被占满且排队超过 admission 派生限时；排队后入场的子代理按完整运行预算完成：SUBAGENT_LIMIT=1 且前序子代理占用许可 800ms，排队子代理 turn_timeout=900ms、运行 500ms（排队+运行>预算>运行）；并发值可配置：shadow.toml 设 `subagent_concurrency = 2`
  当 默认并发 4 内全并行：编排器执行该批；第 5 路排队等待：执行；排队限时独立运行预算不扣减：新 spawn 入队等待；排队后入场的子代理按完整运行预算完成：排队子代理获得许可后运行；并发值可配置：3 个 task 调用
  那么 以下各条同时成立：
    - 默认并发 4 内全并行：总耗时接近单子耗时（并行成立）而非四倍串行
    - 第 5 路排队等待：第 5 个等待至有空位后启动且最终全部完成
    - 排队限时独立运行预算不扣减：委托快失败带 stop(ok:false) 记录且运行预算不被排队耗时扣减（208 语义回归）
    - 排队后入场的子代理按完整运行预算完成：它按完整 900ms 运行预算完成而非被扣减后中途超时（若钟面自委托起点起算则 100ms 即超时，测试转红）
    - 并发值可配置：第 3 个排队（信号量许可数=2 生效）

### Rule: order-backfill — 结果回填序

场景: 完成先后不扰动回填序 等 4 项见证
  标签: critical
  测试:
    过滤: test_backfill_follows_original_order
    过滤: test_event_log_follows_declaration_order
    过滤: test_parent_context_free_of_subagent_noise
    过滤: test_parent_cache_stable_under_fanout
    层级: 集成
  假设 完成先后不扰动回填序：批内 task_A（慢，后完成）在 task_B（快，先完成）之前声明；快慢完成次序反转仍按声明序落盘：批内 4 个 task 完成次序与声明次序相反；父上下文零子噪声：扇出期间子代理产生大量事件；父侧缓存命中率不受扇出扰动：稳态会话开启扇出回合
  当 完成先后不扰动回填序：全部完成后父对话组装；快慢完成次序反转仍按声明序落盘：检查父会话 JSONL 的 SubagentStop 顺序；父上下文零子噪声：父回合构建下一次 LLM 请求；父侧缓存命中率不受扇出扰动：扇出回合前后对比 prompt cache 命中
  那么 以下各条同时成立：
    - 完成先后不扰动回填序：A 的结果位于 B 之前（调用序=original_order）且工具结果 call_id 对应正确
    - 快慢完成次序反转仍按声明序落盘：各子事件流（按 origin 分组）内部时间线完整，父流 stop 顺序反映完成序且不影响回填序
    - 父上下文零子噪声：请求上下文仅含各子 1000-token 帽内最终结果，无任何子 delta/进度文本
    - 父侧缓存命中率不受扇出扰动：命中率维持 ≥99% 既有硬指标（前缀稳定第一法则）

### Rule: sibling-isolation — 兄弟隔离

场景: 单子失败兄弟继续 等 3 项见证
  测试:
    过滤: test_sibling_failure_isolated
    过滤: test_sibling_panic_isolated
    过滤: test_failed_child_error_text_scoped
    层级: 单元
  假设 单子失败兄弟继续：3 个并行子代理中第 2 个 provider 报错；单子 panic 不炸批：3 个并行子代理中 1 个 panic；单子失败文本进该子 Done 行且不污染兄弟：3 个并行子代理中 1 个失败且错误文本含独特标记
  当 单子失败兄弟继续：该子失败；单子 panic 不炸批：父回收；单子失败文本进该子 Done 行且不污染兄弟：父对话组装完成
  那么 以下各条同时成立：
    - 单子失败兄弟继续：第 1/3 个正常完成且父收到各自的成败结果
    - 单子 panic 不炸批：其余完成且 panic 子结果为 Failed 文本（187 隔离语义在并行下成立）
    - 单子失败文本进该子 Done 行且不污染兄弟：该标记只出现在失败子自己的 1000-token 结果里，兄弟结果与父其余上下文不含该标记

### Rule: cancel-propagation — 取消传播

场景: 父中断 abort 全部子任务 等 2 项见证
  测试:
    过滤: test_parent_interrupt_aborts_all_children
    过滤: test_interrupt_harvest_attribution_complete
    层级: 单元
  假设 父中断 abort 全部子任务：4 个子代理运行中父回合被中断；中断收割交错流归因完整：4 路扇出运行中被中断
  当 父中断 abort 全部子任务：取消传播；中断收割交错流归因完整：兜底收割已产出事件
  那么 以下各条同时成立：
    - 父中断 abort 全部子任务：4 个子任务全部终止且各产生 SubagentStop{ok:false}
    - 中断收割交错流归因完整：每路已产出事件 origin 归因完整且互不串线（187 归因在并行下验收）

### Rule: two-layer-gates — 两层闸协调

场景: 工具层闸仍独立生效 等 3 项见证
  测试:
    过滤: test_orchestrator_parallel_limit_unchanged
    过滤: test_task_no_longer_barriers_batch
    层级: 单元
  假设 工具层闸仍独立生效：批内混有 8 个并发安全工具调用（含 2 个 task）；task 不再阻塞同批后续调用：TaskTool 的 is_concurrency_safe 为 true 且批内 task 后跟一个并发安全工具调用；fanout 并行路径取代 026 串行断言：合约 026 的 fanout 排除已被本合约推翻
  当 工具层闸仍独立生效：编排器分段；task 不再阻塞同批后续调用：编排器分段执行；fanout 并行路径取代 026 串行断言：跑 test_fanout_four_concurrent 与 026 原 test_no_parallel_fanout 对照
  那么 以下各条同时成立：
    - 工具层闸仍独立生效：工具层 PARALLEL_LIMIT=8 语义不变且 task 不再构成 barrier
    - task 不再阻塞同批后续调用：后者在 task 仍 park 期间已完成（同段并行成立的直接观测；043 序对读工具仍成立：后置读不跨 barrier 见既有测试）
    - fanout 并行路径取代 026 串行断言：本合约 fanout 并行路径成立且 026 断言由本合约场景族取代

### Rule: question-schema — 载荷校验单源

场景: 工具收到非法入参返回 InvalidArguments
  测试:
    过滤: test_askuserquestion_invalid_arguments
    层级: 单元
  假设 注册表含 AskUserQuestion 工具
  当 以 5 问载荷调用工具 run
  那么 返回 ToolError::InvalidArguments 且 detail 指明越界字段

### Rule: result-format — 结果回填逐字对齐

场景: 单选作答回填文本逐字对齐 CC 等 5 项见证
  测试:
    过滤: test_result_text_answered_verbatim
    过滤: test_result_text_multiselect_join
    过滤: test_result_text_annotations
    过滤: test_result_text_declined_verbatim
    过滤: test_result_text_clarify_verbatim
    层级: 单元
  假设 单选作答回填文本逐字对齐 CC：CC 首句常数为 "User has answered your questions: "、尾句常数为 "You can now continue with the user's answers in mind."；annotations 追加进结果文本：注释段前缀常数为 " selected preview:" 与 " user notes: "；澄清文案为拒绝前缀加逐字反馈模板：未答题占位常数为 "(No answer provided)"
  当 单选作答回填文本逐字对齐 CC：gate 以单选答案解析；多选答案逗号联结：一问勾选三项后作答；annotations 追加进结果文本：作答携带选中项 preview，且该问答案为常规选项而 Other 框内留有残留文本；拒绝文案逐字对齐 CC 通用拒绝常数：gate 返回 Declined；澄清文案为拒绝前缀加逐字反馈模板：gate 返回 Clarify 且已答一问未答一问
  那么 以下各条同时成立：
    - 单选作答回填文本逐字对齐 CC：结果文本以首句常数开头、以尾句常数收尾、逐问呈现问与答的等值对
    - 多选答案逗号联结：该问答案为三个 label 按导航顺序以逗号加空格联结
    - annotations 追加进结果文本：对应问后追加 preview 注释段，残留文本以 notes 注释段附带
    - 拒绝文案逐字对齐 CC 通用拒绝常数：结果为 is_error=true 且文本逐字等于 CC messagesConstants.ts:7 的通用拒绝常数
    - 澄清文案为拒绝前缀加逐字反馈模板：文本为 CC 拒绝加反馈前缀常数接逐字反馈模板，未答题呈现该占位常数

### Rule: gate-park — park 机制与默认行为

场景: 未装配 gate 返回无交互面错误 等 6 项见证
  测试:
    过滤: test_gate_absent_errors
    过滤: test_gate_answer_resolves_park
    过滤: test_gate_dropped_park_declines
    过滤: test_question_gate_ignores_permission_modes
    过滤: test_question_park_exempt_from_exec_timeout
    过滤: test_gate_serializes_concurrent_asks
    层级: 单元
  假设 未装配 gate 返回无交互面错误：ToolContext 未调用 with_question；park 等待后作答解析并继续：gate 的 ask future 已 park；park 被丢弃视为 Declined：gate 的 ask future 已 park；权限模式不抑制提问：permission mode 处于 never 档；park 豁免 per-call exec timeout：exec timeout 配置为 50ms 且问题已 park；并发两问不并行弹窗：同回合出现两个 AskUserQuestion 调用
  当 未装配 gate 返回无交互面错误：运行 AskUserQuestion；park 等待后作答解析并继续：以 Answered 解析 park；park 被丢弃视为 Declined：回合取消丢弃 park 的 sender；权限模式不抑制提问：模型调用 AskUserQuestion；park 豁免 per-call exec timeout：等待远超该时限后作答；并发两问不并行弹窗：编排器调度执行
  那么 以下各条同时成立：
    - 未装配 gate 返回无交互面错误：返回 is_error=true 的无交互面错误文本
    - park 等待后作答解析并继续：工具返回该答案的作答回填文本
    - park 被丢弃视为 Declined：工具结果为 Declined 的拒绝常数文本
    - 权限模式不抑制提问：问题照常 park 弹出（never 的 would-ask deny 只作用于审批面）
    - park 豁免 per-call exec timeout：工具不报 TimedOut 且返回作答回填文本
    - 并发两问不并行弹窗：第二个调用在第一个解析完成后才开始（is_concurrency_safe=false 串行屏障）

场景: park 关联 call_id 为分发点直传的真实调用 id 等 2 项见证
  测试:
    过滤: test_park_call_id_matches_tool_call_dispatch
    过滤: test_ask_definition_carries_park_attributes
    层级: 单元
  假设 park 关联 call_id 为分发点直传的真实调用 id：同一模型消息携带两个 AskUserQuestion 调用
  当 park 关联 call_id 为分发点直传的真实调用 id：编排器依序执行两调用；工具定义承载 park 编排属性：读取注册表内 AskUserQuestion 的定义
  那么 以下各条同时成立：
    - park 关联 call_id 为分发点直传的真实调用 id：每次 park 的关联 id 恰为该次 ToolCall 的 call_id（不出现 fallback token、与事件总线状态无关）
    - 工具定义承载 park 编排属性：park 豁免超时与仅主代理可用的属性位存在且为真值

### Rule: wiring-persistence — 装配与留痕

场景: 工具描述逐字对齐 CC 裁剪版 等 3 项见证
  测试:
    过滤: test_tool_description_verbatim_cc
    过滤: test_registry_registers_askuserquestion
    过滤: test_subagent_restricted_excludes_askuserquestion
    层级: 单元
  假设 完整内建注册表；子代理受限工具面
  当 工具描述逐字对齐 CC 裁剪版：读取注册表内 AskUserQuestion 的 description；注册表按序注册 AskUserQuestion：展开 builtin_registry 的工具名序列；子代理受限面不含 AskUserQuestion：构造子代理受限工具面
  那么 以下各条同时成立：
    - 工具描述逐字对齐 CC 裁剪版：逐字等于 CC DESCRIPTION 与 ASK_USER_QUESTION_TOOL_PROMPT 裁剪版（去掉 plan mode 与 channels 条款）的拼接常数
    - 注册表按序注册 AskUserQuestion：AskUserQuestion 出现且位于任务工具族（TaskList）之后
    - 子代理受限面不含 AskUserQuestion：其工具名列表不含 AskUserQuestion

### Rule: alert-reaches-user — 破缓存告警到达用户

场景: 破缓存告警进事件流 等 6 项见证
  测试:
    过滤: test_cache_break_alert_emitted
    过滤: test_sustained_break_emits_per_turn
    过滤: test_break_folds_window_and_rate_tracks_reality
    过滤: test_restore_replays_fold_shape
    过滤: test_no_alert_on_small_drop
    过滤: test_post_compact_turn_no_stale_alert
    层级: 单元
  假设 破缓存告警进事件流：诊断窗口已有稳态回合且命中率高于阈值；破缓存单次告警且稳态窗折叠塌落：连续多个回合命中持续低于基线；破缓存折叠窗内命中率追踪真实缓存状态：稳态窗已有高命中回合且随后一回合触发破缓存；resume 重建窗重放折叠形状：会话文件逐字重放含破坏在内的全量历史；正常波动不告警：两回合命中跌幅小于 5 个百分点或绝对跌小于 2000 token；后压缩排除回合不重发陈旧告警：上一回合已发射破缓存告警且本会话已标记 post-compact
  当 破缓存告警进事件流：一回合命中跌幅超过 5 个百分点且绝对跌超过 2000 token；破缓存单次告警且稳态窗折叠塌落：破坏回合 usage 记录完成；破缓存折叠窗内命中率追踪真实缓存状态：record 检出破坏并折叠窗口后随缓存 re-warm；resume 重建窗重放折叠形状：resume 重建窗口并执行 fold_breaks；正常波动不告警：第二回合 usage 记录完成；后压缩排除回合不重发陈旧告警：后压缩重warm 回合 usage 记录完成
  那么 以下各条同时成立：
    - 破缓存告警进事件流：事件流出现 CacheBreakAlert 且 cause 为归因 label 字符串；该事件作为父事件持久化进会话 JSONL
    - 破缓存单次告警且稳态窗折叠塌落：恰好发射一条 CacheBreakAlert（先于窗口折叠捕获，归因基线保全）；稳态窗折叠到破缓存行起的尾段——footer 命中率塌落为破缓存后真实值；后续持续 miss 回合不再重复告警（塌落率承载实时信号）
    - 破缓存折叠窗内命中率追踪真实缓存状态：发布的稳态命中率塌落为破缓存后真实值并随 re-warm 逐轮回升
    - resume 重建窗重放折叠形状：恢复窗与实时会话折叠后形状一致（塌落率跨 resume 存续，已报告的破坏不再重发）
    - 正常波动不告警：事件流不出现 CacheBreakAlert
    - 后压缩排除回合不重发陈旧告警：该回合不发射 CacheBreakAlert；落窗记录仍置 is_post_compact

### Rule: effort-latch-attribution — 门闩生产接线

场景: effort 翻转归因 LatchFlipped 等 3 项见证
  测试:
    过滤: test_effort_flip_attributes_latch
    过滤: test_effort_reflip_changes_fingerprint
    过滤: test_clear_resets_effort_latch
    层级: 单元
  假设 effort 翻转归因 LatchFlipped：会话已记录稳态回合且门闩节为空；再次翻转指纹再变：effort 门闩已写入一值；/clear 清空 effort 门闩：effort 门闩已写入
  当 effort 翻转归因 LatchFlipped：set_effort 切换档位后下一回合 usage 记录；再次翻转指纹再变：set_effort 切换到第三档位；/clear 清空 effort 门闩：/clear 触发 reset_latches
  那么 以下各条同时成立：
    - effort 翻转归因 LatchFlipped：指纹 latches 节变化且破缓存归因为 latch flipped
    - 再次翻转指纹再变：指纹 latches 节再次变化（覆盖写而非首次锁定）
    - /clear 清空 effort 门闩：门闩表为空且指纹回到空集哈希

### Rule: resume-window-restore — resume 诊断精确重建

场景: resume 重建后底栏快照同步发布 等 3 项见证
  测试:
    过滤: test_restore_cache_diagnostics_publishes_hit_rate_snapshot
    过滤: test_restore_cache_diagnostics_reinstates_post_compact_pending
    过滤: test_restore_cache_diagnostics_pending_respects_model_switch
    层级: 单元
  假设 resume 重建后底栏快照同步发布：重放事件含带诊断字段的 TurnUsage 行；尾部未消费压缩重建 pending 排除：落盘事件尾部为 Compaction 事件且其后无 TurnUsage 行；换模型不消费重建的 pending：重建的 pending 以压缩前最近 usage 行的 model 派生
  当 resume 重建后底栏快照同步发布：resume 装配重建诊断窗口；尾部未消费压缩重建 pending 排除：resume 装配重建诊断窗口；换模型不消费重建的 pending：下一回合以另一 model 落窗
  那么 以下各条同时成立：
    - resume 重建后底栏快照同步发布：hit_rate_snapshot 原子快照立即载稳态命中率（底栏与 /status 面板同源，不等首个新回合）
    - 尾部未消费压缩重建 pending 排除：首个新回合落窗置 is_post_compact；稳态命中率与关机前一致且无伪告警发射
    - 换模型不消费重建的 pending：该回合不置 is_post_compact 且 pending 保留至原 model 回合消费

### Rule: live-verification — 实机行为

场景: 服务端驱逐形态归因 ServerSide 等 2 项见证
  测试:
    过滤: test_cache_break_server_side_attribution_reachable
    过滤: test_conversation_fingerprint_stable_under_append
    层级: 单元
  假设 连续回合纯追加消息且命中率大幅跌落（system / tool / latch / model 均不变）；一回合内 user 消息与工具结果相继入栈并逐 phase 记录指纹
  当 服务端驱逐形态归因 ServerSide：连续回合纯追加消息且命中率大幅跌落（system/tool/latch/model 均不变）；回合内追加不改 conversation 指纹：同一回合内 user 消息与工具结果相继入栈、逐 phase 记录指纹
  那么 以下各条同时成立：
    - 服务端驱逐形态归因 ServerSide：归因为 ServerSide（不再被 conversation 节遮蔽）
    - 回合内追加不改 conversation 指纹：各 phase 的 conversation 节相等且等于上一回合末的稳定尾

### Rule: interrupt-responsiveness — 中断响应性（contract 197 收编）

场景: 流停顿期取消即时生效 等 6 项见证
  测试:
    过滤: test_cancel_interrupts_pending_stream
    过滤: test_cancel_aborts_running_tool
    过滤: test_cancelled_tool_backfills_failed_result
    过滤: test_cancel_salvages_completed_tool_outcomes
    过滤: test_parallel_panic_witnessed
    层级: 单元
  假设 流停顿期取消即时生效：provider 流已建立但下一 chunk 永不到达；工具执行期取消即时生效：回合正在执行一个长运行工具；被丢弃调用回填失败结果：本轮存在未完成调用；中断保留已完成调用的真实结果：并行段中一个调用已完成、另一个挂住；救援回填不越过聚合预算：一批各返回近单结果帽内容的调用被中断且 witness 持有全部真实结果；panic 回填与拒绝同样入 witness：并行段一个调用 panic
  当 流停顿期取消即时生效：置位取消标志；工具执行期取消即时生效：置位取消标志；被丢弃调用回填失败结果：取消触发工具段收束；中断保留已完成调用的真实结果：取消触发工具段收束；救援回填不越过聚合预算：救援回填组装注入向量；panic 回填与拒绝同样入 witness：段收束回填 panicked outcome
  那么 以下各条同时成立：
    - 流停顿期取消即时生效：回合在短时限内返回 Cancelled 且不等待 chunk
    - 工具执行期取消即时生效：工具 future 被丢弃且回合在短时限内返回 Cancelled
    - 被丢弃调用回填失败结果：每个未完成调用产出一条 ToolResult 事件且 ok 为 false
    - 中断保留已完成调用的真实结果：已完成调用保留 ok=true 的真实 ToolResult，仅挂住调用回填 ok=false （[2026-09-27 复审修订 V-2/V-4] 预算只施加 witness 真实结果——挂住 调用的「interrupted by user」标签不计帽、不降级；并行段 panic 回填 同样入 witness，不因中断被误标）
    - 救援回填不越过聚合预算：头部已完成调用保留真实结果、超帽尾部降级，注入总量不越过 006 聚合帽； 未起跑调用保持「interrupted by user」标签不被降级改写（V-2 修订）
    - panic 回填与拒绝同样入 witness：该调用入完成 witness（中断救援据此不把它误标为 interrupted by user）

场景: 宽限窗内完成的调用不被误标 等 4 项见证
  测试:
    过滤: test_cancel_within_grace_keeps_real_outcome
    过滤: test_cancelled_round_keeps_call_result_paired
    过滤: test_interrupted_turn_emits_completed_failure_marker
    过滤: test_cancel_kills_bash_child_process
    层级: 单元
  假设 宽限窗内完成的调用不被误标：取消置位时短运行调用仍在执行且能在宽限窗内完成；回填保持调用结果配对：本轮 assistant_tool_calls 声明了 N 个调用；中断回合的完成标记照常落盘：回合经 Cancelled 路径收束（drive_turn 循环头观察到取消）；bash 子进程随取消终止：bash 工具已派生长睡眠子进程
  当 宽限窗内完成的调用不被误标：工具段收束；回填保持调用结果配对：取消触发回填；中断回合的完成标记照常落盘：事件流终结；bash 子进程随取消终止：置位取消标志并等待短时限
  那么 以下各条同时成立：
    - 宽限窗内完成的调用不被误标：该调用产出真实 ToolResult 且回合仍以 Cancelled 收束
    - 回填保持调用结果配对：消息存储中每个调用 id 恰有一条配对 tool_result 消息
    - 中断回合的完成标记照常落盘：末尾存在 TurnCompleted 事件且 failure 为 "interrupted" <!-- lint-ack: verification-metadata-suggestion — 绑定测试为内存事件 vec 断言（单元），无真实外部 I/O；「落盘」字样触发启发式误报（004/021/027 同例） -->
    - bash 子进程随取消终止：子进程退出且工具调用收束

### Rule: reactive-compaction-recovery — 反应式压缩恢复（contract 198 收编）

场景: 真实 PTL 触发整会话压缩恢复 等 6 项见证
  测试:
    过滤: test_reactive_recovery_runs_on_real_ptl
    过滤: test_reactive_recovery_retry_succeeds_completes_turn
    过滤: test_reactive_recovery_attempt_once_per_turn
    过滤: test_recovery_failure_skips_stop_hooks
    过滤: test_context_overflow_failure_marker
    过滤: test_recovery_arms_emit_reactive_diagnostics
    层级: 单元
  假设 真实 PTL 触发整会话压缩恢复：主请求返回类型化 PromptTooLong 且本回合未尝试过恢复；恢复后重试成功回合正常完成：恢复压缩已成功且重发请求返回正常响应；恢复每类动作每回合至多一次：恢复后重发请求再次返回 PromptTooLong；恢复失败跳过 Stop hooks：注册了 Stop hook 且恢复链最终失败；context_overflow 完成标记：恢复链最终失败；恢复链臂发反应式诊断事件：恢复链中压缩失败或恢复后重试仍溢出
  当 真实 PTL 触发整会话压缩恢复：错误臂处理该错误；恢复后重试成功回合正常完成：回合继续；恢复每类动作每回合至多一次：错误臂再次收到溢出；恢复失败跳过 Stop hooks：回合以 context_overflow 收束；context_overflow 完成标记：事件流终结；恢复链臂发反应式诊断事件：对应臂收束
  那么 以下各条同时成立：
    - 真实 PTL 触发整会话压缩恢复：执行一次整会话压缩并以重建后消息数组重发主请求
    - 恢复后重试成功回合正常完成：回合按既有路径完成且无 `context_overflow` 标记 <!-- lint-ack: verification-metadata-suggestion — 绑定测试为内存事件/消息 vec 断言（单元 fixture），无真实外部 I/O；「回合完成」断言走既有 run_turn 路径（004/021/027 同例） -->
    - 恢复每类动作每回合至多一次：不再触发第二次整会话压缩（`reactive_recovery_attempted` 已置位，PTL 与媒体 升级共享该预算），回合以 `context_overflow` 收束
    - 恢复失败跳过 Stop hooks：Stop 与 StopFailure hooks 均未执行
    - context_overflow 完成标记：末尾存在 TurnCompleted 且 failure 为 `context_overflow`
    - 恢复链臂发反应式诊断事件：发出 compaction_failed 形状诊断事件且 reason 前缀为 `reactive_`

场景: 媒体超限先剥离图片重试 等 6 项见证
  测试:
    过滤: test_media_overflow_strips_images_then_retries
    过滤: test_breaker_open_skips_recovery_arm
    过滤: test_media_stripped_retry_still_overflow_compacts
    过滤: test_recovery_failure_counts_into_auto_breaker
    过滤: test_recovery_success_resets_breaker_counter
    过滤: test_recovery_preserves_role_structure
    层级: 单元
  假设 媒体超限先剥离图片重试：主请求含图片 parts 且返回 RequestTooLarge；熔断开启后跳过恢复臂：auto_compact_failures 已达上限且熔断开启；剥离后仍溢出升级整会话压缩：剥离图片后的重发仍返回溢出错误；恢复失败计入 auto 熔断：auto_compact_failures 当前为 MAX_AUTO_COMPACTION_FAILURES 减一；恢复成功清零熔断计数：auto_compact_failures 大于零且恢复链成功；恢复压缩保持角色结构：恢复触发整会话压缩且触发预截断
  当 媒体超限先剥离图片重试：错误臂处理；熔断开启后跳过恢复臂：主请求返回类型化溢出错误；剥离后仍溢出升级整会话压缩：错误臂继续处理；恢复失败计入 auto 熔断：恢复链失败；恢复成功清零熔断计数：重试请求成功；恢复压缩保持角色结构：生成摘要请求
  那么 以下各条同时成立：
    - 媒体超限先剥离图片重试：剥离全部图片后重发且重发请求不含图片 parts， 消息存储中图片 parts 原样保留（请求视图投影不改写存储）
    - 熔断开启后跳过恢复臂：不尝试任何恢复动作，回合直接以 `context_overflow` 收束
    - 剥离后仍溢出升级整会话压缩：执行一次整会话压缩重发且不再有第三类恢复动作
    - 恢复失败计入 auto 熔断：计数达上限且发出既有 breaker notice
    - 恢复成功清零熔断计数：计数归零且 breaker notice 旗标复位
    - 恢复压缩保持角色结构：消息数组保持逐条 role 结构、无拼接平文本（027 F1 同款纪律）

场景: 恢复臂不安装于 subagent
  测试:
    过滤: test_recovery_arm_absent_in_subagent
    层级: 单元
  假设 子代理 loop 使用 truncating compactor（subagent/mod.rs 装配现状）
  当 子代理主请求返回 PromptTooLong
  那么 错误按现状直返且不触发整会话压缩

### Rule: partial-compact-pivot — 部分压缩枢轴（contract 199 收编）

场景: from 方向压缩枢轴之后 等 6 项见证
  测试:
    过滤: test_partial_from_compacts_after_pivot
    过滤: test_partial_up_to_compacts_before_pivot
    过滤: test_up_to_strips_stale_boundaries_from_kept
    过滤: test_from_request_prefix_bytes_unchanged
    过滤: test_partial_runs_post_compact_restore
    过滤: test_pivot_at_end_rejected
    层级: 单元
  假设 from 方向压缩枢轴之后：选定枢轴 seq 并选 `from` 方向；up_to 方向压缩枢轴之前：选定枢轴 seq 并选 `up_to` 方向；up_to 剥除保留段旧边界：保留段内存在旧 Compaction 事件；from 的 kept 前缀请求字节不变：选定 from 方向；partial 应用压缩后文件恢复：partial 压缩完成且存在可恢复文件状态；枢轴位于端点被拒绝：选定枢轴使某一方向无消息可压缩
  当 from 方向压缩枢轴之后：压缩完成；up_to 方向压缩枢轴之前：压缩完成；up_to 剥除保留段旧边界：up_to 完成重建；from 的 kept 前缀请求字节不变：构造摘要请求；partial 应用压缩后文件恢复：应用压缩结果；枢轴位于端点被拒绝：确认方向
  那么 以下各条同时成立：
    - from 方向压缩枢轴之后：seq≤pivot 的消息原样保留且其后的消息被摘要替换
    - up_to 方向压缩枢轴之前：seq>pivot 的消息原样保留且其前（含枢轴）被摘要替换
    - up_to 剥除保留段旧边界：保留段不含旧边界/旧摘要且反向扫描定位到新摘要
    - from 的 kept 前缀请求字节不变：请求中 kept 前缀部分与压缩前请求的对应前缀逐字节一致
    - partial 应用压缩后文件恢复：restore_messages 产出恢复段并进入重建后的会话（manual 同权口径）
    - 枢轴位于端点被拒绝：报错呈现、无压缩执行、无事件写入

场景: 压缩失败原子回退 等 2 项见证
  测试:
    过滤: test_partial_failure_atomic_no_events
    过滤: test_partial_prompt_assets_single_source
    层级: 单元
  假设 压缩失败原子回退：摘要生成走 `LlmSummaryGenerator` 同构路径且持续失败至 `MAX_SUMMARY_ATTEMPTS` 耗尽（`drop_ptl_gap` 逐条丢头）；方向 prompt 资产单源装配：`partial-compact-from.md` 与 `partial-compact-up-to.md` 两资产文件
  当 压缩失败原子回退：partial 流程收束；方向 prompt 资产单源装配：构造两方向摘要请求
  那么 以下各条同时成立：
    - 压缩失败原子回退：rollout 无新增事件、消息存储不变、错误上抛呈现
    - 方向 prompt 资产单源装配：经 include_str! 单源装配、方向模板结构完整且零内联模型可见字面量

场景: 压缩回合被取消时原子退出 等 3 项见证
  标签: critical
  测试:
    过滤: test_partial_round_aborts_on_the_loop_cancel
    过滤: test_cancelled_manual_round_clears_its_announcement
    过滤: test_round_cancel_does_not_touch_the_session_or_the_delegations
  层级: 单元
  假设 部分压缩回合观察取消旗：`from` 方向的 partial 回合已发起摘要请求且生成器不返回；手动回合取消后不留待用 id：manual 回合已 announce `compact-<n>` 之后被取消；回合取消不碰会话面：同一回合带着自己的 `RoundCancel`，会话旗标起始为假
  当 部分压缩回合观察取消旗：摘要请求在飞时翻转循环的取消旗；手动回合取消后不留待用 id：`compact_session` 的摘要请求在飞时翻转取消旗；回合取消不碰会话面：摘要请求在飞时翻转**回合的** token
  那么 以下各条同时成立：
    - 部分压缩回合观察取消旗：返回 `LoopError::Cancelled`（不是 `CompactionFailed`——取消是中断，失败是摘要回退面），消息存储与 revision 零变化（199 的原子性覆盖取消臂）
    - 手动回合取消后不留待用 id：pending 槽为空，后续 hook-less 的自动回合不会采用一个什么都没写的回合的 id（与自动驱动的 `race_plan_with_cancel` 同一撤轮纪律）
    - 回合取消不碰会话面：回合以 `LoopError::Cancelled` 收束、token 已置位，而会话旗标始终为假——压缩回合的取消是回合级的（会话旗标同时驱着子代理运行时，契约 188，动了就杀跨回合存活的后台委托）；会话级取消仍可达（rpc 的 `agent.cancel`），两个面互不吞并

### Rule: context-collapse-eligibility — 上下文塌缩资格与坐标（contract 200 收编）

场景: span 资格要求回合组完整且老化 等 6 项见证
  测试:
    过滤: test_span_eligibility_requires_completed_rounds_and_age
    过滤: test_spans_never_cross_recent_keep_region
    过滤: test_staged_summary_computed_at_turn_boundary
    过滤: test_repeated_boundaries_stage_span_once
    过滤: test_manual_compact_resets_collapse_store
    过滤: test_collapse_drain_drops_priced_anchor_and_spans
    层级: 单元
  假设 span 资格要求回合组完整且老化：存在含未收束 tool_result 的段、以及尾后不足 2 个回合组的新段；span 永不跨越最近保留区：keep_region 边界内存在老化回合组；staging 在回合边界同步生成摘要：回合收束时存在资格 span 且估算过 collapse_stage_tokens；重复边界不重复 stage 同一区间：同一资格 span 连续经历 3 个回合边界；手动压缩重置 collapse store：store 存在 staged span 且执行手动 `/compact`（`compact_session`）；收缩 drain 失效派生计量：已记录 priced anchor 且 store 存在 staged span
  当 span 资格要求回合组完整且老化：评估 staging 资格；span 永不跨越最近保留区：评估 staging 资格；staging 在回合边界同步生成摘要：回合边界处理；重复边界不重复 stage 同一区间：每个边界执行 staging 评估；手动压缩重置 collapse store：会话以压缩结果重建；收缩 drain 失效派生计量：`collapse_drain` 以 marker 整体替换收缩 store
  那么 以下各条同时成立：
    - span 资格要求回合组完整且老化：两者均不入资格集，仅完整且老化的回合组段构成 span
    - span 永不跨越最近保留区：边界内消息不进入任何 span
    - staging 在回合边界同步生成摘要：collapse store 新增该 span 的 summary 且无后台任务创建
    - 重复边界不重复 stage 同一区间：store 中该区间仅 1 份 span、摘要请求仅发起 1 次且 savings 按区间计 1 次 （[2026-09-25 AG-4] 原实现 3 边界产出 3 份重复 span）
    - 手动压缩重置 collapse store：collapse store 清空、派生计量（usage_anchor/request_cache） 经单一收尾 helper 丢弃，下一请求视图无陈旧 span（与 `clear_session` 同型； [2026-09-25 AG-3] 原路径漏 clear 致静默丢内容或投影越界 panic）
    - 收缩 drain 失效派生计量：`usage_anchor` 丢弃、store 无陈旧 span（与 `clear_session`/`restore_messages` 同型）

场景: 原地增删平移 span 坐标 等 6 项见证
  测试:
    过滤: test_in_place_mutation_shifts_span_coordinates
    过滤: test_projection_skips_out_of_range_span_with_diagnostic
    过滤: test_collapse_projection_leaves_storage_untouched
    过滤: test_projection_counts_into_token_budget
    过滤: test_real_ptl_drains_staged_spans_once
    过滤: test_drain_adds_no_rollout_events
    层级: 单元
  假设 原地增删平移 span 坐标：store 存在 staged span 且回合开头发生角色交替 filler 插入（右移 k） 或孤儿 tool_call 删除（左移 k）；投影跳过越界 span 并留诊断：store 存在坐标越过当前消息数的失效 span；投影不改写存储与时间线：collapse store 存在已就绪 span；投影计入预算估算：span 已被投影为摘要；真实溢出触发一次性 drain：主请求返回类型化 PromptTooLong 且 store 存在 staged span；drain 不新增 rollout 事件：drain 已执行
  当 原地增删平移 span 坐标：位移经单点上报；投影跳过越界 span 并留诊断：构建请求视图；投影不改写存储与时间线：构建请求视图；投影计入预算估算：估算带 span 节省的用量；真实溢出触发一次性 drain：错误臂前置触发点处理；drain 不新增 rollout 事件：检查事件流
  那么 以下各条同时成立：
    - 原地增删平移 span 坐标：全部 span 坐标随动平移、跨变更点 span 裁边，投影替换区间与原内容对齐 （[2026-09-25 AG-5] 原实现不维护坐标致 marker 错位静默换错内容）
    - 投影跳过越界 span 并留诊断：该 span 被跳过且留诊断，请求构建不 panic（[2026-09-25 AG-3 防御臂]）
    - 投影不改写存储与时间线：请求中 span 被摘要消息替换而消息存储与事件序列逐条不变
    - 投影计入预算估算：估算基于投影后数组且摘要计入阈值
    - 真实溢出触发一次性 drain：全部 staged span 在存储内替换为摘要并重发，同回合第二次溢出不再 drain
    - drain 不新增 rollout 事件：drain 步骤本身零新增事件（后续回合事件照常）

场景: drain 不足落恢复臂 等 6 项见证
  测试:
    过滤: test_drain_insufficient_falls_through_to_recovery
    过滤: test_projection_break_emits_cache_break_alert
    过滤: test_collapse_model_config_single_source
    过滤: test_tuned_assembly_carries_collapse_settings
    过滤: test_span_summary_failure_local_breaker
    过滤: test_collapse_store_ephemeral_on_restart
    层级: 单元
  假设 drain 不足落恢复臂：drain 后重发仍返回溢出；投影断裂经既有机器可观测：某 span 首次被投影替换；collapse_model 单源配置：配置含 compaction.collapse_model 与缺省两形态；装配束原子携带 collapse 配置：tuned 装配束的 collapse 字段为非默认 CollapseSettings；span 摘要连败局部熔断：同一资格评估点连续 3 次 span 摘要失败；重启丢失塌缩回退自动压缩：会话重启重建 loop
  当 drain 不足落恢复臂：错误臂继续处理；投影断裂经既有机器可观测：请求前缀变化被既有探测面观察到；collapse_model 单源配置：构造 span 摘要请求；装配束原子携带 collapse 配置：经 wire_runtime_capabilities_tuned 装配主 loop；span 摘要连败局部熔断：第四次评估到达；重启丢失塌缩回退自动压缩：检查 collapse store
  那么 以下各条同时成立：
    - drain 不足落恢复臂：进入 198 整会话压缩恢复且不重复 drain
    - 投影断裂经既有机器可观测：产出 020 cache_break alert 且后续回合不再重复该 span 的断裂
    - collapse_model 单源配置：模型分别取配置值与主模型单源注入，且全库无硬编码模型名字面量
    - 装配束原子携带 collapse 配置：loop 的 collapse 配置与束一致（enable 与 config 原子安装，无事后 setter）
    - span 摘要连败局部熔断：停止 staging 且 span 保留原文；一次成功即清零计数
    - 重启丢失塌缩回退自动压缩：store 为空且后续压力由 027 auto-compact 兜底

场景: subagent 不启用塌缩 等 3 项见证
  测试:
    过滤: test_collapse_disabled_in_subagent
    过滤: test_tui_timeline_unchanged_with_staged_collapse
    过滤: test_projected_tokens_counts_stage_savings_with_anchor
    层级: 单元
  假设 subagent 不启用塌缩：子代理 loop（truncating compactor 装配）；塌缩不改时间线渲染：collapse store 存在已就绪 span
  当 subagent 不启用塌缩：回合边界处理；塌缩不改时间线渲染：渲染时间线；anchor 计入 stage savings：stage 落账后带 usage_anchor 的下一回合计算 projected_used_tokens
  那么 以下各条同时成立：
    - subagent 不启用塌缩：无 staging 执行且 store 不存在
    - 塌缩不改时间线渲染：TUI 零改动：渲染输出与无 staged 基线一致（塌缩指示器等呈现面不变， 塌缩仅作用于模型可见面）
    - anchor 计入 stage savings：估算减去该 stage 的 savings（与无 anchor 路径同式，触发点不前移）

### Rule: post-compact-isolation — 压缩后隔离审计（contract 201 收编）

场景: 子代理压缩器实例独立 等 6 项见证
  测试:
    过滤: test_subagent_compact_uses_own_compactor
    过滤: test_audited_surfaces_inventory_complete
    过滤: test_main_compact_resets_only_enumerated_state
    过滤: test_every_enumerated_reset_surface_has_a_probe_and_clears
    过滤: test_reset_surface_probes_match_the_enumeration
    过滤: test_guard_detects_shared_state_touch
    层级: 单元
  假设 子代理压缩器实例独立：子代理 loop 经既有装配点创建；审计清单完备且逐面有结论：AUDITED_SHARED_SURFACES 常量与审计报告并存；主线程重置面恰为枚举集：主线程 compact 执行且 `MAIN_COMPACT_RESET_SURFACES` 清单已定义；清单每个面都带可执行探针且压缩后落在终态：`MAIN_COMPACT_RESET_SURFACES` 的九项与探针表逐位同名；探针表与枚举清单逐位对齐：`MAIN_COMPACT_RESET_SURFACES` 与 `RESET_SURFACE_PROBES` 同时存在；检测函数可检出共享态污染：人为构造一个会被子代理压缩改写的共享观察面
  当 子代理压缩器实例独立：触发子代理压缩；审计清单完备且逐面有结论：交叉核对；主线程重置面恰为枚举集：对比重置前后状态面；清单每个面都带可执行探针且压缩后落在终态：一轮 manual compact 在九个面都带前置状态时执行；探针表与枚举清单逐位对齐：按位置逐项比对；检测函数可检出共享态污染：运行审计辅助断言
  那么 以下各条同时成立：
    - 子代理压缩器实例独立：使用的是子代理自有 Compactor 实例且主线程 compactor 状态零变更
    - 审计清单完备且逐面有结论：清单非空且每个面在报告中恰有一条三态结论映射
    - 主线程重置面恰为枚举集：发生重置的状态面集合与 `MAIN_COMPACT_RESET_SURFACES` 相等（不多不少）
    - 清单每个面都带可执行探针且压缩后落在终态：每个面压缩后都落在各自终态，且任一面漏清即该面名报红（前置状态断言 保证清空断言非空过）
    - 探针表与枚举清单逐位对齐：两者数量相等且每一项名字逐字相同（新增清单项未补探针、或改名、或换序 都在此报红）
    - 检测函数可检出共享态污染：检测函数报告该面污染（非恒过）

场景: 审计报告逐面给出结论与证据 等 4 项见证
  测试:
    过滤: test_audit_report_lists_verdict_per_surface
    过滤: test_inventory_gap_fails_crosscheck
    过滤: test_guard_fails_on_shared_compactor_wiring
    过滤: test_shared_risk_findings_have_remediation
    层级: 单元
  假设 审计报告逐面给出结论与证据：审计报告文件 `doc/reference/post-compact-isolation-audit.md` 已生成；清单缺面使交叉核对失败：审计报告缺少某个清单面的结论条目；共享压缩器误装配被守卫检出：人为将主线程 compactor 实例装配给子代理 loop；shared-risk 面附带处置：报告中存在结论为 `shared-risk` 的面
  当 审计报告逐面给出结论与证据：解析报告；清单缺面使交叉核对失败：执行清单与报告的交叉核对；共享压缩器误装配被守卫检出：运行子代理压缩器独立性守卫；shared-risk 面附带处置：解析报告
  那么 以下各条同时成立：
    - 审计报告逐面给出结论与证据：每个清单面结论为 `immune`/`shared-safe`/`shared-risk` 之一且至少一条 file:line 证据行
    - 清单缺面使交叉核对失败：核对失败并指名缺失面（非通过）
    - 共享压缩器误装配被守卫检出：守卫失败并报告装配点
    - shared-risk 面附带处置：每个该面存在处置小节且不引用全局锁方案

### Rule: minimal-profile-assets — minimal 剖面资产与工具收窄（contract 206 收编）

场景: baseline-minimal 资产单源 等 4 项见证
  测试:
    过滤: test_baseline_minimal_asset_is_included_str_single_source
    过滤: test_all_builtin_tools_have_single_line_search_hint
    过滤: test_minimal_tool_schema_uses_search_hint
    过滤: test_minimal_tool_registry_narrows_to_six_core
    层级: 守卫
  假设 baseline-minimal 资产单源：crates/shadow-core/src/prompt/assets/baseline-minimal.md 存在；全部内建工具 search_hint 非空单行：工具注册表全集；Minimal 工具 schema 用单行描述：Minimal 剖面下构建 provider 请求工具定义；Minimal 工具清单收窄为六核心件：Minimal 剖面下装配工具注册表
  当 baseline-minimal 资产单源：编译期 include_str! 引用检查执行；全部内建工具 search_hint 非空单行：穷举每个内建工具调用 search_hint；Minimal 工具 schema 用单行描述：读取 bash 工具的 schema description；Minimal 工具清单收窄为六核心件：列出全部已注册工具
  那么 以下各条同时成立：
    - baseline-minimal 资产单源：资产经 include_str! 单源引用且内容含身份句与安全策略段、不含 emoji
    - 全部内建工具 search_hint 非空单行：返回非空且不含换行的单行文本；穷举名单含 code-review 的 `report_findings` 并钉其追加序尾（同一守卫覆盖该工具的 hint）
    - Minimal 工具 schema 用单行描述：值等于该工具 search_hint 且短于完整 prompt
    - Minimal 工具清单收窄为六核心件：集合恰为 bash/read/edit/write/glob/grep 六件且不含 task/ls/apply_patch/ssh/TaskCreate/TaskUpdate/TaskGet/TaskList/web_search/web_fetch

### Rule: subagent-failure-transcript-pointer — 子代理失败时回传运行日志路径

场景: 子代理失败的结果文本携带可读的运行日志路径
  标签: critical
  测试:
    过滤: test_failed_subagent_names_its_run_log_path
    过滤: test_successful_subagent_reports_no_path
    过滤: test_schema_rejection_names_the_run_log_path
    过滤: test_transcript_pointer_map_stays_bounded
  层级: 集成
  假设 一次委派在子代理内部失败（provider 错误、被终止、超时），该子代理有归属的 `parent_call_id` 因而写了自己的运行日志；以及一次正常成功的委派；以及一次带 schema 的委派，子代理**成功跑完**但最终答复不合 schema 形状而在父侧被拒；以及一次进程内累计远超上限的派发
  当 父 agent 收到 `task` 工具的返回值；以及连续记录超过上限的 transcript 指针
  那么 失败结果文本里出现该子代理运行日志的路径（形如 `sessions/<父会话>/subagents/<子代理>.jsonl`），且该路径在报告时**确实存在**；成功结果不携带该路径（不制造无意义的噪声）；带 schema 的答复被拒时**同样**携带该路径——"子代理失败"与"子代理跑完了但产物不可达"必须被区分开，后者要给出可读的去处（2026-11-15 实测：两个 finder 各跑 1.3 / 2.3 小时并产出完整的 15 / 12 条结果，只因答复前缀不合 JSON 形状被拒；父代理看不到日志路径，判定产物不存在并重派了两次）；指针表**有界**——条目数不超过 `MAX_TRANSCRIPT_POINTERS`，超出时淘汰最旧项，最近一次派发的指针仍可读回（该表只按派发 call id 写入、从不删除，无界会让长驻进程无限增长）

场景: 没有归属的 spawn 不伪造路径
  标签: critical
  测试:
    过滤: test_unattributed_spawn_reports_no_run_log_path
  层级: 单元
  假设 一次 spawn 没有 `parent_call_id`（因而不写运行日志）
  当 该 spawn 失败
  那么 结果文本不携带任何路径——宁缺勿伪造一条指向不存在文件的路径

### Rule: subagent-budget-and-harvest — 子代理预算与部分结果收割（contract 208 收编）

场景: task 工具免受 orchestrator 外层超时截杀 等 6 项见证
  测试:
    过滤: test_self_bounded_tool_skips_outer_timeout
    过滤: test_subagent_run_unbounded_by_default
    过滤: test_internal_timeout_harvests_partial_events
    过滤: test_later_turn_deadline_harvests
    层级: 单元
  假设 task 工具免受 orchestrator 外层超时截杀：TaskTool 定义 self_bounded=true 且 ctx.timeout 为 50ms；普通工具外层超时原样：非 self_bounded 工具在 ctx.timeout 内未完成；子代理整轮预算默认无界：ChildBoundary 默认构造且 ctx.timeout 为 50ms；排队限时独立快失败：并发闸被占满且排队超过 admission 派生限时；首轮内部超时收割：子代理边界 turn_timeout=200ms 且 scripted 子循环先产出工具事件与 TurnUsage 再超时；后续轮 deadline 内部重装收割：max_turns=2 且绝对 deadline 在第二轮中途耗尽
  当 task 工具免受 orchestrator 外层超时截杀：task 调用的子代理 stub 运行 200ms 完成；普通工具外层超时原样：orchestrator 外层超时触发；子代理整轮预算默认无界：子代理 scripted 运行约 200ms 正常完成；排队限时独立快失败：新 spawn 入队；首轮内部超时收割：run_child 返回 Err；后续轮 deadline 内部重装收割：第二轮经子循环内部 turn_timeout 超时
  那么 以下各条同时成立：
    - task 工具免受 orchestrator 外层超时截杀：结果 ok 且不产出 "tool timed out"
    - 普通工具外层超时原样：仍产出 "tool timed out"（既有行为回归，豁免不外溢）
    - 子代理整轮预算默认无界：返回 ok 且不被 admission 派生预算在 50ms 附近切断
    - 排队限时独立快失败：快失败带 stop(ok:false) 记录且运行预算不被排队耗时扣减（修订：原「排队计时入运行预算」语义废止）
    - 首轮内部超时收割：events 含已产出的工作事件与 TurnUsage、usage 聚合 rounds 大于 0、Error 与 TurnCompleted{failure} 留存、stop(ok:false) 存在
    - 后续轮 deadline 内部重装收割：超时走子循环终局化段（TurnCompleted{failure:interrupted} 落事件流）、第一轮事件保留、收割集 rounds 大于 0、无外部 future drop

场景: 通用错误臂收割 等 6 项见证
  测试:
    过滤: test_generic_error_harvests_partial_events
    过滤: test_interrupt_harvests_partial_subagent_events
    过滤: test_text_survives_payload_exhaustion
    过滤: test_report_budget_enlarged_survives_long_report
    过滤: test_truncation_marker_report_sourced_records_full
    层级: 单元
  假设 通用错误臂收割：scripted provider 在产出工具事件后返回错误；187 中断收割回归：子代理运行中被父回合中断；中断收割归因回归：收割尾部事件；文本优先——载荷击穿后报告存活：事件流含超载荷面预算的大 ToolResult::Inline 与其后的报告 TextDelta；放大后的报告预算容纳长报告：子代理产出约 7000 token 的最终报告文本；截断标记注入面同源：文本超出 SUBAGENT_TEXT_TOKEN_CAP
  当 通用错误臂收割：run_child 落入通用 Err 臂；187 中断收割回归：父循环收割；中断收割归因回归：归因字段核对；文本优先——载荷击穿后报告存活：文本投影计费执行（`cap_events` 两遍形态经 105/215 二次修订演进为零拷贝投影）；放大后的报告预算容纳长报告：文本预算计费；截断标记注入面同源：注入投影计费与标记追加执行
  那么 以下各条同时成立：
    - 通用错误臂收割：已产出事件收割进 events 且 usage 聚合 rounds 大于 0、仍返回 Failed
    - 187 中断收割回归：已产出子事件落盘且 SubagentStop{ok:false} 存在（原语义原样）
    - 中断收割归因回归：每事件携带 origin 记录（原语义原样）
    - 文本优先——载荷击穿后报告存活：报告文本完整存活于最终文本、记录面保存全量载荷、二者互不挤占
    - 放大后的报告预算容纳长报告：报告全量存活且不含截断标记
    - 截断标记注入面同源：注入报告以截断标记结尾且记录面事件流保存全量文本

场景: 载荷面 1000 token 上限不放大 等 6 项见证
  测试:
    过滤: test_payload_budget_still_caps_1000
    层级: 单元
  假设 载荷面 1000 token 上限不放大：无文本事件、仅大 ToolResult::Inline 载荷；纯 tool 轮回落回归：子代理仅产出工具载荷无文本；字节单次计费回归：同一文本经报告投影计费；最终文本派生回归：文本轮完成；CJK 加权回归：纯 CJK 文本结果；拉丁文本预算回归：纯拉丁文本结果
  当 载荷面 1000 token 上限不放大：独立回落预算计费；纯 tool 轮回落回归：聚合回落执行；字节单次计费回归：预算核对；最终文本派生回归：最终文本从文本投影派生；CJK 加权回归：fit_tokens 计费；拉丁文本预算回归：预算计费
  那么 以下各条同时成立：
    - 载荷面 1000 token 上限不放大：记录面保存全量载荷文本且回落产物仍在 RESULT_TOKEN_CAP 预算内
    - 纯 tool 轮回落回归：最终文本来自已计费事件聚合且独立预算（原语义原样）
    - 字节单次计费回归：单次计费恰扣一次且报告完整保留原文本（原语义原样）
    - 最终文本派生回归：不重读 child.messages 且不二次计费（原语义原样）
    - CJK 加权回归：按一字一 token 加权（原语义原样）
    - 拉丁文本预算回归：计费权重与既有基线一致（原语义原样，文本面上限按 208 修订为准）

场景: 预算在文本投影单点计费
  测试:
    过滤: test_tail_budget_charge_is_single_sited
    层级: 单元
  假设 run_child 持有共享 TailBudgets（215 二次修订：零拷贝文本投影逐轮计费）
  当 扫描生产代码的计费调用面
  那么 投影计费点恰一处、零拷贝擦除原语定义恰一处且发射锚无计费（二次计费面结构性排除） <!-- lint-ack: bdd-rule-grouping — 修复合约平铺场景与 105/187/206 既有修复合约结构一致，无 Rule 提升面 -->

### Rule: subagent-queue-budget-and-text-priority — 子代理排队预算与文本优先（contract 209 收编）

注: 本规则的改动（排队预算独立、文本优先）不得回归 208 的六个收割 / 预算见证——
  「文本优先——载荷击穿后报告存活」「载荷面 1000 token 上限不放大」「放大后的报告预算容纳长报告」
  「首轮内部超时收割」「后续轮 deadline 内部重装收割」「通用错误臂收割」这六条由
  `subagent-budget-and-harvest` 的三个场景认领并执法，此处不重复认领同一批测试，
  否则一个测试会同时被算作两件不同事实的见证。

场景: 队列预算在下溢时仍有界 等 6 项见证
  测试:
    过滤: test_queue_budget_bounded_under_admission_grace
    过滤: test_text_truncation_marker_placed_once_per_delegation
    层级: 单元
  假设 队列预算在下溢时仍有界：ctx timeout 为 500ms（低于 1s 准入宽限）且并发闸被前两名占满；排队限时独立快失败：并发闸被占满且排队超过 admission 派生限时；子代理整轮预算默认无界：ChildBoundary 默认构造且 ctx.timeout 高于宽限；截断标记每次委派至多一次：首轮文本超文本预算耗尽、后续轮再产文本；标记注入面同源：文本超出 SUBAGENT_TEXT_TOKEN_CAP；报告面文本预算截断：文本超预算耗尽后再入后续轮文本
  当 队列预算在下溢时仍有界：第三名 spawn 入队；排队限时独立快失败：新 spawn 入队；子代理整轮预算默认无界：子代理运行超过 admission 派生预算完成；截断标记每次委派至多一次：两轮文本投影计费执行；标记注入面同源：文本投影计费与标记追加执行；报告面文本预算截断：文本投影计费执行
  那么 以下各条同时成立：
    - 队列预算在下溢时仍有界：在有界时间内快失败带 stop(ok:false) 记录且无 start 记录（不悬挂、不无界等待）
    - 排队限时独立快失败：快失败带 stop(ok:false) 记录且运行预算不被排队耗时扣减（208 语义回归）
    - 子代理整轮预算默认无界：返回 ok（208 语义回归，F1 不改运行预算面）
    - 截断标记每次委派至多一次：标记恰出现一次且落首个截断轮的报告尾部、后续轮文本被清空且不含第二个标记
    - 标记注入面同源：注入报告携带同一标记字节且恰一次且记录面保存全量文本（208 语义回归 + 215 记录面全量 + F3 唯一性）
    - 报告面文本预算截断：报告截断至预算加唯一标记、后续轮清空且无第二标记（按 F3 修订；215 二次修订后裁剪仅在注入投影、记录面全量）
### Rule: subagent-record-injection-bounds — 子代理记录面注入界限（contract 215 收编）

注: 「工具载荷回落面上限不放大」与「纯 tool 轮回落回归」两条已由 208 的
  `subagent-budget-and-harvest`「载荷面 1000 token 上限不放大」场景认领（同一批测试），
  本规则只保留记录面独有的界限（参数全量 / 结果全量 / 注入报告有界）。

场景: 记录面参数全量 等 6 项见证
  测试:
    过滤: test_payload_exhaustion_keeps_arguments_full
    层级: 单元
  假设 记录面参数全量：子代理首轮产出超载荷预算的大结果、其后轮请求 bash 工具调用；记录面结果文本全量：同一超载荷预算运行；注入报告有界且带标记：文本超出 SUBAGENT_TEXT_TOKEN_CAP；预算内双面一致回归：子代理文本在文本预算内；预算在文本投影单点计费：run_child 持有共享 TailBudgets（二次修订：零拷贝文本投影）；发射锚计费面结构性移除：`emit_event` 发射锚生产源码
  当 记录面参数全量：载荷钱包耗尽后的轮次产出事件；记录面结果文本全量：载荷钱包耗尽后产出 ToolResult；注入报告有界且带标记：文本投影计费与标记追加执行；预算内双面一致回归：文本投影计费执行；预算在文本投影单点计费：扫描生产代码的计费调用面；发射锚计费面结构性移除：扫描发射锚路径
  那么 以下各条同时成立：
    - 记录面参数全量：记录面事件流中其后每条 ToolCall `arguments` 与发射逐字节一致且不为 null
    - 记录面结果文本全量：记录面事件流中 Inline 文本全量保留且不为空串
    - 注入报告有界且带标记：注入报告以截断标记结尾且 `capped_final_text` 与标记逐字节同源且记录面保存全量文本
    - 预算内双面一致回归：记录面文本与注入报告逐字节一致且无截断标记
    - 预算在文本投影单点计费：投影计费点恰一处、零拷贝擦除原语定义恰一处且 `charge_tail_budgets` 不复存在
    - 发射锚计费面结构性移除：`with_tail_budgets` 与 `tail_budgets` 字段在生产源码零匹配且父循环无裁剪分支
### Rule: stream-retry-loop — 流中段 idle 有界重试

场景: idle 杀流后同请求重发成功 等 7 项见证
  标签: critical
  测试:
    过滤: test_stream_idle_retry_then_succeeds
    过滤: test_stream_idle_retry_budget_exhaustion_fails_as_timeout
    过滤: test_stream_retry_budget_rearms_each_dispatch_round
    过滤: test_network_stream_error_retries_then_succeeds
    过滤: test_in_band_upstream_error_skips_stream_retry
    过滤: test_missing_usage_enters_the_stream_retry_face
    层级: 单元
  假设 idle 杀流后同请求重发成功：第一次派发的流产出部分文本后以 `STREAM_IDLE_MESSAGE` idle 错误终止；预算耗尽保持 timeout 分类：`STREAM_RETRY_BUDGET` 预算 3 加末次共 4 次派发均以 `STREAM_IDLE_MESSAGE` idle 错误终止；跨轮派发预算重臂：第 1 轮派发两次中段停顿后以工具调用完成；流中传输错误重发成功：第一次派发的流以流中传输错误（连接重置族）终止；in-band 拒绝非瞬态不重发：派发流以 in-band 200 错误体（上游拒绝请求）终止；缺 usage 属瞬态流错误：一次派发以 `ProviderError::MissingUsage` 终止（流停在一个被要求必须有的帧之前）；既有 idle 分类零回归：永不产出的挂起流（contract 044 基线）
  当 idle 杀流后同请求重发成功：`drive_turn` phase 错误环消费到该错误且预算在；预算耗尽保持 timeout 分类：重试梯走完；跨轮派发预算重臂：第 2 轮派发再次两次中段停顿；流中传输错误重发成功：`drive_turn` phase 错误环判定该错误属瞬态传输族且预算在；in-band 拒绝非瞬态不重发：回合驱动消费到该错误；缺 usage 属瞬态流错误：`is_transient_stream_error` 判定该错误；既有 idle 分类零回归：流相位预算耗尽后回合失败
  那么 以下各条同时成立：
    - idle 杀流后同请求重发成功：经 `ExponentialBackoff` 退避后恰发 2 次请求且事件面恰一条 `StreamRetried` attempt 1；`StreamRetried` 面先于重发派发的任何事件（先事件后睡）；无终态 Error 事件且持久化的助手回复为重生文本
    - 预算耗尽保持 timeout 分类：恰发 4 次请求且 `StreamRetried` 面恰 3 条（attempt 1..3）；终态 Error 事件 kind 为 timeout 且 `TurnCompleted` failure 同类
    - 跨轮派发预算重臂：两轮各自从 attempt 1 重新计梯（`StreamRetried` 面恰 4 条且 attempt 依次 1..2..1..2）且共 6 次派发后回合成功；预算作用域为每次派发轮：回合内前一轮的消耗不影响后一轮
    - 流中传输错误重发成功：恰发 2 次请求且事件面恰一条 `StreamRetried` attempt 1；重发后回合成功
    - in-band 拒绝非瞬态不重发：恰发 1 次请求且零 `StreamRetried` 面（重发只会重复拒绝）
    - 缺 usage 属瞬态流错误：判定为瞬态，流级重试梯可重发同一请求（2026-11-15 实测：opencode 网关在 38 轮 / 60 次工具调用后以该错误终止一个 2270 秒的 finder 委派，重发本可成功；此臂是 core 的流级判据，provider 侧 `is_retryable` 单独存在不足以让 core 重发）
    - 既有 idle 分类零回归：终态错误事件 kind 仍为 timeout

### Rule: stream-retried-wire-face — stream_retried 词汇 wire v21 登记

场景: 重试面不触发 hook
  测试:
    过滤: test_stream_retried_no_hook_face
    层级: 单元
  假设 一个 `StreamRetried { attempt, max_retries }` 事件
  当 该事件经过 `hook_face_for` 派发表
  那么 映射为 None——回合的 stop / stop_failure 面只在回合终局触发一次，重试面若也映射就会让同一回合派发两次 stop

### Rule: retry-boundary-projection — 重试边界废弃片段不进任何投影面

场景: 子代理报告排除废弃片段（critical）
  标签: critical
  测试:
    过滤: test_report_excludes_retry_abandoned_partial
    层级: 单元
  假设 子代理首派发流产出部分文本后 idle 死亡
  当 回合层重发治愈且收割投影执行
  那么 父可见报告恰为重生文本（废弃片段不入报告且报告预算不为幻影字节计费）

### Rule: activation — 激活边界

场景: 读 SKILL.md 触发激活 等 3 项见证
  测试:
    过滤: test_skill_activation_on_read
    过滤: test_model_locked_skill_not_recorded_by_read
    过滤: test_resume_starts_with_no_activation
    层级: 单元
  假设 读 SKILL.md 触发激活：模型 read 已发现 skill 的 SKILL.md 路径；模型不可激活被门控 skill：skill 声明 `disable-model-invocation: true`；resume 不重放激活记录：会话一记录了激活
  当 读 SKILL.md 触发激活：路径规范化匹配；模型不可激活被门控 skill：模型 read 其 SKILL.md；resume 不重放激活记录：会话重建（resume）
  那么 以下各条同时成立：
    - 读 SKILL.md 触发激活：该 skill 进入激活态并发出激活事件
    - 模型不可激活被门控 skill：不记录激活（仅斜杠路径可记录；234 起为观测记录，无准入门）
    - resume 不重放激活记录：激活集合为空，且不发射激活事件，重新读取后才复激活

### Rule: enforcement-retired — 白名单收窄已退役（2026-10-22 由 234 废止）

场景: 声明 allowed-tools 不再拒绝任何工具调用 等 3 项见证
  标签: critical
  测试:
    过滤: test_activation_records_never_deny_a_tool_call
    过滤: test_no_skill_admission_filter_in_orchestrator
    过滤: test_subagent_does_not_inherit_activation
    层级: 集成
  假设 声明 allowed-tools 不再拒绝任何工具调用：一个 skill 只声明 `allowed-tools: [read]` 且已激活；编排层不再有 skill 准入过滤：全仓编排器源码；子代理不继承激活记录：父上下文携带激活记录
  当 声明 allowed-tools 不再拒绝任何工具调用：模型调用 `bash` 与 `grep`；编排层不再有 skill 准入过滤：扫描生产代码；子代理不继承激活记录：`child_context_for` 构建子上下文
  那么 以下各条同时成立：
    - 声明 allowed-tools 不再拒绝任何工具调用：两个调用都执行完成，不产生 `skill_tool_denied` 事件，该 skill 仍被记录为激活
    - 编排层不再有 skill 准入过滤：不存在读取 `allowed_tools` 做准入判定的代码路径
    - 子代理不继承激活记录：子上下文的 `skill_activations` 为 `None`（子代理工具面由 SubagentSpec 管辖，018，与激活记录无关）

### Rule: glob-ignore-semantics — glob 忽略语义（contract 218 收编）

场景: gitignored 目录不进结果 等 6 项见证
  测试:
    过滤: test_glob_respects_gitignore
    过滤: test_glob_skips_hidden
    过滤: test_glob_hidden_pruned_without_git
    过滤: test_glob_star_not_crossing_separator
    过滤: test_glob_literal_path_passthrough
    过滤: test_glob_literal_missing_empty_ok
    层级: 单元
  假设 gitignored 目录不进结果：树带 .git 且 .gitignore 排除 build 目录；hidden 目录不进结果：树含 .shadow 与 .hidden 两个隐藏目录且各含 needle.txt；仓库外 hidden 剪枝仍生效：树不含 .git 目录；星号不跨分隔符：树含 src/a.rs 与 src/sub/b.rs；字面点名直查含被忽略路径：build 目录被 .gitignore 排除
  当 gitignored 目录不进结果：以 `**/needle.txt` 搜索；hidden 目录不进结果：以 `**/needle.txt` 搜索；仓库外 hidden 剪枝仍生效：以 `**/needle.txt` 搜索；星号不跨分隔符：以 `src/*.rs` 搜索且 `literal_separator` 生效；字面点名直查含被忽略路径：以被排除文件的无通配符路径字面点名；字面路径不存在空成功：以不存在的无通配符路径调用
  那么 以下各条同时成立：
    - gitignored 目录不进结果：build 目录内的命中不出现且 src 目录内的命中出现
    - hidden 目录不进结果：两个隐藏目录内的命中均不出现
    - 仓库外 hidden 剪枝仍生效：.hidden 目录内的命中不出现
    - 星号不跨分隔符：仅 a.rs 命中且 `src/**/*.rs` 时两者均命中
    - 字面点名直查含被忽略路径：该路径原样返回
    - 字面路径不存在空成功：输出为空且为成功态

场景: 绝对模式输出绝对脸 等 6 项见证
  测试:
    过滤: test_glob_absolute_pattern_output
    过滤: test_glob_relative_pattern_output
    过滤: test_glob_leading_meta_root_cwd
    过滤: test_glob_matches_directory
    过滤: test_glob_cancel_flag_aborts
    过滤: test_glob_invalid_pattern_error
    层级: 单元
  假设 cancel 旗中止遍历：遍历开始前 `cancel` 旗已置位
  当 绝对模式输出绝对脸：以绝对 pattern 搜索；相对模式输出相对脸：以相对 pattern 搜索；通配符首分量根回 cwd：pattern 首分量即含通配符；目录命中保持：pattern 指向目录名的通配形态；cancel 旗中止遍历：以 `**/needle.txt` 搜索；非法模式参数错：以未闭合字符类的非法 pattern 调用
  那么 以下各条同时成立：
    - 绝对模式输出绝对脸：结果行全部为绝对路径
    - 相对模式输出相对脸：结果行保持相对形态且与 pattern 同根
    - 通配符首分量根回 cwd：遍历根为 cwd 且命中正常
    - 目录命中保持：目录本身出现在结果中
    - cancel 旗中止遍历：遍历立即中止且不产出命中
    - 非法模式参数错：`globset` 解析失败且返回参数错误

场景: pattern 缺失参数错 等 6 项见证
  测试:
    过滤: test_glob_pattern_missing_error
    过滤: test_glob_outside_workspace_rejected
    过滤: test_glob_missing_literal_root_wildcard_empty_ok
    过滤: test_glob_output_sorted
    过滤: test_glob_max_depth_from_sub
    过滤: test_glob_relative_face_through_symlinked_cwd
    层级: 单元
  假设 沙箱外 pattern 被拒：沙箱开启；符号链接 cwd 相对脸：cwd 经符号链接到达
  当 pattern 缺失参数错：调用缺 pattern 参数；沙箱外 pattern 被拒：pattern 指向工作区之外；通配模式缺失字面根空成功：以字面前缀不存在的通配模式调用；输出按字典序：多个命中以目录序产出；遍历深度封顶：子模式不含 `**` 时取其分量数且含 `**` 时不封顶；符号链接 cwd 相对脸：以相对 pattern 搜索
  那么 以下各条同时成立：
    - pattern 缺失参数错：返回参数错误
    - 沙箱外 pattern 被拒：`checked_path` 判定拒绝且不发生遍历
    - 通配模式缺失字面根空成功：输出为空且为成功态而非硬错
    - 输出按字典序：结果行按 `字典序` 排列
    - 遍历深度封顶：walker `深度` 上限随之确定
    - 符号链接 cwd 相对脸：结果行保持相对形态

### Rule: tool-start-observability — tool started 可观测性（contract 219 收编）

场景: started 恒先于同调用结果落盘 等 6 项见证
  测试:
    过滤: test_tool_call_started_precedes_result
    过滤: test_parallel_segment_calls_emit_started
    过滤: test_barrier_call_emits_started
    过滤: test_hook_denied_call_never_started
    过滤: test_unknown_tool_never_started
    过滤: test_tool_result_duration_present_and_absent
    层级: 单元
  假设 hook 拒绝调用零 started：pre_tool_use hook 拒绝某调用
  当 started 恒先于同调用结果落盘：双调用批次含 barrier 调用；并行段起跑发射：并行段内多个并发安全调用执行；barrier 调用起跑发射：非并发安全调用单独执行；hook 拒绝调用零 started：被拒批次的执行与回填完成；unknown tool 零 started：批次含未注册工具名；duration 计时与缺席面：正常调用完成且另一调用被 hook 拒绝
  那么 以下各条同时成立：
    - started 恒先于同调用结果落盘：每个调用的 `tool_call_started` 事件序先于其 `tool_result`
    - 并行段起跑发射：每个真正起跑的调用恰获一条 `tool_call_started`
    - barrier 调用起跑发射：起跑前恰获一条 `tool_call_started`
    - hook 拒绝调用零 started：该调用零 `tool_call_started` 且结果无 duration_ms
    - unknown tool 零 started：该调用零 `tool_call_started`
    - duration 计时与缺席面：前者 `duration_ms` 大于零且后者事件无该字段

场景: started 不触发 hook 等 2 项见证
  测试:
    过滤: test_tool_call_started_no_hook_face
    过滤: test_cancel_grace_completion_keeps_started_records
    层级: 单元
  假设 一个 `tool_call_started` 事件；中断宽限窗内完成的批次
  当 started 不触发 hook：`tool_call_started` 事件经过派发表；grace 完成臂 started 保留：中断宽限窗内批次完成
  那么 以下各条同时成立：
    - started 不触发 hook：不产生任何 hook 面
    - grace 完成臂 started 保留：已执行调用恰有一条 `tool_call_started` 且先于其 `tool_result`

### Rule: queued-steering-injection — 排队 steering 注入（contract 224 收编）

场景: 回合中工具边界注入当前回合 等 6 项见证
  标签: critical
  测试:
    过滤: test_queued_prompt_injects_at_tool_boundary
    过滤: test_queued_prompt_drains_once_as_user_prompt
    过滤: test_queued_prompt_skips_first_request
    过滤: test_queued_prompt_injection_appends_tail_only
    过滤: test_drain_while_stops_at_command_line
    过滤: test_queued_prompt_source_empty_queue_noop
    层级: 单元
  假设 回合中工具边界注入当前回合：回合首请求返回工具调用、第二请求组装前队列已有排队行 "steer now"；注入以 UserPrompt 事件恰好入流一次：队列有一行且回合经历一次工具边界；首请求不含注入：回合启动时队列已有排队行；注入为纯尾部追加：注入前消息序列为已知长度；命令行截断注入：队列依次为 "fix it"、"/status"、"more"；空队列注入为空操作：队列为空
  当 回合中工具边界注入当前回合：第二请求组装；注入以 UserPrompt 事件恰好入流一次：回合完成；首请求不含注入：回合首请求组装；注入为纯尾部追加：注入一行；命令行截断注入：注入源排水；空队列注入为空操作：注入源被排水
  那么 以下各条同时成立：
    - 回合中工具边界注入当前回合：第二请求的消息序列含 "steer now" 的 user 消息且位于工具结果之后；队列归零
    - 注入以 UserPrompt 事件恰好入流一次：事件流恰含一条该行的 UserPrompt 事件且 turn_id 为当前回合；后续请求组装不再重复注入
    - 首请求不含注入：首请求的消息序列不含该排队行
    - 注入为纯尾部追加：消息序列仅在尾部新增恰一条 user 消息且既有消息逐字节不变
    - 命令行截断注入：仅 "fix it" 被取出且 "/status"、"more" 留在队列保持 FIFO
    - 空队列注入为空操作：返回空且消息序列不变且零事件

场景: 子代理上下文无注入源 等 2 项见证
  测试:
    过滤: test_queued_prompt_source_absent_in_subagent_contexts
    过滤: test_harness_bodies_never_preview_or_restore
    层级: 单元
  假设 子代理上下文无注入源：主上下文已安装注入源；队列区分操作者行与 harness 体：队列混有 harness 体（阻塞 rewake 通告 / delegation 完成体）与操作者行
  当 子代理上下文无注入源：子代理上下文构建；队列区分操作者行与 harness 体：读预览、中断回填、并排水全队
  那么 以下各条同时成立：
    - 子代理上下文无注入源：子代理上下文的注入源为空
    - 队列区分操作者行与 harness 体：预览只计只显示操作者行、回填只取操作者行，harness 体留在队内按到达序；排水结果逐条携带来源标记（User / Harness）

### Rule: read-before-write-freshness — 读后写新鲜度（contract 225 收编）

场景: 未读已存在文件的 edit 被拒 等 6 项见证
  标签: critical
  测试:
    过滤: test_edit_requires_prior_read
    过滤: test_edit_after_read_succeeds
    过滤: test_edit_rejects_externally_modified
    过滤: test_unchanged_content_passes_stale_mtime
    过滤: test_consecutive_edits_without_reread
    过滤: test_write_requires_prior_read
    层级: 单元
  假设 未读已存在文件的 edit 被拒：装配了台账的 ToolContext 且目标文件已存在但从未被 read；读后编辑放行：装配了台账的 ToolContext 且 read 已记录目标文件；外部修改后编辑被拒：read 已记录目标文件；mtime 推进但内容未变时放行：read 已记录目标文件；连续编辑不需重读：read 已记录目标文件；覆盖已存在文件的 write 被拒：装配了台账的 ToolContext 且目标文件已存在但从未被 read
  当 未读已存在文件的 edit 被拒：edit 工具对该文件执行替换；读后编辑放行：edit 工具对该文件执行唯一匹配替换；外部修改后编辑被拒：外部写方改写该文件内容后 edit 执行替换；mtime 推进但内容未变时放行：盘面 mtime 被推进到晚于条目且内容与条目 hash 相等时 edit 执行替换；连续编辑不需重读：edit 成功后立即再次 edit 同一文件；覆盖已存在文件的 write 被拒：write 工具对该路径写入新内容
  那么 以下各条同时成立：
    - 未读已存在文件的 edit 被拒：工具返回错误且错误文本含 File has not been read yet；文件内容未被修改
    - 读后编辑放行：工具成功且盘面内容变为替换后文本
    - 外部修改后编辑被拒：工具返回错误且错误文本含 File has been modified since read；文件内容保持外部写方的内容（未被覆盖）
    - mtime 推进但内容未变时放行：工具成功
    - 连续编辑不需重读：第二次编辑成功（写后自更新使台账与盘面一致）
    - 覆盖已存在文件的 write 被拒：工具返回错误且错误文本含 File has not been read yet；原文件内容未被修改

场景: 新建文件的 write 无需先读 等 6 项见证
  测试:
    过滤: test_write_create_file_without_read
    过滤: test_apply_patch_requires_prior_read
    过滤: test_read_records_state_and_caps_content
    过滤: test_read_dedup_returns_unchanged_stub
    过滤: test_read_different_window_full_reread
    过滤: test_write_source_entry_skips_dedup
    层级: 单元
  假设 新建文件的 write 无需先读：装配了台账的 ToolContext 且目标路径不存在；已存在文件的 apply_patch 被拒：装配了台账的 ToolContext 且目标文件已存在但从未被 read；read 记录台账且超帽文件退化为 hash 条目：装配了台账的 ToolContext；同窗口重读返回未变短桩：read 已记录目标文件（读取窗确定）；不同窗口重读完整重发：read 已以 offset 1 读取目标文件；写后条目不参与去重：write 已更新目标文件台账条目
  当 新建文件的 write 无需先读：write 工具对该路径写入内容；已存在文件的 apply_patch 被拒：apply_patch 工具对该文件应用补丁；read 记录台账且超帽文件退化为 hash 条目：read 分别读取常规文件与超过 256KB 的文件；同窗口重读返回未变短桩：以相同 offset/limit 再次 read 且盘面 mtime 未变；不同窗口重读完整重发：以 offset 3 再次 read；写后条目不参与去重：以相同读取窗 read
  那么 以下各条同时成立：
    - 新建文件的 write 无需先读：工具成功且文件落地
    - 已存在文件的 apply_patch 被拒：工具返回错误且错误文本含 File has not been read yet
    - read 记录台账且超帽文件退化为 hash 条目：常规条目含全文与读取窗，超帽条目无全文而 hash 非空；对超帽条目执行 write 被拒（执法门对退化条目同样生效）
    - 同窗口重读返回未变短桩：工具返回含 File unchanged since last read 的短桩且不重发全文
    - 不同窗口重读完整重发：工具返回完整窗口内容（去重不命中）
    - 写后条目不参与去重：工具返回完整内容（写后条目不去重，防指回编辑前内容）

场景: 外部修改触发回合头变更提醒 等 6 项见证
  测试:
    过滤: test_changed_file_injects_reminder
    过滤: test_touched_not_modified_no_reminder
    过滤: test_changed_file_reminder_drains_once
    过滤: test_reread_after_notice_returns_new_content
    过滤: test_notice_keeps_write_gate_refusing_until_reread
    过滤: test_edited_file_change_also_notices
    层级: 单元
  假设 外部修改触发回合头变更提醒：read 已记录目标文件且 FileChangeNotice 注入面装配于主循环；touched-not-modified 不注入：read 已记录目标文件；变更提醒 drain-once：外部修改已触发一次 FileChangeNotice 注入；通知后重读返回新内容：外部修改已触发一次 FileChangeNotice 注入（条目保持陈旧）；通知后写门拒绝直至重读：外部修改已触发一次 FileChangeNotice 注入（条目保持陈旧）；编辑后条目的外部改动同样提醒：edit 已刷新目标文件台账条目（source=Write）
  当 外部修改触发回合头变更提醒：外部写方改写该文件后发起下一回合；touched-not-modified 不注入：盘面 mtime 推进但内容与条目 hash 相等后发起回合；变更提醒 drain-once：下一回合再次进入循环头；通知后重读返回新内容：模型全量 read 该文件；通知后写门拒绝直至重读：模型未重读直接 write 该文件；编辑后条目的外部改动同样提醒：外部写方改写该文件后发起下一回合
  那么 以下各条同时成立：
    - 外部修改触发回合头变更提醒：事件流出现 FileChangeNotice 注入且文本含 was modified, either by the user or by a linter；注入文本含变更片段（行号标注）；注入事件经无 hook 发射面（user_prompt_submit 钩子对该注入零执行）
    - touched-not-modified 不注入：事件流零 FileChangeNotice 注入；条目 mtime 被刷新（下回合不再扫描）
    - 变更提醒 drain-once：零二次注入（noticed 抑制标记记录已通知的盘面 hash）
    - 通知后重读返回新内容：工具返回新内容（dedup 因 mtime 不等不命中，read it again 指示不落空）
    - 通知后写门拒绝直至重读：工具被拒（fork 隔离承诺在活环路兑现：宁可多读不可盲写）；模型重读后 write 放行
    - 编辑后条目的外部改动同样提醒：事件流出现 FileChangeNotice 注入（编辑后条目不退出变更扫描，CC 同形）；注入后条目 source 仍为 Write 且保持陈旧（写门拒绝直至重读）

场景: 被删除文件从台账驱逐 等 6 项见证
  测试:
    过滤: test_deleted_file_evicted_from_ledger
    过滤: test_subagent_snapshot_isolation
    过滤: test_unwired_context_bypasses_enforcement
    过滤: test_read_state_wired_at_production_assembly
    过滤: test_tool_descriptions_carry_preread_instruction
    过滤: test_bash_modified_file_requires_reread
    层级: 单元
  假设 被删除文件从台账驱逐：read 已记录目标文件；子代理快照隔离：父上下文已 read 目标文件且子上下文由 child_context_for 构造；未装配台账的上下文保持旁路：ToolContext 未装配台账（None，显式构造面）；生产装配面结构守卫：仓库生产装配源码；工具描述必读指令守卫：工具注册表的 edit 与 write 定义；bash 改动文件后编辑被拒重读后放行：read 已记录目标文件
  当 被删除文件从台账驱逐：外部删除该文件后发起回合；子代理快照隔离：子代理编辑该文件成功后父代理编辑同一文件；未装配台账的上下文保持旁路：对从未 read 的已存在文件执行 write；生产装配面结构守卫：结构守卫扫描 interactive / run / serve / rpc / sdk harness 五面；工具描述必读指令守卫：断言描述文本；bash 改动文件后编辑被拒重读后放行：bash 工具改写该文件（bash 不入台账）后 edit 执行替换
  那么 以下各条同时成立：
    - 被删除文件从台账驱逐：零注入且台账条目被移除；重建同名文件后 write 被拒（驱逐后无条目，回到未读门）
    - 子代理快照隔离：父的编辑被 mtime 门拒绝（父台账未感知子编辑，强制重读）
    - 未装配台账的上下文保持旁路：工具成功（旁路面字节级保持 225 前行为，零成本）
    - 生产装配面结构守卫：五面均含 with_read_state 装配调用
    - 工具描述必读指令守卫：edit 描述含 conversation before editing；write 描述含 you MUST use the read tool first
    - bash 改动文件后编辑被拒重读后放行：编辑被拒（mtime 门兜底 bash 面）；read 重读后编辑放行

场景: core 压缩清空台账 等 6 项见证
  注: 「mtime 严格回退被拒」的见证不在此重复认领——该行为由 core-read-state 规则的
    「写前必须读过」场景（`test_rollback_mtime_refused_when_content_differs`）执法；
    本场景只负责压缩清空台账这一面。
  测试:
    过滤: test_compaction_clears_read_state
    过滤: test_equal_mtime_with_changed_content_is_refused
    过滤: test_tracked_path_that_vanished_is_refused
    过滤: test_windowed_observation_compares_its_own_window
    过滤: test_windowed_observation_catches_lines_shifted_above
    层级: 单元
  假设 core 压缩清空台账：台账已记录条目且 core 自动压缩或 rpc/SDK 手动压缩触发；mtime 相等但内容不同被拒：read 已记录目标文件；被跟踪路径消失被拒而非当创建面：台账已跟踪某路径；观测窗口只比对自身窗口：read 只取了文件的一个行窗口；窗口观测捕获上方插入导致的位移：读窗口上方被插入了新行，窗口内文本因此位移；mtime 严格回退被拒：read 已记录目标文件
  当 core 压缩清空台账：压缩回合完成；mtime 相等但内容不同被拒：盘面在同一 mtime tick 内被原地改写（formatter / `sed -i` / 原地重写编辑器）；被跟踪路径消失被拒而非当创建面：该路径在磁盘上消失（原子保存的 write-temp→rename 窗口、`git checkout`、 格式化器保存）；观测窗口只比对自身窗口：写门确证内容；窗口观测捕获上方插入导致的位移：写门确证内容；mtime 严格回退被拒：盘面被替换为内容不同且 mtime 早于条目的文件（保时间戳恢复面）后 write
  那么 以下各条同时成立：
    - core 压缩清空台账：台账为空（压缩逐出 read 结果后台账不再承认旧观察）
    - mtime 相等但内容不同被拒：write 被拒——mtime 不是内容身份的代理，"mtime 相等 ⇒ 未变更"是洞， 门必须确证磁盘字节就是模型观察到的那些
    - 被跟踪路径消失被拒而非当创建面：write 被拒并携带 `VANISHED_MESSAGE`——放行会覆盖模型从未见过的内容
    - 观测窗口只比对自身窗口：只比对那条窗口，不把窗口外内容当作已观察
    - 窗口观测捕获上方插入导致的位移：位移被识别为变更并拒绝
    - mtime 严格回退被拒：工具被拒（时间回退不进快路径，hash 对比臂兜底）；内容相同的时间回退放行（假阳性消解臂同形）

场景: 非文本读入账解锁写门 等 6 项见证
  测试:
    过滤: test_binary_file_read_stub_then_writable
    过滤: test_image_read_then_write_passes
    过滤: test_diff_snippet_truncates_on_char_boundary
    过滤: test_write_io_error_single_prefix
    过滤: test_ledger_keys_normalize_lexical_spelling
    过滤: test_invisible_diff_notice_not_labeled_oversize
    层级: 单元
  假设 非文本读入账解锁写门：目标文件为非 UTF-8 二进制内容；图片读入账后写放行：目标文件为合法图片且模型接受图片输入；diff 截断字符边界安全：多字节 UTF-8 内容的长 diff 超过字节帽；write 落盘失败错误单前缀：write 目标为不可落盘路径（如目录）；词法拼写变体同条目：read 以 src/a.rs 拼写记录条目；通知文案不误称过大：全文条目的新旧文本经 lossy 归一渲染相等（真实差异为不可见字节）
  当 非文本读入账解锁写门：read 该文件后 write 覆盖；图片读入账后写放行：read 该图片后 write 覆盖同一路径；diff 截断字符边界安全：diff_snippet 渲染截断；write 落盘失败错误单前缀：tracked_write 返回 io 错误；词法拼写变体同条目：edit 以 ./src/a.rs 拼写触碰写门；通知文案不误称过大：scan 注入变更通知
  那么 以下各条同时成立：
    - 非文本读入账解锁写门：read 返回字节数事实 stub（不重发字节）且条目 hash-only 入账；write 放行（NOT_READ 死循环消除）
    - 图片读入账后写放行：read 成功且条目 hash-only 入账，write 放行（图片分支早退不入账的死循环消除）
    - diff 截断字符边界安全：不 panic 且截断点落在字符边界（截断尾注行数只数内容行）
    - write 落盘失败错误单前缀：工具错误文本恰含一次路径前缀（display: io 错误，无双写）
    - 词法拼写变体同条目：门命中同一条目（components 归一，假 NOT_READ 消除）
    - 通知文案不误称过大：通知不含 file is too large 且如实说明变更不可见为文本差异

### Rule: event-vocabulary — 词汇表 21 与三分区

场景: core 面分区与词汇表同源
  测试:
    过滤: test_hook_event_unreachable_set_matches_rejection
    层级: 单元
  假设 core `HookFace` 枚举
  当 对 21 事件做面映射分区断言
  那么 19 个可达事件各有 core 面、2 个外生产事件无 core 面、零事件漏配

### Rule: continuation-loop — stop continuation 环路

场景: stop 阻断注入 reason 并续跑 等 5 项见证
  标签: critical
  测试:
    过滤: test_stop_continuation_injects_reason_and_continues_turn
    过滤: test_stop_continuation_cap_forces_completion_with_warning
    过滤: test_stop_continuation_reset_each_turn
    过滤: test_stop_continuation_suppressed_on_context_recovery_exhaustion
    过滤: test_subagent_stop_block_injects_parent_feedback
    层级: 单元
  假设 stop 阻断注入 reason 并续跑：装好 hooks 的会话，stop hook 恒输出 `{"decision":"blocked","reason":"run the tests"}`；连续帽到放行完成并出警告：stop hook 恒阻断；计数每回合归零：上一回合曾达连续阻断帽；上下文恢复耗尽抑制面继续覆盖阻断：`suppress_stop_hooks` 已置位（198）；subagent_stop 阻断注入父回合 feedback：subagent_stop hook 输出 `{"decision":"blocked","reason":"verify the output"}`
  当 stop 阻断注入 reason 并续跑：回合到达 stop 锚且帽未耗尽；连续帽到放行完成并出警告：同回合内连续阻断达 `STOP_CONTINUATION_CAP`（5）次后再次到达 stop 锚；计数每回合归零：新回合的 stop hook 再次阻断；上下文恢复耗尽抑制面继续覆盖阻断：stop hook 恒阻断且回合到达 stop 锚；subagent_stop 阻断注入父回合 feedback：子代理终结、父侧 `subagent_stop` 面派发并获阻断
  那么 以下各条同时成立：
    - stop 阻断注入 reason 并续跑：回合不完成（无 `TurnCompleted`），reason 经清洗后以 `HookContextInjected` 落会话，且同回合发起下一次模型请求（请求消息含注入文本）
    - 连续帽到放行完成并出警告：第 6 次不再注入、回合照常完成且会话事件流含一次帽警告
    - 计数每回合归零：新回合从零计数、注入照常发生
    - 上下文恢复耗尽抑制面继续覆盖阻断：不派发、不注入、回合完成（死亡螺旋防护优先于 continuation）
    - subagent_stop 阻断注入父回合 feedback：reason 经清洗后注入父回合（`HookContextInjected`），子代理不复活

### Rule: post-tool-feedback — feedback 附加通道

场景: feedback 附加到工具结果 等 2 项见证
  标签: critical
  测试:
    过滤: test_post_tool_use_feedback_attaches_to_tool_result
    过滤: test_post_tool_use_zero_cost_without_hooks
    层级: 单元
  假设 feedback 附加到工具结果：post_tool_use hook 对某工具输出合法 Feedback 公告；hooks 未装时工具路径零等待：未装任何 hook 的会话
  当 feedback 附加到工具结果：该工具调用完成、结果组装时；hooks 未装时工具路径零等待：工具批执行
  那么 以下各条同时成立：
    - feedback 附加到工具结果：模型可见的工具结果尾部含经 033 清洗与 reminder wrap 的 feedback 文本， 原结果正文不被替换
    - hooks 未装时工具路径零等待：`PostToolUse` awaited 臂零派发（`is_empty` 旁路），工具路径无 hook 开销

### Rule: trigger-faces — 七个 core 内 fire 点

场景: pre_compact 在自动与手动压缩入口各 fire 等 6 项见证
  测试:
    过滤: test_pre_compact_fires_at_auto_and_manual_compaction
    过滤: test_post_tool_batch_fires_once_per_batch_with_tool_names
    过滤: test_post_tool_batch_skipped_for_empty_batch
    过滤: test_notification_fires_at_approval_request
    过滤: test_task_created_fires_on_task_create
    过滤: test_task_completed_fires_only_on_completed_status
    层级: 单元
  假设 pre_compact 在自动与手动压缩入口各 fire：装 hook 记录器的会话；post_tool_batch 批尾恰一次：单回合一个含三个工具调用的并行批；空批不 fire：回合无工具调用；notification 在审批等待点 fire：ask 模式权限门拦下一条命令；task_created 在 TaskCreate 成功臂 fire：内建 `TaskCreate` 工具成功执行；task_completed 仅在 completed 状态 fire：内建 `TaskUpdate` 分别以 status=completed 与 status=in_progress 成功执行
  当 pre_compact 在自动与手动压缩入口各 fire：分别触发自动压缩与手动 `manual_compaction_round`；post_tool_batch 批尾恰一次：批全部 resolve、下次模型请求前；空批不 fire：回合完成；notification 在审批等待点 fire：审批请求产生并挂起等待批准；task_created 在 TaskCreate 成功臂 fire：回合处理该 outcome；task_completed 仅在 completed 状态 fire：回合处理两个 outcome
  那么 以下各条同时成立：
    - pre_compact 在自动与手动压缩入口各 fire：两入口各 fire 恰一次 `pre_compact`（先于压缩体运行，message 含触发因）
    - post_tool_batch 批尾恰一次：`post_tool_batch` fire 恰一次且 message 含三个工具名
    - 空批不 fire：`post_tool_batch` 零 fire
    - notification 在审批等待点 fire：`notification` fire 恰一次且 message 含审批摘要
    - task_created 在 TaskCreate 成功臂 fire：`task_created` fire 恰一次且 `tool_name=TaskCreate`；工具失败臂不 fire
    - task_completed 仅在 completed 状态 fire：仅 completed 臂 fire `task_completed` 恰一次，in_progress 臂零 fire

场景: file_changed 按变更文件逐个 fire
  测试:
    过滤: test_file_changed_fires_per_changed_file
    层级: 单元
  假设 台账内两个文件被外部修改
  当 请求头扫描发现变更并发 FileChangeNotice
  那么 `file_changed` fire 恰两次且每次 message 为对应路径

### Rule: expansion-face — 展开 prompt 面

场景: 展开提交先 fire expansion 再 fire submit 等 2 项见证
  测试:
    过滤: test_user_prompt_expansion_fires_before_submit_face
    过滤: test_user_prompt_expansion_not_fired_on_plain_submit
    层级: 单元
  假设 展开提交先 fire expansion 再 fire submit：经 `submit_expanded_prompt` 提交一条 MCP prompt 展开文本；普通提交不 fire expansion：经 `submit_prompt` 提交普通文本
  当 展开提交先 fire expansion 再 fire submit：回合头 prompt 面运行；普通提交不 fire expansion：回合头 prompt 面运行
  那么 以下各条同时成立：
    - 展开提交先 fire expansion 再 fire submit：`user_prompt_expansion` 先 fire（message=最终 prompt）、`user_prompt_submit` 后 fire，各恰一次
    - 普通提交不 fire expansion：`user_prompt_expansion` 零 fire、`user_prompt_submit` 恰一次

### Rule: review-fix-229 — 投递面 verdict 消费与清偿修订

场景: subagent_stop feedback 经 live relay 抵达父回合 等 6 项见证
  测试:
    过滤: test_subagent_stop_feedback_via_live_relay_reaches_parent
    过滤: test_subagent_stop_feedback_injection_lands_after_tool_results
    过滤: test_subagent_stop_feedback_capped_per_turn
    过滤: test_pre_compact_shares_compaction_turn_id
    过滤: test_manual_compact_preserves_pre_events_on_error
    过滤: test_hook_denial_reason_sanitized
    层级: 单元
  假设 subagent_stop feedback 经 live relay 抵达父回合：root 会话装 blocked 的 subagent_stop hook 且 live relay 活跃（depth==1）；subagent_stop 注入落在 tool_result 之后：subagent_stop hook blocked 且子代理事件走批尾 drain 面；subagent_stop 父回合 feedback 计帽：同回合内 7 个子代理全部被 blocked；pre_compact 面与 Compaction 事件共享 compact-<n> 且批 seq 唯一：装会失败的 pre_compact hook；压缩体失败时 pre_compact 失败记录仍发射：pre_compact hook 失败且随后的 summary 请求失败；deny 公告 reason 过 033 清洗：pre_tool_use hook 公告的 reason 携伪造闭合标签与指令文本
  当 subagent_stop feedback 经 live relay 抵达父回合：task 工具 spawn 的子代理结束、事件走 live relay 转发；subagent_stop 注入落在 tool_result 之后：工具批收尾；subagent_stop 父回合 feedback 计帽：父回合 feedback 注入计数达帽（5）；pre_compact 面与 Compaction 事件共享 compact-<n> 且批 seq 唯一：手动压缩轮运行并返回事件批；压缩体失败时 pre_compact 失败记录仍发射：`manual_compaction_round` 返回 Err；deny 公告 reason 过 033 清洗：工具被 deny、拒绝文本进入模型上下文与 wire
  那么 以下各条同时成立：
    - subagent_stop feedback 经 live relay 抵达父回合：父回合仍收到含公告 reason 的 reminder 注入（`HookContextInjected` 事件， hook=subagent_stop）——live 面消费 verdict 而非丢弃
    - subagent_stop 注入落在 tool_result 之后：注入 user 消息位于该批全部 tool_result 消息之后（provider 配对不破）
    - subagent_stop 父回合 feedback 计帽：第 6 个起不再注入且出恰一次 cap 警告行（`HookFailed` 事件）
    - pre_compact 面与 Compaction 事件共享 compact-<n> 且批 seq 唯一：hook 失败记录与 Compaction 事件 turn_id 相同、返回批 seq 全批唯一递增
    - 压缩体失败时 pre_compact 失败记录仍发射：hook 失败记录仍经锚发射（live 可观测）而非随 pre 向量丢弃
    - deny 公告 reason 过 033 清洗：两处均为 `sanitize_trusted_content` 清洗后文本

场景: post_tool_use feedback 落 HookContextInjected 事件 等 3 项见证
  测试:
    过滤: test_post_tool_use_feedback_persisted_as_event
    过滤: test_task_completed_fires_on_transition_only
    过滤: test_recovery_compaction_fires_pre_compact
    层级: 单元
  假设 post_tool_use feedback 落 HookContextInjected 事件：带归因标签的 post_tool_use hook 公告 blocked+reason；TaskCompleted 仅状态迁移时 fire：任务已处 completed；恢复压缩轮 fire pre_compact：198 溢出恢复触发全量压缩轮且装 pre_compact hook
  当 post_tool_use feedback 落 HookContextInjected 事件：feedback 附加到该工具结果；TaskCompleted 仅状态迁移时 fire：TaskUpdate 再次置 completed 且成功；恢复压缩轮 fire pre_compact：恢复轮运行
  那么 以下各条同时成立：
    - post_tool_use feedback 落 HookContextInjected 事件：同批发射 `HookContextInjected` 事件（会话 JSONL 可查、 resume 重建可见），其 `hook` 字段是该钩子的归因标签而非生命周期事件名——事件名是时间线行上已有的信息，且同一事件上的每个插件都会撞成同一个名字，操作者据此无法分辨是哪个插件说了话；而 `event` 字段仍是该钩子所挂的生命周期事件（`post_tool_use`），不得被标签顶替——审计面据此渲染 `… {hook} on {event}`，两字段同值即丢失生命周期事件
    - TaskCompleted 仅状态迁移时 fire：task_completed 零 fire；对照先 in_progress 再 completed 恰 fire 一次
    - 恢复压缩轮 fire pre_compact：pre_compact fire 恰一次（message=auto recovery）

### Rule: bash-cwd-reset-notice — bash cwd 重置告知面

场景: cd 未驻留追加消息 等 6 项见证
  标签: critical
  测试:
    过滤: test_bash_cwd_reset_message_after_nonsticky_cd
    过滤: test_bash_cwd_no_reset_message_when_sticky
    过滤: test_bash_cwd_reset_message_outside_boundary_envelope
    过滤: test_bash_cwd_no_message_when_sentinel_missing
    过滤: test_bash_cwd_reset_message_via_sandbox_gate
    过滤: test_bash_exit_failure_stays_failure_with_sentinel
    层级: 单元
  假设 cd 未驻留追加消息：会话 cwd 为工作根且存在子目录；驻留原地零消息：会话 cwd 为工作根；消息位于数据边界信封之外：bash 执行 cd 未驻留命令且输出经 sanitize 包裹；sentinel 缺失静默降级：命令以 `exec` 将 shell 替换（EXIT trap 不再运行；2026-10-10 评审修订：trap 化后 `exit` 不再降级而是照常告知）；sandbox 面同行为：挂载 stub sandbox gate 且命令经同一组装点 wrap；失败命令退出码保全：命令最后一条语句非零退出（非 exit 形式）
  当 cd 未驻留追加消息：bash 执行 `cd <子目录> && pwd`；驻留原地零消息：bash 执行 `pwd`；消息位于数据边界信封之外：结果组装；sentinel 缺失静默降级：结果组装；sandbox 面同行为：gate 返回含 sentinel 的输出；失败命令退出码保全：结果组装
  那么 以下各条同时成立：
    - cd 未驻留追加消息：结果文本以 `Shell cwd was reset to <工作根>` 收尾且 sentinel 字节不残留
    - 驻留原地零消息：结果不含 `Shell cwd was reset`
    - 消息位于数据边界信封之外：重置消息行位于尾边界标记之后（不被信封包裹）
    - sentinel 缺失静默降级：无重置消息且无 sentinel 字节残留
    - sandbox 面同行为：检测与消息与本地面一致（sentinel 剥离 + 消息追加）
    - 失败命令退出码保全：is_error 为真（sentinel trap 不改写命令退出状态）

场景: 退出状态值保全 等 6 项见证
  测试:
    过滤: test_bash_exit_status_value_preserved
    过滤: test_bash_cwd_notice_after_exit_command
    过滤: test_bash_cwd_notice_survives_stderr_output
    过滤: test_bash_sticky_silent_when_exit_trap_writes
    过滤: test_bash_no_sentinel_residue_under_xtrace
    过滤: test_shell_moved_resolves_symlink_alias_as_not_moved
    层级: 单元
  假设 退出状态值保全：命令以 `exit 7` 终止；exit 终止仍告知：命令 cd 未驻留后以 exit 终止 shell；stderr 输出不吞告知：命令 cd 未驻留且向 stderr 写入；驻留原地时 EXIT trap 输出不误报：命令未移动 shell 且注册了无换行输出的 EXIT trap；回显模式无 sentinel 残留：命令开启 shell xtrace（set -x）且 cd 未驻留；symlink 别名不算移动：会话目录经 symlink 别名可达（逻辑 PWD 同 inode 异拼写）
  当 退出状态值保全：结果组装；exit 终止仍告知：结果组装；stderr 输出不吞告知：结果组装；驻留原地时 EXIT trap 输出不误报：结果组装；回显模式无 sentinel 残留：结果组装；symlink 别名不算移动：移动判定执行
  那么 以下各条同时成立：
    - 退出状态值保全：is_error 为真（EXIT trap 不改写命令自选的退出码）
    - exit 终止仍告知：重置消息照常收尾（EXIT trap 先于退出运行）且 is_error 为假
    - stderr 输出不吞告知：重置消息仍收尾、无 sentinel 残留且 is_error 反映命令真实成败
    - 驻留原地时 EXIT trap 输出不误报：无重置消息（读取以 sentinel 换行为界）且命令自身输出字节保真
    - 回显模式无 sentinel 残留：重置消息照常追加且 xtrace 回显的 sentinel 字节被剥净
    - symlink 别名不算移动：别名目录不判为移动、真实异目录判为移动、无读取不判为移动

### Rule: bash-cwd-reset-notice-event — tool_result 结构化 notice 事件面

场景: 事件携带 cwd_reset notice 等 3 项见证
  标签: critical
  测试:
    过滤: test_tool_result_event_carries_cwd_reset_notice
    过滤: test_tool_result_event_no_notice_when_sticky
    过滤: test_hook_denied_tool_result_has_no_notice
    层级: 单元
  假设 事件携带 cwd_reset notice：会话 cwd 为工作根且存在子目录；驻留原地事件无 notice 字段：会话 cwd 为工作根；hook 拒绝结果无 notice 字段：一条工具调用被 hook 拒绝
  当 事件携带 cwd_reset notice：bash 执行 `cd <子目录> && pwd` 且回合发射 tool_result 事件；驻留原地事件无 notice 字段：bash 执行 `pwd` 且回合发射 tool_result 事件；hook 拒绝结果无 notice 字段：拒绝的 tool_result 事件发射
  那么 以下各条同时成立：
    - 事件携带 cwd_reset notice：事件 notice 字段 kind 为 `cwd_reset` 且 dir 为会话目录
    - 驻留原地事件无 notice 字段：事件不含 notice 字段
    - hook 拒绝结果无 notice 字段：事件不含 notice 字段

### Rule: prompt-cwd-reset-note — 系统提示词 cwd 预防句

场景: 提示词含 cwd 不持久预防句 等 2 项见证
  测试:
    过滤: test_compose_system_prompt_cwd_reset_note
    过滤: test_cwd_reset_note_follows_cwd_line
    层级: 单元
  假设 提示词含 cwd 不持久预防句：正常装配（cwd 非空）；预防句紧随工作目录行：正常装配
  当 提示词含 cwd 不持久预防句：compose_system_prompt 输出；预防句紧随工作目录行：定位 `Current working directory` 行
  那么 以下各条同时成立：
    - 提示词含 cwd 不持久预防句：环境尾含「bash 调用间 cwd 重置、用绝对路径」预防句
    - 预防句紧随工作目录行：预防句位于其后且在 `Today's date` 行之前

### Rule: prompt-capability-gate — 能力句随工具表门控

场景: 委派措辞随 task 工具门控 等 6 项见证
  测试:
    过滤: test_delegation_clause_gated_on_task_tool
    过滤: test_task_planning_bullet_gated_with_its_whole_line
    过滤: test_capability_marker_duplicate_is_a_composition_error
    过滤: test_external_tool_text_cannot_forge_a_capability_marker
    过滤: test_bullet_marker_inside_prose_is_reported_not_swallowed
    过滤: test_namesake_extension_tools_do_not_arm_capability_sentences
    层级: 单元
  假设 委派措辞随 task 工具门控：同一份基线分别以「含 task」与「不含 task」的工具表组合；任务规划条目随 task 工具族整行门控：工具表分别含 TaskCreate+TaskUpdate、仅含 TaskCreate、两者皆无；能力标记重复即组合错误：自定义基线含两份同一能力标记；外部工具文本不得伪造能力标记：MCP / Lua 工具的 name 或 description 含能力标记字面拼写；条目标记夹在正文中被报错而非吞行：自定义基线把整行标记写在一行散文中间；同名扩展工具不点亮能力句：注册表含名为 task / TaskCreate / TaskUpdate 的扩展工具但无内建同族工具
  当 委派措辞随 task 工具门控：compose_system_prompt 完成；任务规划条目随 task 工具族整行门控：compose_system_prompt 完成；能力标记重复即组合错误：组合执行；外部工具文本不得伪造能力标记：compose_system_prompt 完成；条目标记夹在正文中被报错而非吞行：组合执行；同名扩展工具不点亮能力句：以该注册表的 is_builtin 事实组合系统提示
  那么 以下各条同时成立：
    - 委派措辞随 task 工具门控：含 task 面保留「delegating subtasks」且身份句逗号句读完整；不含 task 面 该措辞消失、周围标点不留残迹、无字面标记泄漏（2026-10-22：默认 max_depth=1 下子代理注册表已剔除 task，提示词却仍宣告可委派，子代理 据此推理不可能执行的能力）
    - 任务规划条目随 task 工具族整行门控：两者俱全时条目渲染；缺任一项时整行移除——无孤儿 `- ` 行、无多余空行、 无字面标记残留（四个 task 工具均 main_agent_only，子代理面无此句）
    - 能力标记重复即组合错误：返回错误且错误文本点名该标记（第二份否则会作为字面标记抵达模型）
    - 外部工具文本不得伪造能力标记：组合照常成功、该工具行原样渲染；标记计数与替换只作用于基线原文， 注入的工具清单不参与扫描（原实现先拼清单再计数，任一 server 的描述 即可让每次会话装配 panic；无标记的自定义基线上还会删掉该工具的行）
    - 条目标记夹在正文中被报错而非吞行：返回错误且错误文本引用该行；不得删除整行而丢失同行无关内容 （原 drop_own_line 谓词删除所有含标记的行）
    - 同名扩展工具不点亮能力句：两句能力措辞均不出现；内建工具齐备的面两句均出现 （门控语义与 contract 174 turn boundary 的 is_builtin 同源）

场景: 开闸访问器与组合器同一套校验（2026-10-22 复审 F-7）
  测试:
    过滤: test_baseline_with_capabilities_open_rejects_a_doubled_marker
    层级: 单元
  假设 传入含两份同一能力标记的基线文本
  当 开闸渲染执行
  那么 返回错误；不得以全量替换产出组合器拒绝生成的期望文本

### Rule: report-findings-tool — code-review findings 上报工具

场景: 计数行两态 等 6 项见证
  测试:
    过滤: test_count_line_faces
    过滤: test_schema_rejects_unknown_fields_and_bad_enums
    过滤: test_bounded_fields_enforced_at_runtime
    过滤: test_head_label_faces
    过滤: test_definition_orchestration_attributes
    层级: 单元
  假设 计数行两态：一次空 findings 报告与一次两条 findings 的报告；未知字段与坏枚举拒绝：载荷携带未声明字段或 verdict 为 REFUTED 的 finding；有界字段运行时强校验：某 finding 的 short_summary 超 60 字符；头行标签两态：带 level 与不带 level 的两个载荷；编排属性声明：report_findings 的工具定义；注册序尾穷举钉死：内建注册表
  当 计数行两态：工具执行；未知字段与坏枚举拒绝：工具执行；有界字段运行时强校验：工具执行；头行标签两态：取头行标签；编排属性声明：检查编排属性；注册序尾穷举钉死：取名字序
  那么 以下各条同时成立：
    - 计数行两态：结果正文分别为 `No findings reported.` 与 `2 findings reported.`（输出计数行如实反映载荷条数）
    - 未知字段与坏枚举拒绝：返回 InvalidArguments 且不产出结果（输出：拒绝面带工具名）
    - 有界字段运行时强校验：返回 InvalidArguments 且错误信息点名该字段（输出：字段名可定位）
    - 头行标签两态：分别为 `{level} · 计数短语` 与 `review · 计数短语`（输出：level 回显或退化词；计数短语经 count_phrase 单源，`1 finding` 单数、其余复数）
    - 编排属性声明：并发安全与 main-agent-only 为真，外部输出/操作员驻停/自 bounded 为假
    - 注册序尾穷举钉死：十六名精确匹配且 `report_findings` 居追加序尾（输出：名字集与序完全一致）
### Rule: rewake-drain-delegation — 通告排水委托

场景: AgentLoop 排水委托 runner 等 2 项见证
  标签: critical
  测试:
    过滤: test_agent_loop_takes_rewake_notices_from_runner
    过滤: test_unattended_completion_chain_is_bounded_and_rearmed
    层级: 单元
  假设 AgentLoop 排水委托 runner：runner 通告队列含 N 条通告；无人值守完成链有上限且可复位：一个会话已连续驱动 `MAX_UNATTENDED_COMPLETION_CHAIN` 次由完成触发的回合
  当 AgentLoop 排水委托 runner：经 AgentLoop 调用排水；无人值守完成链有上限且可复位：又有子代理完成、宿主再次调用交付
  那么 以下各条同时成立：
    - AgentLoop 排水委托 runner：取走全部 N 条且再次排水得空
    - 无人值守完成链有上限且可复位：交付拒绝该跳（chain_refused 非零、delivered 为 0、不产生事件）， 且完成**留在队列里不丢**；一次真实操作者提交复位后，该完成随即送达

### Rule: bash-identity-and-harvest — Bash 身份 env 与收割 source

场景: Bash 面身份三键 等 5 项见证
  标签: critical
  测试:
    过滤: test_bash_env_session_identity_exported
    过滤: test_bash_sources_session_env_files
    过滤: test_bash_sources_missing_session_env_dir_silently
    过滤: test_bash_zero_source_when_session_env_off
    过滤: test_bash_identity_env_keeps_exit_semantics
    层级: 单元
  假设 Bash 面身份三键：会话上下文有 id 与 effort；收割链 source 生效：session_env 开启且会话 env 目录放有一个导出 `PROBE_VAR=ok` 的 .sh；收割目录缺失静默：session_env 开启但会话 env 目录不存在；关闭零 source：session_env 关闭且目录放有 `PROBE_VAR=off` 的 .sh；退出码语义零扰动：Bash 执行 `exit 3`
  当 Bash 面身份三键：Bash 工具执行 `env` 探针命令；收割链 source 生效：Bash 执行 `echo $PROBE_VAR`；收割目录缺失静默：Bash 执行普通命令；关闭零 source：Bash 执行 `echo ${PROBE_VAR:-unset}`；退出码语义零扰动：收割链开启
  那么 以下各条同时成立：
    - Bash 面身份三键：stdout 含 SHADOW_SESSION_ID 与 SHADOW_EFFORT 值
    - 收割链 source 生效：stdout 为 ok
    - 收割目录缺失静默：命令正常执行且无告警
    - 关闭零 source：stdout 为 unset（文件未被 source）
    - 退出码语义零扰动：工具返回退出码 3 语义与未开启一致

### Rule: tool-context-domains — ToolContext 六域分组

场景: 六域分组结构不变式 等 3 项见证
  标签: critical
  测试:
    过滤: test_tool_context_keeps_six_domains_and_no_flat_fields
    过滤: test_call_origin_is_an_exhaustive_two_variant_enum
    层级: 守卫
  假设 六域分组结构不变式：shadow-core 的 ToolContext 生产段源码；域内字段私有且经访问器读取：已分组完成的 ToolContext；调用来源枚举恰为两变体且判定按变体测试：shadow-core 的 CallOrigin 生产段源码
  当 六域分组结构不变式：扫描其结构体字段与各域字段数；域内字段私有且经访问器读取：外部模块读取权限门、超时或调用来源；调用来源枚举恰为两变体且判定按变体测试：扫描枚举变体与其 is_subagent 判定体
  那么 以下各条同时成立：
    - 六域分组结构不变式：顶层仅持有 workspace/gates/observers/remote/session/call 六个域、 零平坦 pub 字段，各域字段数为 7/4/6/4/8/3（能力全集不因分组而减少）， cancel 仍为 OnceLock 取消单元，调用来源仍为 CallOrigin 枚举而非可误设 bool
    - 域内字段私有且经访问器读取：只能经 permission()/timeout()/origin() 访问器读取， 不得直接触达域内字段
    - 调用来源枚举恰为两变体且判定按变体测试：变体恰为 Main/Subagent 两个（第三个变体不得存在）， is_subagent 必须写成 matches!(self, Self::Subagent)， 不得由「非 Main」反推——否则将来新增变体会被静默当作 Main

### Rule: event-plane-single-emission — 事件发射管道归一个平面

场景: 八字段收进单一平面且字段私有 等 3 项见证
  标签: critical
  测试:
    过滤: test_event_plane_owns_the_emission_pipeline
    过滤: test_event_plane_emit_observes_before_the_fold
    层级: 守卫
  假设 八字段收进单一平面且字段私有：shadow-core 的 AgentLoop 与 EventPlane 生产段源码；回合重置与控制面排空各只有一处：已完成 B12 归并的发射平面；发射点内 tap 先于折叠观察：2026-10-21 记忆修复确立的折叠纪律
  当 八字段收进单一平面且字段私有：扫描 AgentLoop 字段表与 EventPlane 字段表；回合重置与控制面排空各只有一处：扫描 run_turn 头部与各面生产段；发射点内 tap 先于折叠观察：扫描 `EventPlane::emit` 函数体
  那么 以下各条同时成立：
    - 八字段收进单一平面且字段私有：AgentLoop 只持有 `events: EventPlane` 一个事件字段， last_events / mirror / open_delta / tap / pending / debug_seq / live_forwarded / bus 八个字段一个不少地留在平面内（能力全集不因归并而减少）， 且平面字段零 pub 可见性——只能经方法触达
    - 回合重置与控制面排空各只有一处：mirror 清空、open_delta 关闭、去重账本清空只能经 `re_baseline()` 一次完成， 控制面事件只能经 `drain_pending()` 排空， 任何面都不得直接借用去重账本或裸访问 pending 队列
    - 发射点内 tap 先于折叠观察：tap 的 observe 必须出现在折叠判定之前（片段按发射顺序逐片段可见）， 广播与 Vec 压入仍在发射点内并保持 149 锚点顺序，mirror 写入同为发射点的一部分

### Rule: hook-plane-owns-the-hook-state — hook 状态归一个平面

场景: 五字段收进单一平面且字段私有 等 3 项见证
  标签: critical
  测试:
    过滤: test_hook_plane_owns_the_hook_state
    过滤: test_once_gates_replace_the_flat_booleans
    层级: 守卫
  假设 五字段收进单一平面且字段私有：shadow-core 的 AgentLoop 与 HookPlane 生产段源码；捕获与重放只在平面内配对：pre_tool_use 捕获 / post_tool_use 重放的按 call id 配对；一次性门取代平坦布尔：已完成的 OnceGate 迁移
  当 五字段收进单一平面且字段私有：扫描 AgentLoop 字段表与 HookPlane 字段表；捕获与重放只在平面内配对：扫描 `HookPlane::capture_tool_input` / `replay_tool_input` 与派发臂；一次性门取代平坦布尔：扫描 AgentLoop 字段表、门组定义与 run_turn 头部
  那么 以下各条同时成立：
    - 五字段收进单一平面且字段私有：AgentLoop 只持有 `hook_plane: HookPlane` 一个 hook 字段， runner 槽 / HookEngine / 工具入参捕获池 / 待发提示文本 / 展开旗标五件状态一件不少地留在平面内（能力全集不因归并而减少）， 且平面字段零 pub 可见性——只能经方法触达
    - 捕获与重放只在平面内配对：捕获是池 push 的唯一所在、重放是池 remove 的唯一所在， 派发臂必须经平面的两个方法完成配对， 任何面都不得裸触捕获池、runner 槽或两个提示交接槽
    - 一次性门取代平坦布尔：上次试验旗标、媒体条帘旗标、请求视图条帘旗标、 collapse 排空门、breaker 通告门、feedback 警示门与 stop hook 压制闩 都是 OnceGate 值而非 bool， 回合起始的重置只能经门组的一次 arm 完成（不得逐字段写）， 且 AgentLoop 上不得再有 `struct_excessive_bools` 豁免

### Rule: agent-loop-holds-one-field-per-plane — 循环状态按簇归平面

场景: 每簇一个平面字段，字段表就是簇清单 等 4 项见证
  标签: critical
  测试:
    过滤: test_agent_loop_holds_one_field_per_plane
    过滤: test_frozen_prefix_memos_collect_once
    过滤: test_compaction_state_writes_single_sited
    过滤: test_no_agent_production_face_assigns_the_store_directly
    层级: 守卫
  假设 每簇一个平面字段，字段表就是簇清单：shadow-core 的 AgentLoop 与 `agent/planes/` 各平面源码；冻结前缀的 memo 只能经一次性闭包写入：PrefixState 的环境快照与本地日期两个 session-frozen memo；整库替换只有一个入口：压缩、恢复、`/clear` 与角色交替修复四条替换路径；agent 生产段全树无裸 store 赋值：`agent/` 目录的全部生产源文件（`mod.rs` / `turn.rs` / `compaction.rs` / `hooks.rs` / `events.rs` / `title.rs` / `planes/*` 十二个文件）
  当 每簇一个平面字段，字段表就是簇清单：扫描 AgentLoop 字段表与六个新平面的字段表；冻结前缀的 memo 只能经一次性闭包写入：扫描平面实现与 `set_working_dir` 这一个例外面；整库替换只有一个入口：扫描 agent 生产段文本；agent 生产段全树无裸 store 赋值：逐个文件扫描生产段（切掉 `#[cfg(test)]` 之后的部分）
  那么 以下各条同时成立：
    - 每簇一个平面字段，字段表就是簇清单：AgentLoop 恰好持有十项：依赖注入（Deps）、对话与前缀（PrefixState）、 计量与预算（BudgetState）、回合策略（TurnPolicy）、提醒与注入（Reminders）、 压缩与上下文计量（CompactionState）、事件管道（EventPlane）、 hook 平面（HookPlane）、取消平面（CancelFlag）与上一条助手消息时刻 ——每簇一个字段，一个不多一个不少（能力全集不因归并而减少）， 且六个新平面的字段零 pub 可见性——只能经方法触达
    - 冻结前缀的 memo 只能经一次性闭包写入：收集只在首次读取时执行一次（`get_or_insert_with` 形态）， 重采集只有 `recollect_environment` 一个入口且被 contract 230 的 `/cd` 面调用——任何其他面都不得直接写环境 memo， 否则会话中途的磁盘变化会翻转会话稳定字段、打断冻结前缀
    - 整库替换只有一个入口：`self.messages = ` 这类裸赋值零出现， store 替换一律经 `PrefixState::replace_store`， 压缩面内的替换点恰好两处（finalizer 与就地 collapse 排空）， 且两处的派生面清理都走单一的替换收尾
    - agent 生产段全树无裸 store 赋值：除了 `planes/prefix.rs` 内 `replace_store` 自身的函数体之外， `self.messages = ` 这类裸赋值零出现——替换必须经 `PrefixState::replace_store`， 因为只有那一处同时丢弃派生状态（collapse 坐标、计价锚、请求 memo、重建边界）， 裸赋值会让这些派生面继续描述一份已不存在的对话

### Rule: compaction-atomicity — 压缩轮的原子性与单次恢复

场景: 成功轮的状态写回与计数推进必须成对 等 5 项见证
  标签: critical
  测试:
    过滤: test_every_finalized_round_advances_the_counters
    过滤: test_auto_compact_summary_failure_leaves_the_store_untouched
    过滤: test_compaction_restores_the_unsent_tail_exactly_once
    过滤: test_blocked_hook_row_carries_the_reason_on_the_panel
    过滤: test_blocked_hook_reason_renders_as_one_short_row
    层级: 守卫
  假设 成功轮的状态写回与计数推进必须成对：四条替换对话的回合面（手动整轮 / 局部 / auto 驱动 / 溢出恢复）；失败的 auto 轮不留下半应用的写回：已越过阈值的会话与必定失败的摘要生成器；未发提示在重建后恰好恢复一次：一个越阈值的会话与一条待发的用户提示；阻断留痕携带原因而非只有判定：一个 `pre_tool_use` 钩子公告 `{"decision":"blocked","reason":"…"}`；阻断原因渲染为单行且有上限：一个含换行与超长正文的 reason（以及一个无 reason 的阻断）
  当 成功轮的状态写回与计数推进必须成对：扫描每个面的函数体；失败的 auto 轮不留下半应用的写回：回合运行、auto 轮失败；未发提示在重建后恰好恢复一次：一轮完整压缩替换 store；阻断留痕携带原因而非只有判定：经真实派发锚点运行并读取执行留痕；阻断原因渲染为单行且有上限：渲染留痕行
  那么 以下各条同时成立：
    - 成功轮的状态写回与计数推进必须成对：每个面内 `finalize_compaction_store(` 的调用次数必须等于 `apply_compaction_counters(` 的调用次数，且全文件的 finalize 调用必须全部落在 一张具名面表之内——只走 finalizer 不走计数器的后果是 post-compact 复温标记、 breaker 与空闲锚全部继续描述压缩前的对话，且没有任何事件或日志会说出这件事
    - 失败的 auto 轮不留下半应用的写回：store 的既有消息逐条不变、重建边界不变、计价三元组（命中/未命中/补全） 不被重算或清空，仅有 `compaction_failed` 事件；本轮自己的回复仍正常追加 ——失败的压缩是尽力而为的跳过，不是半重建
    - 未发提示在重建后恰好恢复一次：该提示在 store 中恰好出现一次、压缩摘要消息也恰好一条 ——重复恢复会把操作者的提示重发一遍，丢失恢复会吞掉它， 两种形状都不会改变摘要条数，所以只有数提示本身才能抓住
    - 阻断留痕携带原因而非只有判定：该行写明原因（`blocked: <原因>`）而非只有 `blocked` ——`denial_reason` 已经把原因送给模型，留痕若丢掉它就是让操作者对 一个循环早已持有的值再问一次「为什么被拦」
    - 阻断原因渲染为单行且有上限：空白被折叠成单行（面板一条执行一行，换行会伪造出多余行）、 长度截断在 120 字并带省略号（原因由插件提供且无上限，不截会顶掉 卡顶的缓存与资源段），无原因时保留裸 `blocked` 而不印空分隔符

### Rule: core-hook-wiring — 钩子面接线

场景: 直接触发面按顺序且恰一次 等 6 项见证
  标签: critical
  测试:
    过滤: test_add_dir_fires_dir_added_once_with_payload
    过滤: test_cd_fires_cwd_changed_once_with_old_new_payload
    过滤: test_cd_succeeds_when_cwd_changed_hook_fails
    过滤: test_add_dir_succeeds_when_dir_added_hook_fails
    过滤: test_cd_without_hooks_skips_cwd_changed_fire
    过滤: test_add_dir_without_hooks_skips_dir_added_fire
    过滤: test_hook_face_partitions_match_cwd_changed_addition
    过滤: test_hook_face_partitions_match_dir_added_addition
    过滤: test_hook_event_unreachable_set_matches_rejection_229
    过滤: test_pre_tool_anchor_verdicts_stay_matrix_gated
    过滤: test_hook_face_tool_covers_five_faces_structural_216
    过滤: test_hook_failure_emits_hook_failed_event
    过滤: test_hook_timeout_emits_hook_failed_event
    过滤: test_host_event_surfaces_timed_out_hook
    过滤: test_hook_failed_carries_trigger_turn_id
    过滤: test_background_hook_failure_single_bus_face
    过滤: test_exit_reaps_background_hook_failures
    过滤: test_exit_reap_swallows_successful_async_hook
    过滤: test_hook_stdout_sanitized_before_injection
    过滤: test_hook_stdout_sanitized_before_injection_184
    过滤: test_prompt_form_injects_context_after_prompt
    过滤: test_prompt_form_with_images_injects_context
    过滤: test_lua_hook_injects_context_on_prompt_face
    过滤: test_lua_hook_decision_table_does_not_inject_on_prompt_face
    层级: 集成
  假设 直接触发面按顺序且恰一次：一次 `/add-dir` 与一次 `/cd`；钩子失败不回滚操作：对应事件的钩子返回失败；无钩子时零派发：没有装配钩子运行器；事件词汇与分区：钩子词汇与各触发面的名单；钩子失败事件：一个失败的钩子、一个超时的钩子、宿主外层超时下的钩子、一个后台失败的钩子、以及退出收割；钩子输出注入前清洗：命令形钩子、prompt 形钩子、带图像的 parts 面、以及 lua 钩子分别往提示面注入；以及一个 lua 钩子返回决策表
  当 直接触发面按顺序且恰一次：应用；钩子失败不回滚操作：执行该操作；无钩子时零派发：执行操作；事件词汇与分区：扫描；钩子失败事件：处理；钩子输出注入前清洗：注入
  那么 以下各条同时成立：
    - 直接触发面按顺序且恰一次：各自以 AWAITED 方式恰好触发一次对应事件并带载荷（dir_added / cwd_changed 的旧新目录）
    - 钩子失败不回滚操作：操作本身照常成功（钩子是观察面，不得成为操作的单点故障）
    - 无钩子时零派发：零派发（空槽即空派发）
    - 事件词汇与分区：cwd_changed 与 dir_added 各自经可达集加入；不可达集与拒绝集一致；前置锚点的判定仍受决策 矩阵门控（不存在矩阵之外的暗臂）；matcher 载荷函数覆盖五个面
    - 钩子失败事件：失败与超时各产出一条 `hook_failed` 事件并携带触发它的回合 id；宿主事件面把超时的钩子呈现 出来；后台失败经**同一条** bus 面呈现（不是第二条通道）；退出收割只收走已完成（且失败过）的 后台派发，成功的后台派发被吞掉不误报
    - 钩子输出注入前清洗：钩子 stdout 经 033 清洗后才进入上下文；prompt 形与 parts 面同样注入；lua 钩子是注入器 类型且字符串返回注入、决策表返回不注入（提示面没有否决杠杆）

场景: 提示面多注入者按注册顺序拼接 等 2 项见证
  测试:
    过滤: test_prompt_face_concatenates_all_injectors_in_registry_order
    过滤: test_prompt_face_skips_failed_and_empty_injectors
    层级: 集成
  假设 多注入者按注册顺序拼接：同一 `user_prompt_submit` 事件上按注册顺序挂两个注入器（prompt 形与 lua 形各一）；失败与空输出不贡献正文：同一事件上另挂一个以失败结束的注入器与一个 stdout 为空的注入器
  当 多注入者按注册顺序拼接：提交一条提示并跑完一回合；失败与空输出不贡献正文：同上提交并运行
  那么 以下各条同时成立：
    - 多注入者按注册顺序拼接：两段正文按注册顺序同时出现在同一条尾注入消息中（先注册的在前），该回合恰好一条 `HookContextInjected` 事件、恰好追加一条 user 消息——后注册的注入者不再被单槽静默丢弃
    - 失败与空输出不贡献正文：失败者照常落 `hook_failed` 但不贡献正文，空输出者不贡献正文，两者都不阻止其余注入器注入

场景: 工具结果与拒绝消息顺序 等 4 项见证
  测试:
    过滤: test_hook_denial_message_order_matches_event_order
    过滤: test_stop_hook_awaited_before_turn_returns
    过滤: test_subagent_stop_feedback_cap_warns_on_the_first_drop
    过滤: test_manual_compact_fires_post_compact_hook
  假设 工具结果与拒绝消息顺序：一次被钩子拒绝的工具调用；stop 面在回合返回前被 await：一个 stop 钩子；子代理停止反馈有帽：子代理停止反馈超过上限；手动压缩重发钩子：一次手动 `/compact`
  当 工具结果与拒绝消息顺序：渲染；stop 面在回合返回前被 await：回合结束；子代理停止反馈有帽：处理；手动压缩重发钩子：完成
  那么 以下各条同时成立：
    - 工具结果与拒绝消息顺序：工具结果与拒绝消息的顺序与事件顺序一致
    - stop 面在回合返回前被 await：stop 面 AWAITED 执行完毕才返回（否则回合一结束进程即退出，钩子永远不跑）
    - 子代理停止反馈有帽：第一次丢弃就警告（边界情形不能只在大批量测试里才可见）
    - 手动压缩重发钩子：重发该轮的压缩事件供钩子消费

场景: fail-closed 钩子的拒绝文案点名失败 等 1 项见证
  测试:
    过滤: test_fail_closed_hook_denial_names_the_failure
    层级: 单元
  假设 fail-closed 钩子的拒绝文案点名失败：一个 fail-closed 的 `pre_tool_use` 钩子，其执行以失败结束（不是公告 blocked）
  当 fail-closed 钩子的拒绝文案点名失败：经真实派发锚点运行一次工具调用
  那么 以下各条同时成立：
    - fail-closed 钩子的拒绝文案点名失败：拒绝文案除事件名与钩子归属外，还写明该钩子失败且配置为失败即拦 ——模型必须能区分「门判定这条命令危险」与「门自己坏了所以不放行」，否则它会以为命令被判危险而改装命令绕道

### Rule: core-workspace — 工作目录与会话作用域

场景: cd 重指共享槽 等 3 项见证
  测试:
    过滤: test_set_working_dir_swaps_cwd_for_tool_execution
    过滤: test_cd_keeps_additional_dirs
    过滤: test_child_context_after_cd_uses_new_cwd
    过滤: test_child_context_sees_additional_dirs_232
    过滤: test_task_store_session_root_anchored
    过滤: test_cd_rebuild_marks_system_prompt_changed
    过滤: test_cd_rebuilds_frozen_prompt_context
    过滤: test_main_instruction_chain_stays_first_set_wins
  假设 cd 重指共享槽：一次 `/cd`；已有的额外目录；一次 `/cd` 后的子代理派生；以及任务存储根；cd 后的提示重建：一次移动后的重新装配；主指令链首设即胜：一次 `/add-dir` 追加指令层
  当 cd 重指共享槽：处理；cd 后的提示重建：重建；主指令链首设即胜：组装
  那么 以下各条同时成立：
    - cd 重指共享槽：cwd 共享槽被重指（工具按新 cwd 执行）；额外目录集合与 cwd 相互独立；`child_context_for` 读同一共享槽（派生用新 cwd）并携带额外目录；任务存储根在会话开始时冻结
    - cd 后的提示重建：前缀被标记为已变更，且冻结的环境备忘被**重新收集**（不是沿用旧值）
    - 主指令链首设即胜：主链永不被重写（追加层只是追加，首设胜出）

### Rule: core-failure-ux — 失败呈现与占位注入

场景: 失败回合注入 assistant 错误消息 等 6 项见证
  标签: critical
  测试:
    过滤: test_provider_failure_injects_assistant_placeholder
    过滤: test_failed_turn_injects_assistant_error_message_107
    过滤: test_failed_turn_injects_assistant_error_message_107dup2
    过滤: test_failed_turn_injects_assistant_error_message_112
    过滤: test_injected_assistant_marked_sent_107
    过滤: test_failure_injection_deduplicated_107
    过滤: test_cancel_and_timeout_do_not_inject_assistant_112
    过滤: test_cancel_flag_aborts
    过滤: test_failure_after_assistant_text_no_placeholder
    过滤: test_failure_after_assistant_tool_calls_no_placeholder
    过滤: test_prune_orphan_restores_alternation
    过滤: test_assistant_run_converges_to_one
    过滤: test_timeout_dropped_tool_segment_next_request_alternates
    过滤: test_timeout_clears_orphaned_tool_calls
    过滤: test_alternation_scan_precedes_copy
    过滤: test_empty_stream_returns_error
    过滤: test_sse_error_emits_event
    过滤: test_stream_idle_timeout_kind_is_timeout_216
    过滤: test_stream_idle_timeout_kind_is_timeout_95
    过滤: test_phase_timeout_still_applies_95
  假设 失败回合注入 assistant 错误消息：一次 provider 失败；以及连续多次失败；取消与整轮超时不注入：一次取消、一次整轮超时；去重按角色：尾部已有 assistant 文本 / assistant 工具调用；交替性修复：一次超时丢掉了工具段留下的未发送形态；一串 3 条以上的未发送 assistant 残留；空流派错误：一条没有文本也没有工具调用的空流；以及一条中流坏帧；流空闲超时归类：一次流空闲超时；以及一个超出 provider 空闲窗的阶段
  当 失败回合注入 assistant 错误消息：处理；取消与整轮超时不注入：处理；去重按角色：失败发生；交替性修复：构造下一请求；空流派错误：处理；流空闲超时归类：归类
  那么 以下各条同时成立：
    - 失败回合注入 assistant 错误消息：注入一条 assistant 错误消息（会话不至于停在「用户说完就没了」的状态）；它被标记为已发送 （005 不可变性）；重复失败轮不叠加两条相同消息
    - 取消与整轮超时不注入：都不注入占位（取消是操作者意图，不是故障）
    - 去重按角色：不再插入占位（去重是按角色而不是按文本相等）
    - 交替性修复：孤儿被剪除、交替性恢复；多条残留收敛成一条；超时留下的孤儿工具调用被清掉；交替性修复 在拷贝存储**之前**扫描（扫描借用，拷贝在后）
    - 交替性修复：请求面不携带伪造的交替占位（跨界形态仍把占位留在存储里以守住交替不变量，wire 上两条 user 轮按原顺序相邻，由适配器自行合并或接受）
    - 空流派错误：空流派错误（不是成功的空回合）；坏帧让回合以错误结束并记录事件
    - 流空闲超时归类：标为 `timeout` 而不是 `provider`（空闲超时不是上游故障）

场景: 重试预算为零
  测试:
    过滤: test_stream_retry_budget_zero_single_attempt
  假设 流重试预算为 0
  当 断流
  那么 只尝试一次、不重发

### Rule: alternation-never-fabricates — 交替修复不伪造模型发言

场景: 未发送相邻 user 轮合并 等 3 项见证
  标签: critical
  测试:
    过滤: test_tail_reminder_user_run_merges_without_fabricated_assistant
    过滤: test_legacy_echoed_sentinel_never_rides_the_wire
    过滤: test_echoed_gap_filler_reply_is_suppressed
    过滤: test_reply_leading_with_gap_filler_keeps_its_real_body
    层级: 集成
  假设 未发送相邻 user 轮合并：一轮完成后注入 memory recall 尾部提醒、紧接着操作者提交新提示（相邻两条纯文本 user 且都在 sent 边界之上）；存量回声投影：会话历史里已被冻结为真实 assistant 轮的占位句子；占位回声抑制：store 已含交替占位且 provider 逐字回声该句子；真实发言以占位开头：store 已含交替占位且 provider 回复以该句子开头、其后是真实正文
  当 未发送相邻 user 轮合并：下一轮 run_turn 构造请求；存量回声投影：构造请求；占位回声抑制：该轮流式返回；真实发言以占位开头：该轮流式返回
  那么 以下各条同时成立：
    - 未发送相邻 user 轮合并：存储里不出现伪造的 assistant 占位（条数 0）；合并后的 user 轮保留两条原文、顺序不变（提醒在前、操作者提示收尾）；wire 请求角色交替且不含占位文本
    - 存量回声投影：请求面不含占位句子；存储里被冻结的历史字节不变（投影只作用于请求视图）
    - 占位回声抑制：逐字回声不进入存储、时间线与请求，该轮按空回复报错（EmptyResponse），不会被当成助手发言记入历史
    - 真实发言以占位开头：只剥掉开头的占位句，其后正文原样进入存储（守卫不会吞掉真实工作）

场景: 失败占位只带错误类别 等 4 项见证
  标签: critical
  测试:
    过滤: test_failure_placeholder_carries_only_error_class
    过滤: test_echoed_failure_placeholder_reply_is_suppressed
    过滤: test_legacy_free_form_failure_placeholder_echo_is_suppressed
    过滤: test_legacy_failure_placeholder_body_never_rides_the_wire
    过滤: test_quoted_failure_tag_in_a_real_reply_still_rides_the_wire
    过滤: test_reply_leading_with_failure_placeholder_keeps_its_real_body
    层级: 集成
  假设 失败占位只带错误类别：一次 provider 失败且上游正文是一段自由文本（含可疑片段）；占位回声抑制：store 已含失败占位且 provider 逐字回声该行（只带类别的新格式与携带上游正文的旧格式各一）；旧格式占位投影：会话历史里冻结着一条携带上游正文的旧格式占位；真实发言引用标签：会话历史里有一条模型真实发言，它以标签开头但括号之后还有自己的内容；真实发言以占位开头：store 已含失败占位且 provider 回复以该行开头、其后是真实正文
  当 失败占位只带错误类别：失败回合结束；占位回声抑制：该轮流式返回；旧格式占位投影：构造请求；真实发言引用标签：构造请求；真实发言以占位开头：该轮流式返回
  那么 以下各条同时成立：
    - 失败占位只带错误类别：注入的 assistant 行形如 `[assistant error: <错误类别>]`，不含上游返回的自由文本正文（上游正文属外部数据、长度不受限，且该行会永久冻结进前缀）
    - 占位回声抑制：逐字回声不进入存储与时间线，该轮按空回复报错（EmptyResponse）；旧格式（携带上游正文）的冻结副本同样被抑制，存量被污染会话自愈
    - 旧格式占位投影：请求面不再携带上游正文，但该占位**行仍然存在**（099：模型要知道上一轮失败），正文收敛为兜底类别；存储里被冻结的字节不变（投影只作用于请求视图）
    - 真实发言引用标签：占位识别同时要求标签与收尾的 `]`，因此引用了标签的真实发言仍完整出现在请求面（识别放宽会把真实发言从后续每次请求里静默删掉）
    - 真实发言以占位开头：只剥掉开头那一行，其后正文原样进入存储

场景: 占位投影不移动压缩跨度
  测试:
    过滤: test_sentinel_projection_keeps_collapse_spans_on_their_messages
  假设 store 里有一处伪造占位排在若干条消息之前，且更靠后的工具轮被打成压缩跨度（跨度按 store 下标记录）
  当 构造请求（占位投影与压缩跨度投影同时生效）
  那么 跨度仍落在原来那几条消息上：被折叠的工具轮整体变成一个标记、不留没有宣告的 tool 结果（占位投影必须排在所有按下标定位的投影之后）

### Rule: core-turn-loop — 回合循环与压缩触发

场景: 无外层流超时 等 6 项见证
  测试:
    过滤: test_core_no_outer_stream_timeout
    过滤: test_anthropic_idle_window_not_clamped
    过滤: test_drive_turn_doc_matches_091
    过滤: test_drive_turn_match_arms_reachable
    过滤: test_every_trigger_ends_in_the_same_finalizer
    过滤: test_compaction_decider_does_not_mutate
    过滤: test_no_tool_iteration_ceiling_artifacts_143
    过滤: test_single_emission_site_structural
    过滤: test_hook_and_cancel_locks_component_privatized_structural
    过滤: test_gate_planes_sit_on_the_loop_as_single_fields
    过滤: test_auto_compaction_fires_in_turn_104
    过滤: test_auto_compaction_preserves_unsent_user_prompt
    过滤: test_auto_compaction_preserves_unsent_user_prompt_115
    过滤: test_auto_compaction_unsent_never_in_summary
    过滤: test_auto_compaction_busy_keeps_unsent_user
    过滤: test_auto_compaction_event_identity
    过滤: test_compact_for_turn_borrow_path_runs_turn
    过滤: test_compact_for_turn_no_full_copy_when_idle
    过滤: test_compact_session_manual_reason_unchanged
    过滤: test_small_window_compaction_fails_explicitly_over_budget
    过滤: test_micro_compaction_fires_in_turn_111
    过滤: test_micro_compaction_fires_in_turn_114
    过滤: test_micro_compaction_event_reason_time
    过滤: test_micro_compaction_resets_idle_clock
    过滤: test_micro_compaction_keeps_unsent_user
    过滤: test_micro_compaction_keeps_self_file_state
    过滤: test_micro_compaction_preserves_file_state_announcement
    过滤: test_micro_busy_keeps_file_state
    过滤: test_micro_compaction_clock_injected_guard
    过滤: test_turns_since_touch_named_counter_source
    过滤: test_resume_seeds_compact_counter
    过滤: test_reload_prefix_change_attributed_honestly
    过滤: test_file_change_notice_has_no_hook_face
    过滤: test_clear_session_resets_collapse_store
  假设 无外层流超时：core 的流式调用点；回合驱动面结构守卫：生产源码；自动压缩：超阈值会话、新注入的未发送提示、忙碌的压缩器、无触发路径、一次手动压缩、以及窗口过小的 会话；微压缩：空闲超过阈值；一次微压缩之后；一个忙碌的压缩互斥量；以及空闲计数器；恢复种子：一次恢复的会话；清空会话重置折叠存储：一个已暂存跨度（store 索引指向被清空的对话）
  当 无外层流超时：扫描并实测；回合驱动面结构守卫：扫描；自动压缩：处理；微压缩：处理；恢复种子：启动；清空会话重置折叠存储：`/clear`
  那么 以下各条同时成立：
    - 无外层流超时：core 不包一层外层流超时（空闲权威在 provider 层）；anthropic 的空闲窗不被钳制
    - 回合驱动面结构守卫：`drive_turn` 的文档与 091 契约一致、match 各臂可达；每个退出触发都走同一 finalizer； 压缩的**决策层**不修改状态（只回答「该不该压」）；143 删掉的工具迭代上限没有残留制品； 事件追加只有一处；四个钩子/取消共享锁不外泄；门面以单字段形式坐在 loop 上
    - 自动压缩：回合开始触发自动压缩；未发送提示被保留且**永不**进入摘要；压缩器忙碌时跳过该轮且未发送 提示原样；压缩事件用专属 turn-id 家族；借用路径（115）仍走完整回合、无触发路径不做整份拷贝； 手动压缩保持自己的 reason；窗口过小时显式报超预算而不是静默不压
    - 微压缩：基于时间的微压缩在回合内触发、事件 reason 为 `time` 且用专属 turn-id；它会重置空闲锚点 （之后短间隔不再触发）；未发送提示被保留；loop 自己的文件态仍保留；放置了文件态公告的会话 其公告被保留；忙碌时跳过且文件态不动；压缩器测试助手共享注入时钟（结构守卫）；空闲计数器 是具名转换（touch 归零、否则递增）
    - 恢复种子：压缩计数器从该会话最高的计数续上
    - 清空会话重置折叠存储：折叠存储一并重置（陈旧索引会指到不存在的对话）

场景: 无工具迭代上限 等 2 项见证
  测试:
    过滤: test_tool_iterations_unbounded_beyond_legacy_cap_143
    过滤: test_tool_iterations_unbounded_beyond_legacy_cap_44
    过滤: test_turn_timeout_covers_tool_execution_143
  假设 无工具迭代上限：超过旧上限的工具轮次；回合超时覆盖工具执行：一个慢工具
  当 无工具迭代上限：运行；回合超时覆盖工具执行：超过回合期限
  那么 以下各条同时成立：
    - 无工具迭代上限：循环继续（主循环没有工具轮上限）
    - 回合超时覆盖工具执行：回合超时同样覆盖工具执行段

### Rule: core-events — 事件广播与持久投影

场景: 广播等于最后事件 等 6 项见证
  测试:
    过滤: test_broadcast_stream_equals_last_events
    过滤: test_subscriber_lagged_skips_to_latest
    过滤: test_run_turn_broadcasts_events_while_running
    过滤: test_run_turn_without_subscriber_completes
    过滤: test_child_records_delivered_exactly_once
    过滤: test_drained_subagent_events_seq_contiguous_187
    过滤: test_task_tool_lifecycle_events_reach_parent_stream
    过滤: test_live_forwarding_streams_child_records_mid_segment_without_duplicates
    过滤: test_agent_hook_subagent_events_drained
    过滤: test_parent_envelope_turn_id_is_loop_owned
    过滤: test_parent_envelope_before_any_turn_falls_back
    过滤: test_core_emits_reasoning_delta_events
    过滤: test_core_plain_round_omits_reasoning
    过滤: test_core_tool_loop_attaches_reasoning_on_tool_rounds
    过滤: test_core_never_attaches_when_capability_denies
    过滤: test_capability_model_drives_loop
    过滤: test_child_loop_inherits_stream_retry_budget
    过滤: test_child_loop_stream_budget_default_when_unset
    过滤: test_child_stream_retry_uses_configured_budget
    过滤: test_scripted_provider_default_capability
    过滤: test_scripted_provider_configurable_capability
    过滤: test_capability_window_is_the_manager_default
    过滤: test_no_system_prompt_request_shape
    过滤: test_project_instructions_in_request
    过滤: test_end_to_end_anthropic_wire_tools
    过滤: test_end_to_end_anthropic_nonempty_messages_after_compact
  假设 广播等于最后事件：一条总线与若干订阅者；一个落后于 256 槽环的订阅者；无订阅者；子代理事件投递与重编号：子代理记录、一次 `task` 派生、以及一次边界排空；父信封归属：一次正常回合；以及一个从未跑过回合就退出的路径；推理增量事件：一条带推理的流、一条纯文本回合、一个工具循环、以及一个拒绝推理回放的能力位；能力驱动而非厂商：不同能力位；一个脚本化 provider 的默认与可配置能力；以及无配置覆盖的会话预算；请求形状：无系统提示、有系统提示、完整工具链、以及一次压缩后的消息表
  当 广播等于最后事件：运行；子代理事件投递与重编号：处理；推理增量事件：处理；能力驱动而非厂商：决策
  那么 以下各条同时成立：
    - 广播等于最后事件：总线携带每个分片、列表等于最后的事件；落后的订阅者重同步到最新；回合进行中事件即可见； 无订阅者时回合照常完成
    - 子代理事件投递与重编号：子记录恰好投递一次；排空的子事件在父序列下连续重编号；`task` 工具的派生把 subagent_start / stop 呈现到父流；段中继在段中途流式转发且不重复；边界排空冲刷子代理运行器的事件
    - 父信封归属：父归因信封的 turn-id 由 loop 拥有；loop 未跑过时回落到一个合法值
    - 推理增量事件：推理分片作为 reasoning_delta 事件持久化；纯文本回合不带回放字段；工具循环在工具轮上附带 推理（DeepSeek thinking 模式要求）；能力位拒绝时永不附带
    - 能力驱动而非厂商：loop 只看 provider 的能力字段、从不看厂商名；脚本 provider 的两个形态各自工作；无配置覆盖 时预算取管理器默认
    - 请求形状：无系统提示时不前置 system 消息；有系统提示时字节以此开头（项目指令即在其中）；工具链从 `ToolRegistry::schema()` 的 OpenAI 形状一路翻译到 anthropic 请求；压缩后的消息表（摘要 + 保留 的用户轮）必须映射成非空消息

场景: 图像与 parts 面 等 6 项见证
  测试:
    过滤: test_image_tool_result_becomes_parts_message
    过滤: test_probe_dimensions_reads_png_header
    过滤: test_subagent_context_copies_accepts_images
    过滤: test_spilled_result_registers_file_state
    过滤: test_debug_disabled_zero_emission
    过滤: test_debug_emitter_reaches_the_installed_sink
    过滤: test_debug_emitter_is_inert_by_default
    过滤: test_turn_reports_loop_context_and_tool_rows
    过滤: test_gate_decision_reports_one_gating_row
    过滤: test_usage_chunks_feed_cache_diagnostics
    过滤: test_failed_first_turn_not_misclassify_second
    过滤: test_lsp_diagnostics_drain_into_turn_tail
    过滤: test_lsp_diagnostics_injected_midturn_before_next_request
    过滤: test_lsp_diagnostics_injection_preserves_prefix
    过滤: test_lua_run_report_event_lands_in_session
    过滤: test_lua_run_report_error_face
    过滤: test_non_lua_tools_emit_no_report_and_slot_never_leaks
  假设 图像与 parts 面：一次读图回合、一次上传、以及子代理上下文；溢出结果注册文件态：一个被溢出到文件的结果；调试面：未接 debug 装配；一个装了 sink 的发射句柄；默认的惰性句柄；一次带工具调用的完整回合；一次需要审批的 bash 调用；缓存诊断：两回合各以一条 usage 分片结束；以及首个回合在 usage 之前失败；LSP 诊断注入：一次编辑后的回合；一次回合中途推送；以及缓存前缀；lua 运行报告：一次脚本工具调用、一次失败的调用、以及一个非 lua 工具
  当 图像与 parts 面：处理；溢出结果注册文件态：处理；调试面：处理；缓存诊断：处理；LSP 诊断注入：注入；lua 运行报告：处理
  那么 以下各条同时成立：
    - 图像与 parts 面：图像结果投影成 parts 消息；上传路径从 PNG 头戳上尺寸；子执行上下文携带 accepts_images 位
    - 溢出结果注册文件态：该文件被注册进文件态（179 批2修订）
    - 调试面：未接线时零发射且构造闭包不执行；装了 sink 时行落在 sink 上（通道随行），
      且永远不进会话事件流——会话 JSONL 是对话记录，不是调试草稿本
    - 一回合三通道：回合结果走 `loop`、请求构成走 `context`、工具调用走 `tools`，同一 sink
    - 审批决策一行：ask/deny 各报一行（工具、决策、权限类）；allow 静默
    - 缓存诊断：首回合是基线、次回合给出命中率；首回合失败不得让第二回合被判错
    - LSP 诊断注入：编辑后注入；回合中途推送在下一次请求之前落到上下文；注入是**追加**——每个既有字节不变
    - lua 运行报告：排水出的运行报告作为事件进入会话；失败报告携带分类错误面；非 lua 工具不产报告，且槽里 残留的陈旧报告绝不泄漏到下一次

场景: 队列提示与技能激活 等 5 项见证
  测试:
    过滤: test_queued_prompt_injection_skips_hook_dispatch
    过滤: test_gated_skill_not_recorded_by_model
    过滤: test_multiple_skills_are_active_concurrently
    过滤: test_reread_reports_no_second_activation
    过滤: test_ssh_ask_emits_permission_request_with_evaluation_text
    过滤: test_ask_backfill_failure_is_never_an_approval_denial
    过滤: test_ask_backfill_real_deny_still_denied
    过滤: test_ask_backfill_success_stays_granted
    过滤: test_param_tolerance_retries_discovery_and_fires_on_adapted_once
    过滤: test_param_tolerance_bound_surfaces_diverging_discovery
    过滤: test_agent_without_session_dir_still_wires
    过滤: test_staging_request_leads_with_the_user_instruction
  假设 队列提示与技能激活：一条注入的排队提示；一个声明了 allowed-tools 的技能；多个并发技能；以及一次重读；ssh 审批面：一次需要审批的 ssh 调用；审批回填语义：批准后执行失败；一次真正的拒绝；一次批准且成功；参数容差发现：一个拒绝某参数端点；以及一个持续偏离的发现；阶段标记与装配：无 session 目录的装配；以及一个从 assistant 工具调用公告处开始的跨度
  当 队列提示与技能激活：处理；ssh 审批面：处理；审批回填语义：处理；参数容差发现：处理
  那么 以下各条同时成立：
    - 队列提示与技能激活：注入的 UserPrompt **不**触发钩子派发；技能声明的工具白名单不再门控模型（234 头条）；多个 技能可同时激活；同一技能重读不产生第二次激活
    - ssh 审批面：发出与本地工具相同的 permission_request 并带评估文本
    - 审批回填语义：批准后失败**永不**呈现为「被拒绝」（现场报告里的「我明明按的是 y」）；真正的拒绝仍是拒绝； 批准且成功保持已授予
    - 参数容差发现：一次连接期发现被重试并在适配成功时触发一次；容差上限是适配器的可选参数个数（偏离的发现 被呈现出来）
    - 阶段标记与装配：无 session 目录时 loop 仍完整接线；跨度的 staging 请求以用户指令领衔

### Rule: core-memory-extract — 抽取面

场景: 安静回合触发抽取 等 4 项见证
  标签: critical
  测试:
    过滤: test_quiet_turn_end_auto_extracts_memory
    过滤: test_tool_turn_counts_toward_extraction
    过滤: test_extract_every_n_turns_respected
    过滤: test_no_prose_turn_skips_extraction
    过滤: test_auto_extract_disabled_zero_writes
    过滤: test_noninteractive_auto_extract_off_by_default
    过滤: test_subagent_turns_do_not_spawn_extraction
    过滤: test_main_agent_memory_write_skips_extraction
    过滤: test_extract_prompt_asset_matches_compiled_structural
    过滤: test_extract_prompt_states_the_single_command_shell_rule
    过滤: test_extract_prompt_nothing_to_save_line
    过滤: test_extract_prompt_types_have_four_guidance_parts
    过滤: test_extraction_prompt_contains_all_markers_filled
    过滤: test_extraction_prompt_marker_fill_is_single_pass
    过滤: test_extraction_prompt_instructions_slot_faces
    过滤: test_prompts_name_closed_memory_type_vocabulary
    过滤: test_dream_prompt_asset_matches_compiled_structural
    过滤: test_dream_prompt_states_the_single_command_shell_rule
    过滤: test_dream_prompt_instructs_date_absolutization
    过滤: test_dream_prompt_marker_fill_is_single_pass
    过滤: test_dream_prompt_references_index_caps
    过滤: test_dream_prompt_shell_surface_matches_child_structural
    过滤: test_extraction_run_settles_fork_writes
    过滤: test_extraction_saved_banner_emitted
    过滤: test_extraction_settle_indexes_under_stem_without_rewriting
    过滤: test_extraction_settle_leaves_topic_files_untouched
    过滤: test_settle_unusable_stem_still_refused
    过滤: test_settle_diagnoses_scan_ceiling_drop
    过滤: test_should_write_stamp_decides_completed_attempts_only
    过滤: test_extraction_manifest_sanitized
    过滤: test_dream_summary_sanitized
    过滤: test_dream_settle_added_updated_reflect_pre_pass_snapshot
    过滤: test_extraction_child_inherits_parent_sandbox_with_store_exempt
    过滤: test_extractor_out_of_dir_write_denied
    过滤: test_memory_child_denies_out_of_set_tools_at_run
    过滤: test_memory_child_registry_carries_extension_provenance
    过滤: test_memory_child_wire_table_matches_parent_byte_for_byte
    过滤: test_child_bash_rm_store_md_allowed
    过滤: test_child_shell_readonly_pipeline_allowed
    过滤: test_child_shell_write_shapes_denied
    过滤: test_store_exempt_sandbox_exec_declares_store_and_transcript_mounts
    过滤: test_sandboxed_store_rm_reaches_the_real_sandbox
    过滤: test_gate_allows_store_path_containing_spaces
    过滤: test_path_within_fallback_denies_parent_escape
  假设 安静回合触发抽取：一个安静回合结束、一个工具回合、配置的抽取周期、一个无散文回合、关闭的开关、非交互面、 子代理回合、以及主 agent 自己写记忆；抽取提示词面：抽取与 dream 的提示词资产与编译进去的字符串；抽取沉降：一次抽取运行写完文件；一个不可用 stem；一个扫描上限被超出；一次未完成的尝试；抽取沙箱：抽取子代理；一个越界写；沙箱内的 `rm` 到 store；只读管道；写形状；路径带空格；以及一条 父目录逃逸
  当 安静回合触发抽取：处理；抽取提示词面：结构扫描并检查填充；抽取沉降：沉降；抽取沙箱：执行
  那么 以下各条同时成立：
    - 安静回合触发抽取：安静回合结束触发抽取；工具回合也计入周期；周期值被遵守；无散文回合跳过；开关关闭时零写入； 非交互面默认关闭；子代理回合不派生抽取；主 agent 自己写记忆时不再跑抽取（重复劳动）
    - 抽取提示词面：资产与编译串一致；两者都写明「一次一条命令」的 shell 规则（子代理能跑什么必须与 schema 的 说辞一致）；抽取写明「没有可保存的」这一行；四类记忆各有指导段；所有标记都被填上且填充是 **单遍**（多遍会替换掉前一遍插入的文本）；指令槽的面按预期；提示词只用封口的类型词表
    - 抽取沉降：fork 写入被沉降、保存横幅发出；索引写在 stem 下且不改写正文；主题文件不被触碰；不可用 stem 仍被拒；扫描上限的丢弃被诊断；戳只决定**已完成**的尝试；manifest 与 dream 摘要经清洗； dream 的 added/updated 计数反映**跑之前**的快照
    - 抽取沙箱：子代理继承父沙箱但 store 被豁免（它要能写记忆）：允许 `rm` store 里的 md、允许只读管道、 拒绝写形状；store 豁免在 sandbox exec 上声明 store 与 transcript 两个挂载；沙箱化 `rm` 真的 到达真实沙箱；路径含空格也被准入；父目录逃逸被拒（`path_within` 的回落也不放过）

### Rule: core-dream — dream 四阶段（2026-11-02 超时与整理修订）

场景: 四阶段 等 4 项见证
  测试:
    过滤: test_dream_four_phases
    过滤: test_dream_stop_marker_settles_and_releases_lock
    过滤: test_drain_close_out_pairs_an_abandoned_started
    过滤: test_drain_close_out_silent_after_own_finish
    过滤: test_drain_close_out_silent_without_started
    过滤: test_drain_trail_kinds_are_distinct
    过滤: test_drain_dream_budget_outlasts_the_pass
    过滤: test_drain_surfaces_accumulated_denials
    过滤: test_inflight_coalesce_and_exit_drain
    过滤: test_dream_arm_in_flight_slot_not_overwritten
    过滤: test_dream_settle_refused_file_kept_and_diagnosed
    过滤: test_dream_settle_refused_file_kept_and_diagnosed_180
    过滤: test_dream_settle_unparsable_file_kept_and_diagnosed
    过滤: test_dream_settle_unparsable_diagnostic_clipped
    过滤: test_consolidation_stamp_untouched_on_abandon
    过滤: test_dream_arm_gate_probes_emit_debug_traces
    过滤: test_dream_agent_registry_bash_readonly_surface
    过滤: test_manual_dream_parks_stale_notice_on_real_rewrite
    过滤: test_dream_outcome_diagnostics_suffix_renders
    过滤: test_turn_end_dream_default_enabled_and_fires
    过滤: test_turn_end_dream_respects_min_hours
    过滤: test_turn_end_dream_respects_min_sessions
    过滤: test_turn_end_dream_scan_throttle
    过滤: test_turn_end_dream_skip_under_lock
    过滤: test_turn_end_dream_lock_busy_emits_nothing
    过滤: test_turn_end_dream_started_precedes_finish
  假设 四阶段：一次 dream 运行、一个停止标记、一次被放弃的 started、一次自己的 finish 之后、以及退出排水；沉降失败与拒绝：一个被拒绝的文件、一个无法解析的文件、以及一次被放弃的整合；dream 提示词与装配：dream 的武装闸门、agent 注册表、一次手动 dream 的真实改写、以及结果诊断；轮末 dream：默认配置、最小小时数、最小会话数、扫描节流、锁被占用、以及一次正常运行
  当 四阶段：处理；沉降失败与拒绝：沉降；轮末 dream：处理
  那么 以下各条同时成立：
    - 四阶段：四阶段依次走完；停止标记被沉降并释放锁；排水面把被放弃的 started 配对收尾（不留一条 永不结束的记录）、自己 finish 之后静默、没有 started 也静默；三个尾部类型可区分；dream 的 预算长于该趟本身；累积的拒绝被呈现；在飞任务被合并且退出时被排水；在飞槽不被覆盖
    - 沉降失败与拒绝：被拒与被拒文件都保留原样并给具名诊断（绝不删掉操作者的内容）；无法解析者的诊断被截断； 放弃时戳不被更新（否则下次会跳过它）
    - dream 提示词与装配：闸门探测产 debug 追踪；注册表暴露只读 bash 面；真的改写了才挂陈旧提示（没改写就不挂）； 结果诊断后缀被渲染
    - 轮末 dream：轮末 dream 默认启用并触发；小时与会话门控被遵守；扫描节流生效；锁被占用时跳过；忙时零 发射；started 先于 finish

场景: 卡住的回合按预算收尾而不是被背停丢弃
  标签: critical
  测试:
    过滤: test_hung_round_settles_instead_of_dying_on_the_backstop
    层级: 集成
  假设 一个永远不返回的 provider；一次预算已到期的 dream 回合
  当 回合末臂跑完并被排水
  那么 回合因自身预算被取消、反思以协作超时结束、settle 仍然执行；完成事件写 timed out 与 settled，不写 abandoned；consolidate 锁被释放——旧形态是外层背停把 future 直接丢掉（实测 129 次里有 117 次），settle 与锁释放都不执行

场景: 节流锚跨进程存活
  标签: critical
  测试:
    过滤: test_dream_scan_throttle_anchor_survives_process_restart
    层级: 集成
  假设 一个新进程（新 recaller）与一个新鲜的磁盘锚；对照一个两小时前的旧锚
  当 回合末臂尝试扫描
  那么 新鲜锚在会话目录列举之前就拦住本次扫描、零事件；旧锚放行、pass 开始且锚被推进——旧形态的进程内时钟随进程清零，于是每个新会话立刻重试一次刚烧完预算的 pass

场景: 完成戳只被真正的整合推进
  标签: critical
  测试:
    过滤: test_should_write_stamp_decides_completed_attempts_only
    层级: 单元
  假设 六种收尾：成功、超时且零写入、超时但有写入、注入被拒、锁忙、锁竞争；对照一次错误返回
  当 判定是否推进完成戳；对照一次外层背停的 Elapsed
  那么 成功、注入被拒、超时但有写入推进；超时且零写入不推进（烧完预算没产出不是整合）；锁忙/竞争/错误返回/背停丢弃不推进——一次彻底失败的 dream 不许把下次尝试推迟一整个 dream_min_hours

场景: 结算计数只认真实变化与真实合并
  标签: critical
  测试:
    过滤: test_dream_settle_counts_only_real_changes_and_retirements
    过滤: test_dream_settle_added_updated_reflect_pre_pass_snapshot
    层级: 单元
  假设 三个主题的库；一次什么都不写的 pass；随后一次把 beta 合进 alpha 并改写正文的 pass
  当 两次各跑一次 dream settle
  那么 空跑三个计数全为 0；合并后 updated 恰 1、removed 恰 1、added 0，且被合掉的主题从索引消失——旧形态把每个已存在文件都报成 updated（实测 "0 added, 139 updated" 的空转）并且从不报告合并

场景: 活动日志按日预算裁剪
  标签: critical
  测试:
    过滤: test_activity_log_day_budget_drops_oldest_lines
    层级: 单元
  假设 一天的摘要已被追加到 179 KB；随后同一会话再落一条新事件；另有一个当天完全没有新事件的 100 KB 旧日文件
  当 投影跑到该日文件并做一次全目录扫描
  那么 两个文件都被裁回 48 KiB 帽内、被裁文件头写明 digest truncated、最新会话的行仍在、最旧的行被丢弃——旧形态一天可达 384 KB，而提示词让反思读最近 1–3 天，单次 pass 光摘要就要拉约 1 MB；只写路径上的裁剪还漏掉不再有事件的旧日

场景: dream 提示词的整理授权与有界读取窗口
  标签: critical
  测试:
    过滤: test_dream_prompt_carries_merge_and_delete_authority
    过滤: test_dream_prompt_reads_a_bounded_log_window
    过滤: test_dream_prompt_references_index_caps
    过滤: test_dream_prompt_asset_matches_compiled_structural
    层级: 单元
  假设 dream 提示词资产与编译进去的那份
  当 结构扫描并逐条检查
  那么 授权段写明可以合并、可以删除、4 KiB 召回上限、120 个文件目标；索引段写明条目由 description 重建（手改不生效）；日志段写明只读最近一天加前一天尾部与 48 KB 帽；两份拷贝逐字节相同——旧提示词既没给合并/删除授权，又教模型手改索引行（那条指令空转），还让它读最近 1–3 天

### Rule: core-memory-recall — 召回与注入

场景: 索引注入系统提示 等 6 项见证
  测试:
    过滤: test_memory_index_injected_into_system_prompt
    过滤: test_main_agent_memory_literacy_section_injected
    过滤: test_memory_layer_absent_and_snapshot_stable
    过滤: test_memory_layer_single_read_with_truncation
    过滤: test_memory_layer_sanitizes_index_injection
    过滤: test_memory_prompt_dir_paths_sanitized
    过滤: test_recall_selector_exact_stem_match
    过滤: test_recall_selector_normalized_forms_resolve
    过滤: test_recall_selector_inherits_session_cwd_and_boundary
    过滤: test_recall_selector_context_inherits_parent_sandbox
    过滤: test_selector_empty_return_injects_nothing
    过滤: test_recall_session_cap_60kib_checked_before_prefetch
    过滤: test_multiword_query_prefetch_injects_relevant_topics
    过滤: test_multiword_query_prefetch_injects_relevant_topics_160
    过滤: test_single_word_query_skips_prefetch
    过滤: test_prefetch_dedup_and_byte_budget
    过滤: test_prefetch_never_blocks_turn
    过滤: test_recall_injection_body_sanitized
    过滤: test_recall_injection_stem_sanitized
    过滤: test_recall_topic_body_truncated_at_4kib_with_note
    过滤: test_recall_topic_body_line_capped_with_note
    过滤: test_recall_surfaced_state_scanned_from_live_context
    过滤: test_surfaced_scan_ignores_body_hrule_forge
    过滤: test_activity_log_digest_never_enters_topic_scan
    过滤: test_stale_notice_injected_at_next_turn_head
    过滤: test_stale_notice_topics_sanitized
    过滤: test_stale_notices_queue_not_slot
    过滤: test_turn_started_ts_not_earlier_than_stale_notice
    过滤: test_startup_repair_indexes_orphan_topic_file
    过滤: test_backstop_repair_fragment_is_appended_and_indexes_files
    过滤: test_startup_repair_diagnoses_without_deleting
    过滤: test_startup_repair_leaves_a_healthy_store_byte_identical
    过滤: test_index_lines_point_to_readable_files
    过滤: test_index_over_byte_cap_cut_at_newline
    过滤: test_index_over_line_cap_truncated_with_warning
    过滤: test_activity_log_cursor_appends_only_new_events
    过滤: test_activity_log_projection_digest_shapes
  假设 索引注入系统提示：一个有内容的记忆库、一个空库、以及含框架样式的索引内容；召回选择器：精确 stem、归一化形态、继承的 cwd 与边界、父沙箱、空返回、60 KiB 会话帽、多词查询、单词 查询、去重与字节预算、以及一个选择器始终不就绪的回合；召回注入正文：含框架样式的正文与 stem；超长正文；超长单行；以及一个在正文里伪造分隔线的主题；陈旧提示：一次改写产生了陈旧提示；若干条提示；以及回合开始时间；存储修复：一个孤儿主题文件、一段截断片段、一个需要修复的库、以及一个健康的库；活动日志：一个活动日志游标
  当 索引注入系统提示：组装系统提示；召回选择器：回合内每个请求组装前泵一次；召回注入正文：注入；陈旧提示：下一回合开始；存储修复：启动修复；活动日志：追加
  那么 以下各条同时成立：
    - 索引注入系统提示：索引进入系统提示；主 agent 有一个记忆素养段；库缺席时层缺席且快照稳定；层只读一次并截断； 索引注入经清洗；提示里的目录路径同样清洗
    - 召回选择器：精确 stem 命中；归一化形态解析；选择器继承会话 cwd 与边界及父沙箱；空返回什么都不注入； 60 KiB 帽在注入时刻检查；多词查询在回合内某个请求头注入相关主题（同一回合内可见，不等下一回合）；单词查询跳过预取；预取去重并受字节预算约束；选择器未就绪时该请求照常发出（永不阻塞回合）
    - 召回注入正文：正文与 stem 都经清洗；正文在 4 KiB 处截断并带说明；单行有上限并带说明；已浮出状态从 **实时上下文**扫描；正文里伪造的水平线不被当作分隔；活动日志摘要永不进入主题扫描（摘要不是 主题）
    - 陈旧提示：提示注入在回合头部；主题名经清洗；提示是**队列**而不是单槽（多条都在）；回合开始的 时间戳不早于该提示
    - 存储修复：孤儿被索引；片段被追加并索引；修复只诊断不删除；健康库逐字节不变；索引行都指向可读文件； 超字节帽时在换行处切；超行帽时截断并警告
    - 活动日志：只追加新事件；投影摘要的形状固定（摘要不进主题扫描，见上一 Rule）

场景: 会话切换
  测试:
    过滤: test_session_switch_rewire_retargets_sink_and_gate
  假设 一次会话切换
  当 处理
  那么 sink 与 gate 都被重指（跟着新会话走）

### Rule: core-memory-recall-timing — 召回注入时点

场景: 就绪即在下一次请求头注入 等 3 项见证
  测试:
    过滤: test_recall_injected_before_next_request
    过滤: test_recall_injection_appends_to_tail_only
    过滤: test_recall_dropped_after_last_request
    层级: 集成
  假设 选择器在回合第 3 个请求返回后落了结果，此前消息列表已有 2 条历史召回注入体；另一回合选择器在最后一个请求返回后才落结果，且它被卡在 provider 里直到收尾之后
  当 每次 provider 请求组装前泵一次；回合收尾时再泵一次
  那么 以下各条同时成立：
    - 注入体作为一条 user 消息追加在消息列表尾部，前缀里已存在的消息字节完全未变（只追加，不改写）
    - 恰好写出一条 `MemoryRecallInjected` 事件，topics 与注入体里的块头一致
    - 最后一个请求之后才就绪的结果被丢弃：不追加消息、不写事件、不为它额外发起一次 provider 请求
    - 收尾先 abort 再放行它（provider 在收尾之后才返回）：迟到的选择不得落进槽、不得被下一次注入取走

场景: 未就绪不等待 等 2 项见证
  测试:
    过滤: test_recall_not_ready_does_not_block
    过滤: test_recall_single_request_turn_gets_nothing
    层级: 集成
  假设 选择器始终不返回（provider 永远停在 gate 上）；另一回合只有一次 provider 请求（纯问答）
  当 每次请求组装前泵一次
  那么 以下各条同时成立：
    - 请求不被等待：选择器被卡在 provider 里时，同一次调用内的试取立即返回空（等待型实现对被测回合会挂死而非返回）
    - 未就绪时零注入、零 `MemoryRecallInjected` 事件
    - 单请求回合不产生注入（选择器来不及就绪），回合正常完成（已接受的边界：纯问答回合拿不到召回）

场景: 注入时刻的去重与会话帽 等 4 项见证
  测试:
    过滤: test_recall_injection_dedup_at_request_head
    过滤: test_recall_injection_respects_session_cap
    过滤: test_recall_all_surfaced_writes_no_event
    过滤: test_recall_injection_failure_writes_no_event
    层级: 单元
  假设 选择器返回 5 个主题，其中 2 个已在实时上下文中浮出；另一会话已注入正文累计达到 60 KiB；第三会话的 5 个主题全部已浮出；第四会话构造一次注入失败（payload 为空）
  当 请求组装前泵一次
  那么 以下各条同时成立：
    - 已浮出的 2 个不再注入，剩余 3 个按选择顺序注入，stem 经清洗
    - 会话帽已满时整次不注入（帽在注入时刻判定，不在启动时刻）
    - 全部主题都已浮出时不写事件
    - 注入失败时不写事件、消息列表不变（失败不是一条记忆事件）

场景: 主循环专属 等 2 项见证
  测试:
    过滤: test_recall_absent_in_child_context
    过滤: test_recall_source_absent_when_disabled
    层级: 集成
  假设 一个子代理子上下文；开关关闭的会话；未受信项目的会话；极简剖面的会话
  当 各自执行工具轮
  那么 以下各条同时成立：
    - 子上下文不带召回端口，子代理回合零注入零读取
    - 开关关闭 / 未受信 / 极简：端口不安装，零读取零注入

场景: 已注入的字节在回合失败后仍在
  测试:
    过滤: test_recall_survives_turn_failure
    层级: 集成
  假设 第 2 个请求头已注入召回，第 4 个请求因 provider 错误失败
  当 回合以错误收尾
  那么 注入消息仍在消息列表里、注入事件已持久化，且 resume 时按事件逐字重建该消息

场景: 选择器请求体只含清单与查询
  测试:
    过滤: test_recall_selector_request_body_bounded
    层级: 单元
  假设 一个 147 行的索引清单与一句多词查询
  当 组装选择器请求（断言落在 provider 实际收到的 `ChatRequest` 上，不是源码文本）
  那么 请求体带 `max_tokens` 上限与 `skip_cache_write`，且不带任何工具表（选择器不再持有 read / grep / glob）

### Rule: core-subagent-spawn — 派生与深度

场景: 深度门控 等 6 项见证
  标签: critical
  测试:
    过滤: test_depth_one_filters_task
    过滤: test_depth_two_allows_grandchild
    过滤: test_depth_three_filtered
    过滤: test_depth_ceiling_two_registry_lacks_task_at_two
    过滤: test_max_depth_three_composes_runner_at_depth_two
    过滤: test_depth_wrapper_refuses_detached_spawn
    过滤: test_child_registry_filters_tools
    过滤: test_custom_agent_definition_spawns_by_name_restricted
    过滤: test_restricted_permission_mode_allow_defers
    过滤: test_builtin_agent_spec_wins_conflict
    过滤: test_default_subagent_spec_wired
    过滤: test_agent_definition_bridges_to_subagent_spec
    过滤: test_definition_identity_initial_prompt_beats_body
    过滤: test_lsp_tool_absent_in_subagent_registry
    过滤: test_lsp_diagnostics_absent_in_subagent_turns
    过滤: test_agent_body_renders_identity_variables
    过滤: test_agent_body_skill_dir_placeholder_kept_verbatim
    过滤: test_agent_body_undefined_form_kept_verbatim
    过滤: test_child_prefix_carries_additional_layer
    过滤: test_composition_failure_never_degrades_to_an_empty_prefix
    过滤: test_fingerprint_differs_across_agents
    过滤: test_fingerprint_stable_same_session
    过滤: test_fingerprint_drift_warns
    过滤: test_fingerprint_material_is_child_composed_prefix
    过滤: test_subagent_context_carries_bash_command_prefix
    过滤: test_task_spawns_by_name_101
    过滤: test_task_runner_bare_prompt_passthrough
    过滤: test_task_runner_bare_prompt_passthrough_111
    过滤: test_task_runner_structured_obj_resolves
    过滤: test_task_runner_error_maps_to_tool_error
    过滤: test_task_runner_background_completes_through_the_queue
    过滤: test_task_runner_caps_and_events
    过滤: test_without_a_terminal_tool_the_loop_keeps_going
    过滤: test_terminal_delivery_ends_the_round_loop
    过滤: test_stop_subagent_ends_one_delegation_and_keeps_the_parent
    过滤: test_stop_subagent_unknown_id_is_false
    过滤: test_subagent_events_forwarded_live
    过滤: test_subagent_events_keep_own_turn_id_and_origin
    过滤: test_spawn_stamps_parent_call_id_on_every_origin
    过滤: test_origin_attribution_parallel_interleave
    过滤: test_relay_preserves_grandchild_origin
    过滤: test_grandchild_records_survive_parent_drain_without_rewind
    过滤: test_produced_seq_single_series_no_collision
    过滤: test_multi_turn_payload_seqs_still_unique
    过滤: test_drain_no_longer_overwrites_turn_id
    过滤: test_relay_quiet_window_does_not_resend_tail_record
    过滤: test_panicking_child_aborts_its_relay_task
    过滤: test_subagent_panic_isolated
    过滤: test_result_capped_1000_97
    过滤: test_result_budget_charges_bytes_once_208
    过滤: test_event_text_capped_to_result_budget_209
    过滤: test_final_text_derived_from_capped_events_not_double_charged_208
    过滤: test_final_text_derived_from_capped_events_not_double_charged_215
    过滤: test_cjk_result_budget_weighted_208
    过滤: test_latin_result_budget_unchanged_208
    过滤: test_tool_heavy_turn_final_matches_capped_events
    过滤: test_tool_heavy_turn_final_matches_capped_events_113
    过滤: test_tool_only_turn_final_survives_independent_budget_105
    过滤: test_tool_only_turn_final_survives_independent_budget_208
    过滤: test_tool_only_turn_final_survives_independent_budget_215
    过滤: test_tool_only_turn_injects_tool_result_summary
    过滤: test_tool_only_turn_result_budget_applies
    过滤: test_payload_budget_still_caps_1000_209
    过滤: test_payload_budget_still_caps_1000_215
    过滤: test_delivered_report_over_the_cap_carries_the_marker
    过滤: test_truncation_marker_report_sourced_records_full_209
    过滤: test_truncation_marker_report_sourced_records_full_215
    过滤: test_report_budget_enlarged_survives_long_report_209
    过滤: test_partially_charged_final_not_refunded
    过滤: test_tail_budget_charge_is_single_sited_215
    过滤: test_tail_budget_charge_is_single_sited_215dup2
    过滤: test_spilled_delivery_sanitizes_external_bytes
  假设 深度门控：各深度下的注册表与组合；注册表与权限：子代理的定义与权限模式、内建与自定义冲突、以及 LSP 面；提示与指纹：各类正文形参、追加层、组合失败、以及指纹；任务工具面：按名派生、裸提示、结构化对象、错误、后台完成、以及停止；事件转发与归属：实时转发、并行交错、孙代理、父排水、以及子 panic；结果预算与截断：各类结果形态与预算压力
  当 深度门控：派生；注册表与权限：组合；提示与指纹：组合；任务工具面：调用；事件转发与归属：处理；结果预算与截断：计费
  那么 以下各条同时成立：
    - 深度门控：深度一时 `task` 被过滤；深度二允许孙代理；深度三被过滤；到上限时注册表与上下文一致地 都没有 `task`（两处不能分歧）；max_depth=3 时深度二仍能组合出运行器；深度包装拒绝脱离的派生
    - 注册表与权限：子注册表按定义过滤工具；自定义定义按名字派生并受限；受限权限模式下的 allow 是**延后**到 父门的（不是直接放行）；内建 spec 在冲突时胜出；默认 spec 已接线；定义能桥到 spec；定义的 初始提示压过正文；子注册表没有 lsp 工具、子回合也不产 LSP 诊断
    - 提示与指纹：身份变量被渲染，skill 目录与未定义形参保留原文；子前缀携带追加层；组合失败**永不**降级成 空前缀；指纹跨代理不同、同会话稳定、材料是子组合前缀；漂移时告警；子上下文携带 bash 命令前缀
    - 任务工具面：按名派生；裸提示透传；结构化对象被解析；错误映射成工具错误；后台任务经队列完成并带上帽与 事件；没有终结工具时循环继续；终结交付结束循环；停止只结束一个委派、父会话不受影响；未知 id 返回 false
    - 事件转发与归属：事件实时转发且保留自己的 turn id 与 origin；派生时给每个 origin 盖上 parent_call_id；并行 交错下归属正确；中继保留孙代理的 origin；孙记录在父排水后仍存活不倒退；产出的 seq 是单一序列 无冲突；多回合载荷 seq 仍唯一；排水不再覆盖 turn id；静默窗不重发尾部记录；子 panic 中止它的 中继任务且被隔离（不影响父）
    - 结果预算与截断：结果按 1000 帽；字节只计一次（不重复计费）；事件文本按结果预算截断；最终文本由**已截断的 事件**派生（不是二次计费）；CJK 按显示权重计、拉丁不变；工具密集与纯工具回合的最终文本与 截断后的事件一致；纯工具回合的最终文本有独立预算（不被结果预算吃掉）；工具结果摘要被注入； 载荷预算仍按 1000 帽；交付超帽时带标记；截断标记与报告来源的记录完整；报告预算增大时长报告 能存活；部分计费的最终文本不被退款；尾部预算计费只有一处（结构守卫）；溢出的交付对外部字节 做清洗

场景: 超时与收割 等 2 项见证
  测试:
    过滤: test_queue_time_counts_toward_timeout_208
    过滤: test_queue_time_counts_toward_timeout_209
    过滤: test_multi_turn_delegation_respects_whole_budget
    过滤: test_subagent_run_unbounded_by_default_209
    过滤: test_interrupt_harvests_partial_subagent_events_208
    过滤: test_interrupt_harvest_attribution_complete_208
    过滤: test_internal_timeout_harvests_partial_events_209
    过滤: test_later_turn_deadline_harvests_209
    过滤: test_generic_error_harvests_partial_events_209
    过滤: test_cancelled_delegation_reports_partial_progress
    过滤: test_child_failure_no_fallback_injection
    过滤: test_child_failure_no_fallback_injection_113
    过滤: test_text_survives_payload_exhaustion_209
    过滤: test_deliver_delegation_completions_injects_tail
    过滤: test_rejected_spawn_digest_stays_empty
    过滤: test_subagent_edits_are_tracked
    过滤: test_delegation_delivery_failure_lines_name_the_loss
    过滤: test_combined_parent_visible_within_cap
    过滤: test_fanout_parallel_path_supersedes_serial_boundary
    过滤: test_running_delegations_carry_the_binding_facts
    过滤: test_session_log_summary_only
    过滤: test_subagent_usage_event_emitted
    过滤: test_reload_running_subagent_keeps_spec
    过滤: test_gate_override_applies_after_first_spawn
  假设 超时与收割：排队时长、整体预算、默认无界、中断、内部超时、后续回合期限、通用错误、取消、以及载荷耗尽；交付与并发：委派完成、超帽的交付、交付失败、扇出、以及运行期 reload
  当 超时与收割：处理；交付与并发：处理
  那么 以下各条同时成立：
    - 超时与收割：排队时间计入超时；多回合委派遵守整体预算；默认无界；中断/内部超时/后续回合期限/通用错误 都收割**已产生的部分事件**（不丢掉已发生的事实）；中断的归属完整；取消的委派报告部分进展； 子失败不注入兜底（诚实失败）；载荷耗尽时文本仍存活
    - 交付与并发：完成经尾部注入；超帽的交付带标记；交付失败的行**点名丢失**（不静默丢）；父可见内容在帽内 合成；扇出的并行路径取代串行边界；运行中的委派携带绑定事实；会话日志只有摘要；派发 usage 事件；reload 时运行中的子代理保持它派生时的 spec；门覆写在第一次派生之后仍生效

### Rule: core-bash — bash 工具与子进程

场景: 超时杀子进程 等 6 项见证
  标签: critical
  测试:
    过滤: test_bash_timeout_kills_child_127
    过滤: test_bash_timeout_kills_child_133
    过滤: test_bash_deadline_inner_returns_partial_133
    过滤: test_bash_per_call_timeout_extends_and_clamps
    过滤: test_local_shell_output_capped_127
    过滤: test_collect_child_output_daemonize_reap_bounded_128
    过滤: test_collect_child_output_daemonize_reap_bounded_133
    过滤: test_collect_child_output_drain_discards_128
    过滤: test_collect_child_output_drain_discards_133
    过滤: test_collect_child_output_post_cap_grace_kills_immortal_133
    过滤: test_reap_reserve_bounded
    过滤: test_bash_cwd_reset_result_displays_without_envelope
    过滤: test_bash_child_env_strips_shadow_minimal
    过滤: test_cwd_sentinel_nonce_unique_across_calls
    过滤: test_web_search_rows_separated_by_blank_line
    过滤: test_task_schema_accepts_conforming_answer
    过滤: test_task_schema_instruction_rides_the_prompt
    过滤: test_task_schema_rejects_conforming_but_wrong_shape
    过滤: test_task_schema_rejects_invalid_schema_before_spawn
    过滤: test_task_schema_rejects_nested_bad_type_before_spawn
    过滤: test_task_schema_rejects_non_json_answer
    过滤: test_task_background_returns_a_handle_without_waiting
    过滤: test_task_background_rejects_schema_combination
    过滤: test_task_background_falls_back_when_runner_cannot_detach
    过滤: test_task_stop_is_main_agent_only
    过滤: test_task_stop_lists_running_ids_without_an_argument
    过滤: test_task_stop_stops_one_delegation
    过滤: test_task_stop_unknown_id_is_an_error
    过滤: test_apply_line_patch_ordered
    过滤: test_apply_line_patch_rejects_malformed_lines
    过滤: test_apply_line_patch_unified_context
    过滤: test_edit_summary_counts_in_place_substitution
    过滤: test_line_diff_counts_family
    过滤: test_line_diff_counts_degrades_to_bag_beyond_cap
    过滤: test_write_tool_creates_file
    过滤: test_default_mode_dangling_symlink_write_unchanged
    过滤: test_checkpoint_backup_failure_does_not_block_write
    过滤: test_checkpoint_ignores_non_edit_tool_writes
    过滤: test_checkpoint_tracks_edit_before_write
    过滤: test_classify_redirect_blocks_cross_origin_and_downgrade
    过滤: test_chokepoint_reapplication_single_layer
    过滤: test_external_output_declaration_set_pinned
    过滤: test_image_meta_line_trusted_sanitized
    过滤: test_fifo_read_bytes_capped_against_live_writer
    过滤: test_glob_accumulation_stops_at_budget_with_truncation_note
    过滤: test_ssh_tool_registered_in_registry
    过滤: test_ssh_tool_registered_in_registry_128
    过滤: test_ssh_tool_output_sanitized
    过滤: test_ssh_tool_permission_pipeline_124
    过滤: test_ssh_tool_without_config_errors
    过滤: test_ssh_tool_without_config_errors_125
    过滤: test_ssh_tool_inner_deadline_follows_ctx_timeout
    过滤: test_ssh_tool_truncation_flag_carries_one_marker
    过滤: test_ssh_dial_seam_guard
    过滤: test_ssh_dial_passes_warnings_sink
    过滤: test_ssh_orchestrator_drains_warning_slot_to_outcome
    过滤: test_ssh_outcome_attach_drains_slot_structural
    过滤: test_ssh_production_mapping_executed
    过滤: test_ssh_wiring_guard
    过滤: test_live_session_error_translation
    过滤: test_live_session_result_mapping
  假设 超时杀子进程：超时的 bash 命令、内部期限、按次超时、无限输出、守护化的孙进程、以及不朽生产者；bash 结果与显示：一次 cwd 重置、一个设置了 `SHADOW_MINIMAL` 的父进程、以及一个搜索工具输出；task 工具的 schema 与后台形态：各类 schema 回答、后台派生、以及停止；编辑与补丁：行补丁、畸形行、统一上下文、就地替换、各类 diff、超帽 diff、新文件、以及悬垂链接；检查点与安全面：备份失败、非编辑写、编辑先于写、跨源重定向、重复应用的咽喉点、外部输出声明集、图像元信息 行、一个由活写者供料的 FIFO、以及一个超预算的 glob；ssh 工具面：ssh 工具的注册、输出、权限管线、无配置、内部期限、截断、拨号缝、以及会话映射
  当 超时杀子进程：执行；bash 结果与显示：处理；task 工具的 schema 与后台形态：处理；编辑与补丁：应用；检查点与安全面：处理；ssh 工具面：处理
  那么 以下各条同时成立：
    - 超时杀子进程：超时杀整棵子进程树；内部期限返回**已有的部分输出**；按次超时只能延长并受上限钳制； 输出在收集过程中封顶；守护化的孙进程在有界收割内被收；排空阶段丢弃部分仍返回；不朽生产者 在帽锁存后的宽限期内被中止（不挂满整个期限）；收割储备有界
    - bash 结果与显示：结果显示面剥掉信封；子环境剥掉会话级启动开关；cwd 哨兵每次调用唯一（否则同一次会话里 无法区分）；搜索结果行之间以空行分隔
    - task 工具的 schema 与后台形态：合法回答被接受、schema 指令随提示走；形状不符/非法 schema/嵌套错误类型/非 JSON 回答 都在**派生之前**被拒；后台返回句柄而不等待；后台与 schema 组合被拒；运行器无法脱离时回落到 前台；stop 只有主 agent 可用、无参时列出运行中的 id、带 id 时只停一个、未知 id 是错误
    - 编辑与补丁：行补丁按序应用、畸形行被拒、统一上下文正确；就地替换的计数正确；diff 计数按族；超帽时 退化为包计数（不 OOM）；写工具创建文件；默认模式下悬垂符号链接的写不变
    - 检查点与安全面：备份失败不阻塞写；非编辑工具写不产生检查点；编辑在写之前就被追踪（否则回滚点错位）； 跨源与降级的重定向被拒；咽喉点的重复应用只有一层；外部输出声明集被钉定；图像元信息行经 清洗；FIFO 读按字节封顶（面对活写者）；glob 累积到预算即停并带截断说明
    - ssh 工具面：它进入注册表；输出经清洗；走与本地工具相同的权限管线；无配置时报错；内部期限跟随工具 上下文的超时；截断标记只出现一个；测试缝只在拨号工厂里；拨号把警告 sink 传下去；编排面把 警告槽排进结果；结果附着时排水（结构守卫）；生产映射被真正执行（不是只断言注册字符串）； 接线有守卫；会话错误翻译与结果映射各有单测

场景: 会话秘密不进入 bash 子进程
  测试:
    过滤: test_bash_child_env_strips_vault_passphrase
  层级: 单元
  假设 父进程设置了 `SHADOW_VAULT_PASSPHRASE`（库的主口令）与一个无关的自定义变量
  当 经 bash 工具执行一次读取这两个变量的命令
  那么 子进程看到口令未设置（剥离走 `shadow-protocol` 的单源名单，不是本面自建），
    而无关变量仍在——剥离是定向的，bash 工具也不会被清成空环境

### Rule: core-prompt-compose — 系统提示装配

场景: 层序与确定性 等 6 项见证
  标签: critical
  测试:
    过滤: test_compose_layer_order_fixed
    过滤: test_compose_deterministic_bytes
    过滤: test_compose_baseline_present_without_config
    过滤: test_compose_empty_layers_omit_sections
    过滤: test_compose_whitespace_only_layer_omitted
    过滤: test_empty_skills_layer_omitted
    过滤: test_compose_environment_block_between_layers_and_tail
    过滤: test_compose_env_tail_cwd_and_date_lines
    过滤: test_compose_environment_collected_matches_layer_cwd
    过滤: test_compose_markers_and_tools_placeholder_shape
    过滤: test_compose_rejects_baseline_without_marker
    过滤: test_compose_rejects_empty_tool_listing
    过滤: test_compose_layer_markers_cannot_be_forged
    过滤: test_compose_layer_markers_cannot_be_forged_158
    过滤: test_compose_layer_text_hygiene_fidelity
    过滤: test_compose_tool_listing_cap_at_fifty_lines
    过滤: test_compose_tools_listing_paired_with_usage
    过滤: test_compose_embeds_registry_tool_names
    过滤: test_registry_tool_pairs_matches_registry_order
    过滤: test_registry_tool_pairs_reads_the_table_once
    过滤: test_prompt_layers_no_default_derive_structural
    过滤: test_prompt_date_rides_session_snapshot
    过滤: test_compose_includes_available_agents_layer
    过滤: test_agents_listing_layer_lists_specs_with_guidance
    过滤: test_agents_listing_omits_separator_for_empty_description
    过滤: test_agents_listing_truncation_note_names_agents
    过滤: test_skill_listing_renders_metadata_segments
    过滤: test_skill_listing_truncated_at_cap
    过滤: test_skill_listing_cap_is_named_constant_structural
    过滤: test_skill_listing_angle_brackets_neutralized
    过滤: test_skills_consumption_guidance_present
    过滤: test_empty_tool_description_renders_bare_name_row
    过滤: test_listing_external_description_single_line_neutralized
    过滤: test_listing_strips_bare_cr_from_usage
    过滤: test_baseline_capabilities_no_tool_enumeration
    过滤: test_baseline_contains_instruction_precedence
    过滤: test_baseline_contains_search_discipline
    过滤: test_baseline_markdown_compiled_in_structural
    过滤: test_baseline_shell_search_guidance_reconciled
    过滤: test_compaction_summary_plain_text_passthrough
    过滤: test_render_full_block
    过滤: test_render_omits_version_line_when_absent
    过滤: test_no_cjk_in_model_visible_text_structural
    过滤: test_assets_cjk_emoji_free_structural
    过滤: test_cjk_guard_detects_violations
    过滤: test_cjk_guard_detects_multiline_literal_violations
    过滤: test_cjk_guard_scans_raw_string_bodies_and_prefix_boundary
    过滤: test_cjk_exempt_files_still_exist_and_pin_count
    过滤: test_texts_are_english_only
    过滤: test_collect_reports_platform_and_git
    过滤: test_collect_non_repo_reports_false
    过滤: test_collect_relative_cwd_normalized
    过滤: test_compose_search_tools_entry_inside_environment_block
    过滤: test_compose_search_tools_lists_detected_names
    过滤: test_search_tools_entry_absent_when_none_detected
    过滤: test_search_tools_render_entry_line
    过滤: test_search_tools_render_empty_when_none_detected
    过滤: test_search_tools_alias_canonical_first
    过滤: test_search_tools_alias_only_detected_name
    过滤: test_search_tools_undetected_family_omitted
    过滤: test_search_tools_system_probe_platform_binary
    过滤: test_fast_probe_still_succeeds
    过滤: test_hung_probe_times_out_to_not_detected
    过滤: test_environment_worktree_pointer_counts_as_repo
  假设 层序与确定性：各类层组合；标记与占位：基线缺标记、空工具列表、伪造的层标记、超五十条工具、以及注册表顺序；工具与技能列表：agent 与 skill 列表、空描述、超帽、尖括号、以及来自外部的描述；基线与子代理：基线文本与渲染面；CJK 纪律：模型可见文本、资产文件、以及多行字面量；环境收集：平台与 git 探测、非仓库、相对 cwd、以及各类搜索工具发现
  当 层序与确定性：组装；标记与占位：组装；工具与技能列表：渲染列表；基线与子代理：检查；CJK 纪律：扫描；环境收集：收集
  那么 以下各条同时成立：
    - 层序与确定性：层序固定、字节确定；无配置也有基线；空层省略该节；纯空白层同样省略；空 skills 层省略； 环境块在层与尾部之间；环境尾部有 cwd 与日期行；环境收集的 cwd 与层的一致
    - 标记与占位：标记与工具占位形状固定；缺标记的基线被拒；空工具列表被拒（否则模型看到的工具集为空却 不知道）；层标记无法被伪造（三档拼写全量转义）；层文本卫生保真；工具列表封顶五十行且与 用法说明成对；注册表工具名被嵌入且配对顺序与注册表一致（收集器在单个读锁内取一次快照——逐名再取锁会让并发的扩展 注册插进列表中间，拼出与 wire 不同的工具表，正是缓存前缀禁止的撕裂）；`PromptLayers` 没有 default 派生 （结构守卫）；日期来自会话快照而不是即时时钟
    - 工具与技能列表：agent 列表带指导与 spec；空描述时省略分隔符；截断说明点名 agents；skill 列表渲染元信息 片段并在帽处截断（帽是具名常量）；尖括号被中性化；skills 的消费指导在场；空工具描述渲染成 裸名字行；外部描述压成单行；裸 CR 被剥掉
    - 基线与子代理：基线列能力但不枚举工具；含指令优先级与搜索纪律；markdown 编译自同一份源；shell 搜索 指导与基线一致；压缩摘要按纯文本透传；完整块可渲染；无版本行时省略
    - CJK 纪律：模型可见文本无 CJK（含多行字面量、原始字符串体与前缀边界）；资产无 CJK 与 emoji；守卫 自身能检出违规（非空转）；豁免文件仍存在且计数被钉定；文本面只有英文
    - 环境收集：报告平台与 git 状态；非仓库报 false；相对 cwd 被归一；搜索工具条目在环境块内；只列检测到 的名字；一个都没有时条目缺席且渲染为空；别名按规范名优先；未检测到的家族被省略；探测按平台 二进制名；快探测成功；挂住的探测超时并归为未检测（不挂死）；`.git` 指针文件（worktree）也算 仓库

场景: cwd 显示与首句
  测试:
    过滤: test_cwd_reset_note_absent_without_bash_tool
    过滤: test_display_cwd_neutralizes_line_breaks_and_angles
    过滤: test_empty_cwd_renders_no_cwd_line
    过滤: test_first_sentence_abbreviation_boundary
    过滤: test_first_sentence_numbered_list_boundary
    过滤: test_recall_selection_request_shape
  假设 无 bash 工具、含换行与尖括号的 cwd、空 cwd、以及带缩写与编号列表的首句
  当 渲染
  那么 无 bash 工具时不出现 cwd 重置说明；cwd 显示中性化换行与尖括号；空 cwd 不渲染该行；首句 提取在缩写与编号列表处正确断句；召回选择请求形状固定

### Rule: core-compaction — 压缩算法

场景: 触发与计数 等 3 项见证
  测试:
    过滤: test_auto_compaction_trigger_102
    过滤: test_compact_counter_zero_without_history
    过滤: test_concurrent_compaction_rejected
    过滤: test_compaction_seq_not_fixed
    过滤: test_protocol_compaction_reason_vocab_includes_time
    过滤: test_micro_compact_noop_emits_no_event
    过滤: test_micro_compaction_keeps_trailing_tool_run
    过滤: test_mark_post_compact_provider_switch_not_mislabeled
    过滤: test_compact_with_instructions_reaches_generator
    过滤: test_estimate_tokens_counts_tool_fields
    过滤: test_truncate_tokens_boundary
    过滤: test_keep_region_count_matches_region_len
    过滤: test_keep_boundary_message_truncated
    过滤: test_keep_boundary_parts_message_stays_single_face
    过滤: test_keep_boundary_image_part_priced_whole
    过滤: test_keep_boundary_empty_parts_degrade_to_text_face
    过滤: test_partial_empty_segment_errors_instead_of_thin_marker
    过滤: test_summary_cap_20k_98
    过滤: test_summary_input_excludes_ineligible_messages
    过滤: test_resolved_window_single_source_guard_144
    过滤: test_llm_summary_non_400_error_surfaces_immediately
    过滤: test_llm_summary_output_capped
    过滤: test_llm_summary_ptl_retry_gives_up_after_max_attempts
    过滤: test_llm_summary_survives_param_rejection_discovery
    过滤: test_llm_summary_without_instructions_omits_additional_block
    过滤: test_up_to_request_sends_only_compacted_segment
    过滤: test_last_compact_index_extracts
    过滤: test_fork_shared_prefix_hit
    过滤: test_file_state_rebuilt_from_session_events
    过滤: test_file_state_from_events_dedup_deterministic
    过滤: test_restore_order_follows_event_recency_not_lexical
    过滤: test_post_compact_restore_modified_outranks_read
    过滤: test_collapse_projection_shapes_the_request_view
    过滤: test_fixed_clock_determinism
  假设 触发与计数：超阈值会话、无历史、并发压缩、一次无操作微压缩、以及 provider 切换；令牌估算与预算：各类消息、工具字段、保留边界、parts 面、空段、以及摘要上限；LLM 摘要与恢复：LLM 摘要的各种失败、up_to 模式、共享前缀、以及恢复
  当 触发与计数：处理；令牌估算与预算：计算；LLM 摘要与恢复：处理
  那么 以下各条同时成立：
    - 触发与计数：自动压缩按 102 触发；无历史时计数为零；并发压缩被拒（不并行压同一会话）；压缩的 seq 不固定；reason 词表包含 `time`；无操作的微压缩不产事件；微压缩保留尾部工具运行；provider 切换后的标记不误标；显式 instructions 抵达生成器
    - 令牌估算与预算：令牌估算计入工具字段；截断在边界正确；保留区计数与区长度一致；保留边界处消息被截断； parts 消息保持单一面（不被劈成两个）；图像部分按整体计价；空 parts 降级成文本面；空段报错而 不是给一个瘦标记；摘要上限 20k；摘要输入排除不合格消息；解析后的窗口只有一处来源（结构守卫）
    - LLM 摘要与恢复：非 400 错误立即上浮；输出被封顶；PTL 重试到上限后放弃；参数拒绝的发现被容忍；无 instructions 时省略附加块；up_to 模式只发被压缩的段；最后一个压缩索引可提取；fork 共享前缀 命中；文件态可从会话事件重建且去重确定；恢复顺序按事件先后而不是字典序；压缩后的 modified 压过 read；折叠投影塑形请求视图；固定时钟下确定

### Rule: core-filehistory — 检查点与 blob 池

场景: 备份与快照 等 3 项见证
  标签: critical
  测试:
    过滤: test_backup_lands_in_project_scoped_pool
    过滤: test_checkpoint_content_addressed_dedup
    过滤: test_checkpoint_preserved_mtime_change_is_recorded
    过滤: test_checkpoint_same_tick_rewrite_is_recorded
    过滤: test_checkpoint_snapshot_event_and_adopt_stream_roundtrip
    过滤: test_checkpoint_disabled_engine_stands_down
    过滤: test_checkpoint_backup_io_failure_surfaces_as_err
    过滤: test_backup_classifies_dangling_symlink_not_trackable
    过滤: test_additional_dir_edit_backs_up_verbatim
    过滤: test_unchanged_backup_verifies_blob_present
    过滤: test_write_blob_rewrites_truncated_leftover
    过滤: test_storage_path_preserves_unix_backslash_filename
    过滤: test_filehistory_backup_entry_structural
    过滤: test_blob_sweep_cap_evicts_oldest_first
    过滤: test_blob_sweep_counts_failed_removal_toward_cap
    过滤: test_blob_sweep_dry_run_reports_without_deleting
    过滤: test_blob_sweep_ignores_non_hash_entries
    过滤: test_blob_sweep_noop_when_pool_missing
    过滤: test_blob_sweep_removes_crash_tmp_residue
    过滤: test_blob_sweep_spares_fresh_orphans
    过滤: test_blob_sweep_spares_referenced_blobs
    过滤: test_rewind_reports_restored_deleted_skipped
    过滤: test_rewind_preserves_file_mode
    过滤: test_rewind_skips_missing_blob
    过滤: test_rewind_skips_symlinked_paths
    过滤: test_rewind_skips_unwitnessed_file_deletion
    过滤: test_rewind_skips_malformed_hash_no_traversal
    过滤: test_rewind_deletes_witnessed_birth_file
    过滤: test_restore_absent_skips_non_regular
    过滤: test_restore_falls_back_to_legacy_pool
    过滤: test_snapshot_blob_write_failure_keeps_previous
  假设 备份与快照：项目作用域、内容寻址、保留 mtime 的改写、同 tick 改写、被关闭的引擎、IO 失败、悬垂符号 链接、额外目录、未变化的重备份、截断残留、以及含反斜杠的文件名；blob 清扫：各类池状态；回滚：各类回滚目标
  当 备份与快照：备份；blob 清扫：清扫；回滚：回滚
  那么 以下各条同时成立：
    - 备份与快照：备份落在项目内的池；内容寻址去重；保留 mtime 的改写**也**被记录（只看 mtime 会漏）；同 tick 改写被记录；快照事件与采纳流可往返；引擎关闭时整个面停用；IO 失败作为错误上浮；悬垂 符号链接归类为不可追踪；额外目录的编辑逐字备份；未变化的重备份验证 blob 在场；截断残留被 重写；含反斜杠的文件名路径保留；备份条目的结构守卫在场
    - blob 清扫：超帽时最旧先逐出；删失败也计入上限（否则会无限重试）；干跑只报告不删；非 hash 名的条目 被忽略；池不存在时无操作；崩溃临时残留被移除；新鲜的孤儿被保留（可能还在用）；被引用的 blob 被保留
    - 回滚：报告 restored/deleted/skipped 三类；文件模式被保留；缺 blob 的跳过；符号链接路径跳过； **未被见证的文件删除**跳过（不能凭猜测删操作者的文件）；畸形 hash 被跳过且不做路径穿越； 被见证的出生文件被删除；不存在时跳过非普通文件；回落到旧池；blob 写失败保留上一份（不半途 覆盖）

### Rule: core-read-state — 读后写账本

场景: 写前必须读过 等 2 项见证
  标签: critical
  测试:
    过滤: test_write_without_entry_is_rejected_and_create_is_allowed
    过滤: test_read_then_write_passes_and_rejected_after_external_change
    过滤: test_stale_mtime_with_unchanged_content_passes
    过滤: test_record_write_refreshes_entry_for_consecutive_edits
    过滤: test_rollback_mtime_refused_when_content_differs
    过滤: test_clear_and_lru_caps
    过滤: test_dedup_same_window_only_for_read_entries
    过滤: test_oversize_verify_target_refused_conservatively
    过滤: test_scan_changes_notices_diff_and_drains_once
    过滤: test_scan_evicts_only_deleted_files
    过滤: test_scan_is_deterministic_and_hash_only_entries_notice_without_snippet
    过滤: test_diff_snippet_hunks_and_byte_cap
    过滤: test_snapshot_isolation_between_parent_and_child
  假设 写前必须读过：各类读写序列与条目状态；扫描变更：一次扫描
  当 写前必须读过：判定；扫描变更：扫描
  那么 以下各条同时成立：
    - 写前必须读过：没读过的写被拒、新建被允许（新建不需要先读）；读后写通过，但外部改动后再次写被拒； mtime 陈旧但内容未变仍通过（mtime 不是内容）；连续编辑时记录写会刷新条目；条目可推进与回拨； LRU 有界并在清空时清空；去重只在读条目上按窗口生效；超大校验目标保守拒绝
    - 扫描变更：变更被通知、diff 被呈现且只排空一次；只逐出被删除的文件；扫描确定且只有 hash 的条目 通知时不给片段；diff 片段的 hunk 与字节帽正确；父子快照相互隔离

### Rule: core-park — 停靠槽与审批门

场景: 停靠槽语义 等 5 项见证
  测试:
    过滤: test_park_slot_resolve_roundtrip
    过滤: test_park_slot_resolve_id_settles_out_of_order
    过滤: test_park_slot_resolve_id_mismatch_leaves_park
    过滤: test_park_slot_two_live_askers_queue_fifo
    过滤: test_park_slot_dead_asker_is_pruned_without_an_outcome
    过滤: test_park_slot_park_survives_its_parent_turn
    过滤: test_pending_count_counts_only_live_askers
    过滤: test_resolve_id_with_runs_build_outside_the_lock
    过滤: test_park_approval_gate_allow_roundtrip
    过滤: test_park_approval_gate_deny_pending_fallback
    过滤: test_park_approval_gate_concurrent_asks_queue_and_both_resolve
    过滤: test_park_approval_gate_resolve_when_empty_is_none
    过滤: test_dead_asker_does_not_block_the_queue
    过滤: test_deny_pending_drains_the_whole_queue
    过滤: test_ask_tool_description_available_via_registry
    过滤: test_tool_definition_shape
    过滤: test_build_outcome_raw_semantics
    过滤: test_cancel_arm_resolves_the_park
    过滤: test_gate_concurrent_asks_queue_and_resolve_in_order
    过滤: test_ask_gated_call_is_exempt_from_per_call_timeout_208
    过滤: test_block_vs_cancel_behavior_difference_168
    过滤: test_block_vs_cancel_behavior_difference_67
    过滤: test_degrade_clears_stale_result_chars
    过滤: test_external_output_error_path_sanitized
    过滤: test_slot_refusal_survives_aggregate_budget
    过滤: test_throat_point_cap_precedes_sanitize
    过滤: test_queue_preview_snapshot_is_single_lock
    过滤: test_queued_prompts_fifo_cap_restore
    过滤: test_minimal_edit_hint_carries_read_first_precondition
  假设 停靠槽语义：各类停靠与解析；审批门：允许/拒绝往返、并发提问、空解析、死提问者、以及拒绝待处理；ask 工具：ask 工具的定义与各类结果；编排面：各类编排情形；队列预览与提示：队列预览快照、FIFO 帽与恢复、以及最小编辑提示
  当 停靠槽语义：处理；审批门：处理；ask 工具：处理；编排面：处理；队列预览与提示：处理
  那么 以下各条同时成立：
    - 停靠槽语义：往返正确；乱序解析各自落到自己的停靠；id 不匹配时不结算；两个活提问者按 FIFO 排队； 死掉的提问者被剪除且不给结果（不产生假结果）；停靠不受其父回合结束影响；待处理计数只算活 提问者；带 id 的解析在锁外构建
    - 审批门：允许往返正确；拒绝时待处理者回落；并发提问都排队并各自解析；空解析返回 None；死的提问者 不阻塞队列；拒绝待处理会排空整个队列（不留悬空）
    - ask 工具：描述可从注册表取到；工具定义形状固定；原始结果语义正确；取消臂会解析停靠（不悬空）； 并发提问按序排队并解析
    - 编排面：需要审批的调用豁免按次超时（人在等你，不能超时）；block 与 cancel 的行为差异被钉住； 降级会清掉陈旧结果字符（不留上次的残留）；外部输出的错误路径经清洗；槽拒绝在聚合预算下仍 生效；咽喉点的封顶在清洗**之前**（否则清洗可能把内容放大）
    - 队列预览与提示：快照只取一次锁；队列 FIFO 有帽且可恢复；最小编辑提示携带「先读」的前置条件

### Rule: core-toolkit — 注册表与扩展仲裁

场景: 注册表语义 等 3 项见证
  测试:
    过滤: test_registry_insertion_order
    过滤: test_registry_get_migration_equivalence
    过滤: test_registry_late_registration_visible_through_shared_arc
    过滤: test_is_builtin_distinguishes_register_path_from_extension_tiers
    过滤: test_unregister_extension_face
    过滤: test_extension_tier_arbitration
    过滤: test_extension_would_land_mirrors_the_write_verdict
    过滤: test_result_inline_under_limit
    过滤: test_result_spilled_over_limit
    过滤: test_file_url_path_decode_roundtrip
    过滤: test_file_url_platform_portable
    过滤: test_ssh_endpoint_debug_masks_password
    过滤: test_with_skill_activations_double_attach_asserts
    过滤: test_case_variant_read_is_a_miss_on_unix
    过滤: test_case_variant_read_activates_on_windows   # #[cfg(windows)] 平台门控：Linux 上不编译，故不出现在 `cargo test --list`；unix 侧镜像由上一行之见证
    过滤: test_multiple_skills_activate_concurrently
    过滤: test_no_activation_records_nothing
    过滤: test_reread_is_not_a_repeat_event
    过滤: test_relative_and_dotdot_normalization_meet
    过滤: test_the_read_face_records_the_skill_name
    过滤: test_refresh_entries_preserves_activated_names
    过滤: test_slash_face_respects_user_invocable_opt_out
    过滤: test_unknown_slash_name_is_no_activation
  假设 注册表语义：注册顺序、迟注册、内建判定、扩展层级、以及卸载；结果与 URL：限内与超限结果、file URL、ssh 端点、以及技能激活；技能激活：各类激活情形
  当 注册表语义：处理；结果与 URL：处理；技能激活：处理
  那么 以下各条同时成立：
    - 注册表语义：插入顺序被保留；`get` 迁移等价；迟注册经共享 arc 可见；内建判定能区分注册路径与扩展 层级；卸载面可用；扩展按层级仲裁；「会不会落地」的判定与写判决一致（两处不能分歧）
    - 结果与 URL：限内结果内联、超限溢出；file URL 路径编解码往返且平台可移植；ssh 端点的 Debug 掩掉密码； 带技能激活时双层附加被断言
    - 技能激活：大小写变体在 unix 上不命中、在 windows 上激活（平台语义如实）；多个技能可同时激活；无 激活时不记录；重读不产生重复事件；相对路径与 `..` 归一后相遇；读面记录技能名；刷新条目 保留已激活的名字；斜杠面尊重 `user-invocable` 的退出；未知斜杠名不激活

### Rule: core-cache-diag — 缓存诊断

场景: 断裂归因 等 2 项见证
  测试:
    过滤: test_break_attributions_model_change
    过滤: test_latch_flip_attributed_latch_flipped
    过滤: test_detect_cache_break_allocates_no_steady_vec
    过滤: test_restore_cache_diagnostics_rebuilds_window
    过滤: test_restore_cache_diagnostics_keeps_window_tail
    过滤: test_restore_replays_fold_shape_after_rewarm
    过滤: test_ci_guard_wired_to_real_transcript
    过滤: test_empty_transcript_fails_guard
    过滤: test_budget_constants
    过滤: test_minimum_window_floor_rejects_degenerate_budget
    过滤: test_latch_rejects_empty_keys_at_table
    过滤: test_prune_orphaned_tool_calls
    过滤: test_prune_drops_stale_reasoning_replay
    过滤: test_prune_scan_starts_at_sent_boundary
    过滤: test_try_mutate_drops_stale_reasoning_replay
    过滤: test_timeout_store_recoverable_via_mutate
  假设 断裂归因：模型切换、latch 翻转、稳态、恢复后的窗口、以及 CI 守卫；上下文预算与剪枝：预算常量、退化预算、空键、孤儿工具调用、陈旧推理回放、以及超时后的存储
  当 断裂归因：处理；上下文预算与剪枝：处理
  那么 以下各条同时成立：
    - 断裂归因：断裂归因到模型切换；latch 翻转归因正确；稳态检测不分配 vec（热路径不能分配）；恢复重建 窗口并保留尾部；再预热后重放的折叠形状正确；CI 守卫接到真实 transcript；空 transcript 使 守卫失败（空转的守卫是假守卫）
    - 上下文预算与剪枝：预算常量固定；最小窗口拒绝退化预算；latch 在表处拒绝空键；孤儿工具调用被剪；陈旧的推理 回放被丢弃（它指向已被重写的历史）；剪枝扫描从已发送边界开始（不重扫已发送部分）；`try_mutate` 同样丢弃陈旧推理；超时后的存储仍可经 mutate 恢复

### Rule: core-misc — 其余面

场景: 标题生成 等 6 项见证
  测试:
    过滤: test_clean_title_strips_json_quotes_and_caps_words
    过滤: test_conversation_tail_keeps_the_tail_under_the_cap
    过滤: test_dimension_bomb_refuses_before_decode
    过滤: test_disconnected_writer_is_counted_not_silent
    过滤: test_flush_barrier_waits_for_room_instead_of_dropping
    过滤: test_flush_is_bounded_when_the_writer_never_drains
    过滤: test_lifecycle_batch_waits_for_room_instead_of_shedding
    过滤: test_render_task_row_shape
    过滤: test_task_store_sessions_dir_is_private
    过滤: test_agent_live_stream_still_emits_deltas_structural
    过滤: test_interrupt_salvage_respects_aggregate_budget_197
    过滤: test_web_tools_use_proxy
  假设 标题生成：一个带引号的标题与一段超长对话；图像与提示：一个维度炸弹图像；中继与流：断开的写者、满队列、以及永不排空的写者；任务存储：任务行渲染与会话目录；代理流与中断：agent 的实时流与一次中断抢救；web 工具代理：一个配置了代理的会话
  当 标题生成：处理；图像与提示：处理解码前置判定；中继与流：刷新；任务存储：处理；代理流与中断：处理；web 工具代理：调用 web 工具
  那么 以下各条同时成立：
    - 标题生成：标题剥掉 JSON 引号并限制词数；对话尾部在帽下保留尾部（取尾部不是全部）
    - 图像与提示：维度炸弹在解码之前被拒（提示工具列表的见证在 core-prompt-compose）
    - 中继与流：断开的写者被计数而非静默；屏障等空位而不是丢弃；写者永不排空时刷新有界；生命周期批次等 空位而不是丢弃（生命周期事件不能因拥塞而丢）
    - 任务存储：行形状固定；任务存储的会话目录是私有的（0600/0700）
    - 代理流与中断：实时流仍发出分片（结构守卫）；中断抢救遵守聚合预算
    - web 工具代理：请求经代理出去（走 proxy 单源）

### Rule: request-session-identity — 请求携带会话身份

场景: 主请求与一次性内部请求都携带会话 id
  测试:
    过滤: test_build_request_carries_session_id
    过滤: test_warm_up_request_carries_session_id
    过滤: test_title_request_carries_session_id
    过滤: test_summary_request_carries_session_id
    过滤: test_collapse_request_carries_session_id
    过滤: test_clone_request_preserves_session_id
    过滤: test_summary_request_reads_session_identity_after_construction
  层级: 单元
  假设 一个已绑定 session id 的会话，以及标题、压缩摘要、折叠摘要三条一次性请求路径；另一种情况是压缩器在会话 id 解析之前就已装配完成（CLI 装配顺序）
  当 构建 provider 请求
  那么 每条请求都携带同一个 session id（重试复制也不丢）；压缩器持有的是活句柄而不是快照，晚到的会话 id 仍进入摘要请求；没有会话身份时字段为 `None`，不发明 id

<!-- 来源: shadow-054 @ 文件提及展开 -->

### Rule: mention-content — 提及的文件正文读取（REQ-SHADOW-054-READ/BUDGET/IMAGE/DIRECTORY）

core 读一个提及的文件，**不得**自建第二套策略：`read` 工具对同一路径给出什么，这里就必须给出
什么。差异只有两条：非普通文件拒绝，目录列一层。

为什么不能各写一份：`read` 的边界是沙箱 + 权限 + 路径解析（`checked_path_in_bounds`），文本上限
与二进制判定（`MAX_TEXT_READ_BYTES`、UTF-8 失败即字节数事实），图片管线（扩展名 + magic bytes +
缩放 + 重编码到 3.75 MB）。任何一条在展开点重写一遍，就会出现「`read` 拒绝的路径被 `@` 读进来」
或「`@` 塞进一张未经缩放的 40 MB 图」——两者都是同一类越界。

非普通文件为什么单独拒绝：FIFO 的 `read_to_string` 会一直等到写端出现。提及是提交路径的一部分，
挂住它等于挂住整个 TUI。

目录为什么不拒绝（2026-11-08 修订，操作者质询）：`read` 对目录报错，是因为它承诺的是「返回正文」；
提及承诺的是「把这个路径带进对话」，而目录完全能做到——它的列举就是有界、有用的信息。更关键的是
`@src/` **正是补全菜单应用目录候选后写入输入框的形状**（`file_insert_text` 对目录返回 `@src/`，
无尾随空格以便继续下钻），提交点拒绝它等于把操作者刚做的动作驳回，且不给任何替代。所以目录折叠
一段一层列举块，列举走 `shadow_core::builtin::listing` —— 与补全菜单同一个函数，同一份噪声过滤与
排序，菜单里看得到什么，消息里就是什么。

场景: 文本文件按 read 语义读取并包裹（critical）
  标签: critical
  测试:
    过滤: test_mention_text_is_sanitized_and_wrapped
    过滤: test_mention_text_caps_at_single_result_budget
    过滤: test_mention_truncates_on_a_char_boundary
    过滤: test_mention_truncated_read_does_not_poison_the_dedup_ledger
    过滤: test_mention_full_read_registers_the_ledger
  层级: 单元
  假设 一个普通 UTF-8 文本文件；一个大于 50000 字符的文本文件；一个第 50000 字节落在多字节字符内部的文件
  当 读该提及
  那么 正文经 `sanitize_for_model_context` 处理（含 `<external-data>` 包裹）；超预算的只保留前缀并标注
    truncated 与原始字符数；截断点回退到字符边界而不是产生无效 UTF-8；截断的读取**不**登记为整窗读取
    （否则后续 `read` 会答「未变更」而写入门永拒该文件）

场景: 二进制与图片各有自己的形状（critical）
  标签: critical
  测试:
    过滤: test_mention_binary_reports_byte_count_only
    过滤: test_mention_image_returns_image_part
    过滤: test_mention_image_rejected_on_text_only_model
    过滤: test_mention_image_with_bad_magic_is_not_an_image
  层级: 单元
  假设 含 NUL 字节的 `.bin`；合法 PNG；同一 PNG 但会话不接受图片；扩展名是 `.png` 而字节不是图片
  当 读该提及
  那么 二进制只给字节数事实；图片给出图片 part 与元信息行；不接受图片时是类型化拒绝（不是 panic、
    也不把图片塞进文本）；magic 不符时拒绝

场景: 缺失路径与特殊文件被类型化拒绝（critical）
  标签: critical
  测试:
    过滤: test_mention_missing_path_is_rejected
    过滤: test_mention_special_file_is_refused_not_blocked
  层级: 单元
  假设 一个不存在的路径；一个命名的 FIFO
  当 读该提及
  那么 两者各自给出不同的类型化拒绝；FIFO 分支立即返回而不是等待写端（守卫在 `is_file()` 判定上）

场景: 目录并入一层列举而非被拒绝（critical）
  标签: critical
  测试:
    过滤: test_mention_directory_lists_one_level
    过滤: test_mention_directory_reports_omitted_entries
  层级: 单元
  假设 一个含普通文件、子目录、隐藏项与 `target/` 的目录；另一个条目数超过可见上限的目录
  当 读该提及
  那么 正常返回一层列举（噪声被滤掉、排序、目录带尾斜杠、不递归）；超限时 `omitted` 报出未列出
    的可见条目数——目录是提及的合法目标，不是拒绝

场景: 单文件预算先于聚合预算生效
  测试:
    过滤: test_mention_text_caps_at_single_result_budget
  层级: 单元
  假设 一个 55000 字符的文本文件，且调用方给出的剩余预算有富余
  当 读该提及
  那么 只保留 50000 字符（单条结果预算），块上标注 truncated 并报出原始字符数；聚合层
    「预算耗尽后跳过剩余文件并逐条点名」属 CLI 装配面，见 cli 契约的 `cli-mention-expansion`

### Rule: prompt-submission-entry — 提交入口携带展示文本与图片（REQ-SHADOW-054-EXPAND）

提交入口有三个面可能同时出现：模型文本（可能已展开）、操作者原文（TUI 渲染这一份）、图片 part。
今天它们分散在 `submit_prompt` / `submit_expanded_prompt` / `submit_prompt_with_images` 三个函数里，
于是「展开 + 图片同时发生」这种组合根本没有入口——任一展开都必须绕开图片那条路。

收敛成一个 `submit_prompt_parts(text, display_text, images, expanded)`：

- 空文本 + 空图片仍然拒绝（沿用 `InvalidInject`）；
- 图片非空且会话不接受图片时拒绝，且**不注入**任何东西（不能出现「图片被拒但这轮已经吃掉了
  一条半成品 user 消息」）；
- `expanded` 为真时武装 `user_prompt_expansion`；
- `display_text` 为空时事件退化成不带展示文本的普通形态（序列化省略该字段）。

三个旧函数变成本入口的薄委托，语义逐字不变（既有场景继续绿）。

场景: 四个面组合成一个事件（critical）
  标签: critical
  测试:
    过滤: test_submit_parts_carries_text_display_and_images
    过滤: test_submit_parts_arms_expansion_face
    过滤: test_submit_parts_rejects_image_on_text_only_model_without_injecting
    过滤: test_submit_parts_empty_degrades_to_plain_submit
  层级: 单元
  假设 一次带展开正文、操作者原文与一张图片的提交；一次只带展开正文的提交；一次在纯文本模型上带图片的提交；一次空提交
  当 走提交入口
  那么 消息 store 里是一条 parts 面 user 消息（文本 + 图片），事件的 text/display_text/images 三者齐备；
    只带展开正文时武装展开面；纯文本模型上的图片被拒且 store 里**没有**新增消息；空提交报 InvalidInject

<!-- 来源: REQ-SHADOW-056 自定义系统基线 prompt -->

### Rule: core-prompt-custom-baseline — 自定义基线 prompt 与占位符规范化

基线是操作者资产，但组合器的占位符纪律不能因此放松：内置资产仍按严格口径拒绝，
自定义基线走一条「先规范化、再组合」的路径——启动时告警把缺陷说清楚，运行期保证
任何情况下都不把字面标记发给模型、也不发出没有工具清单的提示。

规范化的三条不变量：

1. **工具清单永远在场。** 缺 `{{TOOLS}}` 的基线会被追加工具段，而不是原样发送——
   看不到工具表的 agent 只会凭猜测调用工具。
2. **标记不留字面残留。** 重复的能力标记、夹在散文里的整行标记、未知的 `{{...}}` 形态
   都会被剥掉并告警，绝不作为文本抵达模型。
3. **内置资产零改动。** 规范化只作用于自定义来源；`Bundled` / `BundledMinimal` 的
   组合字节逐字节不变，既有资产/副本相等守卫与 wire 守卫继续把守。

模板资产 `specs/assets/shadow-prompt-baseline-template.md` 与 `prompt/assets/baseline-template.md`
是同一份字节，由结构守卫把守，`shadow config --init-prompt` 写出的正是这份字节。

场景: 缺 {{TOOLS}} 告警并补工具段 等 5 项见证
  标签: critical
  测试:
    过滤: test_custom_baseline_missing_tools_marker_warns_and_appends
    过滤: test_custom_baseline_duplicate_marker_stripped_with_warning
    过滤: test_custom_baseline_bullet_marker_in_prose_stripped_with_warning
    过滤: test_custom_baseline_unknown_placeholder_stripped_with_warning
    过滤: test_custom_baseline_clean_text_yields_no_warnings
    过滤: test_bundled_baseline_never_normalized
  层级: 单元
  假设 缺 {{TOOLS}} 的基线；含两份 {{DELEGATION_CLAUSE}} 的基线；把 {{TASK_TOOLS_BULLET}} 写在一行散文中间的基线；含 {{TOOL}} 笔误的基线；一份占位符齐全的基线；内置基线与自定义基线的对照
  当 自定义基线规范化
  那么 以下各条同时成立：
    - 缺 {{TOOLS}}：返回一条点名 `{{TOOLS}}` 的告警，规范化结果含工具段标记，组合后输出含完整工具清单
    - 标记重复：返回一条点名该标记的告警，结果只保留第一份，第二份消失（不得作为字面文本抵达模型）
    - 整行标记夹在散文中：返回一条点名该行的告警，只剥标记本身而保留同行其余文字
    - 未知占位符：返回一条点名该形态的告警，规范化结果不含该字面
    - 占位符齐全：零告警，文本逐字节不变
    - 内置基线：规范化是恒等变换（内置资产按严格口径由组合器自己拒绝，绝不被静默修补）

场景: 模板资产与编译副本一致
  测试:
    过滤: test_baseline_template_asset_matches_compiled_copy
    过滤: test_baseline_template_carries_every_placeholder
  层级: 守卫
  假设 仓库里的模板资产与 crate 内编译副本
  当 逐字节比对并扫描占位符
  那么 两者字节相等；模板含 `{{TOOLS}}`、`{{DELEGATION_CLAUSE}}`、`{{TASK_TOOLS_BULLET}}`
    三种标记各恰好一次

场景: 自定义基线在重建路径上不漂移
  测试:
    过滤: test_custom_baseline_survives_prompt_rebuild
  层级: 集成
  假设 一次带自定义基线的会话，随后触发一次工具集变化重建
  当 重建组合
  那么 重建结果仍以同一份自定义基线开头（不得回落到内置基线），工具清单按当时的注册表展开
