spec: task
name: "shadow-026-subagents"
inherits: project
tags: [m3, subagent, task, done]
depends: [shadow-018-agents, shadow-006-tool-system]
estimate: 5d
satisfies: [REQ-SHADOW-015]
---
## 意图

实现子代理：`Task` 工具按名 spawn，独立上下文、受限权限、可指定 agent 定义；
结果以 tool 角色 tool_result 注入主线并受双预算帽。并行扇出不进 v1。
（[2026-09-25 评审修订] 原「嵌套子代理」措辞归真：深度上限默认 1、孙代理默认不可达，
机制与 `[agents] max_depth` 键保留可复活——见 187 depth-guard；原「user 角色消息注入
cap 1000 tokens」归真为 tool 角色 tool_result + 报告 8000/载荷 1000 双预算，见已定决策。）

## 已定决策

- `Task` 工具按名 spawn 子代理，过滤 `mcpServers`
- 子代理独立上下文、受限权限、可指定 agent 定义
- [2026-09-27 评审修订 TS-10] 子注册表复制携带扩展层来源 is_builtin 归真：逐名复制按父
  注册表层标分流——名在扩展层的工具经 `register_extension_replacing`
  （层随名携带），内建仍走 `register`；子注册表 `is_builtin` 语义两面为
  真，206 提醒边界不再可能为「扩展来源占名的任务工具」在子代理误触发
  （原内建通道复制使子注册表一切工具读起来都是内建；可达性原仅 Minimal
  剖面 + 自定义 embedder 装配形态，属 pub 面正确性收口非常规路径缺陷）
- 结果注入主线：`Task` 工具经 `ToolOutput::ok(result)` 返回，由回合编排塑成 **tool 角色
  tool_result**（带 call_id，wire 合法性要求与 assistant_tool_calls 配对）；预算为
  **报告 8000 / 载荷 1000 双预算**（097/105/113/208/215 同源修订）。
  （[2026-09-25 评审修订 AG-6] 原措辞「以 user 角色消息注入主线并 cap 1000 tokens
  （含 100 预留）」与实现分叉：唯一 user 载体 `result_message` 是仅测试调用的死公共 API，
  随本修订退役删除；tool 角色与 CC/codex 现行形态一致）
- 生命周期事件：`subagent_start` / `subagent_stop`
- 并行扇出不进 v1（`fanout` 排除）
- [2026-09-26 评审修订 PR-5/D4] 内建 general-purpose spec 携带一句描述：
  构造点单源 helper 供给（原 `SubagentSpec::new` 空描述直插清单），清单整行
  `- general-purpose: General-purpose delegate for research, file search,
  and multi-step subtasks.`——委派菜单语义归真，模型不再只见裸名
- [2026-09-26 评审修订 PR-6/D5β] 子代理组合失败臂两态化：`compose_child_prefix`
  遇空子注册表（如 `tools:` 列了不存在的工具名、disallow 覆盖全部内建）先出
  诊断（stderr/事件可观测，`unwrap_or` 静默降级退役）；identity
  （`spec.system_prompt`）也为空时以类型化 `SubagentError` 硬失败 spawn——
  无系统提示词且无工具的子代理（158 禁绝形态）禁绝空转；identity 非空的
  纯推理形态（零工具+自定义提示词）放行。
  [2026-09-26 复审修订] 硬失败臂走 `FailedWithRecords` 携带终末
  stop(ok:false) 记录集——子身份在组合前已铸造，无记录即从会话树消失
  （队列过期臂 188-F3 契约同源共用 `failure_stop_records`）
- [2026-09-26 评审修订 PR-3/D3] 子代理前缀日期同源（`clock.now()` 退役）：
  改用父会话装配快照的本地日历日，与 158「提示词尾行
  与 wire 前缀两日期源分离」定案一致。
  [2026-09-26 复审修订] 同源**结构化**：生产装配单点
  （`wire_runtime_capabilities_tuned`）把父 `AgentLoop` 的日期槽经
  `install_session_date_slot` 装进 runtime——父子读同一
  `RwLock<Option<NaiveDate>>`，一次时钟读喂两面；原「runtime 构造时各自
  冻结」仍可能跨午夜分歧（`with_session_date` 生产零调用即其证），
  共享槽使「子日期=父日期」由装配结构保证而非约定
- [2026-09-27 评审修订 S-9；同日复审 F-3 收紧清单门] 子代理前缀渲染可派发代理清单：
  `compose_child_prefix` 在**该子注册表实际保留 task 工具**时把运行时已注册 spec
  经同一 `agents_listing_layer` 单源渲染进 agents 层——task 工具描述与 schema 指向的
  available_agents listing 在任何可达配置下都真实存在（原 agents 层恒空串，
  绑定措辞指向子提示词中不存在的清单，模型只能猜名或退回默认 spec；D9 后
  默认 `max_depth=1` 子代理结构性无 task 工具，缺陷仅 `max_depth>=2` 配置可达）。
  [F-3 修订] 清单门从只看深度闸（`child_may_spawn`）改为读注册表本身
  （`child_registry.get(TASK_TOOL_NAME)`）——`child_registry_at_depth` 的每道过滤
  （深度闸、spec allow/deny、main-agent-only）都已在该表生效，任何剔除了 task 的臂
  （深度越顶、spec `tools:` 白名单不含 task、`disallowedTools` 点名 task）清单随工具
  一并缺席；原深度-only 门在「max_depth>=2 + 受限 spec」下渲染出指向不存在工具的
  引导段，正是 S-9 缺陷的镜像。守卫测试夹具携真 task 工具，钉「保留⇔清单」双向
  （`test_child_prefix_lists_dispatchable_agents`；
  `agents_listing_layer` 对空集返回空串，组合器整段省略语义不变）
- [2026-09-27 用户定夺·CC 对齐] 子代理继承项目指令（渲染进 `project_context` 层）：
  项目指令（023/159 AGENTS.md/CLAUDE.md 链的**装配时冻结快照**）经生产装配单点
  注入 runtime，由 `compose_child_prefix` 渲染——原恒空串使 023/159
  治理下的会话其子代理看不到项目指令。CC 取证（参考克隆
  `AgentTool/runAgent.ts`）：子代理 userContext 默认含 claudeMd，仅内建只读
  Explore/Plan 带 `omitClaudeMd` opt-out；shadow 子代理是会 edit/write 的
  行动代理（对应 CC 自定义代理=继承），「只读代理不执行规则」的剥离理由
  不成立。继承面=装配时冻结串（会话中途盘上变化不回灌，158 快照纪律同
  约束）；未注入的直构 runtime（headless 测试形态）该段缺席，行为不变
- [2026-09-27 评审备案 Obs3] 嵌入方权限门不对称定案备案（`RestrictedGate` fail-closed）：
  子代理内 `RestrictedGate` 在父 gate 缺席时一律 Deny，而外层工具面在
  `ctx.permission` 为 None 时直接放行（无 gate 即无检查面）——SDK 嵌入方若
  不自带 `with_permission`，子代理比父更严。此为有意的收紧不放松，备案免复评

## 边界

### 允许修改
- crates/shadow-core/src/subagent/**

### 禁止做
- 不把子代理结果无上限注入主线
- 不实现 v1 并行子代理扇出
- 不绕过子代理权限边界执行危险操作

## 完成条件

### Rule: spawn — 生成

场景: 子上下文共享附加目录槽（2026-10-05 批2修订，232 同批）
  测试:
    过滤: test_child_context_sees_additional_dirs
    层级: 单元
  假设 父上下文含附加目录集
  当 `child_context_for` 构建子上下文
  那么 `additional_dirs`/`additional_context` 双槽以 Arc 共享父现值
    （与 sandbox 门同款继承；断言对象=经 `child_context_for` 构建的
    子上下文本身，第三方复审 SB-7——四处同源一并清）

场景: Task 按名 spawn（critical）
  标签: critical
  测试:
    过滤: test_task_spawns_by_name
    层级: 集成
  假设 已注册的 agent 定义
  当 `Task` 工具按名 spawn
  那么 子代理以该定义启动且事件流含 `subagent_start`

场景: 结果 cap 双预算
  测试:
    过滤: test_result_capped_1000
    层级: 单元
  假设 子代理返回超长结果
  当 结果注入主线
  那么 以 tool 角色 tool_result 呈现且载荷 token 数不超过 `1000`（报告另受 8000 帽，
    [2026-09-25 评审修订] 原「user 角色消息」断言随 AG-6 归真）

### Rule: subagent-lifecycle — 生命周期

场景: subagent_stop 事件
  测试:
    过滤: test_subagent_stop_event
    层级: 单元
  假设 子代理完成
  当 回主线
  那么 事件流含 `subagent_stop` 且结果注入

场景: 子代理错误处理
  测试:
    过滤: test_subagent_error_handled
    层级: 单元
  假设 子代理执行失败
  当 回主线
  那么 错误进入事件流且主循环不崩溃

场景: 受限权限执行被阻断
  测试:
    过滤: test_restricted_permission_blocks
    层级: 单元
  假设 子代理尝试危险操作
  当 权限管线处理
  那么 操作被阻断（嵌入方权限门不对称评审备案 Obs3：`RestrictedGate` 一律 Deny）

场景: 并行扇出不实现
  测试:
    过滤: test_no_parallel_fanout
    层级: 单元
  假设 v1 主循环
  当 检查子代理调度
  那么 不存在 `fanout` 并行扇出路径

场景: 内建 general-purpose 携带描述（2026-09-26 新增）
  测试:
    过滤: test_builtin_spec_carries_description
    层级: 单元
  当 取内建默认 spec 渲染 agents 清单
  那么 description 非空且清单整行为
  `- general-purpose: General-purpose delegate for research, file search,
  and multi-step subtasks.`（无尾随分隔符残留）

场景: identity 与工具全空 spawn 硬失败（2026-09-26 新增，同日复审补记录）
  测试:
    过滤: test_child_spawn_fails_when_identity_and_tools_empty
    层级: 单元
  假设 spec 无自定义 system_prompt 且其工具过滤后子注册表为空
  当 `compose_child_prefix` 组合降级路径遇到空前缀并发起 spawn
  那么 以类型化 `SubagentError::FailedWithRecords` 失败且携带恰一条终末
  stop(ok:false) 记录（无系统提示词无工具的 158 禁绝形态不再静默空转，
  会话树不吞被拒 spawn 的生命周期事实）

场景: 空注册表纯推理形态放行且诊断可观测（2026-09-26 新增）
  测试:
    过滤: test_child_empty_registry_diagnostic_not_silent
    层级: 单元
  假设 spec 带自定义 system_prompt 且子注册表为空
  当 发起 spawn
  那么 spawn 照常派生（identity 非空的纯推理形态）且诊断输出点名空注册表
  （静默降级形态禁绝）

场景: 子代理前缀日期随父会话快照（2026-09-26 新增）
  测试:
    过滤: test_child_prefix_date_follows_parent_snapshot
    层级: 单元
  当 组合子代理前缀时日期取冻结的会话日期槽（本地日历日）而非 `clock.now()`
  那么 前缀日期行等于槽携带的本地日历日（子代理前缀日期同源，第三日期源退役）

场景: 子代理消费装配安装的父日期槽（2026-09-26 复审新增）
  测试:
    过滤: test_child_prefix_shares_parent_date_slot
    层级: 单元
  当 经 `install_session_date_slot` 装入预填已知日期的槽后组合前缀
  那么 前缀日期行等于槽内冻结值（runtime 消费装配安装的父槽而非自身
  构造时刻的时钟读——跨午夜装配序不再产生父子日期分歧）

场景: 子注册表复制携带扩展层来源（2026-09-27 评审新增 TS-10）
  测试:
    过滤: test_child_registry_carries_extension_tier
    层级: 单元
  假设 父注册表存在一个扩展层来源工具且 spec 的 `allowed_tools` 包含其名
  当 构建子代理注册表
  那么 该工具在子注册表 `is_builtin` 为假（层随名携带），内建工具仍为真
    （206 提醒边界不在子代理误触发）

场景: 子代理前缀携带可派发代理清单（2026-09-27 评审新增 S-9）
  测试:
    过滤: test_child_prefix_lists_dispatchable_agents
    层级: 单元
  假设 max_depth>=2 且子注册表携真 task 工具（深度 1 可再 spawn）
  当 组合该子代理前缀
  那么 前缀含 available_agents 清单段（与父面同一 agents_listing_layer 单源，
    同名同描述）；注册表剔除 task 的各臂（深度越顶、默认 max_depth=1、
    [2026-09-27 复审 F-3] spec 白名单不含 task）前缀均无该段

场景: 子代理继承项目指令渲染进子前缀（2026-09-27 用户定夺新增）
  测试:
    过滤: test_child_prefix_carries_project_context
    层级: 单元
  假设 宿主把项目指令冻结快照写入共享槽（[2026-09-27 复审 F-2] 生产装配单点的
    真实冻结由 023 场景 `test_assembly_freezes_project_context_for_children`
    钉定；本场景钉渲染面）
  当 组合子代理前缀
  那么 前缀 project_context 层携带同源冻结串；未注入的直构 runtime 该段缺席；
    memory/skills 层保持缺席（[2026-09-27 复审 F-11] 组合公式「其余层保持空」钉定）

## 排除范围

- agent 定义解析（合约 018）
- 跨会话记忆自动写入（合约 025 依赖本合约）
