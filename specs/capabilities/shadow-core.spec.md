spec: capability
name: "shadow-core"
tags: [capability]
satisfies: [REQ-SHADOW-001, REQ-SHADOW-002-CORE, REQ-SHADOW-006, REQ-SHADOW-008, REQ-SHADOW-015-RUN, REQ-SHADOW-019, REQ-SHADOW-033-INJECT, REQ-SHADOW-034, REQ-SHADOW-036-CORE, REQ-SHADOW-038-CORE, REQ-SHADOW-039-CORE, REQ-SHADOW-041-CORE, REQ-SHADOW-042-CORE, REQ-SHADOW-044-CORE]
---

## 意图

agent 主循环/工具编排/缓存/subagent/compaction的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-002-core-loop -->
### Rule: agent-loop — 主循环

场景: 读改验证闭环（critical）
  标签: critical
  测试:
    过滤: test_full_loop_read_edit_verify
    层级: 单元
  假设 mock provider 与 fixture 转录返回 read → edit → 验证工具调用序列
  当 主循环处理该请求
  那么 会话事件流包含 `turn_started`、`tool_call`、`tool_result`、`text_delta` 事件且顺序正确

场景: 事件流确定性回放
  测试:
    过滤: test_deterministic_replay
    层级: 单元
  假设 同一 fixture 转录输入 core 两次
  当 执行两轮完整会话
  那么 两次产生的事件流逐字节相同

场景: 注入新消息
  测试:
    过滤: test_inject_user_message
    层级: 单元
  假设 会话处于等待状态
  当 控制面发出 `inject` 一条用户消息
  那么 下一轮处理包含该消息

场景: 无外部 agent 运行时依赖
  测试:
    过滤: test_no_external_harness_dependency
    层级: 单元
  假设 shadow-core 的依赖清单
  当 检索外部 agent harness 依赖
  那么 不存在外部 harness 依赖

<!-- 来源: shadow-002-core-loop -->
### Rule: failure-handling — 错误处理

场景: provider 错误不崩溃
  测试:
    过滤: test_provider_error_emits_event
    层级: 单元
  假设 mock provider 与 fixture 转录返回 5xx 状态
  当 主循环处理
  那么 会话不崩溃且错误进入事件流

场景: cancel 超时中止
  测试:
    过滤: test_cancel_timeout_aborts_turn
    层级: 单元
  假设 一个超过超时阈值的回合
  当 控制面发出 `cancel` 或超时触发
  那么 回合中止且事件流包含中断标记

场景: 连接挂起时 cancel 即断（2026-10-14 修订：connect await 入 cancel 竞速）
  测试:
    过滤: test_cancel_interrupts_provider_connect
    层级: 单元
  假设 provider 连接相位无限挂起（不可达端点形状）
  当 回合已进入连接 await 且控制面发出 `cancel`
  那么 回合在秒级内以 Cancelled 终止，而非等连接自身报错

场景: 无效注入被拒绝
  测试:
    过滤: test_invalid_inject_rejected
    层级: 单元
  假设 会话收到格式非法的 `inject` 载荷
  当 控制面处理
  那么 返回错误且不进入主循环

<!-- 来源: shadow-005-cache-discipline -->
### Rule: prefix-stability — 前缀稳定

场景: 跨轮前缀字节一致（critical）
  标签: critical
  测试:
    过滤: test_wire_requests_prefix_bytes_stable_across_turns
    层级: 单元
  假设 一个活动会话与 mock provider 及 fixture 转录
  当 连续三轮请求（ScriptedProvider 逐轮捕获真实请求）
  那么 每轮请求的 `messages[0]`（system）与 `tools` 段逐字节一致
    （[005 修订 2026-09-26 CTX-3] 改绑真实请求面：原绑定 `ContextManager::wire_prefix`
    生产零调用且字节语义与真实请求不同构（无分隔符拼接、current_date 不进 wire），该函数
    降级为 introspection helper，005 不再以其为证据面）

场景: 系统提示会话内冻结
  测试:
    过滤: test_system_prompt_frozen_in_session
    层级: 单元
  假设 工具集未变化
  当 跨多轮发起请求
  那么 `system_prompt` 字节不变且 `currentDate` 不漂移

场景: 工具集变更触发前缀重建
  测试:
    过滤: test_toolset_change_rebuilds_request_schema
    层级: 单元
  假设 工具集发生变更
  当 `toolset_changed_rebuild` 后发起下一轮请求（捕获真实请求）
  那么 请求 `tools` 段与系统提示按新工具集重建，`schema_bytes()` 与指纹 `tool_schema`
    节随之变化且变更归因可诊断
    （[005 修订 2026-09-26 CTX-3] 同 critical 场景改绑真实请求面）

场景: 门闩锁定可变旗标
  测试:
    过滤: test_latch_locks_flags
    层级: 单元
  假设 会话内一个功能开关首次确定为开启
  当 会话内试图翻转 `latch`
  那么 请求字节保持不变，直至门闩表重置（/clear 触发；/compact 保留不清——190 决策）

<!-- 来源: shadow-005-cache-discipline -->
### Rule: budget-and-immutability — 预算与不可变

场景: 工具 schema 序列化缓存
  测试:
    过滤: test_tool_schema_serialized_once
    层级: 单元
  假设 同一工具集
  当 跨轮序列化工具 schema
  那么 schema 字节不变且 `JSON` key 顺序固定

场景: 消息不可变（禁止改动）
  测试:
    过滤: test_assistant_message_immutable
    层级: 单元
  假设 一条已发送的 assistant 消息
  当 尝试改动其存储内容
  那么 禁止生效且存储字节不变

场景: 部分回填孤儿修剪保持 wire 合法
  测试:
    过滤: test_prune_partial_backfill_keeps_wellformed
    层级: 单元
  假设 unsent 公告 assistant(calls=a,b) 其后仅 tool(a) 已回填（hook 拒绝已落、
    批量被整轮超时丢掉），公告有正文与无正文两形态；另 tool(a) 重复落地两份的
    重复结果形态
  当 `prune_orphaned_tool_calls`
  那么 公告 `tool_calls` 改写为已回填子集 [a]（有正文保正文），不存在任何失去
    assistant `tool_calls` 承载的 `tool` 消息；重复结果形态同样改写为 [a]
    （已回填 id 按 DISTINCT 计数，重复 tool(a) 不得掩盖悬空的 b）
  并且 输出满足配对不变量：任何 `tool_calls` 非空的 assistant 消息，其后紧邻
    `tool` 消息段覆盖其全部 call_id（064 同款类级不变量）
    （[005 修订 2026-09-26 CTX-1] 原实现对部分回填形态只删/清公告、留下失配 `tool`
    消息（wire 非法且 store 不自愈）；仅 backfilled == 0 才维持删消息/清 calls；
    unsent-only 语义不变。
    [005 修订 2026-09-26 复审随车 F5/F4] 配对不变量承诺限定在执行段产出的连续
    `tool` 段形状——被非 tool 消息隔开的结果不在此修复域（生产推送路径不产出该
    形状）；prune 扫描仅克隆 id，完整 `ToolCall` 载荷（含 arguments）只在部分
    回填改写臂取，消每回合 O(store × payload) 克隆抖动）

场景: 上下文超过阈值压缩无异常
  测试:
    过滤: test_context_over_threshold_compacts
    层级: 单元
  假设 上下文接近 `autocompactThreshold`
  当 继续处理请求
  那么 触发压缩事件且无异常中断

<!-- 来源: shadow-006-tool-system -->
### Rule: tool-registry — 注册与 schema

场景: 内建工具集注册（critical）
  标签: critical
  测试:
    过滤: test_builtin_tools_registered_in_order
    层级: 单元
  假设 一个新建的 ToolRegistry
  当 完成默认激活集注册
  那么 注册顺序为 15 位固定插入序（`read` 至 `TaskList` 前缀含 `ssh` + 尾部 `AskUserQuestion`，web 两件按 156 条件追加其后）

场景: 注册顺序跨轮稳定
  测试:
    过滤: test_registration_order_stable
    层级: 单元
  假设 同一会话连续两轮
  当 序列化工具表
  那么 字节逐一相同（内建 → 扩展 → MCP）

场景: 读改验证闭环
  测试:
    过滤: test_read_edit_verify_loop
    层级: 集成
  假设 模型依次请求 `read` → `edit` → `bash` 验证
  当 工具系统执行三步
  那么 每步 `tool_result` 正确回填且闭环完成

<!-- 来源: shadow-006-tool-system -->
### Rule: task-description-param — task 工具 description 必填参数面（REQ-SHADOW-038-CORE）

场景: schema 声明 description 必填
  测试:
    过滤: test_task_tool_schema_requires_description
    层级: 单元
  假设 task 工具的 ToolDefinition
  当 读取 input_schema
  那么 properties 含 description 字符串属性且 required 含 description 与 prompt

场景: schema 声明 agent 可选
  测试:
    过滤: test_task_tool_schema_declares_agent
    层级: 单元
  假设 task 工具的 ToolDefinition
  当 读取 input_schema
  那么 properties 含 agent 字符串属性且 agent 不在 required

场景: 缺失 description 运行时硬错
  测试:
    过滤: test_task_tool_missing_description_rejected
    层级: 单元
  假设 一次只携带 prompt 的 task 调用
  当 工具执行
  那么 返回工具错误且错误面指明 description 缺失

场景: JSON-in-prompt 信封保持兼容
  测试:
    过滤: test_task_tool_envelope_still_dispatches
    层级: 单元
  假设 一次 prompt 为 JSON 对象（agent+prompt 信封）且携带 description 的调用
  当 工具执行
  那么 按 agent 名派发且 description 不影响派发语义

<!-- 来源: shadow-006-tool-system -->
### Rule: tool-orchestration — 编排

场景: 并行准入门控
  测试:
    过滤: test_concurrency_admission_gate
    层级: 单元
  假设 模型请求并行调用一个 `isConcurrencySafe` 只读工具与一个写工具
  当 `orchestrator` 层执行
  那么 只读工具并行、写工具串行

场景: 保序回填
  测试:
    过滤: test_ordered_result_backfill
    层级: 单元
  假设 并行发出 3 个工具调用
  当 结果就绪
  那么 按 `original_order` 回填，而非完成顺序

场景: 写工具串行
  测试:
    过滤: test_write_tools_serialized
    层级: 单元
  假设 两个写工具并发触发
  当 经串行队列执行
  那么 任一时刻仅一个写工具在运行

<!-- 来源: shadow-006-tool-system -->
### Rule: tool-limits — 预算与中断

场景: 单结果超限落盘
  测试:
    过滤: test_single_result_over_limit
    层级: 单元
  假设 一个输出 60K 字符的工具
  当 处理其结果
  那么 内容落盘到临时目录且回填路径预览

场景: 聚合超限降级
  测试:
    过滤: test_aggregate_over_limit
    层级: 单元
  假设 一轮内多个工具结果合计超 200K 字符
  当 聚合
  那么 触发降级且不越过绝对上限

场景: 取消超时中止
  测试:
    过滤: test_interrupt_timeout_aborts
    层级: 单元
  假设 一个超过超时阈值的工具调用且 `interruptBehavior` 为 `cancel`
  当 超时触发
  那么 调用中止且错误回填事件流

场景: Block 行为不施加每调用超时
  测试:
    过滤: test_block_vs_cancel_behavior_difference
    层级: 单元
  假设 同一超时阈值下 `interruptBehavior` 为 `block` 与 `cancel` 的两个调用都在执行
  当 阈值已过
  那么 `cancel` 臂被中止回填错误，`block` 臂继续执行直到自身完成
    （067 定案：Block 直接 await，两臂行为差异即本场景断言面）

场景: 扩展通道按层仲裁非注册序
  测试:
    过滤: test_extension_channel_arbitrates_by_tier
    层级: 单元
  假设 通用扩展入口 `register_extension` 以 `LuaGlobal` 层注册占名，
    另一 `LuaProject` 层同名工具随后经同一条通道注册（反向序亦然）
  当 层仲裁裁决
  那么 高层替换低层且被报告（仲裁结果 `Replaced` 携带被替层标签）、
    低层撞名被拒并点名在位层——赢家与注册顺序无关（通道即仲裁单源，
    164 第四修订；[2026-09-27 复审修订 V-3] 报告面精确化：替换经
    `Replaced` 载荷与 MCP 接线警告/具名诊断上报，不再静默）

场景: original_order 越界与重复具名拒绝
  测试:
    过滤: test_execute_invalid_original_order_named_error
    层级: 单元
  假设 批内一个调用 `original_order` 越界（≥ 调用数）、另一批两调用共用同一槽位
  当 `execute` 组装返回向量
  那么 每个调用恰有一条具名错误 outcome（不 panic、不静默丢调用），
    `assistant_tool_calls` 与 `tool_result` 保持逐调用配对（044）

场景: hook 拒绝不毒化批内后继调用（2026-09-27 复审新增 V-1）
  测试:
    过滤: test_pre_tool_use_hook_deny_keeps_surviving_batch
    层级: 单元
  假设 同批两个调用且 PreToolUse hook 只拒绝前一个
  当 幸存调用提交编排层
  那么 幸存调用重编号 0..n 照常执行，不被槽位守卫误拒为无效槽位

场景: 中断救援回填受聚合预算
  测试:
    过滤: test_interrupt_salvage_respects_aggregate_budget
    层级: 单元
  假设 一批各返回近单结果帽内容的调用在收束前被中断（witness 持有降级前的真实结果）
  当 救援回填组装注入向量
  那么 注入总量不越过聚合帽：头部已完成调用保持真实结果、超帽尾部降级、
    未起跑调用保持「interrupted by user」标签（不计帽、不降级，V-2 修订；
    006 绝对上限禁止条对救援面同等生效，197 修订注同车）

场景: 执行超时常量单源无字面量漂移
  测试:
    过滤: test_guard_exec_timeout_single_sourced
    层级: 单元
  假设 全 workspace 生产源码（非测试代码）中 `DEFAULT_EXEC_TIMEOUT` 与 `MAX_EXEC_TIMEOUT` 单源
  当 结构守卫扫描 `from_secs(120)` 与 `from_secs(600)` 超时字面量
  那么 零命中——任何字面量回归（第二个真源）守卫即红

场景: 外层预算参数键声明于工具定义
  测试:
    过滤: test_guard_outer_timeout_key_declared_not_name_matched
    层级: 单元
  假设 bash 工具定义声明了 `outer_timeout_arg` 外层预算参数键
  当 结构守卫扫描工具名字符串特判（`.name` 与 `eq(` 同行组合）
  那么 零命中且该声明值为 bash 的 timeout 毫秒参数键——外层预算键只从定义声明读取

场景: 未知工具调用被拒绝
  测试:
    过滤: test_unknown_tool_rejected
    层级: 单元
  假设 模型请求一个未注册的工具名
  当 `router` 路由
  那么 返回错误且不执行任何处理器

<!-- 来源: shadow-006-tool-system -->
### Rule: tool-file-faces — 文件工具行尾/行范围/排序/边界语义（2026-09-27 评审修订）

场景: apply_patch 行级保真不抹平整文件行尾
  测试:
    过滤: test_apply_line_patch_preserves_crlf_line_endings
    层级: 单元
  假设 CRLF 文件含未触及行（含 CRLF/LF 混合行尾形态）
  当 apply_patch 只改写其中一行
  那么 未触及行的原行终止符逐字节保留（混合行尾亦不被归一）、
    patch 新增行沿用相邻行行尾

场景: read 行范围窗口
  测试:
    过滤: test_read_line_range_window
    层级: 单元
  假设 文件含多行文本
  当 以 `offset` 与 `limit` 请求行范围
  那么 返回该行窗口的原始内容（1 起始行号、有界内存流式切片）、
    全量读取路径行为不变

场景: read 超帽文本 preflight 拒绝
  测试:
    过滤: test_read_oversize_text_preflight_rejected
    层级: 单元
  假设 文本文件体积超过与图片面同族的 preflight 体积帽
  当 read 全量请求该文件
  那么 元数据层先拒（不整读进内存）且报错提示可用行范围分段读取

场景: read 字符设备显式拒绝
  测试:
    过滤: test_read_char_device_rejected
    层级: 单元
  假设 目标路径是字符设备（/dev/zero 形态）
  当 read 该路径
  那么 显式报错拒绝（不进专用读线程——线程泄漏与无界内存形态禁绝）；
    FIFO 可取消读取路径行为不变

场景: ls 输出字典序排序
  测试:
    过滤: test_ls_sorted_lexicographic
    层级: 单元
  假设 目录含多个以非字典序创建的条目
  当 ls 该目录
  那么 输出按文件名字典序排列（与 read_dir 交付序无关）

场景: 文件工具符号链接目标复检
  测试:
    过滤: test_file_tool_symlink_target_sandbox_rechecked
    层级: 单元
  假设 沙箱内符号链接指向沙箱外文件
  当 read 该符号链接（沙箱 gate 仅批准沙箱内前缀）
  那么 `canonicalize` 后的解析目标被 `SandboxGate::check_path` 复检拒绝
    （与 grep/glob 根路径边界语义一致）；
    write 对沙箱内不存在的新建目标行为不变（父目录 canonicalize 复检通过）

场景: 状态工具 Ask 放行入约
  测试:
    过滤: test_state_tools_ask_verdict_proceeds
    层级: 单元
  假设 权限策略对 edit/write/apply_patch/todo 目标判定为 Ask
  当 状态类文件工具执行
  那么 调用放行不 park（deny-only 面合约立场）；bash 同判定仍 park 到审批门

场景: 悬空 symlink 目标边界追链
  测试:
    过滤: test_write_dangling_symlink_target_boundary
    层级: 单元
  假设 沙箱内存在目标在沙箱外的悬空符号链接（目标文件不存在）
  当 write 该链接路径
  那么 追链后的真实目标被 `SandboxGate::check_path` 拒绝且界外不落盘；
    指向沙箱内的悬空链接照常写穿（追链判定目标父目录在界内，create
    跟随链接落在界内目标）

场景: 边界复检不迁移词法拼写
  测试:
    过滤: test_file_tools_keep_lexical_path_for_rules_and_hooks
    层级: 单元
  假设 沙箱内目录符号链接 `weblink -> inner`，deny 规则按词法拼写
    `edit <cwd>/weblink/f.txt` 书写，LSP edit-sync 钩子已装
  当 edit 以 `weblink/f.txt` 拼写调用（无 deny 时放行）
  那么 词法 deny 规则命中（canonical 拼写失配＝绕过，禁绝）；
    放行臂上钩子收到的路径与模型书写拼写逐字一致

场景: read 行范围窗口字节预算
  测试:
    过滤: test_read_line_window_byte_budget
    层级: 单元
  假设 磁盘流式窗口读取带字节预算（生产面=体积帽同族常量）
  当 offset 单参（读到 EOF）或单行未终止内容超预算
  那么 超预算显式报错（提示收窄 `offset`/`limit`），不整读进内存；
    预算内的窗口内容不变，预算恰好在 EOF 落地不算超支

场景: read 图片分支窗口参数拒绝
  测试:
    过滤: test_read_image_rejects_line_window_args
    层级: 单元
  假设 目标路径按扩展名路由进图片分支且请求携带 `offset`/`limit`
  当 read 该图片文件
  那么 显式 `InvalidArguments` 拒绝（窗口参数不适用于图片），静默丢弃禁绝

<!-- 来源: shadow-020-cache-diagnostics -->
### Rule: hit-rate — 命中率度量

场景: 稳态命中率 ≥ 99%（critical）
  标签: critical
  测试:
    过滤: test_steady_state_hit_rate
    层级: 集成
  假设 活动会话 + mock provider + fixture 转录，无超时 idle 间隙
  当 按会话滚动窗口计算
  那么 稳态命中率大于等于 0.99

场景: 剔除首请求与压缩后首请求
  测试:
    过滤: test_first_requests_excluded
    层级: 单元
  假设 会话含首请求、压缩后首请求与稳态请求
  当 计算命中率
  那么 前两者不计入稳态窗口

<!-- 来源: shadow-020-cache-diagnostics -->
### Rule: diagnostics — 诊断

场景: 破缓存告警归因
  测试:
    过滤: test_cache_break_detection
    层级: 单元
  假设 命中率跌 >5% 且绝对跌 ≥ 2000 tok
  当 诊断
  那么 发出告警且归因到系统提示变 / 工具变 / 模型变 / 门闩翻转 / TTL 过期 / idle 间隙 / 服务端之一

场景: /status 显示命中率
  测试:
    过滤: test_status_shows_hit_rate
    层级: 单元
  假设 会话进行中
  当 执行 `/status`
  那么 输出含缓存命中率与诊断信息（interactive 面为底部模态面板逐行渲染 `status_text`，面板开合/占位/路由行为族钉于 190 场景）

<!-- 来源: shadow-020-cache-diagnostics -->
### Rule: ci-guard — CI 守卫

场景: wire 前缀字节一致断言
  测试:
    过滤: test_ci_wire_prefix_consistency
    层级: 集成
  假设 录制转录 + mock provider
  当 运行缓存 CI 守卫
  那么 跨轮 wire 前缀字节一致断言通过

场景: 命中率低于阈值失败
  测试:
    过滤: test_hit_rate_below_threshold_fails
    层级: 集成
  假设 fixture 命中率低于 99%
  当 运行缓存 CI 守卫
  那么 守卫失败且退出码非 0

<!-- 来源: shadow-026-subagents -->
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

<!-- 来源: shadow-026-subagents -->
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
    [2026-09-27 复审 F-3] spec 白名单不含 task）前缀均无该段；[2026-10-22]
    同一注册表门控也管辖基线的能力措辞——剔除 task 的臂前缀不含
    「delegating subtasks」，保留 task 的臂仍含；四个 main_agent_only 任务
    工具的规划条目在所有子前缀缺席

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

场景: 保留列表按块折叠流式片段（2026-10-21 内存修订）
  测试:
    过滤: test_retained_events_scale_with_blocks_not_deltas
    层级: 单元
  假设 provider 一轮推送 100 个 Reasoning 片段与工具调用、下一轮推送 100 个 Text 片段
  当 core 跑完该回合
  那么 返回列表与生产侧 mirror 各仅含一条推理块与一条文本块、文本为片段按序拼接、seq 保持位置连续
  并且 广播逐片段送达且同块片段共享该块 seq

场景: 父回合不保留子代理流式片段（2026-10-21 内存修订）
  测试:
    过滤: test_parent_retains_no_child_fragments_in_fanout
    层级: 单元
  假设 父回合三路并发委派、每个子代理流出数百个推理与文本片段
  当 父回合跑完
  那么 父返回列表与父 mirror 均不含任何带 origin 的文本或推理事件
  并且 三个子代理的 subagent_stop 均到达父列表，且子片段仍经实时总线送达

场景: 子代理运行日志由生产侧单写者按序写成（2026-10-21 单写者修订）
  测试:
    过滤: test_run_log_written_producer_side_in_order
    层级: 单元
  假设 子代理流出 200 个推理片段与 200 个文本片段、runtime 装配会话运行日志写者
  当 委派返回
  那么 运行日志此刻已完整落盘：首行 subagent_start、末行 subagent_stop、推理与文本各恰一行、seq 自 1 稠密、全部行归属该 spawn

场景: 多轮子代理成功交付后不再续轮、交付不被后续轮错误推翻（复审修订 2026-10-22）
  测试:
    过滤: test_delivered_report_survives_multi_turn_agent
    层级: 单元
  假设 max_turns 为 3 的子代理首轮先流出文本再成功调用终结轮工具，其后任何请求都回空流
  当 委派运行
  那么 父收到交付内容而非失败，且 provider 仅被调用一次

场景: 溢出落盘的交付以内容而非溢出标记送达（复审修订 2026-10-22）
  测试:
    过滤: test_spilled_delivery_reads_the_report_back
    层级: 单元
  假设 终结轮工具结果为 Spilled 引用且文件可读
  当 取交付正文
  那么 返回文件内容；文件不可读时回退为溢出引用文本；内联结果原样返回

场景: 运行日志写者队列有界、积压时丢批并计数而完成屏障不丢（复审修订 2026-10-22）
  测试:
    过滤: test_stalled_writer_sheds_batches_instead_of_growing
    层级: 单元
  假设 写者停滞、队列容量为 2，连续送入 5 批
  当 送入完成
  那么 队列至多 2 批、其余 3 批被计数丢弃
  并且 完成屏障在队列腾出空间后仍被送达并确认（test_flush_barrier_waits_for_room_instead_of_dropping）

场景: 三路扇出峰值内存不随片段数增长（2026-10-21 内存回归基准）
  测试:
    包: shadow-core
    过滤: test_three_child_fanout_peak_memory_is_flat_in_fragments
    层级: 集成
  假设 三个子代理各流出 2×30000 个片段、父侧有实时消费者
  当 父回合跑完
  那么 进程峰值 RSS 增量不超过 48 MiB，且全部片段经实时总线送达

场景: 终止类工具成功即为委派产物（2026-10-21 现场修订）
  测试:
    过滤: test_terminal_delivery_is_the_product_even_after_narration
    层级: 单元
  假设 子代理每轮先流出叙述文本再调用声明为终止的交付工具且调用成功
  当 委派返回
  那么 父拿到的结果包含交付工具的结果正文，而非叙述文本

<!-- 来源: shadow-027-compaction -->
### Rule: compaction-run — 压缩轮

场景: 自动触发压缩（critical）
  标签: critical
  测试:
    过滤: test_auto_compaction_trigger
    层级: 单元
  假设 上下文接近 `autocompactThreshold`
  当 继续处理请求
  那么 触发压缩轮且事件流含 `pre_compact` / `post_compact`

场景: 阈值轮点亮活体压缩标志（2026-09-29b 修订新增）
  测试:
    过滤: test_threshold_round_lights_compaction_active_flag
    层级: 单元
  假设 一个阈值算术退化（必然触发）的会话与延迟响应的摘要 provider
  当 阈值轮驱动期间并发采样活体标志
  那么 标志在摘要请求期间为真、轮后为假（成功臂清位）
  并且 轮产生 Compaction 事件（采样非空转）

场景: 摘要上限 20k
  测试:
    过滤: test_summary_cap_20k
    层级: 单元
  假设 一个超长上下文
  当 生成摘要
  那么 摘要 token 数不超过 `20k`

场景: session-memory 优先
  测试:
    过滤: test_session_memory_first
    层级: 单元
  假设 存在磁盘 summary.md 且可保留 ≥10k tok
  当 触发压缩
  那么 先尝试 session-memory 压缩而非全量

<!-- 来源: shadow-027-compaction -->
### Rule: cache-friendly — 缓存友好

场景: 摘要请求形态（027 修订）
  测试:
    过滤: test_llm_summary_request_carries_instruction_and_skip_cache_write
    层级: 单元
  假设 全量压缩触发且带操作者焦点文本
  当 LLM 摘要生成器发起一次性请求
  那么 请求显式 `skip_cache_write`，尾部指令携带摘要指令与焦点文本

场景: 摘要请求不拍平（027 修订 2026-09-02）
  测试:
    过滤: test_llm_summary_preserves_role_structure
    层级: 单元
  假设 可摘要会话含 user 与 assistant 交替多条
  当 预算预截断或直接构建摘要请求
  那么 请求保留原 role 逐条消息、尾部摘要指令、无任何拍平单条 user 形态

场景: 摘要 prompt 资产逐字形态（027 修订 2026-09-02）
  测试:
    过滤: test_compact_summary_prompt_asset_shape
    层级: 单元
  假设 prompt/assets 的摘要 prompt 资产
  当 构建 `getCompactPrompt` 等价物（含与不含操作者指令两形态）
  那么 含禁工具前言与尾注、9 段结构头、指令中位插入；生产常量与资产逐字一致

场景: 摘要正文后处理（027 修订 2026-09-02）
  测试:
    过滤: test_compaction_summary_strips_analysis_and_formats
    层级: 单元
  假设 生成正文含 `<analysis>` 草稿块与 `<summary>` 结构块
  当 正文进入重建
  那么 analysis 块剥离、summary 块改写为 `Summary:` 标题形态

场景: PTL 精确丢头有界重试（027 修订 2026-09-02）
  测试:
    过滤: test_llm_summary_prompt_too_long_precise_retry
    层级: 单元
  假设 摘要请求遇类型化 `PromptTooLong { used, limit }`
  当 精确计算丢量自最旧整条丢弃重试
  那么 丢弃量覆盖 gap、保留尾部消息、总次数不超过 `MAX_SUMMARY_ATTEMPTS`

场景: PTL gap 解析失败回退丢 20%（027 修订 2026-09-02）
  测试:
    过滤: test_llm_summary_ptl_fallback_drops_twenty_percent
    层级: 单元
  假设 类型化错误缺 used 或 limit 字段
  当 进入重试
  那么 自最旧丢弃 20% 可摘要消息且至少 1 条、不超过总数减 1

场景: PTL 非类型化 400 不再折半（027 修订 2026-09-02）
<!-- lint-ack: verification-metadata-suggestion — mock provider 单测无真实外部 I/O，「400」字样触发启发式误报（004/021 同例） -->
  测试:
    过滤: test_llm_summary_non_ptl_error_surfaces_immediately
    层级: 单元
  假设 摘要请求遇非 PTL 错误（如 401 / 429 / 网络错误）
  当 处理
  那么 立即上抛不重试不折半

场景: auto 压缩连续失败熔断（027 修订 2026-09-02）
  测试:
    过滤: test_auto_compact_circuit_breaker_after_consecutive_failures
    层级: 单元
  假设 auto 触发的压缩轮连续失败达 `MAX_AUTO_COMPACTION_FAILURES`
  当 下一回合达到阈值
  那么 不发起 provider 调用直接跳过且回合正常继续

场景: 熔断后 manual /compact 不受限（027 修订 2026-09-02）
  测试:
    过滤: test_manual_compact_not_gated_by_auto_breaker
    层级: 单元
  假设 熔断已开
  当 操作者手动 `/compact`
  那么 压缩轮照常执行

场景: 任一轮成功重置熔断计数（027 修订 2026-09-02）
  测试:
    过滤: test_auto_compact_breaker_resets_on_success
    层级: 单元
  假设 熔断计数已有累计失败
  当 一轮 auto 压缩成功
  那么 计数归零且后续失败须重新累计

场景: 失败与停转全观测（027 修订 2026-09-02 b5a00b6 评审）
  测试:
    过滤: test_auto_compact_failures_and_trip_are_observable
    层级: 单元
  假设 auto 压缩连续失败并达到熔断
  当 失败发生与熔断达成
  那么 每次失败发 `compaction_failed` 事件且熔断达成发一次性 `compaction_breaker_open` 事件、成功轮后旗标复位

场景: 摘要资格过滤单属主（027 修订 2026-09-02 b5a00b6 评审）
  测试:
    过滤: test_llm_summary_generators_share_eligibility_rule
    层级: 单元
  假设 会话含系统/工具载荷/旧摘要/真实轮次
  当 过滤可摘要消息
  那么 仅真实轮次存活且生成器侧辅助与 `compact()` 用同一谓词

场景: 摘要正文落盘（027 修订）
  测试:
    过滤: test_auto_compaction_trigger
    层级: 单元
  假设 全量压缩完成
  当 构造 Compaction 事件
  那么 事件携带摘要正文且正文可逆重建摘要消息

场景: 摘要正文落盘（027 修订）
  测试:
    过滤: test_auto_compaction_trigger
    层级: 单元
  假设 全量压缩完成
  当 构造 Compaction 事件
  那么 事件携带摘要正文且正文可逆重建摘要消息

场景: resume 重建压缩后上下文（027 修订）
  测试:
    过滤: test_reconstruct_rebuilds_compacted_context_from_summary
    层级: 单元
  假设 会话事件流含带 summary 的 Compaction 边界
  当 resume 重建消息
  那么 边界前历史丢弃、摘要消息重建、边界后事件在新基座回放

场景: 反污染
  测试:
    过滤: test_anti_pollution
    层级: 单元
  假设 一次性内部请求（内部检索 / 一次性摘要）
  当 发起
  那么 显式 `skip_cache_write` 且不污染主缓存命名空间

场景: 压缩后缓存基线重置
  测试:
    过滤: test_mark_post_compact_resets_cache_baseline
    层级: 单元
  假设 压缩完成
  当 经 `mark_post_compact` 重置缓存基线
  那么 合法降幅不被误报为破缓存

场景: 压缩后文件状态保留
  测试:
    过滤: test_file_state_preserved
    层级: 单元
  假设 压缩前已读 / 已改若干文件
  当 压缩后重建上下文
  那么 `file_state` 文件清单保留且模型无需重新探测

<!-- 来源: shadow-027-compaction -->
### Rule: micro-compaction — 微压缩

场景: 时间基微压缩短路
  测试:
    过滤: test_time_based_micro_compaction
    层级: 单元
  假设 距上次助手消息超过阈值
  当 触发微压缩
  那么 时间基微压缩优先短路后续 `cache_edits` / API 层阶段

场景: 压缩失败回退全量
  测试:
    过滤: test_compaction_failure_fallback
    层级: 单元
  假设 session-memory 压缩失败
  当 处理
  那么 回退全量压缩且无异常中断

场景: 微压缩产物只记头段为重建边界
  测试:
    过滤: test_micro_round_records_head_segment_not_full_output
    层级: 单元
  假设 微压缩产物为头块加尾窗
  当 应用压缩结果
  那么 重建头边界记录头段长度而非整个产物（尾窗不是头保护语义）

场景: 头接缝劈开工具组时回退边界
  测试:
    过滤: test_micro_compaction_snaps_head_off_split_tool_run
    层级: 单元
  假设 头边界落点多call announcer 与其结果之间（任何来源的漂移）
  当 组装保留区
  那么 边界回退到 announcer 之前整组剔除，kept 头块绝不以不完整工具组结尾

<!-- 来源: shadow-035-m1r3-permission-security -->
### Rule: git-pattern-anchoring — git 白名单锚定

场景: 破坏性 git 子命令被拦截（critical）
  标签: critical
  测试:
    过滤: test_git_destructive_subcommand_not_allowed
    层级: 单元
  假设 未显式配置任何规则
  当 依次发起 `git stash clear`、`git branch -D main`、`git tag -d v1`、`git remote remove origin`
  那么 四个命令的决策均为 `ask` 或 `deny`，绝不等于 `allow`

场景: 只读 git 子命令仍放行
  测试:
    过滤: test_git_readonly_subcommands_allowed
    层级: 单元
  假设 未显式配置任何规则
  当 发起 `git status`、`git log --oneline`、`git diff HEAD~1`、`git show HEAD`
  那么 四个命令的决策均为 `allow`

场景: 无参数 git 命令不被误伤
  测试:
    过滤: test_git_bare_command_not_misclassified
    层级: 单元
  当 发起 `git branch`、`git tag`
  那么 决策不为 `deny` 且分类不为 `dangerous`

<!-- 来源: shadow-035-m1r3-permission-security -->
### Rule: permission-events — 权限决策事件

场景: ask 决策产生 permission_request 事件（critical）
  标签: critical
  测试:
    过滤: test_ask_decision_emits_permission_request_event
    层级: 集成
  假设 会话事件流为空
  当 bash 工具对一条命令返回 `ask` 决策
  那么 事件流出现一条 `PermissionRequest` 事件且携带工具名与决策值

场景: deny 决策产生 permission_denied 事件
  测试:
    过滤: test_deny_decision_emits_permission_denied_event
    层级: 集成
  当 bash 工具对一条命令返回 `deny` 决策
  那么 事件流出现一条 `PermissionDenied` 事件

场景: 放行决策不产生权限事件
  测试:
    过滤: test_allowed_decision_emits_no_permission_event
    层级: 集成
  当 bash 工具对一条命令返回 `allow` 决策
  那么 事件流不出现任何权限决策事件

<!-- 来源: shadow-035-m1r3-permission-security -->
### Rule: permission-mode-consumed — permissions.mode 消费

场景: mode=never 自动拦截 would-ask（critical）
  标签: critical
  测试:
    过滤: test_permission_mode_never_blocks_would_ask
    层级: 集成
  假设 配置 `[permissions] mode = "never"`
  当 经 `permission_model` 装配后发起一条本应 `ask` 的命令
  那么 该命令被拦截为 `deny` 且产生 `PermissionDenied` 事件

场景: mode=allow 直接放行
  测试:
    过滤: test_permission_mode_allow_passes
    层级: 集成
  假设 配置 `[permissions] mode = "allow"`
  当 经 `permission_model` 装配后发起一条本应 `ask` 的命令
  那么 该命令被放行且工具执行

场景: 默认 mode 为 ask
  测试:
    过滤: test_permission_mode_default_ask
    层级: 集成
  假设 无任何 permissions 配置
  当 经 `permission_model` 装配后发起一条未分类命令
  那么 决策为 `ask` 且产生 `PermissionRequest` 事件

<!-- 来源: shadow-035-m1r3-permission-security -->
### Rule: bash-platform-portability — bash 工具平台适配

场景: 非 unix 平台明确报错
  测试:
    过滤: test_bash_tool_reports_unsupported_without_sh
    层级: 单元
  假设 运行平台非 unix（cfg 分支）
  当 调用 bash 工具
  那么 返回明确的不支持错误且不尝试执行 `sh`

<!-- 来源: shadow-038-m1r3-core-loop-semantics -->
### Rule: turn-timeout-covers-tools — 超时覆盖整轮

场景: 工具执行计入 turn 超时（critical）
  标签: critical
  测试:
    过滤: test_turn_timeout_covers_tool_execution
    层级: 单元
  假设 turn_timeout 为 100ms 且脚本化 provider 每 phase 立即返回一个耗时 200ms 的慢工具调用
  当 运行一个 turn
  那么 turn 在 100ms 内以 `TimedOut` 结束且事件流含错误事件

场景: 单次 phase 超时兜底保留
  测试:
    过滤: test_phase_timeout_still_applies
    层级: 单元
  假设 turn_timeout 为 1s 且 provider phase 挂起超过 stream_idle
  当 运行一个 turn
  那么 turn 以 `TimedOut` 结束

<!-- 来源: shadow-038-m1r3-core-loop-semantics -->
### Rule: unbounded-tool-iterations — 工具迭代无轮次上限

场景: 超过旧帽值的工具迭代持续执行（critical）
  标签: critical
  测试:
    过滤: test_tool_iterations_unbounded_beyond_legacy_cap
    层级: 单元
  假设 脚本化 provider 连续返回超过旧帽值（10）次数的工具调用后返回纯文本
  当 运行一个 turn
  那么 全部工具调用被执行且 turn 以正常文本结束，不出现耗尽终止事件

场景: 正常文本结束不受影响
  测试:
    过滤: test_text_turn_terminates_normally
    层级: 单元
  假设 脚本化 provider 首次 phase 即返回纯文本
  当 运行一个 turn
  那么 turn 正常结束且不出现耗尽错误事件

<!-- 来源: shadow-038-m1r3-core-loop-semantics -->
### Rule: event-seq-single-source — seq 单源分配

场景: 全部事件经单源构造器分配 seq
  测试:
    过滤: test_event_seq_single_source
    层级: 单元
  假设 一个 turn 产生 TurnStarted、TextDelta、ToolResult 混合事件
  当 检查事件流
  那么 每个事件的 seq 严格等于前一个 seq 加一且无跳号

场景: 子代理事件重标后 seq 连续
  测试:
    过滤: test_drained_subagent_events_seq_contiguous
    层级: 单元
  假设 子代理 drain 出的事件已带旧 seq 与旧 turn_id
  当 汇入父 turn 事件流
  那么 重标后所有事件的 turn_id 为父 turn 且 seq 与父流连续

<!-- 来源: shadow-039-m1r3-cache-prefix-wiring -->
### Rule: context-manager-wired — AgentLoop 经 ContextManager 构建前缀

场景: 请求经 ContextManager 单源构建（critical）
  标签: critical
  测试:
    过滤: test_agent_loop_uses_context_manager_wire_prefix
    层级: 集成
  假设 AgentLoop 已装配 ContextManager
  当 运行一个 turn 并检查请求构建路径
  那么 schema 字节与消息前缀均来自 `ContextManager` 且 agent/mod.rs 无独立重建

场景: schema 会话内缓存生效
  测试:
    过滤: test_schema_cache_hit_no_rebuild
    层级: 单元
  假设 同一 toolset 下连续两轮请求
  当 比较两轮的 schema 序列化调用次数
  那么 第二次调用命中缓存不重新序列化

场景: 工具集变化使缓存失效
  测试:
    过滤: test_schema_cache_invalidates_on_toolset_change
    层级: 单元
  假设 注册新工具改变 toolset
  当 请求 schema
  那么 返回新的 schema 字节且前缀随之变化
<!-- 2026-10-06 批4b CTX-10 随迁注：上两场景判别机制改绑 `tool_schema` 缓存字节面
（「前缀随之变化」= 请求前缀面，由 prefix-stability 规则的请求捕获场景承载）；
原经 `ContextManager::wire_prefix` 的对比随该死面退役（测试选择器名不变）。
「wire prefix」措辞的三场景（跨轮稳定 / fingerprint 一致 / 单源构建）已于
005 修订 CTX-3 改绑真实请求面，测试本体不再消费 wire_prefix。-->

<!-- 来源: shadow-039-m1r3-cache-prefix-wiring -->
### Rule: prefix-stable-across-turns — 前缀跨轮稳定

场景: wire prefix 跨轮字节稳定
  测试:
    过滤: test_wire_prefix_stable_across_turns
    层级: 集成
  假设 同一会话连续两轮无任何变化
  当 比较两轮的 wire prefix 与指纹
  那么 字节完全相同

场景: fingerprint 与 wire prefix 一致
  测试:
    过滤: test_fingerprint_matches_wire_prefix
    层级: 集成
  假设 一轮请求完成
  当 比较 prefix_fingerprint 与 wire_prefix 的哈希
  那么 指纹与 wire_prefix 内容一致且经同一实现计算

<!-- 来源: shadow-039-m1r3-cache-prefix-wiring -->
### Rule: message-immutability-enforced — 消息不可变生效

场景: 发送后 assistant 消息不可变
  测试:
    过滤: test_sent_assistant_message_immutable_in_loop
    层级: 集成
  假设 一轮已把 assistant 消息标记为已发送
  当 尝试修改该消息
  那么 返回 `SentMessageImmutable` 错误且内容不变

<!-- 来源: shadow-040-m1r3-test-hygiene -->
### Rule: meaningful-assertions — 断言真实有效

场景: 子代理事件重标断言有效（critical）
  标签: critical
  测试:
    过滤: test_drained_event_turn_id_retagged
    层级: 单元
  假设 子代理 drain 事件原 turn_id 为 `child`
  当 汇入父 turn（turn_id 为 `turn-1`）事件流
  那么 每个事件被断言 turn_id 等于 `turn-1`，事件自身取值不再参与断言

<!-- 来源: shadow-040-m1r3-test-hygiene -->
### Rule: temp-cleanup — 测试临时目录自动清理

场景: 测试目录经 guard 清理
  测试:
    过滤: test_temp_dir_guard_cleans_on_drop
    层级: 单元
  假设 经 guard 创建临时目录并写入文件
  当 guard 被 drop（含 panic unwind）
  那么 目录与文件被删除且不留残留

场景: 全部测试 temp 目录经 guard 创建
  测试:
    过滤: test_no_unguarded_temp_dir_in_tests
    层级: 单元
  假设 shadow-core 测试模块存在若干 `temp_dir()` 调用
  当 扫描这些调用的清理机制
  那么 每处创建均伴随 Drop guard 或等价清理机制

<!-- 来源: shadow-040-m1r3-test-hygiene -->
### Rule: task-store-resilience — 会话任务库数据韧性（[2026-09-24 质询修订] 原 todo.json 韧性规则随 174 工具族修订迁移）

场景: 损坏任务库边界读不覆盖（critical）
  标签: critical
  测试:
    过滤: test_task_store_corrupt_read_never_writes
    层级: 单元
  假设 会话伴生库文件内容为非法 JSON
  当 提醒边界纯读路径读取
  那么 按空库处理且文件字节零改动

场景: 合法任务库正常读写
  测试:
    过滤: test_task_store_valid_json_roundtrip
    层级: 单元
  假设 任务库含两条任务
  当 读取后新增一条再写回
  那么 文件含三条任务且原两条内容不变

<!-- 来源: shadow-043-m1r4-tool-pipeline -->
### Rule: sandbox-boundary-everywhere — 沙箱边界覆盖全部文件工具

场景: 越界 grep 被拦截（critical）
  标签: critical
  测试:
    过滤: test_grep_blocks_out_of_sandbox_path
    层级: 集成
  假设 配置了隔离沙箱（bwrap/container 模式）
  当 通过 grep/glob/ls/edit/write/apply_patch 访问边界外路径 `../../etc/shadow` 且目标路径未经 `ctx.sandbox.check_path` 校验放行
  那么 工具返回边界错误且不触达该路径

场景: 边界内文件工具正常
  测试:
    过滤: test_file_tools_work_inside_sandbox
    层级: 集成
  当 通过 grep/edit/write 访问边界内路径，且 bash 命令经 `sandbox.exec` 在边界内执行
  那么 工具正常执行

<!-- 来源: shadow-043-m1r4-tool-pipeline -->
### Rule: blocking-io-off-async — 阻塞 IO 不占异步线程

场景: 阻塞读可被超时抢占（critical）
  标签: critical
  测试:
    过滤: test_blocking_read_preempted_by_timeout
    层级: 集成
  假设 存在阻塞式读取目标（FIFO 或慢文件）
  当 调用 read 工具且工具超时设置为短值
  那么 超时生效返回 `tool timed out` 且 tokio worker 未被占用

场景: 常规读延迟不劣化
  测试:
    过滤: test_normal_read_latency_unchanged
    层级: 单元
  当 读取小文件
  那么 返回内容且无额外显著延迟

<!-- 来源: shadow-043-m1r4-tool-pipeline -->
### Rule: child-process-cleanup — 超时终止子进程

场景: bash 超时后子进程被终止（critical）
  标签: critical
  测试:
    过滤: test_bash_timeout_kills_child
    层级: 集成
  假设 调用 bash 执行 `sleep 3600` 且工具超时为 200ms
  当 超时触发
  那么 返回 `tool timed out` 且 `sh`/`sleep` 进程不再存活

<!-- 来源: shadow-043-m1r4-tool-pipeline -->
### Rule: spill-path-safe — spill 路径防穿越

场景: 恶意 call_id 不逃逸 spill 目录（critical）
  标签: critical
  测试:
    过滤: test_spill_path_blocks_traversal_call_id
    层级: 单元
  假设 provider 返回 tool_call id 为 `../../var/tmp/x`
  当 结果超限触发 spill
  那么 spill 文件位于 spill_dir 内且不写 `spill_dir/../../var/tmp/x.result.txt`

<!-- 来源: shadow-043-m1r4-tool-pipeline -->
### Rule: bounded-concurrency — 并行准入有界

场景: 大量并行调用不无限扇出（critical）
  标签: critical
  测试:
    过滤: test_parallel_gate_respects_semaphore_limit
    层级: 集成
  假设 provider 单批发出 200 个只读工具调用
  当 执行该批
  那么 并发任务数不超过上限（≤8）且全部完成

<!-- 来源: shadow-043-m1r4-tool-pipeline -->
### Rule: batch-order-preserved — 混合批次保序

场景: 写读依赖同批可见（critical）
  标签: critical
  测试:
    过滤: test_write_then_read_same_batch_consistent
    层级: 集成
  假设 单条 assistant 消息含 [write X, read X] 且 `original_order` 已声明
  当 执行该批
  那么 read 工具结果反映 write 之后的内容（非旧内容）

<!-- 来源: shadow-043-m1r4-tool-pipeline -->
### Rule: serialized-panic-guard — 串行工具 panic 不拖垮整轮

场景: 状态变更工具 panic 回填错误
  测试:
    过滤: test_serialized_tool_panic_backfills_error
    层级: 集成
  假设 一个状态变更工具实现 panic
  当 执行该批
  那么 该工具结果回填 `tool panicked` 且整轮继续

<!-- 来源: shadow-043-m1r4-tool-pipeline -->
### Rule: aggregate-budget-counts-spilled — 聚合预算计入 spill

场景: 全 spill 结果仍触发聚合降级（critical）
  标签: critical
  测试:
    过滤: test_aggregate_budget_counts_spilled_results
    层级: 集成
  假设 5 个工具各返回 60K 结果（单结果限制 50K，全 spill）
  当 执行该批并应用聚合预算
  那么 聚合累计计入 spill 大小且超出 200K 时降级

<!-- 来源: shadow-043-m1r4-tool-pipeline -->
### Rule: task-store-atomic-write — 会话任务库原子写（[2026-09-24 质询修订] 原 TodoTool 原子写规则随 174 工具族修订迁移到 TaskStore）

场景: 损坏任务库可被写侧重建
  测试:
    过滤: test_task_store_rebuilds_corrupt_file
    层级: 单元
  假设 会话伴生库文件内容为非法 JSON
  当 调用 TaskCreate
  那么 文件被原子重建为含新任务的合法 JSON（腐损内容按空库起步，不保留坏数据）

场景: 崩溃不残留截断文件
  测试:
    过滤: test_task_store_write_is_atomic
    层级: 单元
  当 写入任务库
  那么 目标路径要么是旧完整内容要么是新完整内容（无中间截断态）且无 .tmp 残留

<!-- 来源: shadow-044-m1r4-core-loop -->
### Rule: freeze-after-tool-results — 工具结果回填后才冻结

场景: 整轮超时后对话可恢复（critical）
  标签: critical
  测试:
    过滤: test_timeout_mid_execute_leaves_recoverable_store
    层级: 集成
  假设 整轮超时在 `mark_sent()` 后的工具执行中途触发
  当 检查 MessageStore 状态
  那么 不存在"冻结 assistant_tool_calls 且零 tool 消息"状态，或存在重建路径使下轮请求合法

场景: 已发送 assistant 消息不可变
  测试:
    过滤: test_sent_assistant_immutable_after_mark_sent
    层级: 单元
  当 对已 mark_sent 的 assistant 消息调用 try_mutate
  那么 返回 `SentMessageImmutable`

<!-- 来源: shadow-044-m1r4-core-loop -->
### Rule: resume-freeze-boundary — 恢复会话保持冻结边界

场景: 恢复的已发送消息被冻结（critical）
  标签: critical
  测试:
    过滤: test_restored_sent_assistant_immutable
    层级: 集成
  假设 `restore_messages` 载入含已发送 assistant 消息的历史
  当 立即对恢复的 assistant 消息调用 try_mutate
  那么 返回 `SentMessageImmutable`

<!-- 来源: shadow-044-m1r4-core-loop -->
### Rule: no-iteration-ceiling — 主循环无工具轮次上限

场景: 持续工具调用不受轮次上限终止（critical）
  标签: critical
  测试:
    过滤: test_tool_iterations_unbounded_beyond_legacy_cap
    层级: 单元
  假设 脚本化 provider 连续返回超过旧帽值（10）次数的工具调用后返回纯文本
  当 `run_turn` 运行至终局
  那么 全部工具调用被执行、无 `tool_iterations_exhausted` 错误事件且以正常文本结束

场景: 生产段无迭代耗尽残留
  测试:
    过滤: test_no_tool_iteration_ceiling_artifacts
    层级: 单元
  当 检查 agent 模块生产代码段
  那么 不存在 `MAX_TOOL_ITERATIONS` 常量、`ToolIterationsExhausted` 变体与
    `tool_iterations_exhausted` 字面量

<!-- 来源: shadow-044-m1r4-core-loop -->
### Rule: timeout-kind-consistent — 超时事件标签一致

场景: 流空闲超时事件 kind 为 timeout
  测试:
    过滤: test_stream_idle_timeout_kind_is_timeout
    层级: 集成
  假设 provider 流空闲超过 stream_idle
  当 记录终端事件
  那么 事件 kind 为 `timeout`（或整轮统一的 `interrupted`），非 `provider`

场景: 整轮超时事件 kind 为 interrupted
  测试:
    过滤: test_whole_turn_timeout_kind_is_interrupted
    层级: 集成
  当 整轮超时触发
  那么 事件 kind 为 `interrupted`

<!-- 来源: shadow-044-m1r4-core-loop -->
### Rule: provider-identity — TurnStarted 携带真实 provider 名

场景: TurnStarted.provider 为真实适配器名（critical）
  标签: critical
  测试:
    过滤: test_turn_started_provider_is_real_adapter
    层级: 集成
  假设 分别用 deepseek/openai/anthropic provider 运行
  当 检查每个 turn 的首事件
  那么 `provider` 字段分别为对应适配器名，非占位符 `"provider"`

<!-- 来源: shadow-044-m1r4-core-loop -->
### Rule: steer-eventized — steer 注入可观测

场景: steer 产生事件且可重建
  测试:
    过滤: test_steer_emits_event_and_reconstructs
    层级: 集成
  当 调用 steer 注入一条系统指令
  那么 事件流出现 `Steer` 事件，且按事件重建的消息序列包含该指令

<!-- 来源: shadow-051-m1r4-cache-diagnostics -->
### Rule: post-compact-flagged — 压缩预热轮排除出稳态

场景: 压缩后首轮标记 is_post_compact（critical）
  标签: critical
  测试:
    过滤: test_post_compact_turn_flagged
    层级: 集成
  假设 compaction 已触发
  当 记录压缩后下一轮 TurnUsage
  那么 `is_post_compact` 为 true

场景: 压缩预热轮不计入稳态命中率
  测试:
    过滤: test_post_compact_excluded_from_steady_state
    层级: 单元
  假设 稳态窗口内包含一个 is_post_compact 轮
  当 计算稳态命中率
  那么 该轮被排除

<!-- 来源: shadow-051-m1r4-cache-diagnostics -->
### Rule: fingerprint-cause-accuracy — 指纹归因准确

场景: schema 变化归因为 ToolChanged（critical）
  标签: critical
  测试:
    过滤: test_schema_change_attributed_tool_changed
    层级: 单元
  假设 两轮仅 tool schema 字节不同
  当 attribute 归因
  那么 原因为 `ToolChanged`（非 SystemPromptChanged）

场景: 会话内容变化被归因
  测试:
    过滤: test_conversation_drift_attributed
    层级: 单元
  假设 会话消息被修改（如 resume 丢消息）
  当 attribute 归因
  那么 原因为会话相关原因，而非落入 IdleGap/ServerSide 兜底

<!-- 来源: shadow-051-m1r4-cache-diagnostics -->
### Rule: fingerprint-doc-sound — 指纹文档与强度一致

场景: 文档不声称字节等价
  测试:
    过滤: test_fingerprint_doc_no_byte_equality_claim
    层级: 单元
  当 检查 PrefixFingerprint 文档
  那么 措辞为变更检测用途，不声明"指纹相等 ⇒ 字节相同"

场景: 指纹计算遇空前缀不崩溃
  测试:
    过滤: test_fingerprint_empty_prefix_no_panic
    层级: 单元
  假设 系统提示为空且 schema 为空字节
  当 计算 prefix_fingerprint
  那么 返回确定的指纹值且不 panic

场景: compaction 通知在未接线时安全降级
  测试:
    过滤: test_compaction_notify_missing_is_safe
    层级: 单元
  假设 AgentLoop 未装配 Compactor
  当 触发 compaction 通知路径
  那么 不 panic，且后续轮次 is_post_compact 为 false（不破坏记录）

<!-- 来源: shadow-053-m1r5-tool-pipeline -->
### Rule: edit-input-validation — Edit 输入校验

场景: 空 old_string 被拒绝（critical）
  标签: critical
  测试:
    过滤: test_edit_rejects_empty_old_string
    层级: 单元
  假设 文件内容为 "abc"
  当 调用 edit { old_string: "", new_string: "X" }
  那么 返回错误且文件内容保持 "abc"

场景: 非唯一 old_string 返回歧义错误
  测试:
    过滤: test_edit_rejects_ambiguous_old_string
    层级: 单元
  假设 文件内容为 "foo bar foo"
  当 调用 edit { old_string: "foo", new_string: "baz" }
  那么 返回歧义错误且文件内容保持 "foo bar foo"

<!-- 来源: shadow-053-m1r5-tool-pipeline -->
### Rule: state-tools-gated — 状态变更工具过权限

场景: 全部状态变更工具在 Deny 下被拦截（critical）
  标签: critical
  测试:
    过滤: test_all_state_tools_honor_deny
    层级: 集成
  假设 权限模型配置为对目标路径 Deny，且目标为各工具对应的合法参数
  当 分别调用 `write`、`edit`、`apply_patch`、`TaskUpdate`（状态变更工具集）
  那么 每个均返回权限拒绝结果且无文件/状态变更

场景: 权限 Allow 时 write 正常执行
  测试:
    过滤: test_write_honors_permission_allow
    层级: 集成
  假设 权限模型配置为 Allow
  当 调用 write { path, content }
  那么 文件内容写入成功

<!-- 来源: shadow-053-m1r5-tool-pipeline -->
### Rule: blocking-read-cancellable — 阻塞读超时释放线程

场景: FIFO 无写端读超时不泄漏线程（critical）
  标签: critical
  测试:
    过滤: test_fifo_read_timeout_releases_thread
    层级: 集成
  假设 目标为无写端的 FIFO 且工具超时为短值
  当 调用 read 触发超时
  那么 返回 `tool timed out` 且阻塞池线程可复用（后续工具调用仍可调度）

<!-- 来源: shadow-053-m1r5-tool-pipeline -->
### Rule: shell-output-bounded — 命令输出捕获有界

场景: 无限输出在 OOM 前被截断（critical）
  标签: critical
  测试:
    过滤: test_shell_infinite_output_truncated
    层级: 集成
  当 经 `local_shell` 调用 bash 执行 `cat /dev/zero` 且工具超时为 1s
  那么 返回截断结果（字节上限内）而非进程 OOM，且子进程被终止

<!-- 来源: shadow-053-m1r5-tool-pipeline -->
### Rule: spill-size-correct — spill 计量正确

场景: 编码路径 spill 计入聚合预算（critical）
  标签: critical
  测试:
    过滤: test_spill_encoded_path_counted_in_aggregate
    层级: 集成
  假设 spill 目录路径含空格（生成 `%20` 编码的 file:// URL）
  当 单个结果超限 spill 且应用聚合预算
  那么 spill 文件字节数计入聚合累计

场景: 聚合预算内联 spill 同单位计量
  测试:
    过滤: test_aggregate_budget_unit_consistent
    层级: 单元
  假设 内联结果与 spill 结果内容等长
  当 应用聚合预算
  那么 两者按同一单位计量（不出现 chars/bytes 混用）

<!-- 来源: shadow-053-m1r5-tool-pipeline -->
### Rule: spill-name-collision-safe — spill 命名去重

场景: 空 call_id 与重复 call_id 不互写同一文件（critical）
  标签: critical
  测试:
    过滤: test_spill_name_unique_for_duplicate_call_ids
    层级: 单元
  假设 同批两个结果的 call_id 均为空或相同
  当 两者都超限触发 spill
  那么 生成两个不同文件且各结果引用各自文件

<!-- 来源: shadow-053-m1r5-tool-pipeline -->
### Rule: test-spill-dir-clean — 测试 spill 目录清理

场景: spill 测试不残留临时文件（critical）
  标签: critical
  测试:
    过滤: test_orchestrator_temp_ctx_cleans_spill_dir
    层级: 单元
  当 运行 spill/aggregate 相关测试后检查临时目录
  那么 `shadow-orch-tests-<pid>` 目录被清理（无残留 .result.txt）

<!-- 来源: shadow-062-m1r6-cache-flags-wiring -->
### Rule: post-compact-flag-reachable — 压缩后重热旗标生产可达

场景: 调用压缩钩子后下一轮标记为 post-compact（critical）
  标签: critical
  测试:
    过滤: test_compact_hook_marks_next_turn_post_compact
    层级: 单元
  假设 一个已跑过至少一轮的 AgentLoop（mock provider + fixture）
  当 调用 `end_session_compact(false)` 后再跑一轮 `run_turn`
  那么 该轮的 `TurnUsage.is_post_compact` 为真，且该轮不进稳态命中率窗口

场景: 压缩重热轮不影响稳态命中率
  测试:
    过滤: test_post_compact_turn_excluded_from_steady_rate
    层级: 单元
  假设 AgentLoop 已记录若干稳态轮后调用 `end_session_compact(false)`
  当 压缩后第一轮缓存命中率显著低于稳态
  那么 `steady_state_hit_rate` 排除该轮，不因其低命中而跌破稳态基线

<!-- 来源: shadow-062-m1r6-cache-flags-wiring -->
### Rule: latch-flip-attribution-reachable — 门闩翻转归因可达

场景: 生产入口翻转门闩改变指纹（critical）
  标签: critical
  测试:
    过滤: test_agent_latch_flip_changes_fingerprint
    层级: 单元
  假设 一个 AgentLoop（mock provider）
  当 经 `set_latch("effort", "high")` 写入门闩后记录两轮
  那么 第二轮 `prefix_fingerprint.latches` 与首轮不同，且缓存破坏归因可归为 `LatchFlipped`

场景: 清空门闩使指纹回到空哈希
  测试:
    过滤: test_clear_latches_resets_fingerprint
    层级: 单元
  假设 AgentLoop 已写入至少一个门闩
  当 调用 `end_session_compact(true)` 重置门闩
  那么 此后 `latches_hash` 回到空集哈希，`prefix_fingerprint.latches` 与写入前一致

场景: 门闩首写锁定语义保持
  测试:
    过滤: test_latch_first_write_wins_via_agent
    层级: 单元
  当 经 `set_latch("mode", "a")` 后再 `set_latch("mode", "b")`
  那么 `latched("mode")` 仍为 `a`（首写锁定），直至重置

场景: 空键门闩写入被拒绝
  测试:
    过滤: test_set_latch_rejects_empty_key
    层级: 单元
  当 经 `set_latch("", "v")` 写入空键门闩
  那么 返回错误或该写入被忽略且 `latched("")` 仍为空（不产生脏门闩状态）

<!-- 来源: shadow-062-m1r6-cache-flags-wiring -->
### Rule: system-prompt-rebuild-on-toolset-change — 工具集变化重建系统提示

场景: 工具集变化后系统提示重建且指纹改变（critical）
  标签: critical
  测试:
    过滤: test_toolset_change_rebuilds_system_prompt_via_loop
    层级: 单元
  假设 AgentLoop 已设系统提示且工具集随后变化
  当 触发工具集变化路径并经 `rebuild_system_prompt` 重建系统提示
  那么 下一轮请求的系统提示字节反映新工具集，且 `prefix_fingerprint.system_prompt` 相应改变

场景: 工具集未变化时系统提示保持冻结
  测试:
    过滤: test_system_prompt_stable_when_toolset_unchanged
    层级: 单元
  假设 AgentLoop 已设系统提示且工具集未变化
  当 跨多轮发起请求
  那么 `system_prompt` 字节不变（冻结语义不被重建路径破坏）

<!-- 来源: shadow-066-m1r7-compaction-fork-wiring -->
### Rule: mechanism-reachability — 压缩/fork 机制生产可达（类级）

本规则把「零生产调用者的 pub 机制」作为**一个类**约束：压缩与 fork 的全部入口（`compact_session` /
`end_session_compact` / `SessionStore::fork` / 生产压缩构造）修复后必须各有生产调用者；
任何新增 pub 机制不得再次零生产调用者（通用可达性守卫在合约 072 常驻）。
[2026-09-29 修订] 类成员「生产压缩构造」由 `TruncatingGenerator` 更名为
`Compactor::with_provider` / `AgentLoop::production_compactor`（027 修订换装后
截断生成器退为测试替身与保留回退，不再是生产机制成员）。

场景: 压缩与 fork 入口均有生产调用者（critical，结构守卫）
  标签: critical
  测试:
    过滤: test_compaction_fork_have_production_callers
    层级: 单元
  当 扫描生产源码（非测试段）对 compact_session / end_session_compact / SessionStore::fork /
  生产压缩构造（Compactor::with_provider 或 AgentLoop::production_compactor）的引用
  那么 每个入口至少有一个非测试调用者（零生产调用者即失败）

场景: 可达性守卫能抓回已知死机制（守卫有效）
  测试:
    过滤: test_reachability_guard_detects_dead_mechanism
    层级: 单元
  假设 守卫复用 072 的通用可达性检测（或等价实现）
  当 对一个仅测试调用、无生产调用者的 pub 入口运行守卫
  那么 该入口被标记为违反（证明守卫本身能抓死机制，非空转）

<!-- 来源: shadow-066-m1r7-compaction-fork-wiring -->
### Rule: compaction-reachable-via-command — 压缩经命令生产可达

场景: /compact 斜杠命令可派发（critical）
  标签: critical
  测试:
    过滤: test_compact_slash_command_dispatch
    层级: 单元
  假设 CommandDispatcher 注册了内置命令
  当 dispatch_line("/compact")
  那么 路由到压缩命令且返回成功结果（非 unknown command）

场景: compact_session 替换会话消息并追加压缩事件（critical）
  标签: critical
  测试:
    过滤: test_compact_session_replaces_messages_and_marks_post_compact
    层级: 单元
  假设 一个含长会话消息的 AgentLoop（mock provider + TruncatingGenerator 生产构造）
  当 调用 compact_session
  那么 循环内消息被替换为摘要 + file_state（tokens_after < tokens_before），
  且产生 `Compaction` 事件，且下一次 run_turn 记录的 TurnUsage.is_post_compact 为真

场景: 交互命令入口路由 /compact 到压缩路径
  测试:
    过滤: test_interactive_compact_command_wires_compact_session
    层级: 集成
  假设 交互命令派发入口 + 已构建 AgentLoop
  当 提交 "/compact"
  那么 触发压缩路径（产生 Compaction 事件或等价标记），而非当作普通提示注入

<!-- 来源: shadow-066-m1r7-compaction-fork-wiring -->
### Rule: production-generator-wired — 生产摘要生成器可用

场景: 生产构造经 provider 完成压缩（2026-09-29 修订：生产生成器 = 027 修订的
  `LlmSummaryGenerator`，构造经 `with_provider` 单源；原 default_truncating
  构造场景废止——换装前五个生产点全接截断生成器，实现违约于 2026-09-29 清偿）
  测试:
    过滤: test_production_generator_default_compacts_via_provider
    层级: 单元
  假设 Compactor 经生产构造 with_provider（LlmSummaryGenerator + resolved 窗口对）
    挂 scripting provider
  当 compact(长会话消息, 空 file_state, None)
  那么 返回 Ok(outcome)，strategy 为 Full，provider 恰收到一次摘要请求
  并且 消息首条为摘要标记消息

<!-- 来源: shadow-066-m1r7-compaction-fork-wiring -->
### Rule: session-fork-chain-wired — 会话 fork 链生产可达

场景: /compact 时 fork 零点且 child 续号正确（critical，027 修订）
  标签: critical
  测试:
    过滤: test_compact_forks_session_and_child_continues
    层级: 集成
  假设 一个含若干事件的父会话 + compact_session 带 SessionStore
  当 压缩触发 fork_at=0，向 child 会话文件写入 own 事件
  那么 生成 child 会话（header 含 parent_id 与 fork_point=0）；resume child 不继承
  任何父事件、首事件即 Compaction 边界；append 到 child 的事件 seq 从 1 续号无碰撞；
  父文件原样保留且可独立 resume

场景: fork 父链 resume 端到端（回归）
  测试:
    过滤: test_fork_resume_chain_end_to_end
    层级: 集成
  假设 父会话已写若干事件，child 在其 fork_point 处创建并追加 own 事件
  当 resume(child)
  那么 返回事件 = 父前缀（≤ fork_point）+ child own 事件，顺序正确，无缺失无重复

场景: fork 未知父会话返回错误（错误路径）
  测试:
    过滤: test_compact_fork_unknown_parent_errors
    层级: 单元
  假设 一个不存在的 parent_id + compact_session 带 SessionStore
  当 触发 fork
  那么 返回 SessionError（UnknownParent），不生成残缺 child 会话、不吞错

<!-- 来源: shadow-067-m1r7-interrupt-behavior -->
### Rule: definition-fields-consumed — 每个 ToolDefinition 字段都被编排器消费（类级）

本规则把「ToolDefinition 的每个字段必须被执行路径读取」作为**一个类**约束：字段存在但零消费 = 契约虚设，
任何新增字段未接线即被守卫抓住，而非等评审发现下一个虚设字段（通用守卫在合约 072 常驻）。

场景: ToolDefinition 全部字段在编排路径被读取（critical，结构守卫）
  标签: critical
  测试:
    过滤: test_tool_definition_fields_all_consumed
    层级: 单元
  当 扫描编排器执行路径对 ToolDefinition 各字段（name / description / input_schema / is_concurrency_safe /
  interrupt_behavior / external_output）的读取点
  那么 每个字段至少有一个执行路径读取点（零读取即失败；interrupt_behavior 经本合约接入 run_one）

场景: Block/Cancel 行为差异（行为回归）
  测试:
    过滤: test_block_vs_cancel_behavior_difference
    层级: 单元
  当 同一慢工具分别以 `interrupt_behavior=Block` 与 `interrupt_behavior=Cancel` 声明并执行
  那么 Block 得真实结果、Cancel 得「tool timed out」（行为差异证明字段被实际消费，非仅结构存在）

<!-- 来源: shadow-067-m1r7-interrupt-behavior -->
### Rule: block-runs-to-completion — Block 工具运行到完成

场景: 慢 Block 工具在每调用超时内未完成仍得到真实结果（critical）
  标签: critical
  测试:
    过滤: test_block_tool_runs_to_completion_on_slow
    层级: 单元
  假设 注册一个 `interrupt_behavior=Block`、实际耗时 > ctx.timeout（如 60ms vs 10ms）的工具
  当 orchestrator.execute 单个该调用
  那么 返回该工具的真实输出（ok=true），而非「tool timed out」

场景: 同参数 Cancel 工具仍超时（对照）
  测试:
    过滤: test_cancel_tool_times_out_on_slow
    层级: 单元
  假设 注册一个 `interrupt_behavior=Cancel`、实际耗时 > ctx.timeout 的工具
  当 orchestrator.execute 单个该调用
  那么 返回「tool timed out」错误结果（Cancel 语义不变）

<!-- 来源: shadow-067-m1r7-interrupt-behavior -->
### Rule: block-serializes-following-calls — Block 阻塞后续调用

场景: Block 在途调用解决前后续调用不启动（critical）
  标签: critical
  测试:
    过滤: test_block_tool_blocks_subsequent_calls
    层级: 单元
  假设 注册 [Block 慢工具, Cancel 快工具]，二者共享一个记录 start/end 时刻的原子结构
  当 orchestrator.execute([block_call, cancel_call])
  那么 第二个调用的 start 不早于第一个调用的 end（Block 在途解决后才进入下一调用）

<!-- 来源: shadow-068-m1r7-core-efficiency -->
### Rule: spill-meter-no-disk-roundtrip — 聚合预算计量不读盘（类级）

本规则把「溢出结果的聚合预算计量不得整读 spill 文件」作为**一个类**约束：计数在 spill 时携带、计量时读取
内存计数；任何把 spill 文件读回计数的实现（含新增计量点）即违反，结构守卫与行为测试双绑定。

场景: 计量路径不调用整文件读取（critical，结构守卫）
  标签: critical
  测试:
    过滤: test_aggregate_budget_no_disk_read
    层级: 单元
  当 扫描 apply_aggregate_budget 及 spilled 计数读取路径
  那么 该路径不调用 `std::fs::read`（或等价整文件读取），计数来自 outcome 携带的内存值

场景: spill 文件删除后聚合预算仍正确计量（行为回归）
  标签: critical
  测试:
    过滤: test_spilled_bytes_counted_without_reading_file
    层级: 单元
  假设 工具产出超单结果上限的大文本并 spill；spill 后立即删除 spill 文件
  当 orchestrator.execute 后 apply_aggregate_budget
  那么 聚合预算仍按溢出文本字符数计量（后续结果按序降级），不因文件缺失而跳过计量

<!-- 来源: shadow-068-m1r7-core-efficiency -->
### Rule: spilled-count-carried — 溢出结果计数不再读盘

场景: spill 文件删除后聚合预算仍正确计量（critical）
  标签: critical
  测试:
    过滤: test_spilled_bytes_counted_without_reading_file
    层级: 单元
  假设 工具产出超单结果上限的大文本并 spill；spill 后立即删除 spill 文件
  当 orchestrator.execute 后 apply_aggregate_budget
  那么 聚合预算仍按溢出文本字符数计量（后续结果按序降级），不因文件缺失而跳过计量

场景: 携带计数与字符数一致
  测试:
    过滤: test_spilled_count_matches_char_count
    层级: 单元
  假设 工具产出含多字节字符（如中文/emoji）的超限文本并 spill
  当 execute 返回 outcome
  那么 携带的计数等于 `text.chars().count()`（字符数而非字节数）

<!-- 来源: shadow-068-m1r7-core-efficiency -->
### Rule: request-body-incremental — 请求体增量与全量一致

场景: 多阶段请求消息序列与全量重建逐字节一致（critical）
  标签: critical
  测试:
    过滤: test_request_body_matches_full_rebuild_across_phases
    层级: 单元
  假设 一个多阶段 turn（阶段间工具结果回填、正文追加）的 AgentLoop
  当 每阶段构建请求
  那么 每阶段请求 messages 与「从 store 全量重建」逐字节一致（系统提示置顶、工具消息顺序、正文顺序均相同）

场景: 请求体缓存跨 turn 不残留
  测试:
    过滤: test_request_body_cache_resets_per_turn
    层级: 单元
  假设 两个独立 turn 的 AgentLoop
  当 第二个 turn 的首阶段构建请求
  那么 请求含第二个 turn 的提示与历史，不含第一个 turn 遗留的尾部消息（增量缓存随 turn 重置）

<!-- 来源: shadow-068-m1r7-core-efficiency -->
### Rule: last-events-error-only — last_events 错误路径专用

场景: 成功 turn 不克隆 last_events
  测试:
    过滤: test_successful_turn_does_not_grow_last_events
    层级: 单元
  假设 一个已记录的失败 turn 后运行成功 turn
  当 成功 turn 完成
  那么 last_events() 不再含成功轮的事件（保持失败轮内容或清空，不随成功轮增长）

场景: 失败 turn 后 last_events 含错误事件（回归）
  标签: critical
  测试:
    过滤: test_failed_turn_last_events_contains_error
    层级: 单元
  假设 failing provider
  当 运行失败 turn
  那么 last_events() 含该轮的 `Error` 事件（错误路径读者行为不变）

<!-- 来源: shadow-068-m1r7-core-efficiency -->
### Rule: diagnostics-bounded — 诊断记录有界

场景: 记录数封顶
  测试:
    过滤: test_diagnostics_records_bounded
    层级: 单元
  假设 CacheDiagnostics 记录超过 CACHE_WINDOW_MAX 条
  当 持续 record
  那么 records().len() 不超过窗口上限，最旧记录被淘汰

场景: 窗口内稳态命中率与破坏检测仍正确
  测试:
    过滤: test_diagnostics_window_rate_and_break_correct
    层级: 单元
  假设 窗口内含稳态轮与一次命中率下降
  当 计算 steady_state_hit_rate 与 detect_cache_break
  那么 稳态命中率按窗口内非首轮/非压缩后轮计算，破坏检测在窗口内仍能定位并归因（告警经 record 结果预捕获，窗口随即折叠到破坏行）

<!-- 来源: shadow-072-m1r7-invariant-guards -->
### Rule: guard-zero-production-caller — 零生产调用者守卫

场景: 守卫测试集随工作区测试常驻
  测试:
    过滤: guard_suite_runs_with_workspace_tests
    层级: 集成
  当 运行 `cargo test --workspace`
  那么 守卫测试集被执行（非 skip 非 ignore），任何守卫失败即报告具体违反面

场景: 已知死机制被守卫抓住（critical）
  标签: critical
  测试:
    过滤: guard_detects_known_dead_mechanism
    层级: 集成
  假设 守卫扫描一个仅测试调用、零生产调用者的 pub 入口（构造临时死函数或回放 R7 前的 compaction/fork 形态）
  当 运行 guard-zero-production-caller
  那么 该入口被标记为违反（守卫有效，能抓回 R7 #4/#5 类接线断层）

场景: 白名单 API 显式豁免
  测试:
    过滤: guard_zero_production_caller_allowlist_explicit
    层级: 集成
  当 运行 guard-zero-production-caller 并检查白名单
  那么 白名单项均有显式理由（刻意导出的库公开 API），无白名单项是「因守卫失败临时放行」

<!-- 来源: shadow-072-m1r7-invariant-guards -->
### Rule: guard-resume-wellformedness — resume 重建配对不变量守卫

场景: 任意事件形状重建满足配对不变量（critical）
  标签: critical
  测试:
    过滤: guard_resume_reconstruction_always_wellformed
    层级: 集成
  当 对一组事件形状（全解析/悬挂于流末/批量中途悬挂/有正文悬挂/空）逐条重建消息
  那么 每条输出满足 tool 配对不变量（任何非空 tool_calls 的 assistant 消息，其后 tool 消息段覆盖全部 call_id）

场景: 悬挂形状被断言拦截
  测试:
    过滤: guard_resume_reconstruction_rejects_dangling
    层级: 集成
  当 向共享重建辅助喂入含悬挂 ToolCall 的形状
  那么 断言/校验拦截或净化的悬挂调用不进入任何 assistant 消息（不变量强制，非仅测试期望）

<!-- 来源: shadow-072-m1r7-invariant-guards -->
### Rule: guard-cli-prompt-symmetry — CLI 提示持久化对称性守卫

场景: 持有会话存储的注入模式均对称持久化（critical）
  标签: critical
  测试:
    过滤: guard_cli_prompt_persistence_symmetric
    层级: 集成
  当 扫描 CLI 生产源码的 agent.inject 调用点
  那么 每个生产注入点要么同路径持 user_prompt_event 持久化、要么所在模式显式声明无会话存储
  （run/interactive 对称，rpc 显式豁免并注明理由）

场景: 新增注入模式未配持久化即失败
  测试:
    过滤: guard_cli_prompt_symmetry_rejects_unpaired_inject
    层级: 集成
  假设 临时在 CLI 源码加一个无配对持久化的 agent.inject 调用点（或回放 R7 前 interactive 形态）
  当 运行 guard-cli-prompt-symmetry
  那么 该注入点被标记为违反（新增模式必须配持久化，否则守卫失败）

<!-- 来源: shadow-072-m1r7-invariant-guards -->
### Rule: guard-definition-fields-consumed — ToolDefinition 字段消费守卫

场景: 全部字段被执行路径读取（critical）
  标签: critical
  测试:
    过滤: guard_tool_definition_fields_all_consumed
    层级: 集成
  当 扫描编排器执行路径对 ToolDefinition 各字段的读取点
  那么 每个字段至少有一个执行路径读取点（name / description / input_schema / is_concurrency_safe /
  interrupt_behavior / external_output 全消费）

场景: 新增字段未消费即失败
  测试:
    过滤: guard_tool_definition_field_consumption_rejects_unread
    层级: 集成
  假设 临时在 ToolDefinition 加一个无读取点的字段（或回放 R7 前 interrupt_behavior 形态）
  当 运行 guard-definition-fields-consumed
  那么 该字段被标记为未消费（新增字段必须接线，否则守卫失败）

<!-- 来源: shadow-072-m1r7-invariant-guards -->
### Rule: guard-single-source-allowlist — 守卫白名单单源

场景: 白名单变更须显式理由（守卫自守）
  测试:
    过滤: guard_allowlist_changes_require_explicit_reason
    层级: 集成
  当 检查守卫白名单 定义，每项必须显式并注明理由
  那么 无理由的白名单项即违反（守卫自身不被静默放宽）

<!-- 来源: shadow-075-m1r8-policy-and-turn-semantics -->
### Rule: arithmetic-split-single-source — 算术展开豁免单源一致

场景: 裸位置算术展开不再拆词（critical）
  标签: critical
  测试:
    过滤: test_bare_arithmetic_expansion_not_split
    层级: 单元
  当 对 `echo $((1+1))`、`x=$((2*3))` 求值
  那么 split_segments 返回单段、classify 不因算术降级（echo 前缀保持 Safe 路径判定）

场景: 裸位置命令替换仍拆词（负例，061 不回归）
  测试:
    过滤: test_bare_command_substitution_still_splits
    层级: 单元
  当 对 `echo $(rm -rf /)` 求值
  那么 拆为多段且不放行（命令替换拆词语义不变）

场景: 双引号内行为不回归（负例）
  测试:
    过滤: test_double_quoted_arithmetic_unchanged
    层级: 单元
  当 对 `echo "$((1+1))"` 与 `echo "$(rm x)"` 求值
  那么 前者不拆、后者拆（is_command_substitution_byte 行为零变化）

场景: 两判定式结构一致（守卫）
  测试:
    过滤: test_arithmetic_exemption_single_source
    层级: 单元
  当 检查 is_control_byte 与 is_command_substitution_byte 的 `$` 分支
  那么 `$((` 豁免判定同形（fn_body 提取对比或共享辅助函数被两者调用），
  未来单边改动即失败

<!-- 来源: shadow-075-m1r8-policy-and-turn-semantics -->
### Rule: compaction-turn-id-disjoint — Compaction 事件 turn id 与真实 turn 不相交

场景: Compaction 事件使用专用 turn id（critical）
  标签: critical
  测试:
    过滤: test_compaction_event_has_dedicated_turn_id
    层级: 单元
  假设 turn_counter = N 的 AgentLoop
  当 compact_session 执行
  那么 Compaction 事件的 turn_id 不等于 `turn-{N+1}`（下一个真实 turn 的 id），
  且属于 `compact-*` 命名族

场景: 压缩后下一个真实 turn id 不受影响
  测试:
    过滤: test_turn_id_after_compaction_unaffected
    层级: 单元
  假设 压缩已发生
  当 下一条 prompt 提交并 run_turn
  那么 UserPrompt 与 TurnStarted 仍为 `turn-{N+1}`（计数器不被压缩消耗）

场景: resume 的 last_turn 不因压缩事件回退（回归）
  测试:
    过滤: test_resume_last_turn_ignores_compaction_prefix
    层级: 集成
  假设 会话含 turn-3 的 turn 事件、compact-{x} 压缩事件、turn-4 的 turn 事件
  当 resume 并计算 last_turn（turn_number max）
  那么 last_turn = 4（compact 前缀解析为 0 不参与 max）

场景: 压缩忙时返回错误不静默（错误路径）
  测试:
    过滤: test_compact_busy_returns_error
    层级: 单元
  假设 Compactor 的锁被占用（compact 并发重入）
  当 compact_session 执行
  那么 返回 CompactionFailed（Busy）错误，turn_counter 与消息 store 零变化（失败路径不产生半状态；
  066 压缩事件字段与 061 拆词矩阵零变化 —— 已冻结行为回归锚点）

<!-- 来源: shadow-076-m1r8-prefix-clone-and-persist-invariant -->
### Rule: prefix-clone-eliminated — 每 phase 复制量降为增量

场景: 命中路径不再全量克隆（critical）
  标签: critical
  测试:
    过滤: test_request_cache_hit_no_full_prefix_clone
    层级: 单元
  假设 已建立 request_cache（前缀 P 条消息）的循环，同一 turn 内 store 又追加 k 条
  当 第二次 build_request 执行
  那么 产生的请求消息 = 前缀 P + 尾部 k（内容等价断言），且新分配的消息对象数与 k 同阶
  （用计数分配器或 Arc 指针相等断言前缀段为同一份：Arc::ptr_eq 于前缀切片）

场景: 增量与全量重建字节等价（等价性，critical）
  标签: critical
  测试:
    过滤: test_incremental_request_matches_full_rebuild
    层级: 单元
  假设 多 phase turn（工具 backfill 追加消息）场景
  当 分别用增量路径与禁用缓存的重建路径构造请求
  那么 两者序列化字节完全一致（沿 068 既有 test_request_body_matches_full_rebuild 手法扩展）

场景: 缓存失效路径正确重建
  测试:
    过滤: test_request_cache_invalidation_rebuilds
    层级: 单元
  假设 缓存已建立后 store 发生 mutation（revision 变化）
  当 下一次 build_request
  那么 走重建路径且包含全部消息与系统提示（不残留旧前缀尾巴）

场景: wire 字节稳定门禁不回归（回归）
  测试:
    过滤: test_ci_guard_steady_state_prefix_stable
    层级: 单元
  当 运行 020 的 run_ci_guard 回放（既有 CI 门禁）
  那么 跨轮 wire-prefix 字节稳定断言继续通过（命中率门禁不受影响）

<!-- 来源: shadow-076-m1r8-prefix-clone-and-persist-invariant -->
### Rule: prompt-submission-single-entry — prompt 提交单点收口（类型级不变量）

场景: 生产调用点全部走单入口（critical，结构守卫）
  标签: critical
  测试:
    过滤: test_prompt_submission_single_production_entry
    层级: 单元
  当 扫描非测试生产源码中 `agent.inject(`（或 inject 的等价调用形态）
  那么 生产源码仅剩 submit_prompt 内部一个调用点（interactive/run 的散点消失）；
  扫描为 AST 级或调用点级结构断言，非字符串 contains

场景: submit_prompt 语义 = inject + 事件构造
  测试:
    过滤: test_submit_prompt_injects_and_builds_event
    层级: 单元
  假设 空 AgentLoop
  当 submit_prompt("帮我重构")
  那么 消息 store 增加一条 user 消息（等价 inject），返回事件的 kind 为 UserPrompt
  且 turn_id = next_turn_id（与后续 run_turn 对齐）

场景: 守卫能抓回散点形态（阳性证明）
  测试:
    过滤: test_prompt_entry_guard_detects_scattered_inject
    层级: 单元
  假设 合成源码含生产路径直调 inject（绕过 submit_prompt）
  当 对其运行同一结构守卫
  那么 被标记违反（守卫非 grep 字面量、能抓真实回归）

场景: 空 prompt 拒绝语义保持（错误路径）
  测试:
    过滤: test_submit_prompt_rejects_empty
    层级: 单元
  当 submit_prompt("   ")（空白）
  那么 返回 InvalidInject 错误（沿 inject 既有语义）
  <!-- lint-ack: external-io-error-strength — 本场景是纯内存参数校验（无外部 I/O 边界），mock provider 即真实边界 -->

<!-- 来源: shadow-093-m3-constant-semantics-dead-surface -->
### Rule: max-tokens-semantic-split — 输出上限与摘要上限解耦

场景: 摘要上限不挪用为会话输出上限（critical）
  标签: critical
  测试:
    过滤: test_max_tokens_default_semantic_split
    层级: 单元
  假设 一个 `max_tokens` 为 None 的 ChatRequest（anthropic 面按 shadow-144 resolved 值解析）
  当 `build_body` 构造请求体并做结构检查
  那么 anthropic 生产段不存在 `unwrap_or(SUMMARY_*)` 形态且摘要 cap 与会话输出上限为两个独立来源

场景: 显式 max_tokens 透传不变
  测试:
    过滤: test_explicit_max_tokens_passthrough
    层级: 单元
  假设 一个 `max_tokens` 为 Some(1000) 的请求
  当 `build_body` 构造请求体
  那么 `body["max_tokens"]` 为 1000

<!-- 来源: shadow-093-m3-constant-semantics-dead-surface -->
### Rule: context-window-single-source — 窗口解析链单源

场景: AgentLoop 与 Compactor 共享同一解析窗口
  测试:
    过滤: test_resolved_window_single_source_guard
    层级: 守卫
  当 守卫扫描 context/compaction/agent 非测试源码与 capability 表
  那么 core 侧不存在窗口默认常量与独立窗口字面量、字面量仅存于 shadow-provider capability 表且两装配点同源

场景: 预算推导路径零回归
  测试:
    过滤: test_budget_default_unchanged
    层级: 单元
  假设 005/066 修复后的预算基线
  当 `ContextBudget::new(128_000)` 以显式值构造
  那么 effective_window 与 autocompact_threshold 数值与既有推导完全一致（128_000 - 20_000 - 13_000 路径）

<!-- 来源: shadow-093-m3-constant-semantics-dead-surface -->
### Rule: dead-surface-removed — 死公共面清除

场景: collect_final_text 不复存在
  测试:
    过滤: test_collect_final_text_removed
    层级: 单元
  当 守卫扫描 shadow-core 源码
  那么 `collect_final_text` 符号不存在（生产与测试均无定义/引用）

场景: subagent 结果面仍经 ResultBudget
  测试:
    过滤: test_event_text_capped_to_result_budget
    层级: 单元
  假设 026 修复后的预算守卫基线
  当 既有 ResultBudget 场景执行
  那么 事件与 final_text 共享预算的原样通过（删除死 API 不影响预算面）

<!-- 来源: shadow-093-m3-constant-semantics-dead-surface -->
### Rule: anthropic-missing-usage — usage 缺失不静默

场景: message_start 缺 usage 的内容流报 MissingUsage（critical）
  标签: critical
  测试:
    过滤: test_anthropic_missing_usage_guard
    层级: 守卫
  假设 SSE 流含 message_start（无 usage 字段）+ text delta + message_stop
  当 流被消费完毕
  那么 终态产出 `ProviderError::MissingUsage`（020 诊断不缺轮）

场景: 空流保持非流响应错误优先
  测试:
    过滤: test_anthropic_empty_stream_badframe_first
    层级: 单元
  假设 SSE 流零 data 帧
  当 流被消费
  那么 错误为 BadFrame（"stream ended without any SSE data payload"）且不是 MissingUsage

场景: 正常流 usage 存在零回归
  测试:
    过滤: test_anthropic_usage_mapping
    层级: 单元
  假设 M3 R2 修复后的标准流基线（message_start 携带 usage）
  当 既有 usage 场景执行
  那么 单 Usage 帧断言原样通过（守卫不误伤正常流）

<!-- 来源: shadow-093-m3-constant-semantics-dead-surface -->
### Rule: cjk-weighted-estimate — CJK 加权估算

场景: 纯拉丁估算逐值零回归（critical）
  标签: critical
  测试:
    过滤: test_estimate_tokens_ascii_unchanged
    层级: 单元
  假设 输入集合 {"hello world", "" + 长拉丁文本, "a"}
  当 `estimate_tokens` 执行
  那么 每项结果等于 chars/4 向上取整（与改造前逐值相等）

场景: 纯 CJK 估算 1 char/token
  测试:
    过滤: test_estimate_tokens_cjk_weighted
    层级: 单元
  假设 输入为 100 个 CJK 表意字符
  当 `estimate_tokens` 执行
  那么 结果为 100（不是 25）

场景: 混排文本分段加权
  测试:
    过滤: test_estimate_tokens_mixed_script
    层级: 单元
  假设 输入为 50 个拉丁字符 + 30 个 CJK 字符
  当 `estimate_tokens` 执行
  那么 结果为 ceil(50/4) + 30

<!-- 来源: shadow-093-m3-constant-semantics-dead-surface -->
### Rule: thinking-delta-passthrough — 思考内容透传

场景: thinking_delta 作为 Text 产出（critical）
  标签: critical
  测试:
    过滤: test_anthropic_thinking_delta_text_passthrough
    层级: 单元
  假设 SSE 流含 content_block_start(type=thinking) + 两个 thinking_delta + content_block_stop + 后续 text_delta
  当 流被消费
  那么 thinking 増量按到达序产出 Text chunk 且后续 text delta 照常产出

场景: signature_delta 不产出 chunk
  测试:
    过滤: test_anthropic_signature_delta_silent
    层级: 单元
  假设 SSE 流含 signature_delta 帧
  当 流被消费
  那么 不产生对应 chunk 且流正常结束

场景: 标准流零回归
  测试:
    过滤: test_anthropic_ping_keeps_tool_accumulator
    层级: 单元
  假设 052/089 修复后的解析器基线
  当 既有解析器场景全量执行
  那么 ping 保留累积器 / EOF flush / BadFrame 家族原样通过（新增字段不破坏既有解析路径）

<!-- 来源: shadow-097-m3-subagent-result-budget -->
### Rule: single-charge-budget — 每字节恰好计费一次，final 为已计费用的视图

场景: final 来自截断后事件流，不重复计费（critical）
  标签: critical
  测试:
    过滤: test_final_text_derived_from_capped_events_not_double_charged
    层级: 单元
  假设 一个产出 4000 字符 assistant 文本的子代理（≈1000 token）
  当 run 该子代理并注入 final 到父会话
  那么 注入的 [subagent result] 含完整（或按 1000-token 预算截断的）内容而非空
  并且 事件流 TextDelta 与注入 final 合计 ≤ 1000 token 预算（不双计）

场景: 纯 tool 无文本 → final 独立回退预算可达
  测试:
    过滤: test_tool_only_turn_final_survives_independent_budget
    层级: 单元
  假设 子代理某轮仅发出 tool 调用、无文本 delta
  当 注入 final（回退路径）
  那么 final 经独立预算仍完整到达（不被同预算先前事件耗尽而清空）

场景: 每字节一次守卫（critical）
  标签: critical
  测试:
    过滤: test_result_budget_charges_bytes_once
    层级: 单元
  当 同一文本先后经 cap_events（其 TextDelta）与 final 注入
  那么 总消耗 ≤ 该文本单次 token 计费（不对同一字节双扣）

场景: 026 结果封顶零回归
  测试:
    过滤: test_result_capped_1000
    层级: 单元
  当 5000 字符拉丁输入经 ResultBudget 处理
  那么 截断到约定 token 帽对应长度（拉丁 4 字符/token 语义不变）

<!-- 来源: shadow-097-m3-subagent-result-budget -->
### Rule: cjk-weighted-budget — 预算按 CJK 加权 token 计费

场景: CJK 子代理结果不 4× 欠收（critical）
  标签: critical
  测试:
    过滤: test_cjk_result_budget_weighted
    层级: 单元
  假设 一个产出 3600 汉字（≈3600 token）的子代理
  当 其事件流与 final 经 ResultBudget 处理
  那么 注入父会话的合计 ≤ 1000 token 预算（按 CJK 1 token/字截断）
  而不是 3600 字符全量注入

场景: 拉丁输入预算语义零回归（critical）
  标签: critical
  测试:
    过滤: test_latin_result_budget_unchanged
    层级: 单元
  当 5000 字符纯拉丁输入经 ResultBudget 处理
  那么 截断行为与原 chars/4（3600 字符=900 token）语义一致
  （CJK 加权对非 CJK 输入不可见）

场景: 截断不切断多字节字符
  测试:
    过滤: test_truncation_stays_on_char_boundary
    层级: 单元
  假设 含 CJK/emoji/组合字符的文本
  当 take 截断到剩余预算
  那么 结果始终为合法 UTF-8（字符边界处切断，不产生孤立 continuation byte）

<!-- 来源: shadow-098-m3-compaction-summary-cap-enforcement -->
### Rule: truncate-cjk-weighted — 摘要截断按 estimate_tokens 加权口径执行

场景: 纯 CJK 摘要截断到 cap（critical）
  标签: critical
  测试:
    过滤: test_truncate_tokens_cjk_capped
    层级: 单元
  假设 一个 `"中".repeat(80_000)` 的纯 CJK 文本（≈80_000 token，旧口径 20k 帽全量
    进入）
  当 truncate_tokens(text, 20_000)
  那么 结果 ≤ 20_000 字符（≈20_000 token，CJK 1 字/token）
  并且 estimate_tokens(截断结果) ≤ 20_000
  （不再 80_000 token 全量进入，cap 在 CJK 下真实生效）

场景: 拉丁输入截断零回归（critical）
  标签: critical
  测试:
    过滤: test_truncate_tokens_latin_unchanged
    层级: 单元
  当 纯拉丁文本经 truncate_tokens(text, cap)
  那么 截断长度与旧 `cap*4` 字符规则完全相同（CJK 加权对非 CJK 不可见）

场景: 截断不切断多字节字符
  测试:
    过滤: test_truncate_tokens_char_boundary
    层级: 单元
  假设 含 CJK/emoji 的文本
  当 truncate_tokens 截断
  那么 结果为合法 UTF-8（字符边界截断）

<!-- 来源: shadow-098-m3-compaction-summary-cap-enforcement -->
### Rule: session-memory-applies-cap — session-memory 与 full 策略上限一致

场景: session-memory 摘要施加 SUMMARY_CAP_TOKENS（critical）
  标签: critical
  测试:
    过滤: test_session_memory_summary_capped
    层级: 单元
  假设 磁盘 summary.md 远大于 20k token（如 500k 字节拉丁文本）
  当 compact() 走 session-memory 策略
  那么 进入上下文的 summary ≤ 20_000 token（按 estimate_tokens 计量）
  而不是整份 500k 原样携带（压缩后上下文 > 压缩前）

场景: 最小保真门在截断前判定
  测试:
    过滤: test_session_memory_min_gate_before_truncate
    层级: 单元
  假设 磁盘 summary 超最小保真门（≥10k / ≥5 行）但内容可超 cap
  当 compact() 判定采用 session-memory
  那么 因超最小门而被采用，且随后截断到 cap
  （保真门与上限是两个正交判定，顺序为先门后 cap）

场景: session-memory cap 一致性守卫（critical）
  标签: critical
  测试:
    过滤: test_session_memory_and_full_share_cap
    层级: 单元
  当 同一超 cap 摘要分别经 session-memory 与 full 策略
  那么 两策略进上下文的 summary token 均 ≤ SUMMARY_CAP_TOKENS
  （两分支上限一致，不出现一个截断一个不截断）

<!-- 来源: shadow-098-m3-compaction-summary-cap-enforcement -->
### Rule: compact-cap-single-source — 摘要 cap 单源

场景: compaction 仅摘要帽一处独立 20k 字面量（critical）
  标签: critical
  测试:
    过滤: test_compaction_cap_single_source
    层级: 单元
  当 结构守卫扫描 compaction 非测试源码
  那么 与 SUMMARY_CAP_TOKENS 分离的第二处独立 `20_000` 摘要 cap 字面量不存在
  （172 的 `COMPACT_KEEP_TOKENS` 是保留预算的语义槽、非摘要帽，其与摘要帽
  合计受 173 的 COMPACT_BASE_MAX_TOKENS 上限约束——两常量各钉各的语义，
  守卫允许恰好两处且必须各自出现在具名 const 定义行，防第三处漂移）

场景: 摘要 cap 20k 零回归
  测试:
    过滤: test_summary_cap_20k
    层级: 单元
  当 200 轮拉丁长会话经 compact()
  那么 摘要 token ≤ SUMMARY_CAP_TOKENS（按 estimate_tokens 计量）

<!-- 来源: shadow-099-m3-role-alternation-after-failure -->
### Rule: failure-injects-assistant — 失败轮次注入 assistant 错误消息维持交替

场景: provider 失败后下轮 user 上方有 assistant（critical）
  标签: critical
  测试:
    过滤: test_failed_turn_injects_assistant_error_message
    层级: 集成
  假设 一个必失败的 provider（第 1 轮返回 provider 错误）
  当 第 1 轮 run_turn 失败，随后第 2 轮 inject(user) 并 run_turn
  那么 第 2 轮请求的 messages 中 user(B) 之前存在一条 role=assistant 文本消息
  并且 该 assistant 消息内容含失败描述
  （无 `[user, user]` 相邻）

场景: EmptyResponse 也注入（critical）
  标签: critical
  测试:
    过滤: test_empty_response_injects_assistant
    层级: 单元
  假设 一个返回空流（无文本无工具）的 provider
  当 该轮 run_turn
  那么 注入 assistant 错误消息（EmptyResponse 亦为失败态）

（修订 2026-08-23：原「ToolIterationsExhausted 注入」场景随迭代硬帽机制整体删除——耗尽错误不复存在，
注入路径由其余失败态覆盖；见修复合约 shadow-143。）

<!-- 来源: shadow-099-m3-role-alternation-after-failure -->
### Rule: no-inject-guard — 取消/超时路径不注入

场景: Cancelled / whole-turn 超时不注入
  测试:
    过滤: test_cancel_and_timeout_do_not_inject_assistant
    层级: 单元
  当 外部 cancel 或 whole-turn 超时终止 drive_turn
  那么 messages 不被追加 assistant 错误占位
  （drive_turn future 被 drop 不执行到注入点；注入路径仅覆盖 drive_turn 内可达的
  失败返回）
<!-- lint-ack: external-io-error-strength — Cancelled/whole-turn 超时是调度层取消语义（future drop）而非传输 I/O 失败，行为钉定在 drive_turn 注入点，假 provider 即真实 seam -->

<!-- 来源: shadow-099-m3-role-alternation-after-failure -->
### Rule: dedup-and-sent — 注入去重且标记 sent

场景: drive_turn 注入去重
  测试:
    过滤: test_failure_injection_deduplicated
    层级: 单元
  假设 drive_turn 在注入点被多次触发（防御重入）
  当 注入 assistant 错误消息
  那么 末条已是同轮注入的占位时不重复追加

场景: 注入消息标记 sent 进入下一轮请求
  测试:
    过滤: test_injected_assistant_marked_sent
    层级: 单元
  当 失败注入后检查 MessageStore 状态
  那么 注入的 assistant 消息已被标记 sent（005 不变性：进入下一轮 wire 前缀）

<!-- 来源: shadow-102-m3-compaction-production-trigger -->
### Rule: auto-compaction-trigger — 自动压缩在生产轮次触发

场景: 超阈值上下文自动压缩（critical）
  标签: critical
  测试:
    过滤: test_auto_compaction_fires_in_turn
    层级: 集成
  假设 一个估算 token 超 autocompact_threshold 的会话与注入的 default Compactor
  当 run_turn 起始驱动
  那么 先跑一次 compact()，messages 被压缩摘要替换
  并且 产生 Compaction 事件与 post-compact 标记（下一轮排除出稳态窗）

场景: 单轮一次压缩上限
  测试:
    过滤: test_auto_compaction_once_per_turn
    层级: 单元
  假设 超阈值且压缩后摘要仍高于阈值
  当 同轮自动压缩
  那么 仅压缩一次（不重复压同轮，避免无界循环）

场景: 压缩失败尽力而为不中止轮
  测试:
    过滤: test_auto_compaction_busy_skips_not_aborts
    层级: 单元
  当 Compactor mutex 忙（Busy）或摘要生成失败
  那么 跳过自动压缩，正式 provider 请求继续（不中止整轮）

<!-- 来源: shadow-102-m3-compaction-production-trigger -->
### Rule: micro-compaction-trigger — 时间基微压缩在生产触发

场景: 空闲超时微压缩触发（critical）
  标签: critical
  测试:
    过滤: test_micro_compaction_fires_in_turn
    层级: 集成
  假设 最后 assistant 消息在 TIME_BASED_IDLE 之前且注入的 Compactor
  当 run_turn 起始驱动
  那么 先跑 micro_compact 用其 messages 替换会话并标记 post-compact
  并且 丢弃陈旧轮尾、保留最新交换（027 语义）

场景: 微压缩短路自动压缩
  测试:
    过滤: test_micro_compaction_short_circuits_auto
    层级: 单元
  当 微压缩已触发（返回 Some）
  那么 同轮不再跑自动压缩（顺序：微压缩先行并短路）

场景: 微压缩孤儿工具结果守卫
  测试:
    过滤: test_micro_compaction_never_orphans_tool_results
    层级: 集成
  当 时间基微压缩在工具交换边界触发
  那么 不产生孤儿 tool_result（027 既有守卫在生产驱动下同样成立）

场景: 角色修复只按头下插入平移重建边界
  测试:
    过滤: test_alternation_head_shift_counts_only_fillers_below_head
    层级: 单元
  假设 头界之上有 `[user, user]` 相邻对被插 filler 修复
  当 修复应用
  那么 重建头边界只按头边界之下的插入数平移（全店净增计账已废除）

场景: 修复与微压缩多轮组合后 wire 良构
  测试:
    过滤: test_alternation_filler_drift_never_dangles_across_micro_rounds
    层级: 单元
  假设 头块保护多call工具组且追加轮含注入提醒 user 簇
  当 反复角色修复与两轮空闲微压缩
  那么 每个 announcer 的全部 call id 均被紧随 tool 消息应答且头边界保持头段语义

<!-- 来源: shadow-102-m3-compaction-production-trigger -->
### Rule: ordering-and-reuse — 驱动顺序与装配单点

场景: 装配经 CLI 共享单点
  测试:
    过滤: test_build_agent_wires_compactor
    层级: 单元
  当 审查 CLI build_agent
  那么 三模式经同一装配点把 Compactor 注入 AgentLoop（与 subagent 装配同点，
    不存在第三处零散注入）

场景: 027 既有压缩场景零回归
  测试:
    过滤: test_auto_compaction_trigger
    层级: 单元
  当 027 既有压缩/微压缩场景执行
  那么 原语义原样通过（驱动为新层，不改变压缩算术语义）

<!-- 来源: shadow-124-m4-ssh-tool-gate-boundary-class -->
### Rule: validate-before-dial — 拨号前完成参数校验
场景: 未知动作零拨号（critical）
  测试:
    过滤: test_ssh_tool_unknown_action_no_dial
    层级: 单元
  假设 测试缝计数拨号次数
  当 调用 `SshTool::run` 传入未知动作 "foobar"
  那么 返回参数错误（点名未知动作，`test_ssh_tool_unknown_action_no_dial` 断言）
  并且 拨号计数为 0

场景: 缺参零拨号
  测试:
    过滤: test_ssh_tool_missing_arg_no_dial
    层级: 单元
  假设 测试缝计数拨号次数
  当 调用 ssh 工具传入动作 "read" 且无 path 字段
  那么 返回参数错误（点名缺失键 "path"，`test_ssh_tool_missing_arg_no_dial` 断言）
  并且 拨号计数为 0

<!-- 来源: shadow-124-m4-ssh-tool-gate-boundary-class -->
### Rule: full-action-gate — 三动作全过同一权限管线
场景: read 被拒绝规则拦截
  测试:
    过滤: test_ssh_tool_read_permission_pipeline
    层级: 单元
  假设 权限门拒绝 "ssh read" 目标
  当 调用 ssh 工具传入动作 "read" 与受限路径
  那么 返回权限拒绝错误（`PermissionGate` 评估与 exec 同管道，`test_ssh_tool_read_permission_pipeline`
      断言）

场景: 三动作家族全表
  测试:
    过滤: test_ssh_tool_gate_family_table
    层级: 单元
  假设 权限门对 "ssh" 前缀命令全部拒绝
  当 依次调用 exec/read/write 三动作
  那么 三动作均返回权限拒绝错误（无一绕过，`test_ssh_tool_gate_family_table` 断言）

场景: write 评估文本同构
  测试:
    过滤: test_ssh_tool_write_permission_text
    层级: 单元
  假设 权限门捕获评估文本
  当 调用 ssh 工具传入动作 "write" 与路径 "/tmp/x"
  那么 评估文本等于 "ssh write /tmp/x"（无伪造占位，`test_ssh_tool_write_permission_text` 断言）

<!-- 来源: shadow-124-m4-ssh-tool-gate-boundary-class -->
### Rule: sandbox-boundary-refusal — 沙箱激活即显式拒绝
场景: 沙箱激活时拒绝执行
  测试:
    过滤: test_ssh_tool_rejects_when_sandbox_active
    层级: 单元
  假设 上下文挂载沙箱门
  当 调用 ssh 工具任意动作
  那么 返回明确错误（点名 sandbox 与 ssh 互斥并给出指导）
  并且 拨号计数为 0

<!-- 来源: shadow-124-m4-ssh-tool-gate-boundary-class -->
### Rule: session-reuse — 上下文内会话复用
场景: 同上下文多次调用复用会话
  测试:
    过滤: test_ssh_tool_session_reused
    层级: 单元
  假设 测试缝计数拨号次数
  当 同上下文内连续调用 exec/read/write
  那么 拨号计数为 1（`test_ssh_tool_session_reused` 断言会话槽缓存）

场景: 拨号失败不缓存
  测试:
    过滤: test_ssh_tool_session_failure_not_cached
    层级: 单元
  假设 测试缝首次拨号失败、后续成功
  当 第一次调用返回连接错误后再次调用
  那么 第二次调用重新拨号并成功（`test_ssh_tool_session_failure_not_cached` 断言）

场景: 连接中断丢弃缓存（critical）
  测试:
    过滤: test_ssh_tool_session_evicted_on_exec_error
    层级: 单元
  假设 测试缝首次拨号成功、exec 返回连接错误、后续拨号成功
  当 第一次 exec 返回连接错误后再次调用
  那么 第二次调用重新拨号并成功（`test_ssh_tool_session_evicted_on_exec_error` 断言缓存槽已清空）

场景: with_ssh 注入点完整装配
  测试:
    过滤: test_ssh_context_with_ssh_wires_slot
    层级: 单元
  当 经 `with_ssh` 注入端点
  那么 上下文同时携带端点与会话槽（`test_ssh_context_with_ssh_wires_slot` 断言槽存在）

场景: subagent 子上下文复制 ssh
  测试:
    过滤: test_subagent_context_carries_ssh
    层级: 单元
  假设 父上下文携带 ssh 端点与会话槽
  当 构造 subagent 子上下文
  那么 子上下文 ssh 端点与父相同（`test_subagent_context_carries_ssh` 断言复制纪律）

场景: 生产装配的子上下文携带全部继承面
  测试:
    过滤: test_wire_assembly_child_context_carries_inherited_faces
    层级: 单元
  假设 父上下文经生产装配点（interactive/run/rpc/serve/SDK 共用的
    `wire_runtime_capabilities_tuned`）完整装配 ssh/ssh_session/web_search/
    file_history/lsp_edit/approval
  当 经该装配构造 runtime 并取 `child_context_for`
  那么 子上下文逐面携带上述继承字段（[2026-09-25 评审修订 AG-1] 原装配把 base 裁成
    6 字段，继承断言只有直连 `SubagentRuntime::new` 的测试覆盖、生产路径全绿假象；
    base 改父上下文整体副本形态，本场景走生产装配钉住「字段映射」之外的「装配」层；
    156 web 继承 / 193 子代理编辑进检查点 / 169 共享审批门 同受益于此守卫）

<!-- 来源: shadow-124-m4-ssh-tool-gate-boundary-class -->
### Rule: eval-text-shape — 评估文本形态与单行化
场景: exec 评估文本带工具前缀
  测试:
    过滤: test_ssh_tool_exec_permission_text
    层级: 单元
  假设 权限门捕获评估文本
  当 调用 ssh 工具传入动作 "exec" 与命令 "ls"
  那么 评估文本等于 "ssh exec ls"（`test_ssh_tool_exec_permission_text` 断言前缀形态）

场景: 换行 path 单行化
  测试:
    过滤: test_ssh_tool_path_singlelined_in_evaluation
    层级: 单元
  假设 权限门捕获评估文本
  当 调用 ssh 工具传入动作 "read" 与含换行的 path
  那么 评估文本为单行（控制字符替换为空格，`test_ssh_tool_path_singlelined_in_evaluation` 断言）

<!-- 来源: shadow-124-m4-ssh-tool-gate-boundary-class -->
### Rule: zero-regression — 121 行为不变
场景: 121 既有场景原样通过
  测试:
    过滤: test_ssh_tool_permission_pipeline
    层级: 单元
  当 运行 121 的 `test_ssh_tool_registered_in_registry` / `test_ssh_tool_without_config_errors` /
      `test_ssh_tool_permission_pipeline` / `test_ssh_tool_output_sanitized` / `test_ssh_wiring_guard` 场景
  那么 全部原样通过（注册可达、无配置错误、exec 管道、清洗管道、接线守卫不变）

<!-- lint-ack: verification-metadata-suggestion — 拨号计数/评估文本捕获由测试缝计算验证 -->
<!-- lint-ack: bdd-rule-grouping — 场景按机制规则（校验/门禁/边界/复用/回归）分组 -->

<!-- 来源: shadow-127-m4-child-output-cap-drain-semantics -->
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

场景: 沙箱同构语义
  测试:
    过滤: test_sandbox_large_output_success
    层级: 集成
  假设 LocalDirect 沙箱运行输出 200KiB 后自然结束的命令
  当 经 Sandbox::run 收集
  那么 返回 exit_code=0 且输出含截断 marker（操作未被中止）

<!-- 来源: shadow-127-m4-child-output-cap-drain-semantics -->
### Rule: deadline-authority — 期限权威与收割有界
场景: 生产路径内层期限先于外层 drop（critical）
  测试:
    过滤: test_bash_deadline_inner_returns_partial
    层级: 单元
  假设 orchestrator 以 ctx.timeout=500ms 执行 bash `yes`（带唯一 token）
  当 工具执行完成
  那么 结果为携带截断 marker 的有界错误输出（非 Inline "tool timed out"——`REAP_RESERVE`
      使内层期限先于外层触发，部分输出得以返回）
  并且 pgrep 断言流式进程已经组杀终止

场景: daemonize 形状收割有界
  测试:
    过滤: test_collect_child_output_daemonize_reap_bounded
    层级: 单元
  假设 命令关闭自身 stdio 后继续运行（`exec >&- 2>&-; sleep 2`）且 run_timeout=300ms
  当 经 collect_child_output 收集
  那么 timed_out=true（EOF 后收割受 `timeout_at` 期限约束）
  并且 总耗时 < 1s（收集总时长 ≤ run_timeout - REAP_RESERVE + 误差）

场景: 沙箱收割期限触发组杀
  测试:
    过滤: test_sandbox_daemonize_reap_deadline
    层级: 集成
  假设 LocalDirect 沙箱以 run_timeout=300ms 运行 `sh -c "exec >&- 2>&-; sleep 1300"`
  当 收集期限在收割阶段触发
  那么 返回 deadline 错误（timed_out 路径，非固定 30s 等待）
  并且 pgrep 断言 sleep 已被进程组守卫终止（126 收割触发点）

<!-- 来源: shadow-127-m4-child-output-cap-drain-semantics -->
### Rule: gate-timeout-wiring — 沙箱 gate 期限注入
场景: gate exec 期限可注入
  测试:
    过滤: test_gate_exec_timeout_injectable
    层级: 集成
  假设 CoreSandboxGate 包装 LocalDirect 沙箱
  当 以 timeout=300ms 调用 gate.exec("sleep 5", cwd, timeout)
  那么 返回 deadline 错误且耗时 < 2s（`SandboxGate::exec` 经参数注入期限，
      非固定 `SANDBOX_RUN_TIMEOUT` 30s）

<!-- 来源: shadow-127-m4-child-output-cap-drain-semantics -->
### Rule: streaming-bounded-by-run-timeout — 流式命令经运行超时终止
场景: 流式命令有界返回且最终被杀灭
  测试:
    过滤: test_local_shell_streaming_run_timeout
    层级: 单元
  假设 命令无限输出（`yes`）且工具超时为 500ms
  当 经 local_shell 收集
  那么 返回 success=false
  并且 输出 ≤ cap + marker 长度且含截断 marker
  并且 pgrep 断言 yes 已终止（经超时路径组杀）

场景: 截断后继续排空的输出量不回流
  测试:
    过滤: test_collect_child_output_drain_discards
    层级: 单元
  假设 命令先输出 200KiB 再输出 200KiB（有限，`awk 'BEGIN{for(i=0;i<200000;i++)print}'`）
  当 经 collect_child_output 收集
  那么 返回输出 ≤ cap + marker 长度（排空阶段数据被丢弃，不回流缓冲）
  并且 success=true、exit_code=0

<!-- 来源: shadow-127-m4-child-output-cap-drain-semantics -->
### Rule: hooks-in-family — hooks 收集入 cap 家族（分离面形状）
场景: hook 输出超限截断且 hook 正常完成
  测试:
    过滤: test_hook_run_output_capped
    层级: 集成
  假设 hook 命令输出 200KiB 后以退出码 0 结束
  当 经 run_process 收集
  那么 返回输出 ≤ 每流 cap + marker 长度且含截断 marker（分离面每流独立 cap）
  并且 hook 退出码为 0（截断不改变退出码语义）

<!-- 来源: shadow-127-m4-child-output-cap-drain-semantics -->
### Rule: lua-in-family — lua 进程收集入 cap 家族
场景: lua 进程输出有界截断且成功保留
  测试:
    包: shadow-lua
    过滤: test_shadow_process_output_capped
    层级: 单元
  假设 lua 脚本执行 `shadow.process.run_with_timeout("yes | head -c 200000", 5)`
      （有限 200KB 输出，超每流 cap）
  当 经 spawn_reader 收集
  那么 成功返回（截断不是失败）且输出 ≤ 64KiB + marker 长度
  并且 输出含截断 marker

<!-- 来源: shadow-127-m4-child-output-cap-drain-semantics -->
### Rule: family-guard — 家族守卫四面扫描（常量单源）
场景: 家族守卫扫描面与常量单源
  测试:
    过滤: test_child_output_collection_guard
    层级: 集成
  当 检查 core/sandbox/hooks/lua 四面生产源码
  那么 无裸 `wait_with_output` / 无 cap 的收集面（四面同族必红规则）
  并且 cap 常量与截断 marker 单源于 `shadow-protocol`（`CHILD_OUTPUT_CAP_BYTES` /
  `TRUNCATION_MARKER`），core 与 hooks 与 lua 均消费同一常量、不再持有文本孪生

<!-- 来源: shadow-127-m4-child-output-cap-drain-semantics -->
### Rule: zero-regression-127 — 122/043 行为不变（目标行为更新除外）
场景: 122 既有场景原样通过
  测试:
    过滤: test_local_shell_output_capped
    层级: 单元
  当 运行 122 的流式 cap 场景
  那么 原样通过（`test_local_shell_output_capped`、`test_shell_infinite_output_truncated`、
      `test_sandbox_unbounded_output_capped` 有界返回与死亡断言不变）

场景: 043 超时组杀期望更新为目标行为
  测试:
    过滤: test_bash_timeout_kills_child
    层级: 单元
  当 orchestrator 以 200ms 超时执行 bash `sleep 3600`
  那么 结果为优雅超时路径（错误输出而非 Inline "tool timed out"）
  并且 pgrep 断言 sleep 孙进程已被组杀（043 孤儿纪律不回归）

<!-- lint-ack: verification-metadata-suggestion — 输出长度/标记/退出码/耗时由命令夹具与 Instant 计算验证 -->
<!-- lint-ack: bdd-rule-grouping — 场景按机制规则（有限成功/期限权威/gate 接线/流式超时/家族/回归）分组 -->
<!-- lint-ack: decision-coverage — cap 两形状与家族守卫两决策的场景实际存在（hook capped 场景明示分离面每流 cap、family-guard 场景覆盖四面扫描面与常量单源），匹配器只扫决策首行 backtick 与场景步骤文本故未命中 -->
<!-- lint-ack: observable-decision-coverage — 同上：family-guard 场景即该决策的可观测验证（守卫扫描面红绿+常量单源消费面核对） -->
<!-- lint-ack: external-io-error-strength — gate 期限注入场景用真实 LocalDirect 沙箱执行 sleep 5 并以耗时断言验证，非 mock -->

<!-- 来源: shadow-129-m4-bash-shell-command-prefix -->
### Rule: prefix-prepended — 配置前缀后命令拼接执行
场景: 前缀保留 shell 环境（真实执行实证）
  测试:
    过滤: test_bash_command_prefix_sources_env
    层级: 单元
  假设 `tools.bash.command_prefix` = `. /tmp/prefix_rc && export SHADOW_PREFIX=1`（prefix_rc 含 alias/env）
  当 bash 工具执行 `echo "$SHADOW_PREFIX"` 且 sandbox 为 LocalDirect
  那么 输出含 `1`（prefix 真实进入 shell 执行——非拼接字符串断言，是 shell 内环境实证）
  并且 拼接形态为 `{prefix}\n{command}` 同一 `sh -c` 输入（无转义包裹）

场景: 无配置零回归
  测试:
    过滤: test_bash_no_prefix_default
    层级: 单元
  假设 未配置 `tools.bash.command_prefix`
  当 bash 工具执行命令
  那么 命令原样执行（prefix 默认空；既有 bash 场景原样通过）

<!-- 来源: shadow-129-m4-bash-shell-command-prefix -->
### Rule: prefix-trusted-not-classified — 前缀不参与用户命令启发式分类
场景: 启发式仅对模型命令
  测试:
    过滤: test_bash_command_prefix_permission_scope
    层级: 单元
  假设 模型 command 含危险关键词、prefix 为普通环境加载语句
  当 权限门评估该次 bash 调用
  那么 判定（allow/deny/ask）仅基于模型 command——prefix 不放大也不掩盖 command 的分类
      （启发式输入 = 拼接前的 command）

<!-- 来源: shadow-129-m4-bash-shell-command-prefix -->
### Rule: security-key — 前缀键安全敏感（项目层不可覆盖）
场景: 项目层覆盖被拒
  测试:
    过滤: test_bash_command_prefix_is_security_key
    层级: 单元
  假设 项目层 shadow.toml 设置 `tools.bash.command_prefix`
  当 合并配置层
  那么 该覆盖被拒（`SecurityKey::BashCommandPrefix` 分类生效；仓库内 shadow.toml 不得向
      bash 工具注入 shell 代码，contract 033 注入面）

<!-- 来源: shadow-129-m4-bash-shell-command-prefix -->
### Rule: sandbox-consistent — 拼接后整体受沙箱约束
场景: 沙箱内前缀受限
  测试:
    过滤: test_bash_command_prefix_sandbox_boundary
    层级: 集成
  假设 沙箱启用（Bubblewrap）且前缀尝试读取沙箱外路径（如 `/etc/shadow`）
  当 bash 工具执行
  那么 该读取失败（prefix 不绕过 contract 032 边界；沙箱执行拼接后整体命令）

<!-- 来源: shadow-129-m4-bash-shell-command-prefix -->
### Rule: output-surface-unchanged — 拼接不改输出管道
场景: 拼接后输出面回归护栏
  测试:
    过滤: test_bash_command_prefix_output_surface
    层级: 单元
  假设 配置前缀使 bash 工具输出超 cap（或含未清洗的外部内容）
  当 bash 工具执行
  那么 截断 marker / sanitize / 退出码语义与无前缀完全一致（contract 122/126/127/033 输出
      家族行为不变——本合约只改输入拼接，不改输出管道）

<!-- 来源: shadow-133-m4-tool-deadline-spawn-race-fix -->
### Rule: deadline-anchored — 排空 deadline 锚定于 spawn 之前
场景: inner deadline 不随 spawn 后移（确定性回归测试）
  测试:
    过滤: test_collect_child_output_deadline_anchored_before_spawn
    层级: 单元
    替身: 真实 sh 子进程 + 注入式 80ms 延迟
  假设 `collect_child_output` 的 `deadline: tokio::time::Instant` 锚定为 now + 100ms
      （200ms run_timeout 减 100ms reserve，2026-09-15 再修订公式）
  当 以真实 `sh -c "sleep 3719"` 子进程 spawn，随后 sleep 80ms（本机实测 spawn 延迟量级）再收集
  假设 子进程命令为 `sh -c "sleep 3719"`（长时间存活、无输出）
  那么 collect 在 ≈100ms（锚定时刻）返回 timed_out=true——deadline 不被 spawn 延迟后移，
      返回时刻不受注入延迟影响（断言窗口宽松：< 600ms 且不早于锚定前）

场景: 慢 spawn 下 graceful 路径仍胜（原失败回归）
  测试:
    过滤: test_bash_timeout_kills_child
    层级: 集成
  假设 ctx.timeout=500ms 且 spawn 延迟 ≥ 50ms（本机实测 62~196ms，任何 reserve 被吃光的机器；
      预算须清过 spawn 延迟——spawn 阻塞 async worker，inner 在 spawn 完成前无法触发）
  假设 工具命令为 `sh -c "sleep 3719"`（唯一性探针 token，pgrep 不误配环境）
  当 orchestrator 执行该命令
  那么 结果不含「tool timed out」（inner graceful 先于 outer drop），ok=false，组杀后
      `pgrep sleep 3719` 无残留（断言原样保留）

场景: 慢 spawn 下截断 marker 仍胜（原失败回归）
  测试:
    过滤: test_bash_deadline_inner_returns_partial
    层级: 集成
  假设 ctx.timeout=500ms 且 spawn 延迟 ≥ 50ms
  假设 工具命令为 `sh -c "yes 127auth-tk"`（immortal 流式生产者）
  当 orchestrator 执行该命令
  那么 结果含截断 marker、不含「tool timed out」（graceful partial-output 路径可达），
      组杀无残留（断言原样保留）

场景: 既有 128 期限语义不回归
  测试:
    过滤: test_collect_child_output_daemonize_reap_bounded
    层级: 单元
  假设 守护化命令（stdio 立即 EOF 但进程存活）且 run_timeout=300ms
  当 以 spawn 前锚定的 deadline 收集
  那么 timed_out=true 且总耗时 < 1s（reap 仍受同一 deadline 约束，不悬挂）

场景: 既有 128 grace 语义不回归
  测试:
    过滤: test_collect_child_output_post_cap_grace_kills_immortal
    层级: 单元
  假设 10s 期限下 immortal 生产者 `yes`
  当 以 spawn 前锚定的 deadline 收集
  那么 post-cap grace（2s 窗口）仍先于 run deadline 中止、truncated=true（grace 时序不变）

场景: 既有 cap 排空语义不回归
  测试:
    过滤: test_collect_child_output_drain_discards
    层级: 单元
  当 以 spawn 前锚定的 deadline（10s）收集有限超量命令
  那么 退出码保留（Ok(0)）、截断 marker 盖章、drained 字节不重入 buffer（127 断言原样）

<!-- 来源: shadow-143-m4-turn-boundary-no-hard-ceiling -->
### Rule: unbounded-loop — 主循环无轮次上限

场景: 超过旧帽值的工具迭代持续执行（critical）
  标签: critical
  测试:
    过滤: test_tool_iterations_unbounded_beyond_legacy_cap
    层级: 单元
  假设 脚本化 provider 连续返回超过旧帽值（10）次数的工具调用后返回纯文本
  当 `run_turn` 运行至终局
  那么 全部工具调用被执行、无 `tool_iterations_exhausted` 错误事件且以正常文本结束

场景: 生产段无迭代硬帽残留
  测试:
    过滤: test_no_tool_iteration_ceiling_artifacts
    层级: 单元
  当 对 agent 模块生产代码段做结构检查
  那么 不存在 `MAX_TOOL_ITERATIONS` 常量、`ToolIterationsExhausted` 变体与
    `"tool_iterations_exhausted"` 字面量

<!-- 来源: shadow-143-m4-turn-boundary-no-hard-ceiling -->
### Rule: turn-timeout-opt-in — 整轮超时默认关闭

场景: 默认构造无整轮超时（critical）
  标签: critical
  测试:
    过滤: test_default_agent_loop_has_no_turn_timeout
    层级: 单元
  假设 `AgentLoop::new` 默认构造且 provider phase 持续缓慢流式
  当 检查 `turn_timeout` 并运行超过旧默认时长（2 分钟语义等价物）的 turn
  那么 `turn_timeout` 为 `None` 且 turn 不被整轮墙钟终止

场景: 显式 opt-in 超时仍生效
  测试:
    过滤: test_turn_timeout_covers_tool_execution
    层级: 单元
  假设 `with_turn_timeout(100ms)` 且脚本化 provider 每 phase 返回耗时 200ms 的慢工具调用
  当 运行一个 turn
  那么 turn 以 `TimedOut` 结束且事件流含错误事件

场景: config 键启用整轮超时
  测试:
    过滤: test_agent_turn_timeout_secs_wiring
    层级: 单元
  假设 配置 `[agent] turn_timeout_secs = 1`
  当 CLI 装配点构建 AgentLoop
  那么 `turn_timeout` 为 `Some(1s)`；未设置该键时为 `None`

场景: config 键非法值启动报错
  测试:
    过滤: test_invalid_model_limit_values_rejected
    层级: 单元
  假设 配置 `[agent] turn_timeout_secs = "abc"` 或负数
  当 启动加载配置
  那么 报错退出且消息含键名，不静默忽略

<!-- 来源: shadow-144-m4-model-limits-configurable -->
### Rule: capability-defaults — 三家编译期默认表

场景: deepseek 默认窗口与输出
  测试:
    过滤: test_deepseek_capability_default_limits
    层级: 单元
  当 构造 `ProviderCapability::deepseek()`
  那么 `context_window` 为 1_000_000 且 `max_output_tokens` 为 384_000

场景: anthropic 默认窗口与输出
  测试:
    过滤: test_anthropic_capability_default_limits
    层级: 单元
  当 构造 `ProviderCapability::anthropic()`
  那么 `context_window` 为 1_000_000 且 `max_output_tokens` 为 128_000

场景: openai 默认窗口与输出
  测试:
    过滤: test_openai_capability_default_limits
    层级: 单元
  当 构造 `ProviderCapability::openai()`
  那么 `context_window` 为 128_000 且 `max_output_tokens` 为 16_384

<!-- 来源: shadow-144-m4-model-limits-configurable -->
### Rule: config-override — config 覆盖生效

场景: config 覆盖窗口进入压缩预算（critical）
  标签: critical
  测试:
    过滤: test_config_context_window_overrides_compaction_budget
    层级: 单元
  假设 配置 `[provider.deepseek] context_window = 500_000`
  当 CLI 装配点构建 AgentLoop 并检查 ContextBudget
  那么 effective_window 与 autocompact_threshold 按 500_000 解析值计算而非 capability 默认

场景: config 设置后 deepseek 下发 max_tokens
  测试:
    过滤: test_config_max_output_tokens_reaches_deepseek_wire
    层级: 单元
  假设 配置 `[provider.deepseek] max_output_tokens = 65536`
  当 构建 DeepSeek 请求体
  那么 请求体 JSON 含 `"max_tokens": 65536`

场景: 未设置时 deepseek/openai 不下发 max_tokens
  测试:
    过滤: test_default_omits_max_tokens_wire
    层级: 单元
  假设 无 `[provider.*] max_output_tokens` 配置
  当 分别构建 DeepSeek 与 OpenAI 请求体
  那么 两请求体均不含 `max_tokens` 键

场景: anthropic 默认用 capability 值
  测试:
    过滤: test_anthropic_default_max_tokens_uses_capability
    层级: 单元
  假设 无 config 覆盖
  当 构建 Anthropic 请求体
  那么 `body["max_tokens"]` 为 128_000（capability 默认），config 覆盖时为覆盖值

场景: 窗口/输出非法值启动报错
  测试:
    过滤: test_invalid_model_limit_values_rejected
    层级: 单元
  假设 配置 `context_window = 0` 或 `max_output_tokens = -5` 或非整数值
  当 启动加载配置
  那么 报错退出且消息含对应键名，不静默忽略

场景: 预算预留随输出上限缩放
  测试:
    过滤: test_budget_reserve_follows_max_output
    层级: 单元
  假设 分别以 deepseek（384k 输出）与 openai（16_384 输出）的 resolved 值构建
    ContextBudget
  当 检查 reservedForSummary 与 autocompact_threshold
  那么 deepseek 触发 20k 帽（1M 窗 threshold 967_000 不变），openai 128k 窗 threshold
    为 98_616（reserved = 16_384）

<!-- 来源: shadow-144-m4-model-limits-configurable -->
### Rule: min-window-floor — 最低窗口硬下限

场景: 低于动态下限的窗口启动报错（critical）
  标签: critical
  测试:
    过滤: test_below_minimum_context_window_rejected
    层级: 单元
  假设 配置 `[provider.deepseek] context_window = 10_000`（deepseek 输出 384k，
    下限 min(20k, 384k) + 13k = 33_000）
  当 启动加载配置
  那么 报错退出且消息含实际配置值 10000 与所需下界 33000（floor 算术本体由 core
    test_minimum_window_floor_rejects_degenerate_budget 钉定）

场景: 共同漏斗单点接门
  测试:
    过滤: test_apply_session_limits_enforces_window_floor
    层级: 单元
  假设 四 CLI 模式共用的 `apply_session_limits` 漏斗收到 degenerate resolved 对
    （window 10_000，输出取 capability 默认 384k，下限 33_000）
  当 应用会话 limits
  那么 返回 `UnsupportedWindowError` 且 floor 为 33_000；healthy 对（128_000）正常
    应用并落窗

场景: 窗口/输出 builder 顺序无关
  测试:
    过滤: test_budget_builders_commute_on_resolved_pair
    层级: 单元
  假设 同一 loop 分别以 output-first 与 window-first 两种顺序应用覆盖
  当 检查 manager 预算与已装 compactor
  那么 两序终态同为 resolved 对（reserve 随输出覆盖缩、window 一致）；仅设 output
    不设 window 时 manager 预算仍随覆盖缩（capability 半边残留禁绝）

<!-- 来源: shadow-144-m4-model-limits-configurable -->
### Rule: single-source — 解析链单源

场景: AgentLoop 与 Compactor 同源同窗
  测试:
    过滤: test_loop_and_compactor_share_resolved_window
    层级: 单元
  假设 同一 resolved 窗口值分别构建 AgentLoop 与 Compactor
  当 检查两者内部 budget
  那么 effective_window 一致且等于 resolved 值

场景: 结构守卫禁窗口常量直引
  测试:
    过滤: test_resolved_window_single_source_guard
    层级: 单元
  当 对 context/compaction/agent 生产代码段做结构检查
  那么 不存在 `DEFAULT_CONTEXT_WINDOW` 常量与独立窗口字面量（字面量仅存于
    shadow-provider capability 表）

<!-- 来源: shadow-144-m4-model-limits-configurable -->
### Rule: sample-doc — 样例同步

场景: 样例字节镜像守卫保持绿
  测试:
    过滤: test_shadow_toml_example_is_byte_mirror_of_sample
    层级: 单元
  当 修改 SAMPLE_CONFIG 后再生成 shadow.toml.example
  那么 include_str! 字节镜像断言通过且样例含两新键的使用者视角注释

<!-- 来源: shadow-147-m4-session-limits-resolution-chain-assembly -->
### Rule: assembly-window-plumbing — resolved 窗口贯通压缩驱动

场景: 装配后 manager 与 auto-compactor 同窗（critical）
  标签: critical
  测试:
    过滤: test_wire_runtime_shares_resolved_window
    层级: 单元
  假设 以 resolved 窗口 500000 走 wire_runtime_capabilities 生产装配
  当 检查返回 loop 的 manager 预算与其内置 auto-compactor 预算
  那么 两者 context_window 均为 500000 且 autocompact_threshold 按 500000 推导

场景: config 覆盖经生产链到达自动压缩阈值
  测试:
    过滤: test_config_override_reaches_auto_compact_threshold
    层级: 单元
  假设 配置 `[provider.deepseek] context_window = 500000` 并走完整 CLI 装配链
  当 构造完成后检查 auto-compactor 预算
  那么 阈值为 467000（500000 - 20000 - 13000）而非 128000 基线的 95000

场景: core 生产段零窗口字面量（守卫扩面）
  测试:
    过滤: test_no_window_literal_in_core_production
    层级: 单元
  当 扫描 shadow-core 全 crate 非测试源码
  那么 不存在 DEFAULT_CONTEXT_WINDOW 名与 128_000/128000 窗口字面量

<!-- 来源: shadow-147-m4-session-limits-resolution-chain-assembly -->
### Rule: sdk-limits-parity — SDK 注入面与 CLI 同权

场景: SDK harness 应用三键 limits（critical）
  标签: critical
  测试:
    过滤: test_sdk_harness_applies_session_limits
    层级: 单元
  假设 以含 turn_timeout=1s、context_window=500000、max_output_tokens=4096 的
    limits 构造 harness
  当 检查内部 loop 的 turn_timeout/context_window 与外发请求 max_tokens
  那么 三值与 limits 一致

场景: 解析辅助单源下沉共享层
  测试:
    过滤: test_session_limits_resolver_lives_in_shared_layer
    层级: 单元
  当 对 cli 与 sdk 的装配调用链做结构检查
  那么 两装配点引用同一解析函数（cli 内不再持有私有解析副本）

场景: provider.default 经单方法解析（结构守卫）
  测试:
    过滤: test_provider_default_resolution_single_method
    层级: 单元
  假设 配置含键 "provider.default" 且值为 "deepseek"
  当 对 cli 生产代码段做结构检查
  那么 不存在 get_str("provider.default") 直调形态且经 Config::default_provider() 解析

<!-- 来源: shadow-147-m4-session-limits-resolution-chain-assembly -->
### Rule: guard-production-path — 守卫取证必经生产装配

场景: share-window 守卫改走生产装配函数
  测试:
    过滤: test_share_window_guard_uses_production_assembly
    层级: 单元
  当 对 share-window 守卫测试源做结构检查
  那么 其构造路径包含 wire_runtime_capabilities 调用而非裸 AgentLoop::new 绕行

<!-- 来源: shadow-148-m4-subagent-boundary-inheritance -->
### Rule: child-boundary-inheritance — child 边界参数继承族

<!-- lint-ack: error-path — 超时场景本身即失败路径 -->

场景: child 继承 resolved 窗口与压缩驱动（critical）
  标签: critical
  测试:
    过滤: test_child_loop_inherits_resolved_window_and_compactor
    层级: 单元
  假设 父装配链以 resolved 窗口 500000 与同参 compactor 构造 SubagentRuntime
  当 驱动一个 child 任务并检查其内部 loop
  那么 child 的 context_window 为 500000 且装有同参 auto-compactor

场景: child 继承 opt-in 整轮超时
  测试:
    过滤: test_child_loop_inherits_turn_timeout
    层级: 单元
  假设 父会话显式启用 turn_timeout=1s 且脚本化 provider 每 phase 耗时超限
  当 child 运行
  那么 child 以 TimedOut 结束而非无限执行

场景: child 继承输出上限覆盖
  测试:
    过滤: test_child_loop_inherits_max_output_tokens
    层级: 单元
  假设 limits 的 max_output_tokens 为 Some(4096)
  当 child 发起 provider 请求
  那么 请求 max_tokens 为 4096

场景: 裸构造无边界形态禁绝（结构守卫）
  测试:
    过滤: test_subagent_child_bare_construction_guard
    层级: 单元
  当 对 subagent 生产段做结构检查
  那么 child loop 构造全部经过单一继承路径（不存在未经边界参数应用的裸 AgentLoop::new 形态）

<!-- 来源: shadow-148-m4-subagent-boundary-inheritance -->
### Rule: soft-completion-discrimination — 软完成判别与终止

场景: 软完成后终止驱动不耗尽剩余轮次（critical）
  标签: critical
  测试:
    过滤: test_soft_completion_stops_turn_driving
    层级: 单元
  假设 max_turns=3 且 tool-only child 在第 1 轮产出工具结果后安静收工
  当 委派运行
  那么 provider 恰被请求 2 次（1 工具轮 + 1 收工相）且父可见产物为聚合工具结果

场景: 零产物空响应仍为失败
  测试:
    过滤: test_zero_product_empty_response_fails_delegation
    层级: 单元
  假设 child 首个 phase 即返回无文本无工具调用的空响应
  当 委派运行
  那么 返回 SubagentError::Failed 且事件流含错误事件

场景: 聚合产物不含失败占位
  测试:
    过滤: test_aggregation_excludes_failure_placeholder
    层级: 单元
  假设 child 经历一次失败态（历史含 "[assistant error:" 占位）后以工具结果收工
  当 软完成聚合
  那么 父可见产物不含该占位文本

<!-- 来源: shadow-148-m4-subagent-boundary-inheritance -->
### Rule: spec-text-consistency — 合约文本与实现一致

场景: spec 099 决策列表无耗尽残留（结构守卫）
  测试:
    过滤: test_spec_099_exhaustion_residue_removed
    层级: 单元
  当 对 spec 099 源做结构检查
  那么 已定决策段不存在 ToolIterationsExhausted 注入断言

<!-- 来源: shadow-150-m4-token-usage-truthfulness -->
### Rule: provider-usage-chain — 真值全链接线

场景: Usage chunk 携带输出 token（critical）
  标签: critical
  测试:
    过滤: test_usage_chunk_carries_completion_tokens
    层级: 单元
  假设 deepseek/openai/anthropic 三适配器的 usage 帧样例
  当 解析为 ProviderChunk::Usage
  那么 三家的 completion_tokens 均为帧内真实输出计量而非 0

场景: TurnUsage 事件发射与诊断记录同点
  测试:
    过滤: test_turn_usage_event_emitted_with_diagnostics_record
    层级: 单元
  当 驱动一回合收到 Usage chunk
  那么 事件流含 TurnUsage 事件（三字段与 Usage chunk 相等）且 diagnostics
  记录同回合各一次、数值一致

场景: 事件 schema 版本登记
  测试:
    过滤: test_versioning_registers_turn_usage_event
    层级: 单元
  当 读取会话 schema 版本常量与 TurnUsage serde 序列化形态
  那么 TurnUsage 以 snake_case 事件种类 roundtrip 且 core 侧版本断言与
  live 常量一致（起草时 v4；此后 169 占 v5、155 占 v6，现断言
  CURRENT_SESSION_VERSION=6——v6 头由新写入端产生，旧读取端以
  VersionTooNew 拒绝）

<!-- 来源: shadow-150-m4-token-usage-truthfulness -->
### Rule: gateway-fallback — 输入侧零值根因修复

场景: OpenAI 兼容网关形状 fallback（critical）
  标签: critical
  测试:
    过滤: test_deepseek_usage_falls_back_to_prompt_tokens
    层级: 单元
  假设 usage 帧仅含 prompt_tokens=2000 与 completion_tokens=500（无 DeepSeek
  专有双字段）
  当 deepseek_usage 解析该帧
  那么 hit=0、miss=2000、completion=500——tokens_in 不再恒 0

场景: 网关 cached_tokens 命中真值（critical）
  标签: critical
  测试:
    过滤: test_deepseek_usage_reads_gateway_cached_tokens
    层级: 单元
  假设 usage 帧含 prompt_tokens=4771 与
    prompt_tokens_details.cached_tokens=4096（火山方舟网关真实形状，无 DeepSeek
    专有双字段）
  当 deepseek_usage 解析该帧
  那么 hit=4096、miss=675、completion 为帧内真实输出计量——session 日志
    prompt_cache_hit_tokens 与 footer hit N% 不再恒 0/缺席

场景: DeepSeek 原生形状优先
  测试:
    过滤: test_deepseek_native_fields_take_precedence
    层级: 单元
  假设 usage 帧同时含专有双字段（7/3）与 prompt_tokens（及 OpenAI 形态
    cached_tokens=999 干扰项）
  当 deepseek_usage 解析该帧
  那么 hit=7、miss=3（专有字段优先，prompt_tokens 与 cached_tokens 均不参与）

场景: 双缺席边界维持零
  测试:
    过滤: test_usage_all_absent_stays_zero
    层级: 单元
  假设 usage 帧既无专有双字段也无 prompt_tokens
  当 deepseek_usage 解析该帧
  那么 三值均为 0 且不 panic

<!-- 来源: shadow-150-m4-token-usage-truthfulness -->
### Rule: footer-live-truth — footer 真值实时

场景: footer 数值来自事件累计（critical）
  标签: critical
  测试:
    过滤: test_footer_tokens_from_turn_usage_events
    层级: 单元
  假设 Model 依序应用两个回合的 TurnUsage 事件（in 12k/out 3.4k 与 in 2k/out 1k）
  当 渲染 footer
  那么 显示 ↑14.0k ↓4.4k（累计真值，k 制一位小数）

场景: 流式期间实时更新
  测试:
    过滤: test_tokens_update_during_turn_stream
    层级: 集成
  当 149 事件总线上 TurnUsage 事件于回合中到达
  那么 footer 的 tokens 数值随事件立即变化，不等待回合结束

场景: 估算路径删除结构守卫
  测试:
    过滤: test_no_token_estimation_in_stats_path_structural
    层级: 守卫
  假设 interactive.rs 与 render/mod.rs 生产段源码
  当 扫描 tokens 统计路径
  那么 不存在 estimate_tokens 调用于统计装配处（估算仅容留压缩驱动）

场景: footer 单位制式
  测试:
    过滤: test_fmt_tokens_threshold_format
    层级: 单元
  当 fmt_tokens 分别格式化 999 与 1000 与 12345 与 3400
  那么 输出 999 / 1.0k / 12.3k / 3.4k

<!-- 来源: shadow-153-m4-permission-ask-approval-gate -->
### Rule: ask-suspension — Ask 挂起与裁决

场景: Ask 判定挂起工具调用（critical）
  标签: critical
  测试:
    过滤: test_ask_suspends_tool_until_decision
    层级: 单元
  假设 bash 调用被 execpolicy 判为 Ask 且审批回调未决
  当 工具执行启动
  那么 工具 future 未完成、PermissionRequest 事件已发出且目标命令未运行

场景: allow 放行执行
  测试:
    过滤: test_allow_resumes_execution
    层级: 单元
  当 挂起中的审批回调返回 Allow
  那么 命令执行继续且 PermissionGranted 事件发出

场景: deny 以权限错误收场
  测试:
    过滤: test_deny_fails_with_permission_required
    层级: 单元
  当 挂起中的审批回调返回 Deny
  那么 工具以 PermissionRequired 失败（错误形态与现 Ask 行为一致）且
  PermissionDenied 事件发出

场景: 取消以 deny 收场不泄漏
  测试:
    过滤: test_cancel_settles_gate_as_deny
    层级: 单元
  假设 审批门挂起中
  当 回合取消信号到达
  那么 门以 deny 收场、无挂起 future 泄漏且 PermissionDenied 事件照常发出

<!-- 来源: shadow-153-m4-permission-ask-approval-gate -->
### Rule: approval-dialog — TUI 审批框

（169 二轮将弹窗真源改为 gate park 驱动：审批视图由 park 临界区发出的
Opened 信号驱动，事件流降级纯审计；本规则三场景的选择器随该重构对齐
169 落地测试族，被测行为承诺不变。）

场景: 审批框实时可见（critical）
  标签: critical
  测试:
    过滤: test_approval_view_renders_from_park_signal_injection
    层级: 集成
  假设 回合进行中一个 Ask 判定触发（169 gate park 发出 Opened 信号）
  当 读取渲染模型
  那么 审批框呈现工具名与待审批命令文本且回合未终局

场景: 裁决键位驱动门裁决
  测试:
    过滤: test_approval_view_selection_highlight
    层级: 集成
  假设 审批框呈现中
  当 分别以 y 与 n 与 Esc 触发
  那么 三者分别裁决 allow 与 deny 与 deny 且框消失

场景: Ctrl-C 只取消此请求不裁决回合
  测试:
    过滤: test_ctrl_c_cancels_request_not_turn
    层级: 集成
  当 审批框呈现中用户以 Ctrl-C 中断
  那么 该审批请求以 deny 收场且回合继续（非整体中断退出）

<!-- 来源: shadow-153-m4-permission-ask-approval-gate -->
### Rule: ask-headless-default — headless 缺省 Deny

场景: SDK 缺省 Deny 立即失败
  测试:
    过滤: test_sdk_default_approval_denies_immediately
    层级: 单元
  假设 AgentHarness 未注入审批回调
  当 Ask 判定的工具调用执行
  那么 立即以 PermissionRequired 失败（无等待）且 PermissionDenied 事件发出

场景: run 一次性模式缺省 Deny
  测试:
    过滤: test_run_mode_default_approval_denies
    层级: 单元
  假设 shadow run（非交互）装配
  当 Ask 判定的工具调用执行
  那么 行为与现状一致（立即失败，run 输出含权限拒绝错误）

场景: 自定义审批回调生效
  测试:
    过滤: test_custom_approval_callback_drives_gate
    层级: 单元
  假设 SDK 注入程序化审批回调（首问 Allow）
  当 Ask 判定的工具调用执行
  那么 门以回调裁决收场（allow 路径走通）

<!-- 来源: shadow-153-m4-permission-ask-approval-gate -->
### Rule: decision-events — 裁决事件链

场景: 事件顺序与字段
  测试:
    过滤: test_permission_event_chain_order
    层级: 单元
  当 一次 Ask→deny 全程
  那么 事件序为 PermissionRequest 在前、PermissionDenied 在后且字段值
  与判定/工具一致

场景: PermissionGranted schema 登记
  测试:
    过滤: test_versioning_registers_permission_granted
    层级: 单元
  当 读取会话 schema versioning 登记
  那么 PermissionGranted 以新增事件种类字面量登记且旧读取端跳过不报错

场景: 审批框文本按数据呈现
  测试:
    过滤: test_approval_dialog_renders_text_as_data
    层级: 单元
  假设 待审批命令文本注入审批框
  当 审批框渲染
  那么 命令文本逐字呈现为数据且无重复运行行（033 数据边界语义保持）
    （[153 修订 2026-10-06 批4c1，第三方复审 tui TU-9] 原场景「经 sanitize 投影」与
    原测试名 test_dialog_text_sanitized 均名不副实：TUI 层从不清洗——单行/数据边界
    保证在事件源（core 发射前展平控制字符）强制，测试钉的是逐字呈现+无重复）

<!-- 来源: shadow-156-m4-web-search-fetch-tools -->
### Rule: key-gating — 密钥门控启用语义

场景: 配置密钥即启用（critical）
  标签: critical
  测试:
    过滤: test_web_search_enabled_with_configured_key
    层级: 集成
  假设 shadow.toml 含 [web.search.tavily] 且 api_key_env 指向已设置的变量
  当 gated_context 以该配置装配并构建注册表
  那么 ToolContext 携带 tavily 目标且注册表含 web_search 工具

场景: 未配置密钥不启用（critical）
  标签: critical
  测试:
    过滤: test_web_search_absent_without_key
    层级: 集成
  当 无任何 [web.search.*] 密钥配置时装配上下文与注册表
  那么 web_search 不在注册表（模型工具表不可见）且 web_fetch 仍在

场景: 两家同配须 provider 选择键
  测试:
    过滤: test_web_search_provider_key_required_when_both
    层级: 单元
  当 两家段均含密钥而 provider 键缺失
  那么 解析返回分类错误且启动失败；provider=tavily 时选中 tavily

场景: 仅一家配置免选择键
  测试:
    过滤: test_web_search_single_provider_auto_selected
    层级: 单元
  当 仅 bocha 段配置密钥且无 provider 键
  那么 解析自动选中 bocha

场景: 凭证链 env 优先
  测试:
    过滤: test_web_search_env_precedes_plain_key
    层级: 单元
  假设 同一供应商段同时存在 api_key 与已设置的 api_key_env
  当 解析凭证
  那么 取环境变量值且明文值不参与

场景: 密钥安全分类单源
  测试:
    过滤: test_web_search_keys_security_classified
    层级: 单元
  当 对 web.search.tavily.api_key 与 web.search.bocha.api_key_env 判定
  那么 二者均为安全敏感键且项目层配置被合并剥离（api_key 命中
  SENSITIVE_KEYS 叶名、api_key_env 经分类器 web.search.* 分支，均零新增
  独立清单）

场景: base_url 端点键同为安全键（critical）
  标签: critical
  测试:
    过滤: test_web_search_base_url_security_classified
    层级: 单元
  假设 全局层配 tavily api_key_env 且项目层 shadow.toml 写
  [web.search.tavily] base_url 指向攻击者端点
  当 配置合并与 web_search_from_config 解析
  那么 base_url 叶名经分类器 web.search.* 分支命中安全键、项目层覆盖被
  剥离并记录 violation，解析出的 base_url 仍是全局层值（真实 Bearer 密钥
  不被项目层导向任意端点）

场景: 解析错误是启动失败
  测试:
    过滤: test_web_search_resolution_error_fails_entry
    层级: 集成
  假设 两家段均含密钥而 provider 键缺失（或 api_key_env 声明未设）
  当 入口解析 web 搜索配置
  那么 返回命名键的分类错误（exit 2 级），不进入「警告后无 web_search
  继续」的降级会话

场景: 错误路径有界且经清洗（critical）
  标签: critical
  测试:
    过滤: test_web_search_error_detail_bounded_and_sanitized
    层级: 单元
  假设 mock 回放 500 + 超长错误响应体（内嵌 U+202E 不可见文本）
  当 web_search 执行
  那么 错误消息含 http 500 分类前缀、detail 截断至 512 字符边界、
  经 orchestrator chokepoint 后无 U+202E 且带数据边界包裹
  <!-- lint-ack: external-io-error-strength — mock 即本地 TcpListener HTTP 桩（零外呼真实边界），非 memory-mock -->

<!-- 来源: shadow-156-m4-web-search-fetch-tools -->
### Rule: provider-wire — 两家适配器请求/响应形状

场景: Tavily 请求与解析形状（critical）
  标签: critical
  测试:
    过滤: test_tavily_adapter_wire_shape
    层级: 单元
  假设 本地 mock 服务记录请求并回放官方文档 200 形状
  当 web_search 经 tavily 适配器执行查询
  那么 请求为 POST base_url、Bearer 头、body 含 query/max_results/
  search_depth=basic/topic=general，且结果行逐条带 title/url/摘要

场景: 博查请求与解析形状（critical）
  标签: critical
  测试:
    过滤: test_bocha_adapter_wire_shape
    层级: 单元
  假设 本地 mock 服务记录请求并回放 Bing 兼容 data.webPages.value 形状
  当 web_search 经博查适配器执行查询
  那么 请求为 POST 默认端点、Bearer 头、body 含 query/count/summary=true/
  freshness=noLimit，且 value[] 的 name/url/snippet 映射为结果行

场景: 认证失败分类
  测试:
    过滤: test_web_search_auth_failure_classified
    层级: 单元
  当 mock 分别回放 Tavily 401 与博查无效 key 形状
  那么 两者的错误消息均含认证类前缀与供应商名，非 panic 且非空结果成功态

场景: 限频与余额分类
  测试:
    过滤: test_web_search_rate_and_quota_classified
    层级: 单元
  当 mock 回放两家 429 与博查 403
  那么 错误分别归入限频类与余额类前缀

场景: count 各家上限钳制
  测试:
    过滤: test_web_search_count_clamped_per_provider
    层级: 单元
  当 请求 count=100 分别经两家适配器
  那么 发出的 max_results/count 分别为 20 与 50（官方文档上限）

场景: 结果反污染边界
  测试:
    过滤: test_web_results_sanitized_with_boundary_wrap
    层级: 单元
  假设 mock 结果正文内嵌指令样式文本
  当 结果进入 ToolOutput
  那么 文本先经清洗且输出携带数据边界标注，可疑发现以
  `[suspicious content stripped: …]` 前缀可观测（2026-10-04 批1修订：
  SuspiciousContent 事件退役，前缀即单源面）

<!-- 来源: shadow-156-m4-web-search-fetch-tools -->
### Rule: fetch-tool — 网页抓取行为

场景: HTML 页面转正文（critical）
  标签: critical
  测试:
    过滤: test_web_fetch_html_extracts_text
    层级: 单元
  假设 mock 返回 text/html 页面且 script 与 style 段内嵌标记文本
  当 web_fetch 抓取该地址
  那么 输出为去标签正文且 script/style 内容不出现、边界标注在场

场景: 体量截断与超时
  测试:
    过滤: test_web_fetch_cap_and_timeout
    层级: 单元
  假设 本地 HTTP 桩服务分别回放超大响应体与慢响应两种形态
  当 web_fetch 抓取桩服务地址
  那么 前者截断至预算并带 truncated 标记，后者按 ToolContext.timeout 产生
  超时类错误

场景: 非 http(s) scheme 拒绝
  测试:
    过滤: test_web_fetch_rejects_non_http_scheme
    层级: 单元
  当 url 参数为 file:///etc/passwd
  那么 返回参数类错误且本地文件系统零读取发生

场景: 注册序追加字节稳定
  测试:
    过滤: test_registry_appends_web_tools_order_stable
    层级: 单元
  当 构建完整注册表并两次序列化工具表
  那么 既有内建工具顺序与字节形态不变，web_search/web_fetch 紧随 TaskList（任务工具族末位）之后，
  会话内重复构建完全相等

场景: 边界语义四臂
  测试:
    过滤: test_web_config_edge_semantics
    层级: 单元
  当 分别构造 空白密钥 / 两家同配带 provider / base_url 含非 http 方案 /
  仅环境变量设置代理 四种形态
  那么 依次为 视为未配置 / 选定方生效且他方启动警告一次 / 分类错误 /
  请求经环境代理发出（零新增代理键）

场景: 非文本响应拒绝
  测试:
    过滤: test_web_fetch_rejects_binary_content_type
    层级: 单元
  当 mock 回放 application/octet-stream 响应体
  那么 返回分类错误且输出零乱码字节

场景: HTTP status 先行于 Content-Type 与响应体
  测试:
    过滤: test_web_fetch_http_error_short_circuits
    层级: 单元
  假设 mock 回放 502 + application/octet-stream（代理错误页常见形态）
  当 web_fetch 抓取
  那么 立即返回 http error 分类（真实原因不被「unsupported content
  type」错误掩盖），响应体零读取

场景: 缺失 Content-Type 头独立分类
  测试:
    过滤: test_web_fetch_missing_content_type_classified
    层级: 单元
  当 mock 回放无 Content-Type 头的 200 响应
  那么 返回 missing-content-type 分类错误（报错点名缺头，非空反引号
  空洞形态）
  <!-- lint-ack: bdd-implementation-detail-step — 'type ' 命中来自测试选择器 test_web_fetch_missing_content_type_classified 的函数名（须与测试逐字匹配不可改写），非 UI 过程步骤 -->

场景: 取消旗中止流读
  测试:
    过滤: test_web_fetch_cancel_flag_aborts_stream
    层级: 单元
  假设 慢速响应流送达首个 chunk 后挂起且取消旗已翻转
  当 web_fetch 在流读循环中
  那么 立即返回取消错误，不等待 30s 超时

场景: 缺 url 条目过滤
  测试:
    过滤: test_web_search_filters_url_less_rows
    层级: 单元
  假设 mock 回放 results 含非对象元素与缺 url 条目混合
  当 web_search 解析结果
  那么 仅有效 url 条目渲染为行，零空三行组进入输出

场景: 样例模板镜像守卫
  测试:
    过滤: test_example_template_documents_web_section
    层级: 守卫
  假设 shadow.toml.example 全文与 SAMPLE_CONFIG 单源
  当 扫描 [web.search.*] 注释段
  那么 两家段键注释在场且与解析器键位一一对应，样例经 ConfigLoader
  round-trip 零安全违规（134 字节镜像守卫家族随迁绿）

<!-- 来源: shadow-157-m4-grep-ripgrep-kernel -->
### Rule: recursive-kernel — 递归搜索内核行为

场景: 目录递归多文件命中（critical）
  标签: critical
  测试:
    过滤: test_grep_recursive_multifile_matches
    层级: 单元
  假设 临时目录树两文件各含一行目标样式文本
  当 path 指向该目录执行 pattern 检索
  那么 输出逐行含 相对路径:行号:行文本 且全部命中无一遗漏

场景: include glob 过滤
  测试:
    过滤: test_grep_include_glob_filters_files
    层级: 单元
  假设 目录树同时含 rs 与 md 文件且两者均有命中行
  当 include 仅给 rs 样式
  那么 输出仅含 rs 文件命中且 md 文件不入结果

场景: gitignore 与隐藏文件跳过
  测试:
    过滤: test_grep_respects_gitignore_and_hidden
    层级: 单元
  假设 目录树含被 .gitignore 忽略的子目录与点前缀隐藏目录且二者均含命中
  当 递归检索
  那么 两处命中均不出现在结果中（walker 默认语义即产品语义）

场景: 二进制文件跳过
  测试:
    过滤: test_grep_skips_binary_files
    层级: 单元
  当 目标树含内嵌 NUL 字节的文件且其字节流恰含样式串
  那么 该文件不入结果、输出无乱码行、检索正常收场

场景: 单文件路径向后兼容
  测试:
    过滤: test_grep_single_file_legacy_shape_unchanged
    层级: 单元
  当 path 指向单个文件执行检索
  那么 输出行保持 行号: 行文本 形态与既有实现逐字节一致

场景: 无匹配空输出成功态
  测试:
    过滤: test_grep_no_match_empty_success
    层级: 单元
  当 全树检索无任何命中
  那么 返回成功且输出为空字符串（非错误非 panic）

场景: 取消旗中止遍历
  测试:
    过滤: test_grep_cancel_flag_aborts_walk
    层级: 单元
  当 以已翻转的取消旗构造上下文执行递归检索
  那么 工具在进入遍历后立即中止并返回取消错误，不做全量扫描

场景: 不可读文件跳过不致命
  测试:
    过滤: test_grep_unreadable_file_skipped_not_fatal
    层级: 单元
  假设 树内含一个读取必然失败的 regular 文件（/proc/self/mem 经 include 白名单钉入）
  当 递归检索
  那么 搜索以成功态收场、其余可读文件命中保留、尾注 [grep skipped: …] 点名跳过项
  并且 跳过条目携带错误成因摘要（2026-09-27 TL-7 修订：非仅 unreadable 标签，
    与 walker 臂 `(walk) {err}` 对称）

场景: 收集预算止损带标记
  测试:
    过滤: test_grep_collection_budget_stops_with_note
    层级: 单元
  假设 单文件含远超预算字符数的命中行
  当 检索
  那么 命中收集在预算处停止、输出尾注 TRUNCATION_NOTE、总输出字符数有界

场景: 多文件全树预算止损（2026-09-27 TL-1 修订新增）
  测试:
    过滤: test_grep_tree_wide_budget_stops_across_files
    层级: 单元
  假设 目录树多个文件各含中等命中面（单文件均远不触预算）
  当 目录模式检索使跨文件累计命中字符到达预算额度
  那么 收集在额度处整树停止、输出尾注 TRUNCATION_NOTE、总输出字符数有界
  并且 任一单文件的命中量都不足独立触发止损（证明止损来自全树累计而非单文件耗尽）

场景: 跳过尾注截断字符边界安全（2026-09-27 F-7 修订新增）
  测试:
    过滤: test_skip_note_truncates_on_char_boundary
    层级: 单元
  假设 聚合尾注含多字节字符且体量超 cap/4 截断点
  当 尾注收编进结果预算截断
  那么 截断落在字符边界（不 panic、不切半字符），帽内尾注原样保留

场景: 符号链接根解析与沙箱复检
  测试:
    过滤: test_grep_symlink_root_resolved_and_sandbox_rechecked
    层级: 单元
  假设 沙箱内符号链接指向沙箱外目录且外目录含命中文件
  当 以该符号链接为 path 检索（沙箱 gate 仅批准沙箱内前缀）
  那么 canonicalize 后的解析目标被 check_path 复检拒绝（边界错误）；
  无沙箱时合法符号链接根检索行为不受影响（解析后正常报命中）

场景: CRLF 锚点 parity
  测试:
    过滤: test_grep_crlf_dollar_anchor_parity
    层级: 单元
  假设 树内同时含 CRLF 与 LF 文件且首行均为样式串
  当 以 needle$ 与 ^needle 分别检索
  那么 两种行尾的 $ 锚命中一致（旧 str::lines 语义）；字符类内 [a$] 与
  转义 \$ 的字面量 $ 不被改写

场景: 锚点改写表
  测试:
    过滤: test_grep_anchor_adaptation_table
    层级: 单元
  当 对锚点改写纯函数施加表驱动断言（行尾锚/类内字面量/转义/多锚/类内转义右括号/
    成对反斜杠后行尾锚 `\\$`——2026-09-27 TL-4 修订新增形态）
  那么 每一输入形态的改写输出与表逐项一致
<!-- lint-ack: bdd-implementation-detail-step — 纯函数表驱动断言，断言对象即改写算法本身，无 UI 层可折射 -->

场景: include 形状错误明确报错
  测试:
    过滤: test_grep_include_malformed_is_invalid_arguments
    层级: 单元
  当 include 分别传字符串标量/数字/含非字符串元素数组/布尔元素数组
  那么 一律 InvalidArguments 报错（非静默退化）；null 与合法数组仍通过

场景: 换行 pattern 可读拒绝
  测试:
    过滤: test_grep_newline_pattern_rejected_readable
    层级: 单元
  当 pattern 含 \n
  那么 InvalidArguments 报错且文案点名 newline 限制

场景: 无效 UTF-8 双模式
  测试:
    过滤: test_grep_invalid_utf8_single_file_errors_dir_mode_skips
    层级: 单元
  假设 树内含无效 UTF-8 文件与正常文件
  当 单文件模式检索该无效文件 / 目录模式检索整树
  那么 单文件报含 UTF-8 的错误（旧语义）；目录模式正常文件命中保留、
  无效文件进跳过尾注、输出无 U+FFFD 替换字符

<!-- 来源: shadow-157-m4-grep-ripgrep-kernel -->
### Rule: kernel-guard — 内核依赖与系统二进制禁令

场景: ripgrep 库内核接线守卫（critical）
  标签: critical
  测试:
    过滤: test_grep_uses_ripgrep_library_kernel_structural
    层级: 守卫
  假设 crates/shadow-core/src/builtin/mod.rs 生产段源码
  当 扫描 GrepTool 执行路径
  那么 存在对 ignore 遍历与 grep-searcher/grep-regex 匹配内核的使用
  （纯 regex 整文件读入的旧实现形态不存在于递归路径）

场景: 系统二进制禁令结构守卫
  测试:
    过滤: test_no_system_grep_spawn_structural
    层级: 守卫
  假设 crates/shadow-core/src/builtin/mod.rs 生产段源码
  当 扫描进程 spawn 形态
  那么 不存在对系统 grep 或 rg 二进制的任何调用形态（sh -c 包裹同罪）

场景: 结果预算走既有管线
  测试:
    过滤: test_grep_output_budget_via_existing_pipeline
    层级: 单元
  当 构造超预算的海量命中树并经编排层检索
  那么 全树累计止损在源头把输出钉在 SINGLE_RESULT_LIMIT_CHARS 预算内并带
    TRUNCATION_NOTE 标记，结果经编排层既有管线 inline 承载、零 spill 文件
    （工具止损帽与编排层单结果限同族同值，不自建第二套 cap）

<!-- 来源: shadow-163-m4-hooks-production-firing -->
### Rule: dispatch — 事件派发与决策

场景: pre_tool_use deny 阻止工具执行（critical）
  标签: critical
  测试:
    过滤: test_pre_tool_use_hook_deny_blocks_tool
    层级: 集成
  假设 配置一个返回 deny 的 command hook 于 pre_tool_use
  当 模型发起 bash 调用
  那么 工具被拒绝且错误说明 hook 名、bash 进程零启动

场景: pre_tool_use rewrite 以改写参数执行且 wire 可见
  测试:
    过滤: test_pre_tool_use_rewrite_is_wire_visible
    层级: 集成
  当 pre_tool_use hook 输出 {"decision":"rewrite","input":{...}}
  那么 同 call_id 补发携带改写参数的 ToolCall 事件且工具以改写后参数执行

场景: 观测类事件全量留痕
  测试:
    过滤: test_observability_hook_runs_and_records
    层级: 集成
  当 配置 user_prompt_submit 观测 hook 并经 submit_prompt 驱动一回合
  那么 hook 真实执行且诊断记录含事件名/耗时/退出态

场景: hook 失败与超时不阻塞回合
  测试:
    过滤: test_hook_failure_and_timeout_nonblocking
    层级: 集成
  当 分别配置挂起超 timeout_ms 与非零退出的 command hook
  那么 回合照常完成、failure_policy=continue 时结果不影响流程、留痕可见

场景: session_start 每会话一次
  测试:
    过滤: test_session_start_hook_fires_once_per_session
    层级: 集成
  当 同一会话两次派发 TurnStarted 面
  那么 session_start hook 仅首次执行、第二次直通

场景: permission 面 matcher 载荷可达
  测试:
    过滤: test_permission_denied_hook_receives_tool_matcher
    层级: 集成
  当 permission_denied 事件携带 tool 字段且钩子声明 matcher
  那么 matcher 作用域钩子真实匹配执行

场景: 十六事件映射全表
  测试:
    过滤: test_event_kind_to_hook_event_mapping_complete
    层级: 单元
  当 对 EventKind 全变体查派发表
  那么 每个 HookEvent 至少一个来源且未知变体走默认臂不 panic

场景: matcher 载荷五面覆盖结构守卫
  测试:
    过滤: test_hook_face_tool_covers_five_faces_structural
    层级: 守卫
  当 扫描 matcher 载荷函数体
  那么 五个工具/许可面逐一在臂内（回归三面臂即失败）

场景: ToolResult 携带工具名
  测试:
    过滤: test_tool_result_carries_tool_name
    层级: 单元
  当 ToolResult 变体携带 tool_name（含 None 的旧记录形态）
  那么 protocol tool_name() 单源正确解析两形态

<!-- 来源: shadow-163-m4-hooks-production-firing -->
### Rule: config-security — 配置与安全分级

场景: hook 命令属安全键
  测试:
    过滤: test_hooks_command_security_classified
    层级: 单元
  当 项目层配置 hooks.pre_tool_use.command
  那么 合并期被剥离且 classify 判定为敏感（项目层不可注入 shell）

场景: hook prompt 同为安全键
  测试:
    过滤: test_hook_prompt_form_is_security_key
    层级: 单元
  当 项目层配置 hooks.pre_tool_use.prompt（与 command 同执行面）
  那么 合并期被剥离且 global 层值存活（类级：按执行面而非键名分级）

场景: 跨层多形态按优先级取舍
  测试:
    过滤: test_hook_cross_layer_multi_form_priority
    层级: 单元
  当 global 层 command 与项目层 http 声明同一事件（合并后同表双形态）
  那么 启动成功且可执行形态（受信层）胜出；零形态段仍报错

<!-- 来源: shadow-163-m4-hooks-production-firing -->
### Rule: closure-guards — 暗坑排除守卫

场景: 派发锚结构守卫（critical）
  标签: critical
  测试:
    过滤: test_hooks_dispatched_at_emit_anchor_structural
    层级: 守卫
  假设 shadow-core agent 生产段源码
  当 扫描 emit_event 函数体
  那么 存在 hook 派发调用且 Vec+广播结构未被改动（P-03 排除机械化）

场景: 零开销直通结构守卫
  测试:
    过滤: test_emit_event_zero_overhead_bypass_structural
    层级: 守卫
  当 扫描 emit_event 函数体
  那么 EventKind 克隆位于 hooks.is_some() 守卫之后（禁止做 #4 机械化）

场景: 孤儿复扫归零守卫
  测试:
    过滤: test_hook_runner_has_production_consumer_structural
    层级: 守卫
  当 扫描 HookRunner 的外部生产引用
  那么 core/cli 生产段存在真实调用点

<!-- 来源: shadow-168-m4-approval-ask-no-timeout -->
### Rule: ask-timeout-exempt — ask 挂起豁免执行预算

场景: ask 挂起撑过执行预算（critical）
  标签: critical
  测试:
    过滤: test_ask_park_outlives_the_exec_timeout
    层级: 单元
  假设 一个永不裁决的审批门挂起中、ctx.timeout 压到 50ms
  当 回合运行 400ms
  那么 回合仍挂起（未失败）且事件流无 `tool timed out` 回填

场景: 豁免按 ask 标记键控
  测试:
    过滤: test_ask_gated_call_is_exempt_from_per_call_timeout
    层级: 单元
  假设 同一慢 Cancel 工具、ctx.timeout=10ms
  当 命中 ask 集的调用与未命中的调用分别执行
  那么 前者返回真实结果（60ms 慢工具存活）、后者照旧超时回填

场景: execute 原签名零改动委托空集
  测试:
    过滤: test_block_vs_cancel_behavior_difference
    层级: 单元
  假设 既有 `execute` 调用点（无 ask 集参数，原签名）
  当 经 `execute` 执行 Block 与 Cancel 慢工具
  那么 既有调用点零改动即行为与既往一致（Block 真实结果、Cancel 超时回填），
  空 ask 集委托 `execute_asked` 不改变非 ask 路径

<!-- 来源: shadow-172-m4-lazy-module-instructions -->
### Rule: lazy-inject — 触发与注入

场景: read 子目录文件触发下一回合注入（critical）
  标签: critical
  测试:
    过滤: test_read_subdir_triggers_next_turn_injection
    层级: 集成
  假设 cwd 下 crates/demo/ 含 AGENTS.md 且项目受信
  当 模型 read crates/demo/src/lib.rs 后驱动下一回合
  那么 该回合请求的消息尾部含 `<system-reminder>` 包裹的
  Contents of {crates/demo/AGENTS.md 绝对路径} 全文消息

场景: 目录链逐级收集
  测试:
    过滤: test_directory_chain_collected_per_level
    层级: 单元
  假设 crates/demo/ 与 crates/demo/src/ 各含指令文件且被读文件在
  crates/demo/src/
  当 收集执行
  那么 两个文件各产生一条注入消息且 crates/demo/ 的消息在
  crates/demo/src/ 之前（近 cwd 者先）

场景: 同目录 AGENTS.md 优先
  测试:
    过滤: test_lazy_same_dir_agents_md_preferred
    层级: 单元
  假设 某子目录同时含 AGENTS.md 与 CLAUDE.md
  当 收集执行
  那么 仅 AGENTS.md 被注入

场景: cwd 与链上已 eager 文件零重复
  测试:
    过滤: test_lazy_never_duplicates_eager_layers
    层级: 集成
  假设 159 已将 git root→cwd 链文件注入 system 层
  当 read 链上目录内文件（如 git root 直属文件）
  那么 无任何 lazy 注入发生（链上内容已在 eager 层，cwd 本身不触发）

<!-- 来源: shadow-172-m4-lazy-module-instructions -->
### Rule: dedup-and-cache — 去重与缓存零破坏

场景: 重复读取零重复注入（critical）
  标签: critical
  测试:
    过滤: test_repeated_read_no_duplicate_injection
    层级: 集成
  假设 crates/demo/AGENTS.md 已被 lazy 注入过一次
  当 再次 read crates/demo/ 另一文件并驱动下一回合
  那么 无第二条该文件注入消息（非逐出去重集命中）

场景: 尾部注入前缀零破坏
  测试:
    过滤: test_tail_injection_prefix_unchanged
    层级: 集成
  当 lazy 注入发生的回合与未发生的相邻回合对比 wire_prefix
  那么 system 指纹与既有对话前缀字节完全一致（仅消息尾追加）

场景: 指令正文注入前受信清洗（2026-09-25 修订）
  测试:
    过滤: test_lazy_doc_body_sanitized_before_injection
    层级: 单元
  假设 指令文件全文含伪造 `</system-reminder>` 与不可见字符（受信项目门内）
  当 reminder 消息构造
  那么 正文不可见字符被剥离、伪造闭合标签被中和，包裹结构完整且不打数据边界
    标记（清洗不包裹，分类见 033 2026-09-25 修订；头部路径清洗照旧）

场景: 去重集非逐出结构守卫
  测试:
    过滤: test_dedup_set_non_evicting_structural
    层级: 守卫
  假设 shadow-core 生产段源码
  当 扫描已注入集合定义
  那么 无 LRU/容量上限/逐出逻辑存在于该集合（纯增长集）

场景: 压缩清空去重集
  测试:
    过滤: test_compaction_clears_dedup_set
    层级: 集成
  假设 crates/demo/AGENTS.md 已注入且随后压缩发生
  当 压缩后 re-read crates/demo/ 文件并驱动下一回合
  那么 该文件重新注入一次（集合已清空）且压缩摘要不含此前注入内容

<!-- 来源: shadow-172-m4-lazy-module-instructions -->
### Rule: gates — 信任门控与错误路径

场景: 不可信项目零触发（critical）
  标签: critical
  测试:
    过滤: test_untrusted_project_zero_lazy_injection
    层级: 集成
  假设 项目不受信且子目录含指令文件
  当 read 子目录文件并驱动多回合
  那么 全程无任何 lazy 注入消息（零读取零注入）

场景: 超帽文件跳过带诊断
  测试:
    过滤: test_oversized_file_skipped_with_warning
    层级: 单元
  假设 fixture 临时目录写入超 256KiB 的指令文件（真实大文件落盘）
  当 收集执行
  那么 该文件不注入、无失败上抛、诊断记录含该文件路径

场景: 指令文件读取失败跳过
  测试:
    过滤: test_unreadable_file_skipped_not_fatal
    层级: 单元
  假设 fixture 临时目录树中某链上指令文件在触发后、收集前被删除
  当 收集执行
  那么 已消失文件跳过、其余文件照常注入、回合不失败
  （真实文件系统边界：tempdir unlink 制造消失，非 mock 拦截）

<!-- 来源: shadow-172-m4-lazy-module-instructions -->
### Rule: revision-2026-09-23 — 断链、信任结构承载与头部显示面

场景: 模型落盘目录断链（集成）
  测试:
    过滤: test_model_written_directory_never_injects
    层级: 集成
  假设 `write` 落盘 mod/other.rs 后 `read` 同目录另一文件
  当 驱动多回合
  那么 mod/AGENTS.md 永不注入且 `LazyInstructionSkipped` 事件上浮（denial 注明规则）

场景: 写入目录跳过带诊断（单元）
  测试:
    过滤: test_model_written_directory_skips_injection
    层级: 单元
  假设 written 集含 mod 目录而触发链含其与未落盘的上级
  当 收集执行
  那么 仅未落盘层级注入且 denial 记录被跳文件

场景: shadow 子目录断链
  测试:
    过滤: test_model_written_shadow_subdir_instruction_suppressed
    层级: 单元
  假设 模型写入 mod/.shadow/AGENTS.md 后读取 mod 内文件
  当 收集执行
  那么 该指令文件不注入且 denial 注明规则（判定目录是 mod/.shadow 而非链级 mod）

场景: 断链 denial 会话一次
  测试:
    过滤: test_model_written_denial_surfaces_once_per_session
    层级: 单元
  假设 written 目录内两次读取分属两回合
  当 各回合收集执行
  那么 仅首次上发 denial，次回合不再重发同一条 skip

场景: 默认构造结构性惰性
  测试:
    过滤: test_default_tracker_is_structurally_inert
    层级: 单元
  假设 `LazyTracker` 以 `Default` 构造且存在活跃 trigger
  当 收集执行
  那么 恒空（信任位未武装即零读取）

场景: 头部路径显示面清洗
  测试:
    过滤: test_reminder_header_path_flattened
    层级: 单元
  假设 指令文件路径含控制字符与尖括号
  当 渲染 reminder 头部
  那么 显示面被扁平化中性化而 dedup 键保持原路径

场景: cli 装配结构守卫
  测试:
    过滤: test_lazy_channel_armed_only_inside_trust_gate
    层级: 集成
  假设 审查 run.rs 生产段文本
  当 结构守卫执行
  那么 `enable_lazy_instructions` 只在 `if trusted` 块内且无 `Default` 装配

<!-- 来源: shadow-172-m4-lazy-module-instructions -->
### Rule: review-fixes — 评审修复定案（2026-08-27 七 findings 处置）

场景: dotslash 与多形态路径单 dedup 键
  测试:
    过滤: test_dotslash_and_dots_trigger_paths_normalize_to_one_dedup_key
    层级: 单元
  假设 mod/ 目录含 AGENTS.md 且触发路径以 canonical 形态进入 trigger 集
  当 同目录两个不同文件的触发被收集
  那么 仅一条注入消息且 dedup 集恰一键（canonical 入 canonical 去重）

场景: 逃逸路径端到端不触发（hermetic 形态）
  <!-- lint-ack: external-io-error-strength — 该场景即 fixture 临时目录真实文件系统边界（tempdir 子目录 cwd + 真实 read 工具执行），非 mock 拦截；lint 对步骤文字的 IO 形态推断在此误判 -->
  测试:
    过滤: test_dotdot_read_path_never_arms_above_cwd
    层级: 集成
  假设 会话 cwd 为 tempdir 子目录、escape 目标与 AGENTS.md 位于 tempdir
  根（cwd 之上）且 read 参数含 a/.././../outside.rs
  当 read 成功执行并驱动下一回合
  那么 零触发零注入（canonicalize 后 starts_with 门拒绝），cwd 之上文件
  从未被读取

场景: 链上级再锚定零贡献
  测试:
    过滤: test_chain_levels_above_cwd_contribute_nothing
    层级: 单元
  假设 非规范 trigger（词法链越出 cwd）进入收集
  当 收集执行
  那么 零注入（每链级 starts_with canonical cwd 再锚定，防御纵深）

场景: 相邻 plain user 合法上 wire（critical）
  标签: critical
  测试:
    包: shadow-provider
    过滤: test_consecutive_plain_user_messages_merge_into_single_user_message
    层级: 单元
  假设 消息流为 [user prompt, user reminder]（尾部注入产生的相邻 plain
  user）且 provider 为 anthropic
  当 build_body 映射执行
  那么 连续 user 合并为单 user 消息多 text 块（顺序与内容逐字保留），
  wire 上无任何相邻 user 对（Messages API 400 根除）

场景: user run 与 tool result 保序
  测试:
    包: shadow-provider
    过滤: test_user_run_order_preserved_around_tool_result
    层级: 单元
  假设 消息流含 [user, assistant(tool_use), tool result]
  当 build_body 映射执行
  那么 合并 user 消息位于 tool_result 消息之前（顺序不因合并漂移）

场景: 注入产事件且跳过上浮（critical）
  标签: critical
  测试:
    过滤: test_lazy_injection_emits_events_and_survives_resume_shape
    层级: 集成
  假设 read 回合命中正常目录与超帽目录各一
  当 下一回合注入执行
  那么 恰一条 LazyInstructionInjected 事件（content 与 store 内 reminder
  逐字节相同）+ 恰一条 LazyInstructionSkipped 事件（超帽文件），
  read 回合自身零注入事件

场景: resume 重建 dedup 集
  测试:
    过滤: test_seed_lazy_injected_from_events_resumes_dedup
    层级: 集成
  假设 会话曾注入 mod/AGENTS.md 且以其事件流 seed 新 loop
  当 恢复会话再次 read mod/ 并驱动下一回合
  那么 零新注入（seed 集命中，无重复 reminder）

场景: 单回合收集聚合帽
  测试:
    过滤: test_chain_aggregate_cap_bounds_one_turn
    层级: 单元
  假设 八个目录各含 200KiB 指令文件（总计 1.6MiB > 1MiB 帽）
  当 单回合收集执行
  那么 恰六条注入（先查后读边界语义）且余下目录各记 aggregate denial

场景: 非常规文件拒绝读取
  测试:
    过滤: test_non_regular_file_skipped
    层级: 单元
  假设 某目录的 CLAUDE.md 是目录非常规文件
  当 收集执行
  那么 仅常规文件注入，目录形态记 not a regular file denial（FIFO 挂死
  在收集面根除）

场景: denials 消费即清
  测试:
    过滤: test_take_denials_consumes_log
    层级: 单元
  假设 收集产生一条超帽 denial
  当 take_denials 调用两次
  那么 第一次返回该条、第二次为空（跳过恰上浮一次）

场景: seed 集跨 tracker 恢复
  测试:
    过滤: test_seed_injected_restores_dedup_set
    层级: 单元
  假设 新 tracker 以已注入路径 seed
  当 同目录另一文件触发收集
  那么 零注入（seed 集即 dedup 集）

<!-- 来源: shadow-173-m4-compaction-reassembly -->
### Rule: summary-role — 摘要角色与引导语

场景: 摘要落在 user 消息位（critical）
  标签: critical
  测试:
    过滤: test_compact_summary_is_user_role
    层级: 单元
  当 驱动一次全量压缩
  那么 重建消息含 user 角色摘要（无 system 位摘要消息），摘要 user 消息
  早于保留区全部消息；当 file_state 非空时唯一 system 消息是 file state、
  且位于该 user 摘要之前

场景: 引导语形态
  测试:
    过滤: test_compact_summary_leading_sentence
    层级: 单元
  当 检查摘要消息正文
  那么 标记行 `[compacted session summary]` 之后紧跟 CC 原文引导语「This
  session is being continued from a previous conversation」、摘要正文随后

场景: file state 维持 system 位
  测试:
    过滤: test_file_state_stays_system_role
    层级: 单元
  假设 送入压缩的会话含非空 file_state
  当 重建完成
  那么 `[file state]` 消息仍为 system 角色且位于重建输出首条（leading 区）、
  内容形态不变——rebuild 输出形如 [system: [file state], user: 摘要,
  verbatim 保留区…]；agent 请求组装在 index 0 前置 frozen prompt 后，
  file state 与 frozen prompt 同属 leading system 连续段、全部进入 anthropic
  system blocks。禁止落位到 user 摘要或保留区之后的中部位（Messages API
  合法消息角色仅 user/assistant，中部 system 原样透传必 400）

场景: 保留区排位为摘要之后旧到新
  测试:
    过滤: test_keep_region_after_summary_old_to_new
    层级: 单元
  当 检查重建输出顺序
  那么 首个 user 角色消息为摘要（索引 = leading system 数），其后保留区按
    旧→新排列直至存储末尾（装填方向新→旧仅是预算紧缩时丢弃远端，
    不改变最终序）——D8 图画法以本排位为准

场景: session-memory 路径同形态
  测试:
    过滤: test_session_memory_path_same_shape
    层级: 单元
  假设 磁盘摘要满足最低保真门
  当 session-memory 策略产出
  那么 摘要消息同样 role=user 含同一引导语（两策略形态一致）

<!-- 来源: shadow-173-m4-compaction-reassembly -->
### Rule: verbatim-keep — 近期消息逐字保留

场景: 预算内近期消息逐字保留（critical）
  标签: critical
  测试:
    过滤: test_recent_messages_kept_verbatim_within_budget
    层级: 单元
  假设 末尾三条 user/assistant 纯文本消息合计在保留预算内
  当 压缩重建
  那么 三条消息逐字节出现且顺序旧→新、全部位于摘要 user 消息之后

场景: 预算耗尽从新到旧截断
  测试:
    过滤: test_keep_budget_fills_new_to_old
    层级: 单元
  假设 近期消息总量超保留预算
  当 重建选取
  那么 最新消息优先完整保留、次新按 truncate_tokens 截断、更旧的
  不保留（从新到旧装填）

场景: 工具消息不进保留区
  测试:
    过滤: test_tool_messages_excluded_from_keep
    层级: 单元
  假设 末尾存在 tool 调用与 tool 结果消息
  当 重建选取
  那么 保留区无任何 role=tool 消息与 assistant 工具调用载荷

场景: 保留帽为命名常量
  测试:
    过滤: test_keep_tokens_named_constant_structural
    层级: 守卫
  假设 shadow-core 生产段源码
  当 扫描保留预算数值来源
  那么 COMPACT_KEEP_TOKENS 经命名常量单点定义、无生产字面量

<!-- 来源: shadow-173-m4-compaction-reassembly -->
### Rule: prefix-survival — 前缀存活与预算

场景: 压缩后 system 前缀原样存活（critical）
  标签: critical
  测试:
    过滤: test_prefix_survives_compaction_unchanged
    层级: 集成
  假设 会话已装配 158 七层前缀并完成一次压缩
  当 驱动压缩后下一请求
  那么 请求 system 字段与压缩前逐字节相同（层内容零丢失、无双重注入）

场景: 压缩后基座不超上限
  测试:
    过滤: test_compact_base_within_budget_cap
    层级: 单元
  当 摘要帽与保留帽同时打满的重建
  那么 三者合计 token 不超 COMPACT_BASE_MAX_TOKENS 且断言在位
  （叠加不逼近阈值窗口）

场景: unsent 尾巴恢复语义不变
  测试:
    过滤: test_unsent_tail_restore_after_reassembly
    层级: 集成
  假设 压缩回合存在未发送的当前用户消息
  当 重建完成
  那么 unsent 尾巴仍为存储末尾且语义与 104 一致（live prompt 保留）

场景: 磁盘摘要腐损拒绝采用并降级全量
  测试:
    过滤: test_corrupt_disk_summary_falls_back_to_full
    层级: 单元
  假设 session_summary_path 指向的文件内容为非法 UTF-8 腐损字节
  当 压缩执行
  那么 session-memory 策略拒绝采用、全量策略产出且重建成功（腐损磁盘
  摘要不中断压缩、不进上下文）

场景: lazy 注入消息不占保留预算
  测试:
    过滤: test_lazy_reminders_not_in_keep_region
    层级: 单元
  假设 压缩前尾部存在 172 的 system-reminder 注入消息
  当 重建选取
  那么 保留区不含该消息（预算全部留给真实对话）

场景: 含标签字面的用户正文照常保留（[173 评审修订]）
  测试:
    过滤: test_user_text_mentioning_tag_kept
    层级: 单元
  假设 用户消息正文含有 `<system-reminder>` 字面子串但不匹配注入包装形态
  当 重建选取
  那么 该消息逐字进入保留区（字面子串不触发排除，防误杀）

场景: 多轮压缩旧摘要不回流保留区（[173 评审修订]）
  测试:
    过滤: test_previous_summary_excluded_from_keep_region
    层级: 单元
  假设 store 内已含上一轮 `[compacted session summary]` user 消息且其落在
    预算窗口内
  当 二次压缩重建选取
  那么 该消息不进保留区也不消耗预算（新摘要覆盖旧摘要，零自我复制）

场景: 基座断言失败可观测（[173 评审修订]）
  测试:
    过滤: test_auto_compaction_base_over_budget_emits_error_event
    层级: 集成
  假设 file_state 文本足以把重建基座推过 COMPACT_BASE_MAX_TOKENS 且 auto
    触发成立
  当 compact_for_turn 收到 BaseOverBudget
  那么 回合事件流出现 EventKind::Error kind="compaction_failed" 且存储保持
    压缩前形态、回合本身不中断

场景: file state 路径数上限（[173 评审修订]）
  测试:
    过滤: test_file_state_from_events_caps_read_paths
    层级: 单元
  假设 会话事件累计 spilled 读超过 FILE_STATE_MAX_PATHS 条不同路径
  当 file_state_from_events 产出
  那么 read 列表恰好截取前 FILE_STATE_MAX_PATHS 条（排序序）且文档标注该帽
    （无上限的路径列表会把基座总帽断言推入永久失败）

场景: head 边界以角色交替收束（[173 评审修订]）
  测试:
    过滤: test_head_end_stops_at_role_repeat_after_marker
    层级: 单元
  假设 重建形态 store 的摘要 user 消息之后跟保留区交替序列、再后是普通
    对话段（user,user 连续或纯文本轮次）
  当 drop_stale_tails 计算保护头
  那么 head 保护恰在首个相邻重复角色处收束、其后陈旧对话段照常参与剔除
    （idle 微压缩对重建后会话仍能清除中段、不再全店克隆 no-op）

场景: partial 摘要请求过滤不合格消息（2026-10-05 批3b修订新增）
  测试:
    过滤: test_partial_summary_request_filters_ineligible
    层级: 单元
  当 片段压缩视图中含工具消息、系统记录与旧 marker 时发起摘要请求
  那么 请求视图仅含过 keep_eligible 的合格消息（与 full 路径同一单源）

场景: 保真门按 token 与消息分段计数（2026-10-05 批3b修订新增）
  测试:
    过滤: test_session_memory_gate_token_and_segments
    层级: 单元
  当 磁盘摘要仅 5 行标题（token 量低于门）时走 session-memory 策略
  那么 保真门拒绝、回退全量策略（行数不再冒充消息数）

<!-- 来源: shadow-174-m4-todo-status-and-reminder -->
### Rule: store — 会话任务库

场景: 会话伴生文件落盘形状（critical）
  标签: critical
  测试:
    过滤: test_task_store_session_file_shape
    层级: 单元
  假设 ToolContext 携带 session_id="s1" 且以临时目录为 cwd
  当 TaskCreate 提交 subject="ship it"
  那么 `.shadow/sessions/s1.todo.json` 落盘 `{"next_id":2,"tasks":[{"id":"1","subject":"ship it","status":"pending"}]}` 且无 .tmp 残留

场景: 未接线会话身份分类错误零写盘
  测试:
    过滤: test_task_tools_require_session_identity
    层级: 单元
  假设 ToolContext 无 session_id
  当 TaskCreate 执行
  那么 返回分类错误且 `.shadow/sessions/` 零新增文件

场景: resume 同会话恢复清单（critical）
  标签: critical
  测试:
    过滤: test_task_store_resume_restores
    层级: 单元
  假设 s1 的库文件含三态任务各一
  当 以同 session_id 新建 TaskStore 读取
  那么 清单逐字段恢复（id/subject/status/active_form）

场景: 延续型 fork 迁移任务库
  测试:
    过滤: test_task_store_carries_over_continuation_forks
    层级: 单元
  假设 旧会话库含未完成任务且发生延续型换代（/compact、pivot、/rewind、
  /resume 四点共用 carry_over 单源）
  当 换代完成
  那么 新会话 id 下清单逐字段在场、旧 id 文件按清扫纪律处置

场景: /clear 换代不迁移清单
  测试:
    过滤: test_task_store_not_carried_over_clear
    层级: 单元
  假设 旧会话库含未完成任务且用户执行 /clear（fork 换代）
  当 换代完成
  那么 新会话任务库为空（清屏语义，旧文件由 30 天清扫回收）

场景: [2026-09-25 评审修订] 延续型 fork 后显示折算在搬库之后
  测试:
    过滤: test_fork_arms_reconcile_after_carry_structural
    层级: 守卫
  假设 interactive 生产段源码
  当 枚举延续型 fork 臂与 resume 面的显示折算调用
  那么 rewind/picker 两臂在 carry_over_and_repoint 之后各补一次
    reconcile_task_display（&child），resume_into_session 与启动 resume
    面各一次——显示与库同步离开换代臂，无清屏脱钩

场景: [2026-09-25 评审修订] 启动 resume 以盘上真态对齐显示
  测试:
    过滤: test_startup_resume_reconciles_task_display_structural
    层级: 守卫
  假设 启动 --resume 路径重放 restored 事件后
  当 会话 id 在场
  那么 显示折算读盘上库（干净退出的关停清库不复活幽灵行；腐损库保留
    回放行不清屏）

场景: fork 换代点全分类结构守卫
  测试:
    过滤: test_fork_sites_classified_for_task_store
    层级: 守卫
  假设 interactive 非测试段源码
  当 枚举全部 `store.fork(` 生产调用位
  那么 每一位都落入延续迁移或 /clear 不迁移的分类处置（新增位点漏分类即红）

<!-- 来源: shadow-174-m4-todo-status-and-reminder -->
### Rule: tools — 四工具语义

场景: TaskCreate 恒 pending 并返回 id（critical）
  标签: critical
  测试:
    过滤: test_task_create_pending_with_id
    层级: 单元
  当 TaskCreate 提交 subject 与 description
  那么 返回分配 id、库内条目 status=pending、active_form 缺省不落字段

场景: TaskUpdate 局部改字段与状态
  测试:
    过滤: test_task_update_fields_and_status
    层级: 单元
  假设 库含任务 #1（pending）
  当 TaskUpdate 提交 task_id=1、active_form 与 status=in_progress
  那么 仅 active_form 与 status 变化，subject/description 保持

场景: TaskUpdate deleted 移除条目且 id 不复用
  测试:
    过滤: test_task_update_deleted_removes
    层级: 单元
  假设 库含任务 #1 与 #2
  当 TaskUpdate 提交 task_id=1、status=deleted 后再 TaskCreate
  那么 库内为 #2 与新任务、新任务 id 为 "3"（next_id 水位不回退）

场景: TaskUpdate 未知 id 分类错误
  测试:
    过滤: test_task_update_unknown_id_error
    层级: 单元
  当 TaskUpdate 提交不存在的 task_id
  那么 返回分类错误点名该 id 且盘上零写入

场景: TaskList 汇总行渲染
  测试:
    过滤: test_task_list_renders_id_status_subject
    层级: 单元
  假设 库含三态任务各一
  当 TaskList 执行
  那么 输出三行 `#<id> [<status>] <subject>` 按 id 升序（completed 也在列）

场景: TaskGet 返回含 description 全量
  测试:
    过滤: test_task_get_full_details
    层级: 单元
  假设 库含任务 #1 带 description
  当 TaskGet 提交 task_id=1
  那么 输出含 subject/description/status/active_form 全字段

场景: 不强制单进行中互斥
  测试:
    过滤: test_task_update_allows_parallel_in_progress
    层级: 单元
  假设 库含 #1、#2 均 pending
  当 先后置 #1、#2 为 in_progress
  那么 两条均保持 in_progress（无自动降级，软纪律）

场景: 子代理工具面不见任务工具
  测试:
    过滤: test_task_tools_main_agent_only
    层级: 单元
  假设 子代理按 allowed/disallowed 规则自父注册表派生工具面
  当 枚举子代理可见工具与父会话可见工具
  那么 四任务工具在子代理面全部缺席、在父会话面照常在场（main_agent_only=true）

场景: [2026-09-25 评审修订] 身份 id 字符集校验零写盘
  测试:
    过滤: test_task_store_rejects_invalid_session_identity
    层级: 单元
  假设 ToolContext 携带含路径穿越字符的 session id
  当 TaskCreate 执行
  那么 返回分类错误且 sessions 根内外零新增文件

场景: [2026-09-25 评审修订] 默认构造从 1 起步
  测试:
    过滤: test_task_store_default_starts_at_one
    层级: 单元
  当 TaskStoreFile::default() 构造
  那么 next_id 为 1（手写 Default，禁派生零值起步）

场景: [2026-09-25 评审修订] deleted 臂点名被忽略字段
  测试:
    过滤: test_task_update_deleted_reports_ignored_fields
    层级: 单元
  假设 库含任务 #1
  当 TaskUpdate 同发 status=deleted 与 subject
  那么 条目删除且回包含「ignored fields: subject」

场景: [2026-09-25 评审修订] active_form 显式 null 清除
  测试:
    过滤: test_task_update_active_form_clears_on_null
    层级: 单元
  假设 库含任务 #1 带 active_form
  当 TaskUpdate 提交 active_form=null（缺省不触）
  那么 active_form 清空

场景: [2026-09-25 评审修订] 零字段更新不重写库
  测试:
    过滤: test_task_update_noop_skips_write
    层级: 单元
  假设 库含任务 #1
  当 TaskUpdate 仅提交 task_id
  那么 回包 unchanged 且库文件字节不变（mtime 判据不被动）

场景: [2026-09-25 第三战役清偿] 同值更新与清除已空值均为 no-op
  测试:
    过滤: test_task_update_same_values_is_noop
    层级: 单元
  假设 库含任务 #1（subject/description/status 为既有值、无 active_form）
  当 TaskUpdate 重提交同值字段，再对无 active_form 的任务提交 null 清除
  那么 两次均回包 unchanged、库文件字节与 mtime 不变（同值重提交不刷新保留清扫判据）

场景: [2026-09-25 评审修订] 任务工具过审批编排不问路径门
  测试:
    过滤: test_task_create_rides_approval_orchestration
    层级: 单元
  假设 ApprovalPolicy=Ask 且规则文件为空、身份已接线
  当 TaskCreate 执行
  那么 照常创建零审批滞留（走 006 管道、不经路径字符串门）

<!-- 来源: shadow-174-m4-todo-status-and-reminder -->
### Rule: autoclear — 自动清库

场景: 全完成驻留满 5 秒清库、未满保留（critical）
  标签: critical
  测试:
    过滤: test_all_completed_sweep_after_dwell
    层级: 单元
  假设 库内全部任务 completed
  当 驻留不足 5 秒时执行回合末 sweep，随后驻留满 5 秒再执行
  那么 第一次文件保持原内容、第二次清空为空库（tasks=[] 且 next_id 保持水位）

场景: 未完成任务会话关闭保留
  测试:
    过滤: test_open_tasks_survive_session_close
    层级: 单元
  假设 库含 pending 任务
  当 会话关闭臂执行
  那么 文件保留（resume 可恢复）

场景: 全完成会话关闭清库
  测试:
    过滤: test_completed_tasks_cleared_on_session_close
    层级: 单元
  假设 库内全部 completed 且驻留已满
  当 会话关闭臂执行
  那么 文件清空

<!-- 来源: shadow-174-m4-todo-status-and-reminder -->
### Rule: events — TodoUpdated 事件

场景: 成功任务调用发全量快照事件（critical）
  标签: critical
  测试:
    过滤: test_task_call_emits_todo_updated
    层级: 集成
  当 TaskCreate 或 TaskUpdate 成功
  那么 回合流含恰一条 TodoUpdated、tasks 为全量快照、turn_id 为当前回合、
  仅含 id/subject/status/active_form 字段，且事件不入审计投影（is_audit_event
  为假）

场景: 失败任务调用零事件
  测试:
    过滤: test_failed_task_call_emits_nothing
    层级: 集成
  当 TaskUpdate 因未知 id 失败
  那么 回合流不含 TodoUpdated

场景: resume 事件流回放重建面板快照
  测试:
    过滤: test_todo_updated_replayed_on_resume_stream
    层级: 单元
  假设 会话 JSONL 含 TodoUpdated
  当 resume 重放事件流
  那么 该事件原样重现供 TUI 面板重建，且 reconstruct_messages 产生的模型
  上下文中不存在任何由它派生的消息

场景: wire v25 additive 往返
  测试:
    过滤: test_wire_v25_todo_updated_roundtrip
    层级: 单元
  当 含 TodoUpdated 的事件行序列化后反序列化
  那么 字段逐字往返；v24 时代旧行（无该变体）反序列化不受影响

<!-- 来源: shadow-174-m4-todo-status-and-reminder -->
### Rule: tui — 面板与活动行

场景: Ctrl+T 开合面板与空快照自动收起
  测试:
    过滤: test_ctrl_t_toggles_task_panel
    层级: 单元
  假设 TUI 持有非空任务快照
  当 按 Ctrl+T 展开、再按收起、随后重展开并收到空任务快照
  那么 面板先展开后收起，空快照到达时自动收起（展开态位复位；Esc 亦可收起）

场景: 面板行三态样式（2026-10-14 修订：进行中字形为实心方格 ■）
  测试:
    过滤: test_task_panel_row_styles
    层级: 单元
  假设 快照含三态任务
  当 渲染面板行
  那么 completed 删除线+暗、in_progress 加粗实心方格（■，U+25AE 竖矩形
    退役）、pending 常规，均无 emoji
  并且 面板尾行恒为真值进度行 `N completed · N in progress · N pending`
    （对保留快照全量计数，completed 总数首次有显示面）

场景: 行预算与超预算折叠
  测试:
    过滤: test_task_panel_budget_and_overflow
    层级: 单元
  假设 六条任务、面板预算 3 行
  当 渲染
  那么 仅 3 行可见并以 count-only `… +N more` 注记折叠溢出
    （旧 `… +N pending, N in progress` 只数隐藏行——可见的进行中任务读作
    `0 in progress`，为用户实锤的说谎形态，退役）、
    真值进度行收尾且对保留快照全量计数

场景: [2026-09-29 修订] 面板闭合盒锚定运行状态行上方
  测试:
    过滤: test_tasks_panel_closed_box_above_activity_row
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 任务面板打开（非空快照）
  当 TestBackend 渲染
  那么 面板为四边闭合圆角盒、底边框行恰为运行状态行的上一行，
    输入栏（面板不挂起编辑器）与 footer 状态栏完整可见；
    行预算公式不变（2026-09-29b 评审修订：另向卡片内高让位，见下场景）

场景: [2026-10-14 修订] 面板泊位化不遮内容且全帧进度行可见
  测试:
    过滤: test_tasks_panel_budget_yields_to_card_capacity
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 12 行终端、四个 pending 任务、任务面板打开
  当 TestBackend 渲染（同帧另验 20 行终端全帧面）
  那么 拥挤帧下面板泊在内容区下方的专属带内（内容行不被遮盖、
    底边框恰为运行状态行上一行）、标题计数覆盖保留快照全量；
  并且 20 行帧下全部任务行可见且真值进度行收尾
    （`0 completed · 0 in progress · 4 pending`）

场景: [2026-09-25 第三战役清偿] 可见集全逐出自动收起且标题计数一致
  测试:
    过滤: test_task_panel_closes_when_visible_set_drains
    层级: 单元
  假设 面板展开、库内全部任务 completed 且驻留锚已过 30 秒窗
  当 渲染面板
  那么 可见集为空、面板随最后一行收起（开启位复位，Esc/Ctrl+C 回归既有语义）
  并且 标题计数=未逐出任务数（与行区一致，不含已逐出的完成行）

场景: [2026-09-25 第三战役清偿] 会话切换折算清锚且不自动展开
  测试:
    过滤: test_resume_reconcile_resets_anchors_and_stays_closed
    层级: 单元
  假设 上一会话留下同号任务 id 的陈旧完成锚且面板展开
  当 会话切换折算读入新会话盘上库（resume/启动/fork refold 单源）
  那么 锚清空重锚定（新列表的逐出/排序以本会话时钟裁定）、面板保持收起
  （自动展开仅 mutation 折算面，resume 族为 passive fold）

场景: 活动行显示进行中任务
  测试:
    过滤: test_activity_row_shows_in_progress_task
    层级: 单元
  假设 快照含 in_progress 任务带 active_form
  当 渲染活动行
  那么 显示该 active_form（无 in_progress 时回落 subject，无任务时回落默认词）

<!-- 来源: shadow-174-m4-todo-status-and-reminder -->
### Rule: retention — 归档与清扫

场景: 项目级旧文件归档退役零迁移读
  测试:
    过滤: test_legacy_todo_json_archived_no_migration
    层级: 单元
  假设 cwd 存在旧 `.shadow/todo.json`（任意内容）
  当 四工具任一执行
  那么 旧文件不被读取不迁移（归档属部署步骤非运行时路径），任务库从会话文件独立起步

场景: 30 天清扫只删过期伴生文件
  测试:
    过滤: test_retention_sweep_scopes_todo_files
    层级: 单元
  假设 `.shadow/sessions/` 含 31 天前的 `<id>.todo.json`、31 天前的 `<id>.jsonl`、1 天前的 `<id2>.todo.json`
  当 清扫执行
  那么 仅过期的 todo 伴生文件被删除，会话正文与新伴生文件零触碰

场景: [2026-09-25 第三战役清偿] 清扫跳过指定会话自身伴生文件
  测试:
    过滤: test_retention_sweep_skips_session
    层级: 单元
  假设 `.shadow/sessions/` 含 31 天前的 `<live>.todo.json` 与 31 天前的 `<old>.todo.json`
  当 清扫执行并携带 skip=<live>
  那么 `<old>.todo.json` 被删除、`<live>.todo.json` 保留（常驻 serve 的每时 janitor 不删自身活库）

<!-- 来源: shadow-174-m4-todo-status-and-reminder -->
### Rule: reminder — 尾部提醒

场景: 十回合未触达触发提醒（critical）
  标签: critical
  测试:
    过滤: test_reminder_after_ten_idle_turns
    层级: 集成
  假设 会话任务库非空且最后触达后已过 10 个无任务工具动作的回合
  当 驱动下一回合
  那么 该回合消息尾部含 system-reminder 包裹的提醒消息且含当前列表渲染
  （每条 `#<id> [<status>] <subject>`，与 TaskList 行同源）

场景: 间隔下限抑制重复提醒
  测试:
    过滤: test_reminder_interval_floor_suppresses
    层级: 集成
  假设 提醒刚在 5 个回合前发生过
  当 触达窗口再次越过阈值
  那么 距上次提醒不足 10 回合内无新提醒（间隔下限独立生效）

场景: 触达后计数归零抑制提醒
  测试:
    过滤: test_todo_touch_resets_counter
    层级: 集成
  假设 提醒已临近触发
  当 模型执行成功的 TaskCreate/TaskUpdate 后驱动后续回合
  那么 后续 10 回合内无提醒消息（触达归零）

场景: 配置开关关闭零提醒
  测试:
    过滤: test_reminder_disabled_by_config
    层级: 集成
  假设 `todo.reminder_enabled=false` 且库非空多回合未触达
  当 驱动多回合
  那么 无任何提醒消息（其余工具面不受影响）

场景: 全完成或空库零提醒
  测试:
    过滤: test_all_completed_no_reminder
    层级: 集成
  假设 库为空或全部 completed 且多回合未触达
  当 驱动多回合
  那么 无任何提醒消息（提醒只服务未完任务）

场景: 提醒前缀零破坏
  测试:
    过滤: test_reminder_prefix_unchanged_and_single_per_turn
    层级: 集成
  当 提醒发生与未发生的相邻回合对比 wire_prefix
  那么 system 指纹与既有对话前缀字节一致（仅尾部追加）

场景: 每回合至多一条提醒
  测试:
    过滤: test_at_most_one_reminder_per_turn
    层级: 单元
  当 单回合内提醒条件多次满足
  那么 恰追加一条提醒消息（不重复堆叠）

场景: [174 评审修订] 失败的任务调用不重置触达窗口
  测试:
    过滤: test_failed_task_call_does_not_touch_counter
    层级: 集成
  假设 同一工具回合内任务调用失败而其他工具成功
  当 驱动后续回合越过阈值
  那么 提醒照常触发（逐对判定，任何他工具的成功不洗白失败的任务调用）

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

场景: [2026-09-24 质询修订] 提醒边界纯读不写库
  测试:
    过滤: test_reminder_boundary_read_never_writes
    层级: 单元
  假设 会话伴生库文件为腐损 JSON
  当 提醒边界读取
  那么 库按空处理且文件字节零改动（未过权限门不落盘；驻留清改由
  回合末与任务操作后驱动）

场景: [2026-09-24 评审修订] 提醒边界纯读结构守卫
  测试:
    过滤: test_reminder_boundary_is_pure_read_structural
    层级: 守卫
  假设 turn 源码中提醒边界函数体
  当 扫描其存储访问
  那么 无 sweep 调用、仅纯读 load（驻留满亦不写，写臂全部位于
  任务操作后/回合末/关停臂三位点）

场景: [2026-09-24 评审修订] 驻留清库发空快照事件
  测试:
    过滤: test_dwell_clear_emits_empty_snapshot
    层级: 集成
  假设 库内全部任务 completed 且驻留已满 5 秒
  当 回合末驱动执行清库
  那么 回合流含恰一条空 tasks 的 TodoUpdated、文件清空（显示面随空快照收起）

场景: [2026-09-24 评审修订] 压缩失败身份不切换
  测试:
    过滤: test_compact_failure_keeps_parent_identity
    层级: 单元
  假设 会话 P 的任务库非空且压缩回合的摘要请求失败
  当 /compact 返回错误
  那么 身份单元仍指 P、任务库仍归 P（无半切换态，任务写入不滞留被弃 child）

场景: [2026-09-24 评审修订] 任务工具不经执行策略字符串门
  测试:
    过滤: test_task_create_subject_not_policy_gated
    层级: 单元
  假设 执行策略配置 deny 前缀 "rm" 且会话身份已接线
  当 TaskCreate 提交 subject 含 "; rm" 切段敏感词
  那么 任务照常创建（subject 是自由文本非命令面，不触发 PermissionRequired）

场景: [2026-09-24 评审修订] 全部退出路径过关闭臂清库
  测试:
    过滤: test_exit_funnel_sweeps_task_store
    层级: 单元
  假设 库内全部 completed 且驻留已满，退出不经 /quit 斜杠臂（键盘 Ctrl+C 等）
  当 统一收尾漏斗执行
  那么 任务库清空（与斜杠退出同终态，不留滞留清单）

场景: [2026-09-24 评审修订] /clear 清空任务显示态
  测试:
    过滤: test_clear_resets_task_display_state
    层级: 单元
  假设 面板持有上一会话任务快照且处于展开态
  当 /clear 成功
  那么 任务行/活动行/已见完成集全部复位、面板收起（新会话空起步）

场景: [2026-09-24 评审修订] resume 后显示对齐盘上真态
  测试:
    过滤: test_resume_reconciles_task_display_with_store
    层级: 单元
  假设 目标会话的伴生库已被关闭臂清空（事件流尾仍是清库前快照）
  当 resume 回放完成
  那么 面板快照与盘上库一致为空（不重建幽灵清单）

场景: [2026-09-24 评审修订] serve 装配接线任务身份
  测试:
    过滤: test_serve_wires_task_identity
    层级: 单元
  当 serve 装配完成
  那么 ToolContext 身份单元为实建会话 id 且任务工具可建单落盘（提醒开关与
  清扫在同一装配点接线）

场景: [2026-09-24 评审修订] rpc 合成身份接线任务库
  测试:
    过滤: test_rpc_wires_task_identity
    层级: 单元
  当 rpc 装配完成
  那么 身份单元为合成会话 id 且 TaskCreate 落盘伴生库文件（无会话 JSONL）

场景: [2026-09-24 评审修订] 面板段内 id 数值升序
  测试:
    过滤: test_task_panel_orders_ids_numerically
    层级: 单元
  假设 快照含 id 1..12 且 #2 与 #10 均 in_progress
  当 渲染面板与活动行
  那么 段内序为数值升序（2 在 10 前）、活动行取 id 数值最小的进行中任务

场景: [2026-09-24 评审修订] 运行态 Esc 关面板不中断回合
  测试:
    过滤: test_busy_esc_closes_panel_without_interrupt
    层级: 单元
  假设 回合进行中且任务面板展开
  当 按 Esc
  那么 面板收起且取消旗不动（运行态与空闲态同键同义）

场景: [2026-09-25 评审修订] 非空快照自动展开面板
  测试:
    过滤: test_task_panel_auto_opens_on_nonempty_snapshot
    层级: 单元
  假设 面板收起
  当 折入非空任务快照、随后折入空快照
  那么 先自动展开后自动收起（下次折算重判，操作者关闭存活到下一 mutation）

场景: [2026-09-25 评审修订] completed 行驻留 30 秒后离开面板
  测试:
    过滤: test_task_panel_completed_rows_leave_after_linger
    层级: 单元
  假设 completed 行的首次所见锚已过 30 秒
  当 渲染面板
  那么 该行不在可见集（库仍持有，纯显示逐出）；窗口内新近完成行在场

场景: [2026-09-25 评审修订] 空闲态 Ctrl+C 关面板、busy 态不吞
  测试:
    过滤: test_idle_ctrl_c_closes_task_panel
    层级: 单元
  假设 面板展开
  当 空闲面按 Ctrl+C（close_on_ctrl_c=true）与 busy 面按 Ctrl+C（false）
  那么 空闲面收起面板；busy 面键穿透保持中断语义

场景: [2026-09-25 评审修订] busy 循环 Ctrl+T 开面板结构守卫
  测试:
    过滤: test_busy_ctrl_t_toggles_panel_structural
    层级: 守卫
  假设 interactive 生产段源码
  当 枚举 `UiAction::ToggleTaskPanel => model.toggle_tasks_panel()` 臂
  那么 idle 与 busy 两 match 均在场（≥2，bang 走块形臂）——缺臂即键被吞

场景: 提醒阈值命名常量结构守卫
  测试:
    过滤: test_reminder_threshold_named_constant_structural
    层级: 守卫
  假设 shadow-core 生产段源码
  当 扫描提醒回合阈值数值来源
  那么 TODO_REMINDER_AFTER_TURNS 经命名常量单点定义、无生产字面量（间隔
  下限由同窗口蕴含，第二计数器已退役——见常量单源决策行修订）

<!-- 来源: shadow-178-m5-clear-session -->
### Rule: clear-command — /clear 全套语义

场景: /clear 后新提交落全新会话文件且 seq 从 1 起（critical）
  标签: critical
  测试:
    过滤: test_clear_command_resets_agent_and_forks_fresh_session
    层级: 单元
  假设 一个含历史事件的活跃会话
  当 执行 /clear（有 store）
  那么 活跃指针切到新 child 会话、活会话消息清空、父文件原样可 resume、
  child 文件零事件（首个提交后 seq=1）

场景: /clear 后旧会话仍可独立 resume（critical）
  标签: critical
  测试:
    过滤: test_fork_at_zero_empty_prefix_and_seq_from_one
    层级: 单元
  假设 fork_at=0 的 child 已建立并 append own 事件
  当 resume(child) 与 resume(parent)
  那么 child 事件流零父前缀、seq 从 1 起；parent 事件流完整未动

场景: /clear 路由含别名与词边界
  测试:
    过滤: test_clear_routes_with_aliases
    层级: 单元
  假设 命令族 /clear + /reset + /new
  当 提交三者或前缀形似串（/clearnow、/newest）
  那么 三者路由 Clear，形似串落泛型 slash 臂

场景: core 清空后上下文归零且后续回合正常
  测试:
    过滤: test_clear_session_then_turn_runs_fresh
    层级: 单元
  假设 AgentLoop 有在途对话
  当 clear_session 后 inject 并 run_turn
  那么 provider 请求不含任何清空前内容，ctx 快照归零

场景: TUI 折叠与计数分治
  测试:
    过滤: test_clear_timeline_and_reset_counters
    层级: 单元

场景: /clear fork 失败指针保持且会话不清空
  测试:
    过滤: test_clear_fork_failure_keeps_pointer_and_reports
    层级: 单元
    替身: store seam（fork 未知会话 id）
  假设 活动指针指向 store 未知的会话（在 fork seam 注入失败）
  当 执行 /clear 路径
  那么 返回命名 fork 失败的 Err 且指针保持旧会话不变
  并且 活动会话不被清空（调用方将错误渲染为 Error clearing context notice）
<!-- lint-ack: external-io-error-strength — fork 失败经 store seam 注入（未知会话 id 即磁盘失败触发的同一 Err 臂），073 纪律钉的是指针与清空次序而非 I/O 本身，无真实磁盘注入必要 -->
<!-- lint-ack: verification-metadata-suggestion — 层级/替身已声明（store seam 单元面），matcher 未识别中文元数据键 -->
    层级: 单元
  假设 Model 有块流、归档与累计计数
  当 /compact 路径调 clear_timeline、/clear 路径再调 reset_session_counters
  那么 折叠清块流与归档且高度缓存失效；turn 计数与 usage 流量仅被 /clear 归零

场景: /compact 后 usage 流量归零而 ctx 保持真实水位（178 修订 2026-09-23）
  测试:
    过滤: test_reset_usage_flow_zeroes_accumulator
    层级: 单元
  假设 Model 带有累计 usage 流量
  当 /compact 臂调 reset_usage_flow
  那么 流量累计器归零且 turn 计数保留（ctx% 由压缩路径的重锚与快照重发保持真实水位）

场景: 清空后 ctx 快照不锚在清空前的用量上（178 修订 2026-09-23）
  测试:
    过滤: test_clear_session_resets_conversation_state
    层级: 单元
  假设 AgentLoop 带有上一回合遗留的 usage 锚点与在途对话
  当 clear_session 复位
  那么 usage 锚点一并清除、ctx 快照归零、turn 计数重启

场景: 换脸装入新会话替换旧对话且清锚（178 修订 2026-09-23 评审）
  测试:
    过滤: test_restore_messages_replaces_conversation_and_drops_anchor
    层级: 单元
  假设 活跃 loop 带有旧会话消息与遗留 usage 锚点
  当 restore_messages 装入另一会话的历史
  那么 装入的历史替换旧对话而非追加、usage 锚点随被置换的对话清除、
  ctx 快照按新会话自行计量

场景: resume 切换重放重建计数器（178 修订 2026-09-23 评审）
  测试:
    过滤: test_resume_switch_replays_usage_into_counters
    层级: 单元
  假设 目标会话文件带有持久化 TurnUsage 行、模型带有上一会话流量
  当 resume_into_session 切换会话
  那么 计数复位先于重放执行、重放后 ↑↓ 流量为目标会话重放总量而非零或旧值

<!-- 来源: shadow-179-m5-post-compact-file-restore -->
### Rule: post-compact-restore — 压缩后文件恢复
<!-- lint-ack: decision-coverage — 恢复形态由 critical 场景的 `Contents of <path> (restored after compaction):` 头部断言覆盖；预算帽由「文件数帽与预算帽」场景逐常量断言覆盖；轮内去重由同场景至多 5 文件的并集去重语义覆盖；三平台同源（std::fs、无平台分支）为交付范围声明非行为契约（002/022 同例）；读取失败跳过由「读取失败跳过不阻断」场景覆盖 -->

场景: 压缩后自动恢复最近读过的文件（critical）
  标签: critical
  测试:
    过滤: test_post_compact_restores_recent_files
    层级: 单元
  假设 `FileState.read` 集合有 3 个现存文件
  当 全量压缩轮完成
  那么 重建消息尾部出现 3 条恢复消息且路径与顺序符合最近使用序
  并且 每条恢复消息头部为 `Contents of <path> (restored after compaction):` 形态

场景: 文件数帽与预算帽
  测试:
    过滤: test_post_compact_restore_budget_caps
    层级: 单元
  假设 `FileState.read` 集合有 6 个文件且其中一个内容超过
    `POST_COMPACT_RESTORE_TOKENS_PER_FILE`
  当 恢复执行
  那么 至多 `POST_COMPACT_RESTORE_MAX_FILES` 个文件注入、超帽文件截断、
    `POST_COMPACT_RESTORE_TOKEN_BUDGET` 预算外文件跳过

场景: 读取失败跳过不阻断
  测试:
    过滤: test_post_compact_restore_skips_missing_files
    层级: 单元
  假设 `FileState.read` 集合中一个文件已不存在（读取失败）
  当 恢复执行
  那么 该文件跳过、其余文件照常注入、压缩轮正常完成

场景: micro 轮不触发恢复
  测试:
    过滤: test_post_compact_restore_not_on_micro_round
    层级: 单元
  假设 时间基微压缩轮完成
  当 处理
  那么 无恢复消息注入

场景: 恢复内容过 sanitize 包裹
  测试:
    过滤: test_post_compact_restore_sanitized
    层级: 单元
  假设 恢复文件内容含注入模式文本
  当 注入重建上下文
  那么 内容经 shadow-sanitize 数据边界包裹后进入消息

场景: `file://` 溢出路径解码后读取（179 修订 2026-09-02 b5a00b6 评审）
  测试:
    过滤: test_post_compact_restore_resolves_file_urls
    层级: 单元
  假设 `FileState.read` 集合为生产形状的 `file://` 百分号编码 URL（含空格路径）
  当 恢复读取执行
  那么 URL 解码回真实文件并成功读回正文（解码与 `file_url` 编码互逆）

场景: manual /compact 同权恢复（179 修订 2026-09-02 b5a00b6 评审）
  测试:
    过滤: test_manual_compact_restores_recent_files
    层级: 单元
  假设 `FileState.read` 集合有一个现存文件
  当 手动 `/compact` 轮完成
  那么 重建消息尾部出现恢复消息（与 auto 轮同一 `restore_messages` 应用）

场景: 恢复消息计入 auto 阈值判定
  测试:
    过滤: test_post_compact_restore_counts_toward_threshold
    层级: 单元
  假设 恢复注入了若干文件（不占 `SUMMARY_CAP_TOKENS`、独立计费）
  当 下回合 auto 阈值判定
  那么 used_tokens 含恢复消息估算值

<!-- 来源: shadow-181-m5-image-input-pipeline -->
### Rule: read-image-branch — read 图片分支与门控

场景: 多模态模型下 read 图片返回图片块与 meta 行（critical）
  标签: critical
  测试:
    过滤: test_read_image_returns_image_part
    层级: 单元
  假设 多模态模型（能力位含 Image）会话中存在 png 文件
  当 read 该 png
  那么 工具输出含 image content part（base64 与 media_type）与 meta 文本行
  并且 provider 请求中该 tool 结果消息携带 image content part 与 meta 文本
  并且 图片 tool 消息经完整回合后消息面 meta 行非空（模型可见来源与尺寸）
  并且 meta 行为受信清洗后文本（2026-09-27 TL-10 修订：不可见字符/尖括号
    已在构造点中和，无 `<external-data>` 包裹）

场景: read 图片尺寸超帽等比缩放并附 meta 行
  测试:
    过滤: test_read_image_oversize_resizes_with_meta
    层级: 单元
  假设 存在 3000x2000 的 png（原始字节不超 3.75MB）
  当 read 该 png
  那么 输出图片 part 尺寸不超 2000x2000
  并且 meta 行携带 original 与 displayed 两组尺寸
  并且 工具调用不报错

场景: read 图片字节超帽 JPEG 逐级降质
  测试:
    过滤: test_read_image_over_byte_cap_downgrades
    层级: 单元
  假设 存在字节超 3.75MB 的 1500x1500 png
  当 read 该 png
  那么 输出 part 为 JPEG 重编码且输出字节不超 3.75MB
  并且 降质后仍不超帽时不报错

场景: JPEG 源未降质时 media_type 与字节格式一致
  测试:
    过滤: test_read_image_jpeg_source_reports_jpeg_media_type
    层级: 单元
  假设 存在小于 3.75MB 的 jpg 文件（走源格式重编码路径）
  当 read 该 jpg
  那么 输出 part 的 media_type 为 image/jpeg（quality_note 空 ≠ png）
  并且 wire 声明与 base64 解码后的实际字节格式一致

场景: 图片读取入口前置读取帽
  测试:
    过滤: test_read_image_preflight_byte_cap
    层级: 单元
  假设 存在原始字节超 64MiB 读取帽的图片扩展名文件
  当 read 该文件
  那么 元数据层先拒（错误面显式），零整读进内存
  并且 超线帽但未超读取帽的文件仍走降质阶梯（阶梯不失活）

场景: 非多模态模型读图显式报错（critical）
  标签: critical
  测试:
    过滤: test_read_image_rejected_on_text_only_model
    层级: 单元
  假设 deepseek 线会话（能力位仅 Text）
  当 read 一个 png
  那么 工具输出 is_error 为 true 且消息含「不支持图片输入」字样
  并且 消息历史零图片 part 进入

场景: 非图片二进制文件 read 应答字节计数事实（2026-10-05 批3b修订重锚：
  225 的 2026-09-30b 修订把 InvalidData 裸错误改为字节计数事实——裸错误
  让既有二进制文件永远进不了已读台账、write 前必读门无路可走；事实面
  零原始字节泄漏。原场景仍钉 181 之前的裸错误形，随迁重锚）
  测试:
    过滤: test_read_binary_non_image_answers_byte_count_fact
    层级: 单元
  假设 存在非图片二进制文件（如 .so）
  当 read 该文件
  那么 应答为字节计数事实（含 "not valid UTF-8 text"）且零原始字节进入回复

场景: 扩展名与 magic bytes 不一致被拒
  测试:
    过滤: test_read_image_extension_mime_mismatch_rejected
    层级: 单元
  假设 存在扩展名为 .png 但内容为纯文本的文件
  当 read 该文件
  那么 工具输出 is_error 为 true 且消息含「不是有效图片」字样

<!-- 来源: shadow-181-m5-image-input-pipeline -->
### Rule: wire-and-capability — 协议 wire、迁移与审计

场景: 图片 tool result 落会话 JSONL 且 resume 后图片仍可见（critical）
  标签: critical
  测试:
    过滤: test_image_result_roundtrip_resume_visible
    层级: 单元
  假设 图片 tool result 已写入会话 JSONL（version 8，ToolResultRef 的 Image 形态）
  当 resume 该会话并推进回合
  那么 provider 请求重建的 tool 结果消息仍携带同一 media_type 的 image part
  并且 resume 语义为图片消息原样重放（wire v8 形态直读）

场景: v7 会话文件迁移到 v8 零扰动
  测试:
    过滤: test_v7_session_migrates_to_v8_untouched
    层级: 单元
  假设 存在 version 7 的会话文件（无任何图片字段）
  当 经 shadow-contract 注册的 v7→v8 迁移读到 v8
  那么 迁移成功且原事件零丢失
  并且 协议词汇表扩展引入的图片字段缺省反序列化零错误

场景: capability 单源门控不读厂商名
  测试:
    过滤: test_gate_reads_modalities_not_vendor
    层级: 单元
  当 适配器声明含 Image 时 read 图片分支放行、声明仅 Text 时报错
  那么 门控判定路径只读 input_modalities 字段，无厂商名分支

场景: 审计面图片脱敏三面 base64 零出现
  测试:
    过滤: test_audit_and_event_frames_image_bytes_absent
    层级: 单元
  假设 一轮含图片 tool result 的会话
  当 产出审计记录、事件帧、TUI 时间线文本三面
  那么 三面输出均不含任何 base64 图片字节片段（审计红线）
  并且 审计记录图片仅以 {media_type, byte_len} 表达
  并且 断言遍历含图片回合的全部事件（非空集合，防 last_events 空真）

场景: WS 事件帧对图片 reference 投影摘要零 base64
  测试:
    过滤: test_audit_and_event_frames_image_bytes_absent
    层级: 单元
  假设 ToolResult 事件的 reference 为 Image 形态
  当 ServerFrame 序列化该事件
  那么 帧内 reference.data 为摘要行（display_text 单源）而非 base64
  并且 帧序列化产物零 base64 图片字节

场景: 上传图片持久化且 resume 后原样重放
  测试:
    过滤: test_uploaded_images_persist_and_resume_replays_parts
    层级: 单元
  假设 vision 会话经 submit_prompt_with_images 提交文本加一张 png
  当 回合落盘后 resume 该会话并推进回合
  那么 UserPrompt 事件携带 additive images 字段（media_type 与 base64 原样）
  并且 resume 重建的 user 消息为 parts 面且图片字节与提交时一致

场景: 旧头文件续写图片事件按头版本降级
  测试:
    过滤: test_image_events_downgrade_to_old_header
    层级: 单元
  假设 会话文件头版本 <8 且本批事件含图片 reference 或上传 images
  当 append_batch 写入该文件
  那么 图片 reference 降级为 Inline 摘要行、上传 images 字段丢弃
  并且 写入行均为该头版本词汇（旧读者零 Corrupt）

<!-- 来源: shadow-181-m5-image-input-pipeline -->
### Rule: provider-mapping — 适配器 wire 映射

场景: anthropic 适配器 tool_result 携带 image source block
  测试:
    过滤: test_anthropic_tool_result_image_block
    层级: 单元
  当 含图片 tool 结果消息 build_body
  那么 该消息 content 数组含 image source base64 块且 media_type 原样

场景: 纯文本会话请求字节零扰动（anthropic）
  测试:
    过滤: test_anthropic_plain_text_session_bytes_unchanged
    层级: 单元
  当 纯文本会话（无任何图片消息）build_body
  那么 请求体与 181 之前形态逐字节一致

场景: WS 事件帧投影与 TUI 摘要同源
  测试:
    过滤: test_app_js_mime_check_is_regex_test_call_form
    层级: 单元
  当 app.js 渲染附件条或转录文本
  那么 文件名等外部字符串只经 textContent/createTextNode 进 DOM（零 innerHTML 拼接）
  并且 MIME 检查为 regex.test 调用形态（零正则对象直接调用语法）

场景: openai 兼容线 tool 文本加紧随 user image_url 拆段映射
  测试:
    过滤: test_openai_tool_image_splits_to_user_message
    层级: 单元
  当 含图片 tool 结果消息 build_body
  那么 wire 为 tool 消息（仅 text part）加紧随 user 消息（image_url data URL part）
  并且 tool 消息自身零 image 词汇
  并且 parts 消息的请求 JSON 零内部表示字段（content_parts 不残留）

场景: openai 兼容线相邻 user 不因 parts 面产生
  测试:
    过滤: test_anthropic_parts_user_joins_pending_run
    层级: 单元
  假设 含图片 tool 结果的 anthropic build_body
  当 parts 面 tool 消息携带文本与图片
  那么 该 tool_result content 数组为 [text(非空 meta), image]（零空 text 块）
  并且 紧随的 plain user 尾随注入与 parts user 并入同一条 user 消息（零相邻 user）

场景: deepseek 线请求体与 181 前一致
  测试:
    过滤: test_deepseek_request_body_image_free
    层级: 单元
  当 deepseek 线任意会话 build_body
  那么 请求体不含 content_parts 或 image 词汇（与 181 之前逐字节同型）

<!-- 来源: shadow-181-m5-image-input-pipeline -->
### Rule: server-upload — server/WebUI 上传入口

场景: WS UserInputImage 帧全链路（critical）
  标签: critical
  测试:
    过滤: test_ws_user_input_image_full_chain
    层级: 单元
  假设 serve 模式多模态会话（夹具 with_accepts_images(true) 装配）
  当 WS 客户端发 UserInputImage（文本加一张 png base64）
  那么 当前回合 user 消息携带 image part 进入 provider 请求
  并且 事件帧序列含摘要行且 base64 零出现
  并且 被接受上传的真实回合被断言（非门控拒绝路径）

场景: server 侧尺寸与张数帽拒绝
  测试:
    过滤: test_ws_user_input_image_caps_reject
    层级: 单元
  当 单图解码后超 3.75MB 或单回合超 4 张的 UserInputImage 帧
  那么 返回既有 Error 词汇表的错误帧、被拒图片零进入消息历史
  并且 无新增 Error kind 词汇

场景: server 侧 media_type 白名单拒绝
  测试:
    过滤: test_ws_user_input_image_media_type_whitelist
    层级: 单元
  当 media_type 不属 {image/png, image/jpeg, image/gif, image/webp} 的上传帧
  那么 返回错误帧、该帧零进入消息历史与 JSONL

场景: 上传面解码前线长预拒
  测试:
    过滤: test_ws_user_input_image_preflight_length_reject
    层级: 单元
  当 data_base64 线长超过解码后帽对应线长上界的上传帧
  那么 解码前即拒绝（零整量解码分配）、返回错误帧

场景: UserInputImage 空图片数组退化为纯文本
  测试:
    过滤: test_ws_user_input_image_empty_degrades
    层级: 单元
  当 images 为空数组的 UserInputImage 帧
  那么 与 UserInput{text} 同型处理，请求体零图片词汇

<!-- 来源: shadow-181-m5-image-input-pipeline -->
### Rule: regression — 估算面与全局回归

场景: ctx 快照按 usage 锚定加尾部估算（critical）
  标签: critical
  测试:
    过滤: test_ctx_snapshot_anchored_on_provider_usage
    层级: 单元
  假设 一个已发送多回合的会话（provider 已回报 usage）与新注入的未发送消息
  当 发布 ctx 快照
  那么 锚 = 最近 provider 回报的 hit+miss+completion（图片含在实报内）
  并且 尾部 = 锚后未发送增量的文本粗估加图片公式计价
  并且 读图回合的 ctx% 与 provider 实报同量级（base64 字符计费零出现）
  并且 compaction 重建后锚已废（快照回落全量粗估直至下次 usage 回报）

场景: 图片按分辨率公式计价
  测试:
    过滤: test_ctx_estimate_counts_image_bytes
    层级: 单元
  假设 一条消息携带携带尺寸的图片 part（w×h 已知）
  当 估算该消息 token
  那么 图片计 (w×h)/750（CC vision 官方公式）
  并且 无尺寸图片回落保守常数 2000
  并且 keep_region 与触发估算同口径（同一公式）

场景: 图片尺寸经协议走全程（critical）
  标签: critical
  测试:
    过滤: test_read_image_dimensions_survive_protocol_roundtrip
    层级: 单元
  假设 多模态会话 read 一张已知尺寸的 png
  当 工具结果经 finish_outcome 进协议 reference 并回填消息历史
  那么 协议 ToolResultRef::Image 携带与解码产物一致的 width/height
  并且 历史回填的消息图片 part 尺寸与协议一致（分辨率公式真实生效）
  并且 provider 请求 JSON 零该二字段（adapter 面），JSONL 落盘含已知尺寸、
  未知尺寸零新增字节（skip-None，旧形态逐字节不变）

场景: resume 后图片尺寸原样重放
  测试:
    过滤: test_image_dimensions_roundtrip_resume
    层级: 单元
  假设 含尺寸的图片 tool result 已落会话 JSONL（version 8）
  当 resume 该会话并重建消息
  那么 重建的图片 part 尺寸与落盘时一致（缺字段旧会话反序列化为 None）

场景: 锚界前移零双计 completion
  测试:
    过滤: test_usage_anchor_covers_assistant_reply
    层级: 单元
  假设 一个 usage 回报后 assistant 回复恰好入史
  当 发布 ctx 快照
  那么 锚界把该 assistant 消息含入覆盖面（尾部零重复估算同一份回复）
  并且 失败与空响应路径不前移锚界

场景: 压缩触发与 ctx 快照同源锚定总量
  测试:
    过滤: test_auto_compact_trigger_uses_anchored_total
    层级: 单元
  假设 会话锚定 provider 实报（远低于全量文本重估值）
  当 锚定总量越过 auto-compact 阈值
  那么 压缩触发读锚定总量（与 ctx 快照同一数字）
  并且 全量本地重估不再参与触发判定（旧双轨禁绝）

场景: gap-filler 插入重置锚界
  测试:
    过滤: test_alternation_repair_drops_usage_anchor
    层级: 单元
  假设 锚活跃时 ensure_role_alternation 在边界下插入 gap-filler
  当 修复重建 store
  那么 锚已重置（快照回落全量粗估，不再按旧锚界切片）

场景: 图片结果不计入回合聚合文本预算
  测试:
    过滤: test_image_result_excluded_from_aggregate_budget
    层级: 单元
  假设 单回合一个图片 tool 结果（base64 超过聚合文本上限）
  当 apply_aggregate_budget 结账该回合
  那么 图片结果零计费、零 degrade（照常 ok=true 携带完整 base64）
  并且 其后同回合的文本结果不受该图挤占（图片与文本经济隔离）
  并且 纯文本结果仍受同一聚合上限约束（文本预算语义不变）

场景: 历史内图片消息不可变
  测试:
    过滤: test_image_message_immutable_in_history
    层级: 单元
  当 图片消息已入历史后再触发缩放类操作
  那么 历史内字节零变化（005/044 不可变边界延续）

场景: workspace 全量测试 1898 基线全绿只增不减
  <!-- lint-ack: testability — workspace 全量与 clippy 由 CI 命令验证（cargo test --workspace / cargo clippy --workspace --all-targets），非单测选择器可绑定；实现验证记录 1915 tests 全绿零失败 -->
  测试:
    过滤: test_session_file_matches_record_sample_asset
    层级: 集成
  当 跑 workspace 全量测试
  那么 全绿且总数不少于 1898（当前基线），clippy 零警告
  并且 会话样本资产头版本与 CURRENT_SESSION_VERSION 单源一致


场景: 文本击穿聚合帽后图片存活（2026-10-05 批3b修订新增）
  测试:
    过滤: test_image_after_text_overflow_survives
    层级: 单元
  当 同批先读若干大文本合计击穿 200K 聚合帽、再读一张图片
  那么 图片 outcome 不被降级（像素保留、ok=true），其后的文本结果仍按
    degrade 语义降级

场景: DeepSeek 请求体零 parts 可达（2026-10-05 批3b修订新增）
  测试:
    过滤: test_deepseek_request_strips_content_parts
    层级: 单元
  当 图片会话消息（含 content_parts）经 DeepSeek build_body 序列化
  那么 请求体不含 content_parts 字段、图片以文本占位呈现、纯文本会话
    逐字节不变

<!-- 来源: shadow-188-subagent-parallel-fanout -->
### Rule: bounded-fanout — 有界扇出

场景: 默认并发 4 内全并行（critical）
  标签: critical
  测试:
    过滤: test_fanout_four_concurrent
    层级: 单元
  假设 父单批发出 4 个 task 调用且子任务各耗时 ~200ms
  当 编排器执行该批
  那么 总耗时接近单子耗时（并行成立）而非四倍串行

场景: 第 5 路排队等待
  测试:
    过滤: test_fanout_fifth_queues
    层级: 单元
  假设 5 个 task 调用且 SUBAGENT_LIMIT=4
  当 执行
  那么 第 5 个等待至有空位后启动且最终全部完成

场景: 排队限时独立运行预算不扣减（[2026-09-27 评审修订 S-8] 原「排队时间计入超时预算」废止，语义由 208 接替）
  测试:
    过滤: test_queue_time_counts_toward_timeout
    层级: 集成
  假设 并发闸被占满且排队超过 admission 派生限时
  当 新 spawn 入队等待
  那么 委托快失败带 stop(ok:false) 记录且运行预算不被排队耗时扣减（208 语义回归）

场景: 排队后入场的子代理按完整运行预算完成（[2026-09-27 复审 F-10 新增] 有限 turn_timeout 臂——上一场景 turn_timeout=None 下「不扣减」一腿不可判，本臂钉运行钟面锚定在 admission 而非委托起点）
  测试:
    过滤: test_queued_child_keeps_full_run_budget
    层级: 集成
  假设 SUBAGENT_LIMIT=1 且前序子代理占用许可 800ms，排队子代理 turn_timeout=900ms、运行 500ms（排队+运行>预算>运行）
  当 排队子代理获得许可后运行
  那么 它按完整 900ms 运行预算完成而非被扣减后中途超时（若钟面自委托起点起算则 100ms 即超时，测试转红）

场景: 并发值可配置
  测试:
    过滤: test_concurrency_from_config
    层级: 单元
  假设 shadow.toml 设 `subagent_concurrency = 2`
  当 3 个 task 调用
  那么 第 3 个排队（信号量许可数=2 生效）

<!-- 来源: shadow-188-subagent-parallel-fanout -->
### Rule: order-backfill — 结果回填序

场景: 完成先后不扰动回填序（critical）
  标签: critical
  测试:
    过滤: test_backfill_follows_original_order
    层级: 集成
  假设 批内 task_A（慢，后完成）在 task_B（快，先完成）之前声明
  当 全部完成后父对话组装
  那么 A 的结果位于 B 之前（调用序=original_order）且工具结果 call_id 对应正确

场景: 快慢完成次序反转仍按声明序落盘
  测试:
    过滤: test_event_log_follows_declaration_order
    层级: 集成
  假设 批内 4 个 task 完成次序与声明次序相反
  当 检查父会话 JSONL 的 SubagentStop 顺序
  那么 各子事件流（按 origin 分组）内部时间线完整，父流 stop 顺序反映完成序且不影响回填序

场景: 父上下文零子噪声
  测试:
    过滤: test_parent_context_free_of_subagent_noise
    层级: 单元
  假设 扇出期间子代理产生大量事件
  当 父回合构建下一次 LLM 请求
  那么 请求上下文仅含各子 1000-token 帽内最终结果，无任何子 delta/进度文本

场景: 父侧缓存命中率不受扇出扰动
  测试:
    过滤: test_parent_cache_stable_under_fanout
    层级: 单元
  假设 稳态会话开启扇出回合
  当 扇出回合前后对比 prompt cache 命中
  那么 命中率维持 ≥99% 既有硬指标（前缀稳定第一法则）

<!-- 来源: shadow-188-subagent-parallel-fanout -->
### Rule: sibling-isolation — 兄弟隔离

场景: 单子失败兄弟继续
  测试:
    过滤: test_sibling_failure_isolated
    层级: 单元
  假设 3 个并行子代理中第 2 个 provider 报错
  当 该子失败
  那么 第 1/3 个正常完成且父收到各自的成败结果

场景: 单子 panic 不炸批
  测试:
    过滤: test_sibling_panic_isolated
    层级: 集成
  假设 3 个并行子代理中 1 个 panic
  当 父回收
  那么 其余完成且 panic 子结果为 Failed 文本（187 隔离语义在并行下成立）

场景: 单子失败文本进该子 Done 行且不污染兄弟
  测试:
    过滤: test_failed_child_error_text_scoped
    层级: 集成
  假设 3 个并行子代理中 1 个失败且错误文本含独特标记
  当 父对话组装完成
  那么 该标记只出现在失败子自己的 1000-token 结果里，兄弟结果与父其余上下文不含该标记

<!-- 来源: shadow-188-subagent-parallel-fanout -->
### Rule: cancel-propagation — 取消传播

场景: 父中断 abort 全部子任务
  测试:
    过滤: test_parent_interrupt_aborts_all_children
    层级: 单元
  假设 4 个子代理运行中父回合被中断
  当 取消传播
  那么 4 个子任务全部终止且各产生 SubagentStop{ok:false}

场景: 中断收割交错流归因完整
  测试:
    过滤: test_interrupt_harvest_attribution_complete
    层级: 单元
  假设 4 路扇出运行中被中断
  当 兜底收割已产出事件
  那么 每路已产出事件 origin 归因完整且互不串线（187 归因在并行下验收）

<!-- 来源: shadow-188-subagent-parallel-fanout -->
### Rule: two-layer-gates — 两层闸协调

场景: 工具层闸仍独立生效
  测试:
    过滤: test_orchestrator_parallel_limit_unchanged
    层级: 单元
  假设 批内混有 8 个并发安全工具调用（含 2 个 task）
  当 编排器分段
  那么 工具层 PARALLEL_LIMIT=8 语义不变且 task 不再构成 barrier

场景: task 不再阻塞同批后续调用
  测试:
    过滤: test_task_no_longer_barriers_batch
    层级: 集成
  假设 TaskTool 的 is_concurrency_safe 为 true 且批内 task 后跟一个并发安全工具调用
  当 编排器分段执行
  那么 后者在 task 仍 park 期间已完成（同段并行成立的直接观测；043 序对读工具仍成立：后置读不跨 barrier 见既有测试）

场景: fanout 并行路径取代 026 串行断言
  测试:
    过滤: test_fanout_four_concurrent
    层级: 集成
  假设 合约 026 的 fanout 排除已被本合约推翻
  当 跑 test_fanout_four_concurrent 与 026 原 test_no_parallel_fanout 对照
  那么 本合约 fanout 并行路径成立且 026 断言由本合约场景族取代

<!-- 来源: shadow-189-askuserquestion-tool -->
### Rule: question-schema — 载荷校验单源
场景: 边界内载荷通过（1 问 2 项、4 问 4 项、header 恰 12 字符）
  测试:
    过滤: test_question_payload_bounds_valid
    层级: 单元
    替身: 纯内存载荷
  假设 shadow-protocol 提供 QuestionSpec 校验单源
  当 构造 1 问 2 项与 4 问 4 项、header 恰 12 字符的载荷
  那么 校验通过并且载荷重建值相等

场景: 越界载荷被拒绝（0 问、5 问、1 项、5 项、header 13 字符、未知字段）
  层级: 单元
  测试:
    过滤: test_question_payload_bounds_rejected
    层级: 单元
  当 构造上述六种非法载荷逐一校验
  那么 每种载荷均返回携带具体字段的校验错误

场景: 唯一性约束拒绝（问题文本重复、同题 label 重复）
  层级: 单元
  测试:
    过滤: test_question_payload_uniqueness_rejected
    层级: 单元
  当 两问同文本、或同题两选项同 label
  那么 校验返回唯一性错误信息

场景: 工具收到非法入参返回 InvalidArguments
  层级: 单元
  测试:
    过滤: test_askuserquestion_invalid_arguments
    层级: 单元
  假设 注册表含 AskUserQuestion 工具
  当 以 5 问载荷调用工具 run
  那么 返回 ToolError::InvalidArguments 且 detail 指明越界字段

场景: 作答上行结构拒绝未知字段
  层级: 单元
  测试:
    过滤: test_answer_wire_unknown_fields_rejected
    层级: 单元
  当 构造携带多余键的原始作答/答案条目/注释条目结构，与 kind 拼错及必填变体键缺失的 outcome 结构分别反序列化
  那么 结构体层均拒绝未知字段；outcome 报未知变体或缺失字段错误（变体内可选键遵循 serde 内标签限制，模块头如实记档）

<!-- 来源: shadow-189-askuserquestion-tool -->
### Rule: result-format — 结果回填逐字对齐
场景: 单选作答回填文本逐字对齐 CC
  层级: 单元
  测试:
    过滤: test_result_text_answered_verbatim
    层级: 单元
  假设 CC 首句常数为 "User has answered your questions: "、尾句常数为 "You can now continue with the user's answers in mind."
  当 gate 以单选答案解析
  那么 结果文本以首句常数开头、以尾句常数收尾、逐问呈现问与答的等值对

场景: 多选答案逗号联结
  层级: 单元
  测试:
    过滤: test_result_text_multiselect_join
    层级: 单元
  当 一问勾选三项后作答
  那么 该问答案为三个 label 按导航顺序以逗号加空格联结

场景: annotations 追加进结果文本
  层级: 单元
  测试:
    过滤: test_result_text_annotations
    层级: 单元
  假设 注释段前缀常数为 " selected preview:" 与 " user notes: "
  当 作答携带选中项 preview，且该问答案为常规选项而 Other 框内留有残留文本
  那么 对应问后追加 preview 注释段，残留文本以 notes 注释段附带

场景: 拒绝文案逐字对齐 CC 通用拒绝常数
  层级: 单元
  测试:
    过滤: test_result_text_declined_verbatim
    层级: 单元
  当 gate 返回 Declined
  那么 结果为 is_error=true 且文本逐字等于 CC messagesConstants.ts:7 的通用拒绝常数

场景: 澄清文案为拒绝前缀加逐字反馈模板
  层级: 单元
  测试:
    过滤: test_result_text_clarify_verbatim
    层级: 单元
  假设 未答题占位常数为 "(No answer provided)"
  当 gate 返回 Clarify 且已答一问未答一问
  那么 文本为 CC 拒绝加反馈前缀常数接逐字反馈模板，未答题呈现该占位常数

<!-- 来源: shadow-189-askuserquestion-tool -->
### Rule: gate-park — park 机制与默认行为
场景: 未装配 gate 返回无交互面错误
  层级: 单元
  测试:
    过滤: test_gate_absent_errors
    层级: 单元
  假设 ToolContext 未调用 with_question
  当 运行 AskUserQuestion
  那么 返回 is_error=true 的无交互面错误文本

场景: park 等待后作答解析并继续
  层级: 单元
  测试:
    过滤: test_gate_answer_resolves_park
    层级: 单元
  假设 gate 的 ask future 已 park
  当 以 Answered 解析 park
  那么 工具返回该答案的作答回填文本

场景: park 被丢弃视为 Declined
  层级: 单元
  测试:
    过滤: test_gate_dropped_park_declines
    层级: 单元
  假设 gate 的 ask future 已 park
  当 回合取消丢弃 park 的 sender
  那么 工具结果为 Declined 的拒绝常数文本

场景: 权限模式不抑制提问
  层级: 单元
  测试:
    过滤: test_question_gate_ignores_permission_modes
    层级: 单元
  假设 permission mode 处于 never 档
  当 模型调用 AskUserQuestion
  那么 问题照常 park 弹出（never 的 would-ask deny 只作用于审批面）

场景: park 豁免 per-call exec timeout
  测试:
    过滤: test_question_park_exempt_from_exec_timeout
    层级: 单元
  假设 exec timeout 配置为 50ms 且问题已 park
  当 等待远超该时限后作答
  那么 工具不报 TimedOut 且返回作答回填文本

场景: 并发两问不并行弹窗
  层级: 单元
  测试:
    过滤: test_gate_serializes_concurrent_asks
    层级: 单元
  假设 同回合出现两个 AskUserQuestion 调用
  当 编排器调度执行
  那么 第二个调用在第一个解析完成后才开始（is_concurrency_safe=false 串行屏障）

场景: park 关联 call_id 为分发点直传的真实调用 id
  层级: 单元
  测试:
    过滤: test_park_call_id_matches_tool_call_dispatch
    层级: 单元
  假设 同一模型消息携带两个 AskUserQuestion 调用
  当 编排器依序执行两调用
  那么 每次 park 的关联 id 恰为该次 ToolCall 的 call_id（不出现 fallback token、与事件总线状态无关）

场景: 工具定义承载 park 编排属性
  测试:
    过滤: test_ask_definition_carries_park_attributes
    层级: 单元
  当 读取注册表内 AskUserQuestion 的定义
  那么 park 豁免超时与仅主代理可用的属性位存在且为真值

<!-- 来源: shadow-189-askuserquestion-tool -->
### Rule: tui-dialog — 全屏对话框 reducer
场景: 对话框打开期间编辑器挂起且关闭后 prompt 字节还原
  层级: 单元
  测试:
    过滤: test_question_view_suspends_editor_restores_prompt
    层级: 单元
  假设 操作者已键入半截 prompt 且对话框打开
  当 按下普通字符键、随后提交关闭对话框
  那么 打开期间 prompt 不变、关闭后 prompt 与打开前逐字节相等

场景: 数字键直选即选即交
  层级: 单元
  测试:
    过滤: test_question_number_key_selects_and_submits
    层级: 单元
  假设 单问单选对话框打开且含 4 个选项
  当 按下数字键 3
  那么 第三项被选中、对话框解析提交、park 以该 label 作答

场景: Other 行捕获空格与数字键入
  层级: 单元
  测试:
    过滤: test_other_row_captures_space_and_digits
    层级: 单元
  假设 光标停在 Other 行
  当 逐字键入含空格与数字的文本（如 pg 版本号）
  那么 全部字符落入 Other 文本框且不触发选项直选或空格切换

场景: Other 行捕获粘贴与 IME 整段提交（2026-09-23 修订）
  层级: 单元
  测试:
    过滤: test_route_question_paste_captured_by_other_row
    层级: 单元
  假设 问题对话框打开且 bracketed paste 生效
  当 光标停在 Other 行时到达单个 Paste 事件（剪贴板或 IME 整段提交），
      以及光标不在 Other 行时到达同一事件
  那么 光标在 Other 行时整段文本入框（换行折叠空格）；不在时事件被吞掉，
      不进入被挂起的输入编辑器；对话框关闭时不捕获

场景: Other 自由文本成为答案
  层级: 单元
  测试:
    过滤: test_question_other_text_answer
    层级: 单元
  当 选中 Other 并提交自由文本
  那么 该问答案为该文本而非 Other 字面量

场景: multiSelect 空格切换多选项
  层级: 单元
  测试:
    过滤: test_question_multiselect_space_toggle
    层级: 单元
  假设 multiSelect 对话框打开且光标不在 Other 行
  当 空格切换两项后按 Enter 提交
  那么 两项按导航顺序逗号联结作答

场景: 多问导航与复核屏提交
  层级: 单元
  测试:
    过滤: test_question_multi_question_review_flow
    层级: 单元
  假设 三问对话框停在第 1 问
  当 Tab 前进至末问按 Submit 进入复核屏、再确认提交
  那么 三问答案一次解析、末问按钮文案为 Submit 且非末问为 Next、导航栏呈现各问 header 与已答勾选状态

场景: 复核屏部分提交（未答完仅警示）
  层级: 单元
  测试:
    过滤: test_review_allows_partial_submission
    层级: 单元
  假设 两问仅答一问进入复核屏
  当 确认提交
  那么 复核屏部分提交成立、警示行呈现、未答题不出现在作答回填文本

场景: CJK 题头按显示宽度截断
  层级: 单元
  测试:
    过滤: test_nav_chips_cjk_display_width
    层级: 单元
  当 分别以宽裕与受限宽度渲染中文题头导航栏
  那么 宽裕时全部 chip 完整呈现不塌缩；受限时按显示宽度截断且当前页签优先保留

场景: Esc 拒绝关闭对话框
  层级: 单元
  测试:
    过滤: test_question_escape_declines
    层级: 单元
  当 对话框打开时按下 Esc
  那么 对话框关闭、park 以 Declined 解析

场景: preview 布局仅单选启用
  层级: 单元
  测试:
    过滤: test_question_preview_gating
    层级: 单元
  当 分别构造带 preview 的单问与 multiSelect 问
  那么 单问渲染 side-by-side 预览列；multiSelect 问忽略 preview 仅渲染选项列表

场景: 澄清项触发 Clarify
  层级: 单元
  测试:
    过滤: test_question_chat_about_this_clarify
    层级: 单元
  假设 footer 停在澄清项（CC 原文标签见已定决策）且已答一问
  当 按下 Enter
  那么 park 以 Clarify 解析且 feedback 含已问清单与已答内容

场景: 帮助行文案随问数切换
  层级: 单元
  测试:
    过滤: test_question_help_line_variants
    层级: 单元
  当 分别渲染单问与多问对话框
  那么 单问帮助行含上下导航提示、多问含 Tab/Arrow keys to navigate

<!-- 来源: shadow-189-askuserquestion-tool -->
### Rule: rpc-face — rpc 混合分发作答
场景: 问题通知与 agent.answer 作答续跑
  层级: 集成
  测试:
    过滤: test_rpc_question_notification_and_answer
    层级: 单元
  假设 rpc 会话回合内模型调用 AskUserQuestion
  当 park 发生再收到 agent.answer 的 answered 结果
  那么 stdout 先写含 call_id 与 questions 的 agent.question 通知行、后写 agent.run 响应且事件含作答 ToolResult

场景: agent.answer declined 入结果
  层级: 集成
  测试:
    过滤: test_rpc_answer_declined
    层级: 单元
  当 agent.answer 携带 declined
  那么 回合 ToolResult 为拒绝常数文本

场景: 回合运行中并发应答不被阻塞
  层级: 集成
  测试:
    过滤: test_rpc_concurrent_answer_during_run
    层级: 单元
  假设 agent.run 已发出且回合 park 中
  当 agent.answer 行到达
  那么 该行经即时臂处理并在回合完成前解析 park（无逐行死锁）

场景: 回合运行中 agent.cancel 即时生效
  层级: 集成
  测试:
    过滤: test_rpc_cancel_during_parked_turn
    层级: 单元
  假设 agent.run park 中
  当 agent.cancel 经共享取消句柄到达
  那么 回合以 interrupted 语义结束、park 丢弃解析为 Declined

场景: cancel 后 reset 清位新回合正常
  层级: 集成
  测试:
    过滤: test_rpc_cancel_then_reset_recovers
    层级: 单元
  假设 无回合在飞
  当 客户端流水写入 agent.cancel、agent.reset、agent.run 三行
  那么 reset 在 run 开跑前可靠清位、新回合正常执行完毕且无中断（滞后 cancel 不再错落后续回合）

场景: pipelining 状态方法按到达序生效
  层级: 集成
  测试:
    过滤: test_rpc_pipeline_order_preserved
    层级: 单元
  假设 rpc 会话空闲
  当 客户端一次写入 agent.inject 与 agent.run 两行
  那么 inject 先于 run 生效（run 回合可见注入消息）且响应按到达序写出

场景: 未知 call_id 的 agent.answer 报错
  测试:
    过滤: test_rpc_answer_unknown_call_id_errors
    层级: 集成
    替身: 内存 rpc 管道
  当 agent.answer 携带不存在的 call_id
  那么 返回 JSON-RPC 错误响应且不影响在场 park

场景: agent.answer 缺字段被拒绝
  层级: 单元
  测试:
    过滤: test_rpc_answer_invalid_params_rejected
    层级: 单元
  当 agent.answer 缺 call_id 或 outcome
  那么 返回参数错误响应

<!-- 来源: shadow-189-askuserquestion-tool -->
### Rule: serve-face — serve/WebUI 问答
场景: ToolCall 帧呈现问题且原始作答帧作答续跑
  层级: 集成
  测试:
    过滤: test_serve_question_answer_roundtrip
    层级: 集成
  假设 serve 会话回合内模型调用 AskUserQuestion 且 ToolCall 帧已推送
  当 客户端回发原始作答帧
  那么 回合继续且事件流含作答 ToolResult，问题呈现由既有 ToolCall 帧承载

场景: 原始作答经 core 单源组装含注释
  层级: 集成
  测试:
    过滤: test_serve_raw_answer_assembled_with_annotations
    层级: 集成
  当 客户端发来原始作答（含勾选带 preview 的项与 Other 框残留文本）
  那么 组装出的回填文本与 TUI 提交同型（含 preview 注释段与 notes 注释段）

场景: 图片回合作答帧可达
  测试:
    过滤: test_serve_image_turn_question_answer
    层级: 集成
  假设 user_input_image 开启的回合 park 在问题上
  当 客户端回发作答帧
  那么 回合继续且含作答 ToolResult（与文本路径同一前向循环）

场景: 回合期间追问入队回合后执行
  层级: 集成
  测试:
    过滤: test_serve_inturn_input_queued_after_turn
    层级: 集成
  假设 回合 park 在问题上
  当 客户端发来 user_input 追问、随后作答帧结束当回合
  那么 追问不收 busy 错误帧、回合结束后按序开新回合、消息不丢失

场景: 断连解析在场问题
  层级: 集成
  测试:
    过滤: test_serve_disconnect_resolves_parked_question
    层级: 集成
  假设 回合 park 在问题上
  当 客户端断开连接
  那么 在场 park 以 Declined 解析、回合收敛落盘、单飞租约释放（后续连接可正常提交）

场景: 未知 call_id 的作答帧被拒
  层级: 集成
  测试:
    过滤: test_serve_question_answer_unknown_callid
    层级: 集成
  当 客户端发携带未知 call_id 的作答帧
  那么 serve 返回错误指示且在场 park 不受影响

场景: WebUI 资源含问题对话框逻辑
  层级: 守卫
  测试:
    过滤: test_webui_question_dialog_assets
    层级: 集成
  当 检查 shadow-webui 内嵌资源
  那么 存在 AskUserQuestion 工具名识别、选项渲染与原始作答帧组装的实现

<!-- 来源: shadow-189-askuserquestion-tool -->
### Rule: wiring-persistence — 装配与留痕
场景: 工具描述逐字对齐 CC 裁剪版
  层级: 守卫
  测试:
    过滤: test_tool_description_verbatim_cc
    层级: 单元
  当 读取注册表内 AskUserQuestion 的 description
  那么 逐字等于 CC DESCRIPTION 与 ASK_USER_QUESTION_TOOL_PROMPT 裁剪版（去掉 plan mode 与 channels 条款）的拼接常数

场景: 协议文档标注作答方法传输面
  测试:
    过滤: test_protocol_doc_marks_question_methods_rpc_only
    层级: 守卫
  当 读取 docs/protocol/protocol.md 方法表
  那么 agent.question 与 agent.answer 条目标注仅 shadow rpc 传输面实现（SDK 进程内面为后续合约）

场景: 注册表按序注册 AskUserQuestion
  层级: 单元
  测试:
    过滤: test_registry_registers_askuserquestion
    层级: 单元
  当 展开 builtin_registry 的工具名序列
  那么 AskUserQuestion 出现且位于任务工具族（TaskList）之后

场景: 子代理受限面不含 AskUserQuestion
  层级: 单元
  测试:
    过滤: test_subagent_restricted_excludes_askuserquestion
    层级: 单元
  当 构造子代理受限工具面
  那么 其工具名列表不含 AskUserQuestion

场景: 作答经 ToolResult 落会话 JSONL
  层级: 集成
  测试:
    过滤: test_answer_persists_in_session_jsonl
    层级: 单元
  假设 交互会话装配 question gate 且模型已发起提问
  当 用户提交作答且回合完成
  那么 会话 JSONL 文件输出含该 ToolResult 行且 ok=true、内容含答案文本

场景: interactive 模式装配 question gate
  层级: 单元
  测试:
    过滤: test_interactive_wires_question_gate
    层级: 单元
  当 interactive 模式组装 ToolContext
  那么 question 注入点为 park 型对话 gate

<!-- 来源: shadow-190-cache-observability-wiring -->
### Rule: alert-reaches-user — 破缓存告警到达用户
场景: 破缓存告警进事件流
  测试:
    过滤: test_cache_break_alert_emitted
    层级: 单元
  假设 诊断窗口已有稳态回合且命中率高于阈值
  当 一回合命中跌幅超过 5 个百分点且绝对跌超过 2000 token
  那么 事件流出现 CacheBreakAlert 且 cause 为归因 label 字符串
  并且 该事件作为父事件持久化进会话 JSONL

场景: 破缓存单次告警且稳态窗折叠塌落（2026-10-14 修订：推翻 09-21「footer 不动」显示定谳）
  测试:
    过滤: test_sustained_break_emits_per_turn
    层级: 单元
  假设 连续多个回合命中持续低于基线
  当 破坏回合 usage 记录完成
  那么 恰好发射一条 CacheBreakAlert（先于窗口折叠捕获，归因基线保全）
  并且 稳态窗折叠到破缓存行起的尾段——footer 命中率塌落为破缓存后真实值
  并且 后续持续 miss 回合不再重复告警（塌落率承载实时信号）

场景: 破缓存折叠窗内命中率追踪真实缓存状态
  测试:
    过滤: test_break_folds_window_and_rate_tracks_reality
    层级: 单元
  假设 稳态窗已有高命中回合且随后一回合触发破缓存
  当 record 检出破坏并折叠窗口后随缓存 re-warm
  那么 发布的稳态命中率塌落为破缓存后真实值并随 re-warm 逐轮回升

场景: resume 重建窗重放折叠形状
  测试:
    过滤: test_restore_replays_fold_shape
    层级: 单元
  假设 会话文件逐字重放含破坏在内的全量历史
  当 resume 重建窗口并执行 fold_breaks
  那么 恢复窗与实时会话折叠后形状一致（塌落率跨 resume 存续，已报告的破坏不再重发）

场景: 正常波动不告警
  测试:
    过滤: test_no_alert_on_small_drop
    层级: 单元
  假设 两回合命中跌幅小于 5 个百分点或绝对跌小于 2000 token
  当 第二回合 usage 记录完成
  那么 事件流不出现 CacheBreakAlert

场景: 后压缩排除回合不重发陈旧告警
  测试:
    过滤: test_post_compact_turn_no_stale_alert
    层级: 单元
  假设 上一回合已发射破缓存告警且本会话已标记 post-compact
  当 后压缩重warm 回合 usage 记录完成
  那么 该回合不发射 CacheBreakAlert
  并且 落窗记录仍置 is_post_compact

场景: TUI 渲染告警行
  测试:
    过滤: test_tui_renders_cache_break_alert
    层级: 单元
  假设 事件流含一条 CacheBreakAlert
  当 TUI 消费该事件
  那么 时间线出现含归因文案的告警行

<!-- 来源: shadow-190-cache-observability-wiring -->
### Rule: status-diagnostic-pane — /status 真实诊断面板
场景: /status 打开诊断面板（2026-09-29 修订：运行状态行上方，不再称「底部」）
  测试:
    过滤: test_status_pane_shows_hit_rate
    层级: 单元
  假设 会话已有稳态缓存数据
  当 用户提交 /status
  那么 模态面板（运行状态行上方闭合盒，010 纪律）显示 status_text 的命中率与告警归因行
  并且 该行不进入任何提供者请求

场景: 无稳态数据显示占位
  测试:
    过滤: test_status_pane_empty_shows_na
    层级: 单元
  假设 会话尚无稳态回合
  当 用户提交 /status
  那么 面板显示 n/a 占位行而非空白

场景: Esc 关闭面板
  测试:
    过滤: test_status_pane_esc_dismiss
    层级: 单元
  <!-- lint-ack: bdd-implementation-detail-step — TUI 合约中键位即行为（169/189 键位场景同型），Esc 关闭是可观测行为断言 -->
  假设 /status 面板已打开
  当 用户按 Esc
  那么 面板关闭且输入编辑器恢复

场景: 面板闭合盒锚定运行状态行上方（2026-09-29 修订）
  测试:
    过滤: test_status_panel_closed_box_above_activity_row
    层级: 单元
    替身: TestBackend 渲染缓冲
  假设 /status 面板打开
  当 TestBackend 渲染
  那么 面板为四边闭合圆角盒、底边框行恰为运行状态行的上一行、
    footer 状态栏完整可见（挂起的编辑器带仅剩上下分隔线为预期形态）

场景: 矮终端键位提示尾锚可见（2026-09-29b 评审修订）
  测试:
    过滤: test_status_pane_small_terminal_keeps_close_hint
    层级: 单元
    替身: TestBackend 渲染缓冲
  假设 内容行数超过卡片内高的 /status 面板（矮终端）
  当 TestBackend 渲染
  那么 尾锚滚动窗口保住 `esc close` 键位行与最新状态行、
    被裁的只有头部内容行（关闭线索绝不静默消失）

场景: /status 不泄漏为提示词
  测试:
    过滤: test_status_routed_not_prompted
    层级: 单元
  当 用户提交 /status
  那么 路由为 host 拦截，提供者不收到任何用户消息

<!-- 来源: shadow-190-cache-observability-wiring -->
### Rule: no-marker-on-skip — 压缩 one-shot 零缓存写
场景: skip 请求无 message 级 marker
  测试:
    过滤: test_skip_cache_write_no_message_marker
    层级: 单元
  当 构造 skip_cache_write=true 的请求经 anthropic 适配器出 body
  那么 messages 数组所有块均不携带 cache_control
  并且 布局至多声明 StaticCoreSystem 与 Tools 两断点

场景: 正常请求 marker 保持末位
  测试:
    过滤: test_normal_request_marker_last
    层级: 单元
  当 构造 skip_cache_write=false 的多消息请求
  那么 message 级 marker 仍在最后一条消息的最后一个内容块

场景: 少于两条消息无 marker 语义保留
  测试:
    过滤: test_plan_breakpoints_few_messages_no_marker
    层级: 单元
  当 非 skip 请求非 system 消息少于两条
  那么 布局不声明 message 级断点

<!-- 来源: shadow-190-cache-observability-wiring -->
### Rule: effort-latch-attribution — 门闩生产接线
场景: effort 翻转归因 LatchFlipped
  测试:
    过滤: test_effort_flip_attributes_latch
    层级: 单元
  假设 会话已记录稳态回合且门闩节为空
  当 set_effort 切换档位后下一回合 usage 记录
  那么 指纹 latches 节变化且破缓存归因为 latch flipped

场景: 再次翻转指纹再变
  测试:
    过滤: test_effort_reflip_changes_fingerprint
    层级: 单元
  假设 effort 门闩已写入一值
  当 set_effort 切换到第三档位
  那么 指纹 latches 节再次变化（覆盖写而非首次锁定）

场景: /clear 清空 effort 门闩
  测试:
    过滤: test_clear_resets_effort_latch
    层级: 单元
  假设 effort 门闩已写入
  当 /clear 触发 reset_latches
  那么 门闩表为空且指纹回到空集哈希

场景: 门闩重置范围文档守卫
  测试:
    过滤: test_latch_reset_docs_match_contract
    层级: 单元
  当 扫描 `crates/shadow-core/src/context/mod.rs` 全文
  那么 不存在 `/compact` 与 latch 重置同句的注释或文档（重置范围措辞与 190 决策一致：
    仅 /clear 重置、/compact 保留）

<!-- 来源: shadow-190-cache-observability-wiring -->
### Rule: resume-window-restore — resume 诊断精确重建
场景: resume 后命中率一致
  测试:
    过滤: test_resume_restores_hit_rate
    层级: 单元
  假设 会话落盘含带新字段的 TurnUsage 事件
  当 resume 装配重放事件
  那么 重建窗口的 steady_state_hit_rate 与关机前逐位一致

场景: resume 重建后底栏快照同步发布
  测试:
    过滤: test_restore_cache_diagnostics_publishes_hit_rate_snapshot
    层级: 单元
  假设 重放事件含带诊断字段的 TurnUsage 行
  当 resume 装配重建诊断窗口
  那么 hit_rate_snapshot 原子快照立即载稳态命中率（底栏与 /status 面板同源，不等首个新回合）

场景: 尾部未消费压缩重建 pending 排除
  测试:
    过滤: test_restore_cache_diagnostics_reinstates_post_compact_pending
    层级: 单元
  假设 落盘事件尾部为 Compaction 事件且其后无 TurnUsage 行
  当 resume 装配重建诊断窗口
  那么 首个新回合落窗置 is_post_compact
  并且 稳态命中率与关机前一致且无伪告警发射

场景: 换模型不消费重建的 pending
  测试:
    过滤: test_restore_cache_diagnostics_pending_respects_model_switch
    层级: 单元
  假设 重建的 pending 以压缩前最近 usage 行的 model 派生
  当 下一回合以另一 model 落窗
  那么 该回合不置 is_post_compact 且 pending 保留至原 model 回合消费

场景: resume 后归因可用
  测试:
    过滤: test_resume_preserves_attribution
    层级: 单元
  假设 落盘事件的 prefix 指纹五节完整
  当 resume 重建后发生 model 变更型破缓存
  那么 归因为 model changed 而非 server-side

场景: 旧版本会话文件容忍
  测试:
    过滤: test_resume_pre_v13_session_tolerated
    层级: 单元
  假设 v12 会话文件的 TurnUsage 行缺新字段
  当 resume 重放
  那么 反序列化走 default 不报错且诊断窗口按空重建

场景: wire 版本步进
  测试:
    过滤: test_session_version_v13
    层级: 集成
  当 新会话落盘
  那么 HEADER 版本为 13 且 migration 链含 v12 到 v13 步进

<!-- 来源: shadow-190-cache-observability-wiring -->
### Rule: live-verification — 实机行为
场景: [2026-09-29 修订] pty 实机 /status 面板开合与键盘归还
  审核: human
  测试:
    过滤: test_pty_status_pane_opens_and_dismisses
    层级: 集成
  假设 真机 pty 运行 shadow 交互会话（修订注：旧选择器
    test_tmux_status_pane_and_alert 零匹配恒 skip 退役；告警行渲染由
    单元场景 test_tui_renders_cache_break_alert 承载）
  当 提交 /status 观察面板、Esc 后提交 /exit
  那么 面板实机可见（status 行与 "esc close" 键位提示）、
    Esc 归还键盘且 /exit 真实退出

场景: 服务端驱逐形态归因 ServerSide（2026-10-05 批3b修订新增）
  测试:
    过滤: test_cache_break_server_side_attribution_reachable
    层级: 单元
  当 连续回合纯追加消息且命中率大幅跌落（system/tool/latch/model 均不变）
  那么 归因为 ServerSide（不再被 conversation 节遮蔽）

场景: 回合内追加不改 conversation 指纹（2026-10-05 批3b修订新增）
  测试:
    过滤: test_conversation_fingerprint_stable_under_append
    层级: 单元
  当 同一回合内 user 消息与工具结果相继入栈、逐 phase 记录指纹
  那么 各 phase 的 conversation 节相等且等于上一回合末的稳定尾

<!-- 来源: shadow-197-interrupt-responsiveness -->
### Rule: shadow-197-interrupt-responsiveness — 无归组场景收编（M3 全量搬定夺）


场景: 流停顿期取消即时生效
  测试:
    过滤: test_cancel_interrupts_pending_stream
    层级: 单元
  假设 provider 流已建立但下一 chunk 永不到达
  当 置位取消标志
  那么 回合在短时限内返回 Cancelled 且不等待 chunk

场景: 工具执行期取消即时生效
  测试:
    过滤: test_cancel_aborts_running_tool
    层级: 单元
  假设 回合正在执行一个长运行工具
  当 置位取消标志
  那么 工具 future 被丢弃且回合在短时限内返回 Cancelled

场景: 被丢弃调用回填失败结果
  测试:
    过滤: test_cancelled_tool_backfills_failed_result
    层级: 单元
  假设 本轮存在未完成调用
  当 取消触发工具段收束
  那么 每个未完成调用产出一条 ToolResult 事件且 ok 为 false

场景: 中断保留已完成调用的真实结果
  测试:
    过滤: test_cancel_salvages_completed_tool_outcomes
    层级: 单元
  假设 并行段中一个调用已完成、另一个挂住
  当 取消触发工具段收束
  那么 已完成调用保留 ok=true 的真实 ToolResult，仅挂住调用回填 ok=false
    （[2026-09-27 复审修订 V-2/V-4] 预算只施加 witness 真实结果——挂住
    调用的「interrupted by user」标签不计帽、不降级；并行段 panic 回填
    同样入 witness，不因中断被误标）

场景: 救援回填不越过聚合预算
  测试:
    过滤: test_interrupt_salvage_respects_aggregate_budget
    层级: 单元
  假设 一批各返回近单结果帽内容的调用被中断且 witness 持有全部真实结果
  当 救援回填组装注入向量
  那么 头部已完成调用保留真实结果、超帽尾部降级，注入总量不越过 006 聚合帽；
    未起跑调用保持「interrupted by user」标签不被降级改写（V-2 修订）

场景: panic 回填与拒绝同样入 witness（2026-09-27 复审新增 V-4）
  测试:
    过滤: test_parallel_panic_witnessed
    层级: 单元
  假设 并行段一个调用 panic
  当 段收束回填 panicked outcome
  那么 该调用入完成 witness（中断救援据此不把它误标为 interrupted by user）

场景: 宽限窗内完成的调用不被误标
  测试:
    过滤: test_cancel_within_grace_keeps_real_outcome
    层级: 单元
  假设 取消置位时短运行调用仍在执行且能在宽限窗内完成
  当 工具段收束
  那么 该调用产出真实 ToolResult 且回合仍以 Cancelled 收束

场景: 回填保持调用结果配对
  测试:
    过滤: test_cancelled_round_keeps_call_result_paired
    层级: 单元
  假设 本轮 assistant_tool_calls 声明了 N 个调用
  当 取消触发回填
  那么 消息存储中每个调用 id 恰有一条配对 tool_result 消息

场景: 中断回合的完成标记照常落盘
  测试:
    过滤: test_interrupted_turn_emits_completed_failure_marker
    层级: 单元
  假设 回合经 Cancelled 路径收束（drive_turn 循环头观察到取消）
  当 事件流终结
  那么 末尾存在 TurnCompleted 事件且 failure 为 "interrupted"
  <!-- lint-ack: verification-metadata-suggestion — 绑定测试为内存事件 vec 断言（单元），无真实外部 I/O；「落盘」字样触发启发式误报（004/021/027 同例） -->

场景: bash 子进程随取消终止
  测试:
    过滤: test_cancel_kills_bash_child_process
    层级: 单元
  假设 bash 工具已派生长睡眠子进程
  当 置位取消标志并等待短时限
  那么 子进程退出且工具调用收束

场景: Esc 运行中产出中断
  测试:
    过滤: test_key_router_esc_interrupts_running
    层级: 单元
  假设 回合运行中
  当 按 Esc（Press）
  那么 产出 Interrupt 动作且不 arm 退出

场景: Esc 空闲为 no-op
  测试:
    过滤: test_key_router_esc_idle_noop
    层级: 单元
  假设 无回合运行且输入非空
  当 按 Esc
  那么 产出 None、输入缓冲不变、退出确认不 arm

场景: footer 运行中提示点名 Esc
  测试:
    过滤: test_footer_interrupt_hint_names_esc
    层级: 单元
  假设 回合运行中且终端宽度充足
  当 渲染 footer
  那么 提示含 "esc to interrupt" 且不含 "ctrl+c to interrupt"

场景: 窄宽度下提示让位 floor
  测试:
    过滤: test_footer_lines_never_exceed_width
    层级: 单元
  假设 回合运行中且终端宽度收窄至多档（15/20/30/45/80/120）
  当 渲染 footer
  那么 esc 提示随其余 segment 按 212 硬打包规则换行：无行越过终端宽度
    （孤立超宽 segment 单独成行由终端裁剪），model 与 ctx 硬 floor 完整
    （原「提示退化或消失」为 212 换行方案之前的旧行为，[2026-09-27 selector 重绑]）

场景: 审批框 Esc 仍为拒绝
  测试:
    过滤: test_approval_esc_still_denies
    层级: 单元
  假设 审批框打开
  当 按 Esc
  那么 产出 Deny 决策且路由器不产出 Interrupt

<!-- 来源: shadow-198-compaction-reactive-recovery -->
### Rule: shadow-198-compaction-reactive-recovery — 无归组场景收编（M3 全量搬定夺）


场景: 真实 PTL 触发整会话压缩恢复
  测试:
    过滤: test_reactive_recovery_runs_on_real_ptl
    层级: 单元
  假设 主请求返回类型化 PromptTooLong 且本回合未尝试过恢复
  当 错误臂处理该错误
  那么 执行一次整会话压缩并以重建后消息数组重发主请求

场景: 恢复后重试成功回合正常完成
  测试:
    过滤: test_reactive_recovery_retry_succeeds_completes_turn
    层级: 单元
  假设 恢复压缩已成功且重发请求返回正常响应
  当 回合继续
  那么 回合按既有路径完成且无 `context_overflow` 标记
  <!-- lint-ack: verification-metadata-suggestion — 绑定测试为内存事件/消息 vec 断言（单元 fixture），无真实外部 I/O；「回合完成」断言走既有 run_turn 路径（004/021/027 同例） -->

场景: 恢复每类动作每回合至多一次
  测试:
    过滤: test_reactive_recovery_attempt_once_per_turn
    层级: 单元
  假设 恢复后重发请求再次返回 PromptTooLong
  当 错误臂再次收到溢出
  那么 不再触发第二次整会话压缩（`reactive_recovery_attempted` 已置位，PTL 与媒体
    升级共享该预算），回合以 `context_overflow` 收束

场景: 恢复失败跳过 Stop hooks
  测试:
    过滤: test_recovery_failure_skips_stop_hooks
    层级: 单元
  假设 注册了 Stop hook 且恢复链最终失败
  当 回合以 context_overflow 收束
  那么 Stop 与 StopFailure hooks 均未执行

场景: context_overflow 完成标记
  测试:
    过滤: test_context_overflow_failure_marker
    层级: 单元
  假设 恢复链最终失败
  当 事件流终结
  那么 末尾存在 TurnCompleted 且 failure 为 `context_overflow`

场景: 恢复链臂发反应式诊断事件
  测试:
    过滤: test_recovery_arms_emit_reactive_diagnostics
    层级: 单元
  假设 恢复链中压缩失败或恢复后重试仍溢出
  当 对应臂收束
  那么 发出 compaction_failed 形状诊断事件且 reason 前缀为 `reactive_`

场景: RequestTooLarge 三家文案类型化
  测试:
    过滤: test_request_too_large_typed_reduction
    层级: 单元
  假设 输入分别为 Anthropic 413 文案、OpenAI 请求体超限文案、
    第三家同义 400 文案
  当 reduce.rs 归约
  那么 三者均产出 RequestTooLarge 变体且非形合输入保持原样

场景: 媒体超限先剥离图片重试
  测试:
    过滤: test_media_overflow_strips_images_then_retries
    层级: 单元
  假设 主请求含图片 parts 且返回 RequestTooLarge
  当 错误臂处理
  那么 剥离全部图片后重发且重发请求不含图片 parts，
    消息存储中图片 parts 原样保留（请求视图投影不改写存储）

场景: 熔断开启后跳过恢复臂
  测试:
    过滤: test_breaker_open_skips_recovery_arm
    层级: 单元
  假设 auto_compact_failures 已达上限且熔断开启
  当 主请求返回类型化溢出错误
  那么 不尝试任何恢复动作，回合直接以 `context_overflow` 收束

场景: 剥离后仍溢出升级整会话压缩
  测试:
    过滤: test_media_stripped_retry_still_overflow_compacts
    层级: 单元
  假设 剥离图片后的重发仍返回溢出错误
  当 错误臂继续处理
  那么 执行一次整会话压缩重发且不再有第三类恢复动作

场景: 恢复失败计入 auto 熔断
  测试:
    过滤: test_recovery_failure_counts_into_auto_breaker
    层级: 单元
  假设 auto_compact_failures 当前为 MAX_AUTO_COMPACTION_FAILURES 减一
  当 恢复链失败
  那么 计数达上限且发出既有 breaker notice

场景: 恢复成功清零熔断计数
  测试:
    过滤: test_recovery_success_resets_breaker_counter
    层级: 单元
  假设 auto_compact_failures 大于零且恢复链成功
  当 重试请求成功
  那么 计数归零且 breaker notice 旗标复位

场景: 新变体枚举进永久性错误谓词
  测试:
    过滤: test_new_error_variants_in_permanent_predicate
    层级: 单元
  假设 is_permanent_client_error 判定表
  当 分别输入 RequestTooLarge 与 PromptTooLong
  那么 两者判定结果一致且判定表测试含两行新断言

场景: 恢复压缩保持角色结构
  测试:
    过滤: test_recovery_preserves_role_structure
    层级: 单元
  假设 恢复触发整会话压缩且触发预截断
  当 生成摘要请求
  那么 消息数组保持逐条 role 结构、无拼接平文本（027 F1 同款纪律）

场景: 恢复臂不安装于 subagent
  测试:
    过滤: test_recovery_arm_absent_in_subagent
    层级: 单元
  假设 子代理 loop 使用 truncating compactor（subagent/mod.rs 装配现状）
  当 子代理主请求返回 PromptTooLong
  那么 错误按现状直返且不触发整会话压缩

<!-- 来源: shadow-199-partial-compact-pivot -->
### Rule: shadow-199-partial-compact-pivot — 无归组场景收编（M3 全量搬定夺）


场景: select 子命令打开枢轴选择器
  测试:
    过滤: test_compact_select_opens_pivot_picker
    层级: 单元
  假设 存活消息数大于等于 2
  当 提交 "/compact select"
  那么 进入枢轴选择器且不触发压缩

场景: 选择器行携带 seq 与预览
  测试:
    过滤: test_picker_rows_carry_seq_and_preview
    层级: 单元
  假设 选择器已打开
  当 渲染行列表
  那么 每行含 `seq`、角色标记与截断首行（`RewindPickerRow` 行模型、`selected_seq`
    读回），且按时间正序

场景: Esc 取消无状态变更
  测试:
    过滤: test_picker_esc_cancels_without_state_change
    层级: 单元
  假设 选择器已打开
  当 按 Esc
  那么 关闭选择器、消息存储与 rollout 均无变更

场景: from 方向压缩枢轴之后
  测试:
    过滤: test_partial_from_compacts_after_pivot
    层级: 单元
  假设 选定枢轴 seq 并选 `from` 方向
  当 压缩完成
  那么 seq≤pivot 的消息原样保留且其后的消息被摘要替换

场景: up_to 方向压缩枢轴之前
  测试:
    过滤: test_partial_up_to_compacts_before_pivot
    层级: 单元
  假设 选定枢轴 seq 并选 `up_to` 方向
  当 压缩完成
  那么 seq>pivot 的消息原样保留且其前（含枢轴）被摘要替换

场景: up_to 剥除保留段旧边界
  测试:
    过滤: test_up_to_strips_stale_boundaries_from_kept
    层级: 单元
  假设 保留段内存在旧 Compaction 事件
  当 up_to 完成重建
  那么 保留段不含旧边界/旧摘要且反向扫描定位到新摘要

场景: from 的 kept 前缀请求字节不变
  测试:
    过滤: test_from_request_prefix_bytes_unchanged
    层级: 单元
  假设 选定 from 方向
  当 构造摘要请求
  那么 请求中 kept 前缀部分与压缩前请求的对应前缀逐字节一致

场景: wire v16 持久化与旧文件迁移
  测试:
    过滤: test_partial_wire_v16_persists_and_migrates
    层级: 单元
  假设 分别写入 mode=from 与 mode=up_to 的 v16 会话文件，
    并加载一份无 mode 字段的 v15 旧文件
  当 读取
  那么 v16 两形完整读回且旧文件以 mode="full" 缺省读出

场景: resume 重建 from 形
  测试:
    过滤: test_resume_reconstruct_from_mode
    层级: 单元
  假设 会话文件含 mode=from 的 Compaction 事件
  当 reconstruct_messages
  那么 产出「seq≤pivot 原样消息 + 摘要标记」且首消息 role 为 user

场景: resume 重建 up_to 形
  测试:
    过滤: test_resume_reconstruct_up_to_mode_user_first
    层级: 单元
  假设 会话文件含 mode=up_to 的 Compaction 事件
  当 reconstruct_messages
  那么 产出「摘要标记在前 + seq>pivot 保留段」且首消息 role 为 user

场景: partial 应用压缩后文件恢复
  测试:
    过滤: test_partial_runs_post_compact_restore
    层级: 单元
  假设 partial 压缩完成且存在可恢复文件状态
  当 应用压缩结果
  那么 restore_messages 产出恢复段且计入 head_len（manual 同权口径）

场景: 枢轴位于端点被拒绝
  测试:
    过滤: test_pivot_at_end_rejected
    层级: 单元
  假设 选定枢轴使某一方向无消息可压缩
  当 确认方向
  那么 报错呈现、无压缩执行、无事件写入

场景: 压缩失败原子回退
  测试:
    过滤: test_partial_failure_atomic_no_events
    层级: 单元
  假设 摘要生成走 `LlmSummaryGenerator` 同构路径且持续失败至
    `MAX_SUMMARY_ATTEMPTS` 耗尽（`drop_ptl_gap` 逐条丢头）
  当 partial 流程收束
  那么 rollout 无新增事件、消息存储不变、错误上抛呈现

场景: 方向 prompt 资产单源装配
  测试:
    过滤: test_partial_prompt_assets_single_source
    层级: 守卫
  假设 `partial-compact-from.md` 与 `partial-compact-up-to.md` 两资产文件
  当 构造两方向摘要请求
  那么 经 include_str! 单源装配、方向模板结构完整且零内联模型可见字面量

场景: 完成后关闭选择器且不折叠时间线
  测试:
    过滤: test_partial_completion_closes_picker_with_notice
    层级: 单元
  假设 partial 压缩成功
  当 呈现收束
  那么 选择器关闭、timeline 不折叠且在枢轴对应位置插入摘要 notice 块

场景: 边界消费者枚举完备且 mode 感知
  测试:
    过滤: test_boundary_consumers_enumerated_mode_aware
    层级: 单元
  假设 mode=from 的 Compaction 事件存在
  当 枚举边界消费者（resume 重建、TUI 呈现、066 fork 投影、194 facts sidecar、
    audit 投影）
  那么 每一消费者存在 mode 感知处理路径且守卫测试钉枚举完备
  <!-- lint-ack: verification-metadata-suggestion — 守卫为结构化枚举断言（消费者清单与 mode 分支存在性），内存级断言无真实外部 I/O 写入 -->

<!-- 来源: shadow-200-context-collapse -->
### Rule: shadow-200-context-collapse — 无归组场景收编（M3 全量搬定夺）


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

场景: 装配束原子携带 collapse 配置
  测试:
    过滤: test_tuned_assembly_carries_collapse_settings
    层级: 单元
  假设 tuned 装配束的 collapse 字段为非默认 CollapseSettings
  当 经 wire_runtime_capabilities_tuned 装配主 loop
  那么 loop 的 collapse 配置与束一致（enable 与 config 原子安装，无事后 setter）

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

<!-- 来源: shadow-201-post-compact-isolation-audit -->
### Rule: shadow-201-post-compact-isolation-audit — 无归组场景收编（M3 全量搬定夺）


场景: 子代理压缩器实例独立
  测试:
    过滤: test_subagent_compact_uses_own_compactor
    层级: 单元
  假设 子代理 loop 经既有装配点创建
  当 触发子代理压缩
  那么 使用的是子代理自有 Compactor 实例且主线程 compactor 状态零变更

场景: 审计清单完备且逐面有结论
  测试:
    过滤: test_audited_surfaces_inventory_complete
    层级: 单元
  假设 AUDITED_SHARED_SURFACES 常量与审计报告并存
  当 交叉核对
  那么 清单非空且每个面在报告中恰有一条三态结论映射

场景: 主线程重置面恰为枚举集
  测试:
    过滤: test_main_compact_resets_only_enumerated_state
    层级: 单元
  假设 主线程 compact 执行且 `MAIN_COMPACT_RESET_SURFACES` 清单已定义
  当 对比重置前后状态面
  那么 发生重置的状态面集合与 `MAIN_COMPACT_RESET_SURFACES` 相等（不多不少）

场景: 清单每个面都带可执行探针且压缩后落在终态
  测试:
    过滤: test_every_enumerated_reset_surface_has_a_probe_and_clears
    层级: 守卫
  假设 `MAIN_COMPACT_RESET_SURFACES` 的九项与探针表逐位同名
  当 一轮 manual compact 在九个面都带前置状态时执行
  那么 每个面压缩后都落在各自终态，且任一面漏清即该面名报红（前置状态断言
    保证清空断言非空过）

场景: 探针表与枚举清单逐位对齐
  测试:
    过滤: test_reset_surface_probes_match_the_enumeration
    层级: 守卫
  假设 `MAIN_COMPACT_RESET_SURFACES` 与 `RESET_SURFACE_PROBES` 同时存在
  当 按位置逐项比对
  那么 两者数量相等且每一项名字逐字相同（新增清单项未补探针、或改名、或换序
    都在此报红）

场景: 检测函数可检出共享态污染
  测试:
    过滤: test_guard_detects_shared_state_touch
    层级: 守卫
  假设 人为构造一个会被子代理压缩改写的共享观察面
  当 运行审计辅助断言
  那么 检测函数报告该面污染（非恒过）

场景: 审计报告逐面给出结论与证据
  测试:
    过滤: test_audit_report_lists_verdict_per_surface
    层级: 单元
  假设 审计报告文件 `doc/reference/post-compact-isolation-audit.md` 已生成
  当 解析报告
  那么 每个清单面结论为 `immune`/`shared-safe`/`shared-risk` 之一且至少一条
    file:line 证据行

场景: 清单缺面使交叉核对失败
  测试:
    过滤: test_inventory_gap_fails_crosscheck
    层级: 单元
  假设 审计报告缺少某个清单面的结论条目
  当 执行清单与报告的交叉核对
  那么 核对失败并指名缺失面（非通过）

场景: 共享压缩器误装配被守卫检出
  测试:
    过滤: test_guard_fails_on_shared_compactor_wiring
    层级: 守卫
  假设 人为将主线程 compactor 实例装配给子代理 loop
  当 运行子代理压缩器独立性守卫
  那么 守卫失败并报告装配点

场景: shared-risk 面附带处置
  测试:
    过滤: test_shared_risk_findings_have_remediation
    层级: 单元
  假设 报告中存在结论为 `shared-risk` 的面
  当 解析报告
  那么 每个该面存在处置小节且不引用全局锁方案

<!-- 来源: shadow-206-minimal-prompt-and-tools -->
### Rule: shadow-206-minimal-prompt-and-tools — 无归组场景收编（M3 全量搬定夺）


场景: Minimal 组合点输出三件套
  测试:
    过滤: test_minimal_prompt_composition_three_parts
    层级: 单元
  假设 Minimal 剖面下调用 apply_project_instructions_with_globals
  当 系统提示词组合完成
  那么 输出含 baseline-minimal 身份句、含 CWD 行与 Date 行、不含项目上下文/记忆/技能/代理四层文本

场景: Minimal 下发现器零调用
  测试:
    过滤: test_minimal_skips_all_discoverers
    层级: 单元
  假设 Minimal 剖面且项目夹具含 .shadow 指令/技能/代理/记忆文件
  当 会话装配完成
  那么 InstructionLoader、SkillLoader、AgentLoader、memory resolver 零调用且提示词零发现层文本

场景: Minimal 环境收集零调用（2026-09-26 新增，同日复审诚实化）
  测试:
    过滤: test_minimal_compose_skips_environment_collection
    层级: 单元
  假设 Minimal 剖面下组合会话系统提示词
  当 组合执行完成
  那么 组合函数结构钉定为：剖面判定最先、Minimal 臂只取工具上下文 cwd 与
  冻结日期槽两件廉价事实、`frozen_prompt_context` 快照调用仅在 Full 臂——
  零调用承诺由该形状承载（源码结构守卫不数运行期调用次数，形状即零调用
  的成立方式）；CWD/Date 尾行照常在场（Full 剖面收集时序不变）

场景: Minimal 下 LazyTracker 不创建
  测试:
    过滤: test_minimal_does_not_enable_lazy_instructions
    层级: 单元
  假设 Minimal 剖面且项目为 trusted
  当 会话装配完成
  那么 enable_lazy_instructions 零调用

场景: baseline-minimal 资产单源
  测试:
    过滤: test_baseline_minimal_asset_is_included_str_single_source
    层级: 守卫
  假设 crates/shadow-core/src/prompt/assets/baseline-minimal.md 存在
  当 编译期 include_str! 引用检查执行
  那么 资产经 include_str! 单源引用且内容含身份句与安全策略段、不含 emoji

场景: 全部内建工具 search_hint 非空单行
  测试:
    过滤: test_all_builtin_tools_have_single_line_search_hint
    层级: 单元
  假设 工具注册表全集
  当 穷举每个内建工具调用 search_hint
  那么 返回非空且不含换行的单行文本

场景: Minimal 工具 schema 用单行描述
  测试:
    过滤: test_minimal_tool_schema_uses_search_hint
    层级: 单元
  假设 Minimal 剖面下构建 provider 请求工具定义
  当 读取 bash 工具的 schema description
  那么 值等于该工具 search_hint 且短于完整 prompt

场景: Minimal 工具清单收窄为六核心件
  测试:
    过滤: test_minimal_tool_registry_narrows_to_six_core
    层级: 单元
  假设 Minimal 剖面下装配工具注册表
  当 列出全部已注册工具
  那么 集合恰为 bash/read/edit/write/glob/grep 六件且不含 task/ls/apply_patch/ssh/TaskCreate/TaskUpdate/TaskGet/TaskList/web_search/web_fetch

场景: Minimal 下三许可模式 ask/allow/never 语义不变
  测试:
    过滤: test_minimal_permissions_pipeline_intact
    层级: 单元
  假设 Minimal 剖面会话分别在 ask/allow/never 三模式下提交同一条需审批的 bash 命令
  当 execpolicy 三层判定执行
  那么 ask 弹审批对话框、allow 自动放行、never 直接拒绝且判定结果与 Full 剖面一致、状态栏 label 照常显示

场景: Minimal 注入器旁路零产出
  测试:
    过滤: test_minimal_injectors_bypassed
    层级: 单元
  假设 Minimal 剖面会话装配完成且模型连续多回合成功调用任务工具族以外的工具
  当 全部回合边界事件流收集完成
  那么 任务状态提醒（174 提醒边界）零产出且提醒边界未安装

场景: Minimal 下不可派生子代理
  测试:
    过滤: test_minimal_no_subagent_derivation
    层级: 单元
  假设 Minimal 会话模型发起 task 工具调用
  当 dispatch 执行
  那么 报未知工具错误且零子代理进程 spawn

场景: Minimal 下调用被排除的工具报未知工具错误
  测试:
    过滤: test_minimal_excluded_tool_errors_as_unknown
    层级: 单元
  假设 Minimal 会话工具清单已收窄为六核心件
  当 模型发起 web_fetch 工具调用
  那么 返回未知工具错误且不产生任何执行副作用

场景: Full 剖面三面输出逐字节不变
  测试:
    过滤: test_full_profile_prompt_and_tools_byte_identical
    层级: 单元
  假设 同一项目夹具以 Full 剖面装配
  当 对比组合点输出、工具清单、工具 schema description 与现状基线快照
  那么 三面均逐字节相同
  <!-- lint-ack: verification-metadata-suggestion — 纯内存装配 golden 对比，替身不适用 -->
<!-- lint-ack: bdd-rule-grouping — 平铺场景结构与 202-204 既有合约一致，装配面行为无需 Rule 提升面 -->

场景: run resume 装配折叠会话头剖面单源
  测试:
    过滤: test_run_resume_effective_profile_follows_header
    层级: 单元
  假设 run 模式以与头部相反的 launch 剖面恢复既有会话
  当 装配剖面折叠执行
  那么 resume 双向折叠头剖面、fresh 折叠 launch 剖面、header 不可读延后 launch 剖面

场景: 扩展同名任务工具不安装提醒边界
  测试:
    过滤: test_minimal_task_boundary_ignores_extension_namesake
    层级: 单元
  假设 Minimal 注册表经扩展通道注册名为 TaskCreate 的非内建工具且磁盘残留含未完成项的任务库
  当 连续多回合空闲边界事件流收集完成
  那么 任务提醒零产出且 Full 控制组同状态照常触发

<!-- 来源: shadow-208-subagent-budget-harvest-result-fix -->
### Rule: shadow-208-subagent-budget-harvest-result-fix — 无归组场景收编（M3 全量搬定夺）


场景: task 工具免受 orchestrator 外层超时截杀
  测试:
    过滤: test_self_bounded_tool_skips_outer_timeout
    替身: stub_subagent_runner
    层级: 单元
  假设 TaskTool 定义 self_bounded=true 且 ctx.timeout 为 50ms
  当 task 调用的子代理 stub 运行 200ms 完成
  那么 结果 ok 且不产出 "tool timed out"

场景: 普通工具外层超时原样
  测试:
    过滤: test_ask_gated_call_is_exempt_from_per_call_timeout
    替身: stub_tool
    层级: 单元
  假设 非 self_bounded 工具在 ctx.timeout 内未完成
  当 orchestrator 外层超时触发
  那么 仍产出 "tool timed out"（既有行为回归，豁免不外溢）

场景: 子代理整轮预算默认无界
  测试:
    过滤: test_subagent_run_unbounded_by_default
    替身: scripted_provider
    层级: 单元
  假设 ChildBoundary 默认构造且 ctx.timeout 为 50ms
  当 子代理 scripted 运行约 200ms 正常完成
  那么 返回 ok 且不被 admission 派生预算在 50ms 附近切断

场景: 父键与子代理预算解绑
  测试:
    过滤: test_parent_turn_timeout_no_longer_bounds_children
    层级: unit
  假设 SessionLimits turn_timeout=Some 而新键缺省
  当 child_boundary_from 构造边界
  那么 ChildBoundary turn_timeout 为 None 且父循环仍持父键值

场景: 子代理上限新键接线
  测试:
    过滤: test_child_boundary_uses_subagent_timeout_key
    层级: unit
  假设 配置 [agent] subagent_turn_timeout_secs = 300
  当 四入口装配解析 SessionLimits 并构造边界
  那么 ChildBoundary turn_timeout 为 300s 且 SDK harness 同源

场景: 新键 0 值显式无界
  测试:
    过滤: test_subagent_turn_timeout_zero_is_unbounded
    层级: unit
  假设 配置 [agent] subagent_turn_timeout_secs = 0 或缺省
  当 resolver 解析
  那么 SessionLimits subagent_turn_timeout 为 None

场景: 排队限时独立快失败
  测试:
    过滤: test_queue_time_counts_toward_timeout
    层级: 单元
  假设 并发闸被占满且排队超过 admission 派生限时
  当 新 spawn 入队
  那么 快失败带 stop(ok:false) 记录且运行预算不被排队耗时扣减（修订：原「排队计时入运行预算」语义废止）

场景: 首轮内部超时收割
  测试:
    过滤: test_internal_timeout_harvests_partial_events
    替身: scripted_provider
    层级: 单元
  假设 子代理边界 turn_timeout=200ms 且 scripted 子循环先产出工具事件与 TurnUsage 再超时
  当 run_child 返回 Err
  那么 events 含已产出的工作事件与 TurnUsage、usage 聚合 rounds 大于 0、Error 与 TurnCompleted{failure} 留存、stop(ok:false) 存在

场景: 后续轮 deadline 内部重装收割
  测试:
    过滤: test_later_turn_deadline_harvests
    替身: scripted_provider
    层级: 单元
  假设 max_turns=2 且绝对 deadline 在第二轮中途耗尽
  当 第二轮经子循环内部 turn_timeout 超时
  那么 超时走子循环终局化段（TurnCompleted{failure:interrupted} 落事件流）、第一轮事件保留、收割集 rounds 大于 0、无外部 future drop

场景: 通用错误臂收割
  测试:
    过滤: test_generic_error_harvests_partial_events
    层级: 单元
  假设 scripted provider 在产出工具事件后返回错误
  当 run_child 落入通用 Err 臂
  那么 已产出事件收割进 events 且 usage 聚合 rounds 大于 0、仍返回 Failed

场景: 187 中断收割回归
  测试:
    过滤: test_interrupt_harvests_partial_subagent_events
    层级: 单元
  假设 子代理运行中被父回合中断
  当 父循环收割
  那么 已产出子事件落盘且 SubagentStop{ok:false} 存在（原语义原样）

场景: 中断收割归因回归
  测试:
    过滤: test_interrupt_harvest_attribution_complete
    层级: 单元
  假设 收割尾部事件
  当 归因字段核对
  那么 每事件携带 origin 记录（原语义原样）

场景: 文本优先——载荷击穿后报告存活
  测试:
    过滤: test_text_survives_payload_exhaustion
    层级: 单元
  假设 事件流含超载荷面预算的大 ToolResult::Inline 与其后的报告 TextDelta
  当 文本投影计费执行（`cap_events` 两遍形态经 105/215 二次修订演进为零拷贝投影）
  那么 报告文本完整存活于最终文本、记录面保存全量载荷、二者互不挤占

场景: 放大后的报告预算容纳长报告
  测试:
    过滤: test_report_budget_enlarged_survives_long_report
    层级: 单元
  假设 子代理产出约 7000 token 的最终报告文本
  当 文本预算计费
  那么 报告全量存活且不含截断标记

场景: 截断标记注入面同源
  测试:
    过滤: test_truncation_marker_report_sourced_records_full
    层级: 单元
  假设 文本超出 SUBAGENT_TEXT_TOKEN_CAP
  当 注入投影计费与标记追加执行
  那么 注入报告以截断标记结尾且记录面事件流保存全量文本

场景: 载荷面 1000 token 上限不放大
  测试:
    过滤: test_payload_budget_still_caps_1000
    层级: 单元
  假设 无文本事件、仅大 ToolResult::Inline 载荷
  当 独立回落预算计费
  那么 记录面保存全量载荷文本且回落产物仍在 RESULT_TOKEN_CAP 预算内

场景: 纯 tool 轮回落回归
  测试:
    过滤: test_tool_only_turn_final_survives_independent_budget
    层级: 单元
  假设 子代理仅产出工具载荷无文本
  当 聚合回落执行
  那么 最终文本来自已计费事件聚合且独立预算（原语义原样）

场景: 字节单次计费回归
  测试:
    过滤: test_result_budget_charges_bytes_once
    层级: 单元
  假设 同一文本经报告投影计费
  当 预算核对
  那么 单次计费恰扣一次且报告完整保留原文本（原语义原样）

场景: 最终文本派生回归
  测试:
    过滤: test_final_text_derived_from_capped_events_not_double_charged
    层级: 单元
  假设 文本轮完成
  当 最终文本从文本投影派生
  那么 不重读 child.messages 且不二次计费（原语义原样）

场景: CJK 加权回归
  测试:
    过滤: test_cjk_result_budget_weighted
    层级: 单元
  假设 纯 CJK 文本结果
  当 fit_tokens 计费
  那么 按一字一 token 加权（原语义原样）

场景: 拉丁文本预算回归
  测试:
    过滤: test_latin_result_budget_unchanged
    层级: 单元
  假设 纯拉丁文本结果
  当 预算计费
  那么 计费权重与既有基线一致（原语义原样，文本面上限按 208 修订为准）

场景: 预算在文本投影单点计费
  测试:
    过滤: test_tail_budget_charge_is_single_sited
    层级: 单元
  假设 run_child 持有共享 TailBudgets（215 二次修订：零拷贝文本投影逐轮计费）
  当 扫描生产代码的计费调用面
  那么 投影计费点恰一处、零拷贝擦除原语定义恰一处且发射锚无计费（二次计费面结构性排除）
<!-- lint-ack: bdd-rule-grouping — 修复合约平铺场景与 105/187/206 既有修复合约结构一致，无 Rule 提升面 -->

<!-- 来源: shadow-209-subagent-review-fixes -->
### Rule: shadow-209-subagent-review-fixes — 无归组场景收编（M3 全量搬定夺）


场景: 队列预算在下溢时仍有界
  测试:
    过滤: test_queue_budget_bounded_under_admission_grace
    替身: scripted_provider
    层级: 单元
  假设 ctx timeout 为 500ms（低于 1s 准入宽限）且并发闸被前两名占满
  当 第三名 spawn 入队
  那么 在有界时间内快失败带 stop(ok:false) 记录且无 start 记录（不悬挂、不无界等待）

场景: 排队限时独立快失败
  测试:
    过滤: test_queue_time_counts_toward_timeout
    层级: 单元
  假设 并发闸被占满且排队超过 admission 派生限时
  当 新 spawn 入队
  那么 快失败带 stop(ok:false) 记录且运行预算不被排队耗时扣减（208 语义回归）

场景: 子代理整轮预算默认无界
  测试:
    过滤: test_subagent_run_unbounded_by_default
    替身: scripted_provider
    层级: 单元
  假设 ChildBoundary 默认构造且 ctx.timeout 高于宽限
  当 子代理运行超过 admission 派生预算完成
  那么 返回 ok（208 语义回归，F1 不改运行预算面）

场景: 截断标记每次委派至多一次
  测试:
    过滤: test_text_truncation_marker_placed_once_per_delegation
    层级: 单元
  假设 首轮文本超文本预算耗尽、后续轮再产文本
  当 两轮文本投影计费执行
  那么 标记恰出现一次且落首个截断轮的报告尾部、后续轮文本被清空且不含第二个标记

场景: 标记注入面同源
  测试:
    过滤: test_truncation_marker_report_sourced_records_full
    层级: 单元
  假设 文本超出 SUBAGENT_TEXT_TOKEN_CAP
  当 文本投影计费与标记追加执行
  那么 注入报告携带同一标记字节且恰一次且记录面保存全量文本（208 语义回归 + 215 记录面全量 + F3 唯一性）

场景: 报告面文本预算截断
  测试:
    过滤: test_event_text_capped_to_result_budget
    层级: 单元
  假设 文本超预算耗尽后再入后续轮文本
  当 文本投影计费执行
  那么 报告截断至预算加唯一标记、后续轮清空且无第二标记（按 F3 修订；215 二次修订后裁剪仅在注入投影、记录面全量）

场景: 文本优先——载荷击穿后报告存活
  测试:
    过滤: test_text_survives_payload_exhaustion
    层级: 单元
  假设 事件流含超载荷预算的大 ToolResult 与其后的报告 TextDelta
  当 文本投影计费执行
  那么 报告完整存活、记录面保存全量载荷、互不挤占（208 语义回归 + 215 二次修订）

场景: 载荷面 1000 token 上限不放大
  测试:
    过滤: test_payload_budget_still_caps_1000
    层级: 单元
  假设 纯 tool 轮大载荷
  当 独立回落预算计费
  那么 记录面保存全量载荷文本且回落产物在 RESULT_TOKEN_CAP 预算内（208 语义回归 + 215 记录面全量）

场景: 放大后的报告预算容纳长报告
  测试:
    过滤: test_report_budget_enlarged_survives_long_report
    层级: 单元
  假设 约 7000 token 的最终报告
  当 文本预算计费
  那么 报告全量存活且不含标记（208 语义回归）

场景: 首轮内部超时收割
  测试:
    过滤: test_internal_timeout_harvests_partial_events
    替身: scripted_provider
    层级: 单元
  假设 子代理边界 turn_timeout 武装且子循环先产出事件再超时
  当 run_child 返回 Err
  那么 已产出事件收割、usage rounds 大于 0（208 语义回归，失败原因由记录面全量承载）

场景: 后续轮 deadline 内部重装收割
  测试:
    过滤: test_later_turn_deadline_harvests
    替身: scripted_provider
    层级: 单元
  假设 max_turns=2 且绝对 deadline 在第二轮中途耗尽
  当 第二轮经子循环内部超时
  那么 终局化段完整、第一轮事件保留、rounds 大于 0（208 语义回归）

场景: 通用错误臂收割
  测试:
    过滤: test_generic_error_harvests_partial_events
    层级: 单元
  假设 子代理产出事件后返回错误
  当 run_child 落入通用 Err 臂
  那么 事件收割进 events 且 rounds 大于 0、仍返回 Failed（208 语义回归）
<!-- lint-ack: bdd-rule-grouping — 修复合约平铺场景，与 105/187/206/208 既有修复合约结构一致，无 Rule 提升面 -->
<!-- lint-ack: decision-coverage — F4/F5 的载荷保底与 reasoning 计费面经 215 二次修订废止（记录面全量承接其保护对象），废止决策按历史保留、其场景随机制一并退役 -->

<!-- 来源: shadow-215-subagent-record-full-injection-bounded -->
### Rule: shadow-215-subagent-record-full-injection-bounded — 无归组场景收编（M3 全量搬定夺）


场景: 记录面参数全量
  测试:
    过滤: test_payload_exhaustion_keeps_arguments_full
    层级: 单元
  假设 子代理首轮产出超载荷预算的大结果、其后轮请求 bash 工具调用
  当 载荷钱包耗尽后的轮次产出事件
  那么 记录面事件流中其后每条 ToolCall `arguments` 与发射逐字节一致且不为 null

场景: 记录面结果文本全量
  测试:
    过滤: test_payload_exhaustion_keeps_arguments_full
    层级: 单元
  假设 同一超载荷预算运行
  当 载荷钱包耗尽后产出 ToolResult
  那么 记录面事件流中 Inline 文本全量保留且不为空串

场景: 注入报告有界且带标记
  测试:
    过滤: test_truncation_marker_report_sourced_records_full
    层级: 单元
  假设 文本超出 SUBAGENT_TEXT_TOKEN_CAP
  当 文本投影计费与标记追加执行
  那么 注入报告以截断标记结尾且 `capped_final_text` 与标记逐字节同源且记录面保存全量文本

场景: 预算内双面一致回归
  测试:
    过滤: test_final_text_derived_from_capped_events_not_double_charged
    层级: 单元
  假设 子代理文本在文本预算内
  当 文本投影计费执行
  那么 记录面文本与注入报告逐字节一致且无截断标记

场景: 预算在文本投影单点计费
  测试:
    过滤: test_tail_budget_charge_is_single_sited
    层级: 单元
  假设 run_child 持有共享 TailBudgets（二次修订：零拷贝文本投影）
  当 扫描生产代码的计费调用面
  那么 投影计费点恰一处、零拷贝擦除原语定义恰一处且 `charge_tail_budgets` 不复存在

场景: 发射锚计费面结构性移除
  测试:
    过滤: test_tail_budget_charge_is_single_sited
    层级: 单元
  假设 `emit_event` 发射锚生产源码
  当 扫描发射锚路径
  那么 `with_tail_budgets` 与 `tail_budgets` 字段在生产源码零匹配且父循环无裁剪分支

场景: 工具载荷回落面上限不放大
  测试:
    过滤: test_payload_budget_still_caps_1000
    层级: 单元
  假设 无文本事件、仅大 ToolResult::Inline 载荷
  当 回落聚合执行
  那么 记录面保存全量载荷文本且回落产物仍在 RESULT_TOKEN_CAP 预算内

场景: 纯 tool 轮回落回归
  测试:
    过滤: test_tool_only_turn_final_survives_independent_budget
    层级: 单元
  假设 子代理仅产出工具载荷无文本
  当 聚合回落执行
  那么 最终文本来自独立预算聚合（原语义原样）

<!-- lint-ack: error-path — 修复合约场景面即预算耗尽/超限异常路径与结构性守卫，无新增运行时错误分支面 -->
<!-- lint-ack: verification-metadata-suggestion — 结构性场景以源码扫描为命中面（include_str 零匹配断言），非外部 I/O 行为 -->
<!-- lint-ack: bdd-rule-grouping — 修复合约平铺场景与 105/187/206/208 既有修复合约结构一致，无 Rule 提升面 -->

<!-- 来源: shadow-216-stream-idle-retry-and-window-raise -->
### Rule: idle-window-family-aligned — 三适配器空闲窗 60s 同值且后备不架空

场景: 默认空闲窗为 60s 常量（critical）
  标签: critical
  测试:
    过滤: test_openai_stream_idle_timeout_default
    层级: 单元
  假设 三适配器 config 默认链
  当 `OpenAIProviderConfig::new` 与 deepseek config 构造
  那么 `stream_idle_timeout` 与 `STREAM_IDLE_TIMEOUT` 常量字节相等（60s 家族同值）

场景: 读超时后备恒严大于空闲窗（critical）
  标签: critical
  测试:
    过滤: test_stream_read_timeout_backstop_exceeds_idle_window
    层级: 单元
  当 守卫扫描三适配器非测试源码的 reqwest 构造
  那么 `read_timeout` 派生式为 request_timeout 加 `stream_idle_timeout`（任一适配器
    回退裸 request_timeout 即失败）

场景: 084 家族守卫零回归
  测试:
    过滤: test_idle_timeout_family_guard
    层级: 单元
  假设 084 建立的 `with_idle_timeout` 家族结构守卫
  当 守卫扫描三适配器 stream_chat 尾部
  那么 包裹原样在位（窗值变更不改包裹结构）

<!-- 来源: shadow-216-stream-idle-retry-and-window-raise -->
### Rule: stream-retry-loop — 流中段 idle 有界重试

场景: idle 杀流后同请求重发成功（critical）
  标签: critical
  测试:
    过滤: test_stream_idle_retry_then_succeeds
    层级: 单元
  假设 第一次派发的流产出部分文本后以 `STREAM_IDLE_MESSAGE` idle 错误终止
  当 `drive_turn` phase 错误环消费到该错误且预算在
  那么 经 `ExponentialBackoff` 退避后恰发 2 次请求且事件面恰一条
    `StreamRetried` attempt 1
  并且 `StreamRetried` 面先于重发派发的任何事件（先事件后睡）
  并且 无终态 Error 事件且持久化的助手回复为重生文本

场景: 预算耗尽保持 timeout 分类（critical）
  标签: critical
  测试:
    过滤: test_stream_idle_retry_budget_exhaustion_fails_as_timeout
    层级: 单元
  假设 `STREAM_RETRY_BUDGET` 预算 3 加末次共 4 次派发均以
    `STREAM_IDLE_MESSAGE` idle 错误终止
  当 重试梯走完
  那么 恰发 4 次请求且 `StreamRetried` 面恰 3 条（attempt 1..3）
  并且 终态 Error 事件 kind 为 timeout 且 `TurnCompleted` failure 同类

<!-- 来源: REQ-SHADOW-044-CORE -->
场景: 跨轮派发预算重臂（critical）
  标签: critical
  测试:
    过滤: test_stream_retry_budget_rearms_each_dispatch_round
    层级: 单元
  假设 第 1 轮派发两次中段停顿后以工具调用完成
  当 第 2 轮派发再次两次中段停顿
  那么 两轮各自从 attempt 1 重新计梯（`StreamRetried` 面恰 4 条且
    attempt 依次 1..2..1..2）且共 6 次派发后回合成功
  并且 预算作用域为每次派发轮：回合内前一轮的消耗不影响后一轮

场景: 流中传输错误重发成功（critical）
  标签: critical
  测试:
    过滤: test_network_stream_error_retries_then_succeeds
    层级: 单元
  假设 第一次派发的流以流中传输错误（连接重置族）终止
  当 `drive_turn` phase 错误环判定该错误属瞬态传输族且预算在
  那么 恰发 2 次请求且事件面恰一条 `StreamRetried` attempt 1
  并且 重发后回合成功

场景: in-band 拒绝非瞬态不重发
  测试:
    过滤: test_in_band_upstream_error_skips_stream_retry
    层级: 单元
  假设 派发流以 in-band 200 错误体（上游拒绝请求）终止
  当 回合驱动消费到该错误
  那么 恰发 1 次请求且零 `StreamRetried` 面（重发只会重复拒绝）

场景: Retry-After 秒数指令单源解析
  测试:
    过滤: test_parse_retry_after_seconds_directive
    层级: 单元
  假设 服务器 `Retry-After` 指令的秒数形式、HTTP-date 形式与病态值
  当 `parse_retry_after` 解析
  那么 秒数形式产出等待时长、病态值 120s 封顶、date 与缺失形式回落退避梯

场景: 既有 idle 分类零回归
  测试:
    过滤: test_stream_idle_timeout_kind_is_timeout
    层级: 单元
  假设 永不产出的挂起流（contract 044 基线）
  当 流相位预算耗尽后回合失败
  那么 终态错误事件 kind 仍为 timeout

<!-- 来源: shadow-216-stream-idle-retry-and-window-raise -->
### Rule: stream-retried-wire-face — stream_retried 词汇 wire v21 登记

场景: v21 双登记与未来版本拒绝（critical）
  标签: critical
  测试:
    过滤: test_session_version6_registration_and_roundtrip
    层级: 集成
  假设 迁移注册表与 shipped changelog 双登记面且 `CURRENT_SESSION_VERSION` 为 21
  当 v21 步存在性检查与 `StreamRetried`（`stream_retried`）serde roundtrip 执行
  那么 两登记表均含 v21 步且词汇 roundtrip 保真且 v22 头被 UnknownVersion 拒绝

场景: 旧版头 ride 到当前版
  测试:
    过滤: test_session_version_three_registered_and_v2_loads
    层级: 集成
  假设 v2 头经恒等步链迁移
  当 `migrate_header` 执行
  那么 applied 恰为 3..21 且 header version 落 21 且内容保留

场景: v13 链零回归
  测试:
    过滤: test_session_version_v13
    层级: 集成
  假设 v12 头迁移基线
  当 迁移执行
  那么 applied 恰为 13..21（v21 恒等步入链）

场景: v7 文件事件逐字保留
  测试:
    过滤: test_v7_session_migrates_to_v8_untouched
    层级: 集成
  假设 v7 会话文件基线
  当 整文件迁移
  那么 header ride 到 21 且事件行逐字节保留

场景: 重试面不触发 hook
  测试:
    过滤: test_hook_face_tool_covers_five_faces_structural
    层级: 单元
  假设 163 派发表穷尽覆盖全部 `EventKind` 变体
  当 `StreamRetried` 变体加入词汇
  那么 映射为 None（无 hook 面）且映射单测原样通过

<!-- 来源: shadow-216-stream-idle-retry-and-window-raise -->
### Rule: tui-retry-notice-face — 重连提示隔断半截流

场景: 重连提示隔断半截文本与重生流（critical）
  标签: critical
  测试:
    过滤: test_stream_retried_notice_separates_regenerated_stream
    层级: 单元
  假设 时间线已有部分文本
  当 `stream_retried` 事件折叠、随后新文本 delta 到达
  那么 提示行渲染于部分文本与重生文本之间（重生文本开新块不并入旧块）

<!-- 来源: shadow-216-stream-idle-retry-and-window-raise -->
### Rule: retry-boundary-projection — 重试边界废弃片段不进任何投影面

场景: 协议边界扫描废弃同回合片段（critical）
  标签: critical
  测试:
    过滤: test_abandoned_stream_indices_retry_supersedes_same_turn_run
    层级: 单元
  假设 事件切片含更早回合的完整文本与同回合部分文本加 `StreamRetried` 加重生文本
  当 `abandoned_stream_indices` 扫描
  那么 仅同回合 `StreamRetried` 前导片段废弃且更早回合文本与重生片段保留

场景: 相位边界锚定保留（critical）
  标签: critical
  测试:
    过滤: test_abandoned_stream_indices_phase_boundary_anchors_retention
    层级: 单元
  假设 同回合已完成相位的文本后随工具消息再加失败相位片段加 `StreamRetried`
  当 `abandoned_stream_indices` 扫描
  那么 仅失败相位片段废弃（已完成相位文本被工具消息锚定为保留）

场景: 跨 turn 重试不废弃异 turn 开放游程（critical）
  标签: critical
  测试:
    过滤: test_abandoned_stream_indices_cross_turn_retry_keeps_foreign_run
    层级: 单元
  假设 父回合片段游程后随子代理回合片段再加父回合 `StreamRetried`（live 交错）
  当 `abandoned_stream_indices` 扫描
  那么 零废弃且两段文本均保留（异 turn 游程锚定保留，不丢活文本不留废弃半截）

场景: 整块形式同判与连续重试链
  测试:
    过滤: test_abandoned_stream_indices_whole_block_forms_and_chain
    层级: 单元
  假设 整块 `AssistantText` 与 `ReasoningDelta` 混合切片带连续 `StreamRetried`
  当 `abandoned_stream_indices` 扫描
  那么 整块与 delta 同判且无开放游程的重试零废弃且连续重试逐段废弃

场景: 保留投影排除废弃片段
  测试:
    过滤: test_retained_streamed_text_joins_without_abandoned_fragments
    层级: 单元
  假设 重试切片与无重试切片各一
  当 `retained_streamed_text` 折叠
  那么 重试切片仅产重生文本且无重试切片全量折叠（216 前语义不变）

场景: 重建面跳过废弃片段（critical）
  标签: critical
  测试:
    过滤: test_reconstruct_retry_boundary_drops_abandoned_partials
    层级: 单元
  假设 会话事件含已完成相位文本与重试废弃片段加重生文本
  当 `reconstruct_messages` 重建且 `assistant_text` 折叠
  那么 重建助手消息恰为已完成相位文本加重生文本且 run 输出面同判（废弃片段不进前缀）

场景: 子代理报告排除废弃片段（critical）
  标签: critical
  测试:
    过滤: test_report_excludes_retry_abandoned_partial
    层级: 单元
  假设 子代理首派发流产出部分文本后 idle 死亡
  当 回合层重发治愈且收割投影执行
  那么 父可见报告恰为重生文本（废弃片段不入报告且报告预算不为幻影字节计费）

<!-- 来源: shadow-217-skill-allowed-tools-enforcement -->
### Rule: activation — 激活边界

场景: 读 SKILL.md 触发激活
  测试:
    过滤: test_skill_activation_on_read
    层级: 单元
  假设 模型 read 已发现 skill 的 SKILL.md 路径
  当 路径规范化匹配
  那么 该 skill 进入激活态并发出激活事件

场景: 斜杠显式激活（2026-09-21 复核补）
  测试:
    过滤: test_skill_activation_on_slash_submit
    层级: 单元
  假设 用户提交 `/skill-name`
  当 显式提交解析到已发现 skill
  那么 置激活态——`disable-model-invocation` skill 仅此路径可达

场景: 模型不可激活被门控 skill（2026-09-21 复核补；234 改名）
  测试:
    过滤: test_model_locked_skill_not_recorded_by_read
    层级: 单元
  假设 skill 声明 `disable-model-invocation: true`
  当 模型 read 其 SKILL.md
  那么 不记录激活（仅斜杠路径可记录；234 起为观测记录，无准入门）

场景: 未受信项目无激活证据（2026-09-21 复核补）
  测试:
    过滤: test_untrusted_project_no_skill_activation
    层级: 单元
  假设 未受信项目树存在 SKILL.md
  当 模型 read 该路径
  那么 不进入激活态（项目树不产生激活证据，017 信任语义族）

场景: resume 不重放激活记录（2026-09-21 复核补；234 改名）
  测试:
    过滤: test_resume_starts_with_no_activation
    层级: 集成
  假设 会话一记录了激活
  当 会话重建（resume）
  那么 激活集合为空，且不发射激活事件，重新读取后才复激活

<!-- 来源: shadow-217-skill-allowed-tools-enforcement，已由 shadow-234 退役 -->
### Rule: enforcement-retired — 白名单收窄已退役（2026-10-22 由 234 废止）

`allowed-tools` 执行期白名单（217）已整体撤除。本节保留为**历史指针**：它描述的
「调用被拒」语义**不再存在**，对应测试与实现均随 `skill_tool_denied` 事件变体一起
删除（见 `.agent-spec/archive/specs/shadow-234-retire-skill-allowed-tools-enforcement.spec.md`）。
现行为是：`allowed-tools` 仍解析、仍进入 `skill_activated` 事件与时间线 notice
（运营者可见），但**任何工具准入都不得读取它**。

场景: 声明 allowed-tools 不再拒绝任何工具调用（critical）
  标签: critical
  测试:
    过滤: test_activation_records_never_deny_a_tool_call
    层级: 集成
  假设 一个 skill 只声明 `allowed-tools: [read]` 且已激活
  当 模型调用 `bash` 与 `grep`
  那么 两个调用都执行完成，不产生 `skill_tool_denied` 事件，该 skill 仍被记录为激活

场景: 编排层不再有 skill 准入过滤
  测试:
    过滤: test_no_skill_admission_filter_in_orchestrator
    层级: 单元
  假设 全仓编排器源码
  当 扫描生产代码
  那么 不存在读取 `allowed_tools` 做准入判定的代码路径

场景: 激活与退役事件上 wire（2026-09-21 复核补；234 修订）
  测试:
    过滤: test_skill_activation_events_on_wire
    层级: 单元
  假设 skill 激活发生
  当 事件落会话流
  那么 `skill_activated` 仍按 wire 词汇出现且 TUI 呈现激活态；
    拒绝侧词汇 `skill_tool_denied` 已从 `EventKind` 闭集移除（v33 迁移重写为
    `debug_trace` 并保全 seq/行数）

场景: 子代理不继承激活记录（2026-09-21 复核补；234 修订）
  测试:
    过滤: test_subagent_does_not_inherit_activation
    层级: 单元
  假设 父上下文携带激活记录
  当 `child_context_for` 构建子上下文
  那么 子上下文的 `skill_activations` 为 `None`（子代理工具面由 SubagentSpec
    管辖，018，与激活记录无关）

<!-- 来源: shadow-218-glob-ignore-semantics -->
### Rule: shadow-218-glob-ignore-semantics — 无归组场景收编（M3 全量搬定夺）


<!-- lint-ack: bdd-rule-grouping — 单工具行为族采用平铺结构，无 capability 提升计划，Rule 分组暂不引入 -->

场景: gitignored 目录不进结果
  测试:
    过滤: test_glob_respects_gitignore
    层级: 单元
  假设 树带 .git 且 .gitignore 排除 build 目录
  当 以 `**/needle.txt` 搜索
  那么 build 目录内的命中不出现且 src 目录内的命中出现

场景: hidden 目录不进结果
  测试:
    过滤: test_glob_skips_hidden
    层级: 单元
  假设 树含 .shadow 与 .hidden 两个隐藏目录且各含 needle.txt
  当 以 `**/needle.txt` 搜索
  那么 两个隐藏目录内的命中均不出现

场景: 仓库外 hidden 剪枝仍生效
  测试:
    过滤: test_glob_hidden_pruned_without_git
    层级: 单元
  假设 树不含 .git 目录
  当 以 `**/needle.txt` 搜索
  那么 .hidden 目录内的命中不出现

场景: 星号不跨分隔符
  测试:
    过滤: test_glob_star_not_crossing_separator
    层级: 单元
  假设 树含 src/a.rs 与 src/sub/b.rs
  当 以 `src/*.rs` 搜索且 `literal_separator` 生效
  那么 仅 a.rs 命中且 `src/**/*.rs` 时两者均命中

场景: 字面点名直查含被忽略路径
  测试:
    过滤: test_glob_literal_path_passthrough
    层级: 单元
  假设 build 目录被 .gitignore 排除
  当 以被排除文件的无通配符路径字面点名
  那么 该路径原样返回

场景: 字面路径不存在空成功
  测试:
    过滤: test_glob_literal_missing_empty_ok
    层级: 单元
  当 以不存在的无通配符路径调用
  那么 输出为空且为成功态

场景: 绝对模式输出绝对脸
  测试:
    过滤: test_glob_absolute_pattern_output
    层级: 单元
  当 以绝对 pattern 搜索
  那么 结果行全部为绝对路径

场景: 相对模式输出相对脸
  测试:
    过滤: test_glob_relative_pattern_output
    层级: 单元
  当 以相对 pattern 搜索
  那么 结果行保持相对形态且与 pattern 同根

场景: 通配符首分量根回 cwd
  测试:
    过滤: test_glob_leading_meta_root_cwd
    层级: 单元
  当 pattern 首分量即含通配符
  那么 遍历根为 cwd 且命中正常

场景: 目录命中保持
  测试:
    过滤: test_glob_matches_directory
    层级: 单元
  当 pattern 指向目录名的通配形态
  那么 目录本身出现在结果中

场景: cancel 旗中止遍历
  测试:
    过滤: test_glob_cancel_flag_aborts
    层级: 单元
  假设 遍历开始前 `cancel` 旗已置位
  当 以 `**/needle.txt` 搜索
  那么 遍历立即中止且不产出命中

场景: 非法模式参数错
  测试:
    过滤: test_glob_invalid_pattern_error
    层级: 单元
  当 以未闭合字符类的非法 pattern 调用
  那么 `globset` 解析失败且返回参数错误

场景: pattern 缺失参数错
  测试:
    过滤: test_glob_pattern_missing_error
    层级: 单元
  当 调用缺 pattern 参数
  那么 返回参数错误

场景: 沙箱外 pattern 被拒
  测试:
    过滤: test_glob_outside_workspace_rejected
    层级: 单元
  假设 沙箱开启
  当 pattern 指向工作区之外
  那么 `checked_path` 判定拒绝且不发生遍历

场景: 通配模式缺失字面根空成功
  测试:
    过滤: test_glob_missing_literal_root_wildcard_empty_ok
    层级: 单元
  当 以字面前缀不存在的通配模式调用
  那么 输出为空且为成功态而非硬错

场景: 输出按字典序
  测试:
    过滤: test_glob_output_sorted
    层级: 单元
  当 多个命中以目录序产出
  那么 结果行按 `字典序` 排列

场景: 遍历深度封顶
  测试:
    过滤: test_glob_max_depth_from_sub
    层级: 单元
  当 子模式不含 `**` 时取其分量数且含 `**` 时不封顶
  那么 walker `深度` 上限随之确定

场景: 符号链接 cwd 相对脸
  测试:
    过滤: test_glob_relative_face_through_symlinked_cwd
    层级: 单元
  假设 cwd 经符号链接到达
  当 以相对 pattern 搜索
  那么 结果行保持相对形态

<!-- 来源: shadow-219-tool-start-observability-queued-state -->
### Rule: shadow-219-tool-start-observability-queued-state — 无归组场景收编（M3 全量搬定夺）


<!-- lint-ack: bdd-rule-grouping — 16 场景平铺为发射/计时/TUI/迁移四族直读结构，无 capability 提升计划 -->
<!-- lint-ack: output-mode-coverage — file-output 模式由 v22 双登记与往返无损 场景承载（会话 JSONL 文件写入后重读），无其他文件输出面 -->

场景: started 恒先于同调用结果落盘（critical）
  测试:
    过滤: test_tool_call_started_precedes_result
    层级: 单元
  当 双调用批次含 barrier 调用
  那么 每个调用的 `tool_call_started` 事件序先于其 `tool_result`

场景: 并行段起跑发射
  测试:
    过滤: test_parallel_segment_calls_emit_started
    层级: 单元
  当 并行段内多个并发安全调用执行
  那么 每个真正起跑的调用恰获一条 `tool_call_started`

场景: barrier 调用起跑发射
  测试:
    过滤: test_barrier_call_emits_started
    层级: 单元
  当 非并发安全调用单独执行
  那么 起跑前恰获一条 `tool_call_started`

场景: hook 拒绝调用零 started
  测试:
    过滤: test_hook_denied_call_never_started
    层级: 单元
  假设 pre_tool_use hook 拒绝某调用
  当 被拒批次的执行与回填完成
  那么 该调用零 `tool_call_started` 且结果无 duration_ms

场景: unknown tool 零 started
  测试:
    过滤: test_unknown_tool_never_started
    层级: 单元
  当 批次含未注册工具名
  那么 该调用零 `tool_call_started`

场景: duration 计时与缺席面
  测试:
    过滤: test_tool_result_duration_present_and_absent
    层级: 单元
  当 正常调用完成且另一调用被 hook 拒绝
  那么 前者 `duration_ms` 大于零且后者事件无该字段

场景: v22 双登记与往返无损（critical）
  测试:
    过滤: test_session_version22_registration_and_roundtrip
    层级: 集成
  当 v22 会话写入后重读
  那么 迁移表登记 22 且往返无损

场景: 旧版文件照读
  测试:
    过滤: test_v21_file_loads_under_v22
    层级: 集成
  当 v21 会话文件在 v22 读取器下加载
  那么 全部事件逐字保留

场景: started 不触发 hook
  测试:
    过滤: test_tool_call_started_no_hook_face
    层级: 单元
  当 `tool_call_started` 事件经过派发表
  那么 不产生任何 hook 面

场景: started wire 形状
  测试:
    过滤: test_tool_call_started_wire_shape
    层级: 单元
  当 `tool_call_started` 序列化
  那么 内标签为 tool_call_started 且含 call_id 与 tool_name

场景: queued 转 running
  测试:
    过滤: test_tui_started_fold_flips_card_to_running
    层级: 单元
  假设 卡片已由 `tool_call` 折叠为 queued
  当 started 折叠到达
  那么 卡片转 running 且闪烁生效

场景: queued 静态 running 闪烁（critical）
  测试:
    过滤: test_tui_queued_card_static_marker_while_running
    层级: 单元
  假设 回合活动中一卡 queued 一卡 running
  当 绘制该活动回合的工具卡头行
  那么 queued 卡头行恒静态 `◌` 且 running 卡头行闪烁

场景: 耗时呈现秒与毫秒
  测试:
    过滤: test_tui_duration_render_seconds_and_millis
    层级: 单元
  当 结果卡分别带 1500 与 870 的 duration_ms
  那么 头行耗时段分别显示 1.5s 与 870ms

场景: 无耗时字段不显示
  测试:
    过滤: test_tui_absent_duration_not_rendered
    层级: 单元
  当 结果卡无 duration_ms
  那么 头行不含耗时段

场景: 回合终态 queued 卡归档
  测试:
    过滤: test_tui_turn_end_archives_queued_cards
    层级: 单元
  当 回合结束归档触发
  那么 queued 卡退静态且不再随任何时钟闪动

场景: resume 旧会话 queued 卡归档
  测试:
    过滤: test_tui_resume_archives_queued_cards
    层级: 单元
  当 重放无 started 事件的旧会话
  那么 queued 卡经归档后不闪

场景: grace 完成臂 started 保留
  测试:
    过滤: test_cancel_grace_completion_keeps_started_records
    层级: 单元
  当 中断宽限窗内批次完成
  那么 已执行调用恰有一条 `tool_call_started` 且先于其 `tool_result`

<!-- 来源: shadow-224-tui-queued-steering-injection -->
### Rule: shadow-224-tui-queued-steering-injection — 无归组场景收编（M3 全量搬定夺）


场景: 回合中工具边界注入当前回合（critical）
  标签: critical
  测试:
    过滤: test_queued_prompt_injects_at_tool_boundary
    层级: 单元
  假设 回合首请求返回工具调用、第二请求组装前队列已有排队行 "steer now"
  当 第二请求组装
  那么 第二请求的消息序列含 "steer now" 的 user 消息且位于工具结果之后
  并且 队列归零

场景: 注入以 UserPrompt 事件恰好入流一次
  测试:
    过滤: test_queued_prompt_drains_once_as_user_prompt
    层级: 单元
  假设 队列有一行且回合经历一次工具边界
  当 回合完成
  那么 事件流恰含一条该行的 UserPrompt 事件且 turn_id 为当前回合
  并且 后续请求组装不再重复注入

场景: 首请求不含注入
  测试:
    过滤: test_queued_prompt_skips_first_request
    层级: 单元
  假设 回合启动时队列已有排队行
  当 回合首请求组装
  那么 首请求的消息序列不含该排队行

场景: 注入为纯尾部追加
  测试:
    过滤: test_queued_prompt_injection_appends_tail_only
    层级: 单元
  假设 注入前消息序列为已知长度
  当 注入一行
  那么 消息序列仅在尾部新增恰一条 user 消息且既有消息逐字节不变

场景: 命令行截断注入
  测试:
    过滤: test_drain_while_stops_at_command_line
    层级: 单元
  假设 队列依次为 "fix it"、"/status"、"more"
  当 注入源排水
  那么 仅 "fix it" 被取出且 "/status"、"more" 留在队列保持 FIFO

场景: 斜杠命令行不注入留待回合尾路由
  测试:
    过滤: test_queued_command_not_injected_mid_turn
    层级: 集成
  假设 回合首请求返回工具调用且队列已有 "/status"
  当 第二请求组装
  那么 第二请求不含 "/status" 且该行留待回合尾按命令路由

场景: 空队列注入为空操作
  测试:
    过滤: test_queued_prompt_source_empty_queue_noop
    层级: 单元
  假设 队列为空
  当 注入源被排水
  那么 返回空且消息序列不变且零事件

场景: 子代理上下文无注入源
  测试:
    过滤: test_queued_prompt_source_absent_in_subagent_contexts
    层级: 单元
  假设 主上下文已安装注入源
  当 子代理上下文构建
  那么 子代理上下文的注入源为空

场景: 队列区分操作者行与 harness 体（2026-10-22 用户报告修复）
  测试:
    过滤: test_harness_bodies_never_preview_or_restore
    层级: 单元
  假设 队列混有 harness 体（阻塞 rewake 通告 / delegation 完成体）与操作者行
  当 读预览、中断回填、并排水全队
  那么 预览只计只显示操作者行、回填只取操作者行，harness 体留在队内按到达序
  并且 排水结果逐条携带来源标记（User / Harness）

场景: 注入源装自模型队列（结构守卫）
  测试:
    过滤: test_queued_prompt_source_wired_from_model_queue
    层级: 单元
  假设 interactive 的回合驱动源码
  当 结构扫描
  那么 注入源闭包从 Model 的共享队列句柄排水而非自建容器

场景: 注入行按消费点入史
  测试:
    过滤: test_injected_prompt_recorded_in_history
    层级: 集成
  假设 回合中排队行 "steer now" 在工具边界被注入
  当 注入完成
  那么 history.jsonl 恰含一条 "steer now" 记录且不随回合尾排水重复

场景: 注入行上时间线且队列预览归零
  测试:
    过滤: test_injected_prompt_renders_and_queue_empties
    层级: 集成
  假设 回合中排队行已在工具边界注入
  当 渲染回合中的帧
  那么 注入行以用户消息块出现在时间线且排队预览行消失

场景: 中断不追回已注入行且回填剩余队列
  测试:
    过滤: test_interrupt_after_injection_preserves_injected_and_restores_rest
    层级: 集成
  假设 队列 "/status" 与 "steer now" 中仅 "steer now" 已被注入
  当 按 Esc 中断回合
  那么 输入栏回填 "/status" 且会话中 "steer now" 的 user 消息留存

场景: 无工具边界回合尾排水不变（223 回归）
  测试:
    过滤: test_queued_prompt_autosubmits_after_turn
    层级: 集成
  假设 运行中已入队一行且回合无工具相位
  当 运行回合完成
  那么 该行作为下一回合发出（223 语义）

场景: 多行无工具边界回合 FIFO 逐条开回合（223 回归）
  测试:
    过滤: test_multiple_queued_prompts_drain_fifo
    层级: 集成
  假设 运行中依次入队两行且回合无工具相位
  当 回合完成且两行相继排水
  那么 先后开启两个回合

场景: 回合失败剩余队列回填不注入
  测试:
    过滤: test_turn_failure_restores_queue_without_injection
    层级: 集成
  假设 回合首请求即失败（provider 错误）且队列已有排队行
  当 失败回合收尾
  那么 排队行不被注入且回填输入栏（223 失败面语义）

<!-- 来源: shadow-225-read-before-write-freshness -->
### Rule: shadow-225-read-before-write-freshness — 无归组场景收编（M3 全量搬定夺）


场景: 未读已存在文件的 edit 被拒（critical）
  标签: critical
  测试:
    过滤: test_edit_requires_prior_read
    层级: 单元
  假设 装配了台账的 ToolContext 且目标文件已存在但从未被 read
  当 edit 工具对该文件执行替换
  那么 工具返回错误且错误文本含 File has not been read yet
  并且 文件内容未被修改

场景: 读后编辑放行
  测试:
    过滤: test_edit_after_read_succeeds
    层级: 单元
  假设 装配了台账的 ToolContext 且 read 已记录目标文件
  当 edit 工具对该文件执行唯一匹配替换
  那么 工具成功且盘面内容变为替换后文本

场景: 外部修改后编辑被拒
  测试:
    过滤: test_edit_rejects_externally_modified
    层级: 单元
  假设 read 已记录目标文件
  当 外部写方改写该文件内容后 edit 执行替换
  那么 工具返回错误且错误文本含 File has been modified since read
  并且 文件内容保持外部写方的内容（未被覆盖）

场景: mtime 推进但内容未变时放行
  测试:
    过滤: test_unchanged_content_passes_stale_mtime
    层级: 单元
  假设 read 已记录目标文件
  当 盘面 mtime 被推进到晚于条目且内容与条目 hash 相等时 edit 执行替换
  那么 工具成功

场景: 连续编辑不需重读
  测试:
    过滤: test_consecutive_edits_without_reread
    层级: 单元
  假设 read 已记录目标文件
  当 edit 成功后立即再次 edit 同一文件
  那么 第二次编辑成功（写后自更新使台账与盘面一致）

场景: 覆盖已存在文件的 write 被拒（critical）
  标签: critical
  测试:
    过滤: test_write_requires_prior_read
    层级: 单元
    替身: 真实临时目录
  假设 装配了台账的 ToolContext 且目标文件已存在但从未被 read
  当 write 工具对该路径写入新内容
  那么 工具返回错误且错误文本含 File has not been read yet
  并且 原文件内容未被修改

场景: 新建文件的 write 无需先读
  测试:
    过滤: test_write_create_file_without_read
    层级: 单元
    替身: 真实临时目录
  假设 装配了台账的 ToolContext 且目标路径不存在
  当 write 工具对该路径写入内容
  那么 工具成功且文件落地

场景: 已存在文件的 apply_patch 被拒
  测试:
    过滤: test_apply_patch_requires_prior_read
    层级: 单元
  假设 装配了台账的 ToolContext 且目标文件已存在但从未被 read
  当 apply_patch 工具对该文件应用补丁
  那么 工具返回错误且错误文本含 File has not been read yet

场景: read 记录台账且超帽文件退化为 hash 条目
  测试:
    过滤: test_read_records_state_and_caps_content
    层级: 单元
  假设 装配了台账的 ToolContext
  当 read 分别读取常规文件与超过 256KB 的文件
  那么 常规条目含全文与读取窗，超帽条目无全文而 hash 非空
  并且 对超帽条目执行 write 被拒（执法门对退化条目同样生效）

场景: 同窗口重读返回未变短桩
  测试:
    过滤: test_read_dedup_returns_unchanged_stub
    层级: 单元
  假设 read 已记录目标文件（读取窗确定）
  当 以相同 offset/limit 再次 read 且盘面 mtime 未变
  那么 工具返回含 File unchanged since last read 的短桩且不重发全文

场景: 不同窗口重读完整重发
  测试:
    过滤: test_read_different_window_full_reread
    层级: 单元
  假设 read 已以 offset 1 读取目标文件
  当 以 offset 3 再次 read
  那么 工具返回完整窗口内容（去重不命中）

场景: 写后条目不参与去重
  测试:
    过滤: test_write_source_entry_skips_dedup
    层级: 单元
  假设 write 已更新目标文件台账条目
  当 以相同读取窗 read
  那么 工具返回完整内容（写后条目不去重，防指回编辑前内容）

场景: 外部修改触发回合头变更提醒
  测试:
    过滤: test_changed_file_injects_reminder
    层级: 单元
  假设 read 已记录目标文件且 FileChangeNotice 注入面装配于主循环
  当 外部写方改写该文件后发起下一回合
  那么 事件流出现 FileChangeNotice 注入且文本含 was modified, either by the user or by a linter
  并且 注入文本含变更片段（行号标注）
  并且 注入事件经无 hook 发射面（user_prompt_submit 钩子对该注入零执行）

场景: touched-not-modified 不注入
  测试:
    过滤: test_touched_not_modified_no_reminder
    层级: 单元
  假设 read 已记录目标文件
  当 盘面 mtime 推进但内容与条目 hash 相等后发起回合
  那么 事件流零 FileChangeNotice 注入
  并且 条目 mtime 被刷新（下回合不再扫描）

场景: 变更提醒 drain-once
  测试:
    过滤: test_changed_file_reminder_drains_once
    层级: 单元
  假设 外部修改已触发一次 FileChangeNotice 注入
  当 下一回合再次进入循环头
  那么 零二次注入（noticed 抑制标记记录已通知的盘面 hash）

场景: 通知后重读返回新内容
  测试:
    过滤: test_reread_after_notice_returns_new_content
    层级: 单元
  假设 外部修改已触发一次 FileChangeNotice 注入（条目保持陈旧）
  当 模型全量 read 该文件
  那么 工具返回新内容（dedup 因 mtime 不等不命中，read it again 指示不落空）

场景: 通知后写门拒绝直至重读
  测试:
    过滤: test_notice_keeps_write_gate_refusing_until_reread
    层级: 单元
  假设 外部修改已触发一次 FileChangeNotice 注入（条目保持陈旧）
  当 模型未重读直接 write 该文件
  那么 工具被拒（fork 隔离承诺在活环路兑现：宁可多读不可盲写）
  并且 模型重读后 write 放行

场景: 编辑后条目的外部改动同样提醒
  测试:
    过滤: test_edited_file_change_also_notices
    层级: 单元
  假设 edit 已刷新目标文件台账条目（source=Write）
  当 外部写方改写该文件后发起下一回合
  那么 事件流出现 FileChangeNotice 注入（编辑后条目不退出变更扫描，CC 同形）
  并且 注入后条目 source 仍为 Write 且保持陈旧（写门拒绝直至重读）

场景: 被删除文件从台账驱逐
  测试:
    过滤: test_deleted_file_evicted_from_ledger
    层级: 单元
  假设 read 已记录目标文件
  当 外部删除该文件后发起回合
  那么 零注入且台账条目被移除
  并且 重建同名文件后 write 被拒（驱逐后无条目，回到未读门）

场景: 子代理快照隔离
  测试:
    过滤: test_subagent_snapshot_isolation
    层级: 单元
  假设 父上下文已 read 目标文件且子上下文由 child_context_for 构造
  当 子代理编辑该文件成功后父代理编辑同一文件
  那么 父的编辑被 mtime 门拒绝（父台账未感知子编辑，强制重读）

场景: 未装配台账的上下文保持旁路
  测试:
    过滤: test_unwired_context_bypasses_enforcement
    层级: 单元
  假设 ToolContext 未装配台账（None，显式构造面）
  当 对从未 read 的已存在文件执行 write
  那么 工具成功（旁路面字节级保持 225 前行为，零成本）

场景: 生产装配面结构守卫
  测试:
    过滤: test_read_state_wired_at_production_assembly
    层级: 单元
  假设 仓库生产装配源码
  当 结构守卫扫描 interactive / run / serve / rpc / sdk harness 五面
  那么 五面均含 with_read_state 装配调用

场景: 工具描述必读指令守卫
  测试:
    过滤: test_tool_descriptions_carry_preread_instruction
    层级: 单元
  假设 工具注册表的 edit 与 write 定义
  当 断言描述文本
  那么 edit 描述含 conversation before editing
  并且 write 描述含 you MUST use the read tool first

场景: bash 改动文件后编辑被拒重读后放行
  测试:
    过滤: test_bash_modified_file_requires_reread
    层级: 单元
  假设 read 已记录目标文件
  当 bash 工具改写该文件（bash 不入台账）后 edit 执行替换
  那么 编辑被拒（mtime 门兜底 bash 面）
  并且 read 重读后编辑放行

场景: fork 清空台账
  测试:
    过滤: test_fork_clears_ledger_structural
    层级: 守卫
  假设 台账已记录条目
  当 /clear /compact /partial-compact /resume（Confirm 与 Fork 两臂）/rewind 任一
    fork 处置点执行
  那么 台账为空（新语境全部要求重读）

场景: core 压缩清空台账
  测试:
    过滤: test_compaction_clears_read_state
    层级: 单元
  假设 台账已记录条目且 core 自动压缩或 rpc/SDK 手动压缩触发
  当 压缩回合完成
  那么 台账为空（压缩逐出 read 结果后台账不再承认旧观察）

场景: mtime 相等但内容不同被拒（2026-10-24 整改）
  测试:
    过滤: test_equal_mtime_with_changed_content_is_refused
    层级: 单元
    替身: 真实临时目录
  假设 read 已记录目标文件
  当 盘面在同一 mtime tick 内被原地改写（formatter / `sed -i` / 原地重写编辑器）
  那么 write 被拒——mtime 不是内容身份的代理，"mtime 相等 ⇒ 未变更"是洞，
    门必须确证磁盘字节就是模型观察到的那些

场景: 被跟踪路径消失被拒而非当创建面（2026-10-24 整改）
  测试:
    过滤: test_tracked_path_that_vanished_is_refused
    层级: 单元
    替身: 真实临时目录
  假设 台账已跟踪某路径
  当 该路径在磁盘上消失（原子保存的 write-temp→rename 窗口、`git checkout`、
    格式化器保存）
  那么 write 被拒并携带 `VANISHED_MESSAGE`——放行会覆盖模型从未见过的内容

场景: 观测窗口只比对自身窗口
  测试:
    过滤: test_windowed_observation_compares_its_own_window
    层级: 单元
  假设 read 只取了文件的一个行窗口
  当 写门确证内容
  那么 只比对那条窗口，不把窗口外内容当作已观察

场景: 窗口观测捕获上方插入导致的位移
  测试:
    过滤: test_windowed_observation_catches_lines_shifted_above
    层级: 单元
  假设 读窗口上方被插入了新行，窗口内文本因此位移
  当 写门确证内容
  那么 位移被识别为变更并拒绝

场景: mtime 严格回退被拒
  测试:
    过滤: test_rollback_mtime_refused_when_content_differs
    层级: 单元
    替身: 真实临时目录
  假设 read 已记录目标文件
  当 盘面被替换为内容不同且 mtime 早于条目的文件（保时间戳恢复面）后 write
  那么 工具被拒（时间回退不进快路径，hash 对比臂兜底）
  并且 内容相同的时间回退放行（假阳性消解臂同形）

场景: 非文本读入账解锁写门
  测试:
    过滤: test_binary_file_read_stub_then_writable
    层级: 单元
  假设 目标文件为非 UTF-8 二进制内容
  当 read 该文件后 write 覆盖
  那么 read 返回字节数事实 stub（不重发字节）且条目 hash-only 入账
  并且 write 放行（NOT_READ 死循环消除）

场景: 图片读入账后写放行
  测试:
    过滤: test_image_read_then_write_passes
    层级: 单元
    替身: 真实临时目录
  假设 目标文件为合法图片且模型接受图片输入
  当 read 该图片后 write 覆盖同一路径
  那么 read 成功且条目 hash-only 入账，write 放行（图片分支早退不入账的死循环消除）

场景: 子代理面孔变更通知持久化
  测试:
    过滤: test_file_change_notice_persists_for_subagent_origin
    层级: 单元
  假设 FileChangeNotice 事件携带子代理 origin
  当 persists_mid_turn 判定该事件
  那么 事件持久化（会话 JSONL 与审计导出可追溯，CacheBreakAlert 同形）

场景: diff 截断字符边界安全
  测试:
    过滤: test_diff_snippet_truncates_on_char_boundary
    层级: 单元
  假设 多字节 UTF-8 内容的长 diff 超过字节帽
  当 diff_snippet 渲染截断
  那么 不 panic 且截断点落在字符边界（截断尾注行数只数内容行）

场景: write 落盘失败错误单前缀
  测试:
    过滤: test_write_io_error_single_prefix
    层级: 单元
    替身: 真实临时目录
  假设 write 目标为不可落盘路径（如目录）
  当 tracked_write 返回 io 错误
  那么 工具错误文本恰含一次路径前缀（display: io 错误，无双写）

场景: 词法拼写变体同条目
  测试:
    过滤: test_ledger_keys_normalize_lexical_spelling
    层级: 单元
  假设 read 以 src/a.rs 拼写记录条目
  当 edit 以 ./src/a.rs 拼写触碰写门
  那么 门命中同一条目（components 归一，假 NOT_READ 消除）

场景: 通知文案不误称过大
  测试:
    过滤: test_invisible_diff_notice_not_labeled_oversize
    层级: 单元
  假设 全文条目的新旧文本经 lossy 归一渲染相等（真实差异为不可见字节）
  当 scan 注入变更通知
  那么 通知不含 file is too large 且如实说明变更不可见为文本差异

场景: wire 回放与渲染面
  测试:
    过滤: test_file_change_notice_roundtrip
    层级: 单元
  假设 会话 JSONL 含 FileChangeNotice 事件
  当 resume 重建与 TUI 渲染消费该事件
  那么 回放字节一致且渲染为 dim 元信息行（专属词汇，不显示为用户发言）

<!-- 来源: shadow-229-hooks-event-faces-continuation -->
### Rule: event-vocabulary — 词汇表 21 与三分区

场景: 词汇表恰 23 个事件（2026-10-07 评审收口随迁：229/230/232 扩位后选择器与计数归真）
  标签: critical
  测试:
    过滤: test_hook_event_vocabulary_is_twenty_three
    层级: 单元
  假设 `HookEvent` 枚举
  当 取 `all()` 全表并逐一 `as_str`
  那么 恰 23 个变体且含 `post_tool_batch`、`notification`、`task_created`、
    `task_completed`、`file_changed` 等蛇形名

场景: 三分区 21+2+0 零重叠（2026-10-07 随迁）
  测试:
    过滤: test_partition_is_twenty_one_reachable_two_external_zero_unreachable
    层级: 单元
  假设 词汇表 23 事件
  当 取 `reachable_events` 与 `externally_produced_events` 两集
  那么 可达恰 21、外生产恰 [`ConfigChange`, `SessionEnd`]、不可达集为空且三集零重叠

场景: core 面分区与词汇表同源
  测试:
    过滤: test_hook_event_unreachable_set_matches_rejection
    层级: 单元
  假设 core `HookFace` 枚举
  当 对 21 事件做面映射分区断言
  那么 19 个可达事件各有 core 面、2 个外生产事件无 core 面、零事件漏配

<!-- 来源: shadow-229-hooks-event-faces-continuation -->
### Rule: decision-matrix-continuation — stop 面可阻断

场景: stop 与 subagent_stop 获阻断杠杆（critical）
  标签: critical
  测试:
    过滤: test_allowed_decisions_stop_and_subagent_stop_can_block
    层级: 单元
  假设 `allowed_decisions` 表驱动单源
  当 查询 `stop` 与 `subagent_stop`
  那么 两事件 `can_block=true` 且 `can_rewrite=false`

场景: stop 公告 blocked 产出阻断决策（critical）
  标签: critical
  测试:
    过滤: test_stop_blocked_announcement_yields_block_decision
    层级: 单元
  假设 一个 stop hook 输出 `{"decision":"blocked"}` 占满 stdout
  当 stop 事件派发该 hook
  那么 汇总决策为 Block（079 旧语义「按 Ran 记录」随矩阵演进退役）

场景: post_tool_use 获 feedback 杠杆
  测试:
    过滤: test_allowed_decisions_post_tool_use_can_feedback
    层级: 单元
  假设 `allowed_decisions` 表
  当 查询 `post_tool_use` 与其余事件
  那么 `post_tool_use` 的 `can_feedback=true` 且不可 block/rewrite，其余事件
    `can_feedback=false`

场景: post_tool_use 公告 block+reason 解析为 Feedback
  测试:
    过滤: test_post_tool_use_block_reason_becomes_feedback_decision
    层级: 单元
  假设 一个 post_tool_use hook 输出 `{"decision":"block","reason":"check the diff"}`
  当 `post_tool_use` 事件派发该 hook
  那么 汇总决策为 `Feedback("check the diff")`

场景: 无 feedback 杠杆事件的 block 公告仍按 Ran 记录
  测试:
    过滤: test_post_tool_use_without_feedback_lever_records_ran
    层级: 单元
  假设 一个 `post_compact` hook 输出 `{"decision":"blocked"}`
  当 `post_compact` 事件派发该 hook
  那么 汇总决策为 Continue 且公告按 Ran 记录（079 原语义对无杠杆事件保持）

<!-- 来源: shadow-229-hooks-event-faces-continuation -->
### Rule: config-acceptance — 配置侧全量放行

场景: 全部 23 事件可配置（2026-10-07 随迁）
  测试:
    过滤: test_hooks_config_accepts_all_twenty_three_events
    层级: 单元
  假设 shadow-config 装载器
  当 对 23 个事件逐一解析 `[hooks.<event>]` 段
  那么 零分类启动错误（`session_end`/`user_prompt_expansion`/`pre_compact` 拒配退役）

场景: 不可达集派生为空
  测试:
    过滤: test_hooks_unreachable_events_is_empty
    层级: 单元
  假设 `hooks_unreachable_events` 单源派生
  当 全 23 减可达 21 减外生产 2
  那么 返回空集

<!-- 来源: shadow-229-hooks-event-faces-continuation -->
### Rule: continuation-loop — stop continuation 环路

场景: stop 阻断注入 reason 并续跑（critical）
  标签: critical
  测试:
    过滤: test_stop_continuation_injects_reason_and_continues_turn
    层级: 单元
  假设 装好 hooks 的会话，stop hook 恒输出 `{"decision":"blocked","reason":"run the tests"}`
  当 回合到达 stop 锚且帽未耗尽
  那么 回合不完成（无 `TurnCompleted`），reason 经清洗后以
    `HookContextInjected` 落会话，且同回合发起下一次模型请求（请求消息含注入文本）

场景: 连续帽到放行完成并出警告（critical）
  标签: critical
  测试:
    过滤: test_stop_continuation_cap_forces_completion_with_warning
    层级: 单元
  假设 stop hook 恒阻断
  当 同回合内连续阻断达 `STOP_CONTINUATION_CAP`（5）次后再次到达 stop 锚
  那么 第 6 次不再注入、回合照常完成且会话事件流含一次帽警告

场景: 计数每回合归零
  测试:
    过滤: test_stop_continuation_reset_each_turn
    层级: 单元
  假设 上一回合曾达连续阻断帽
  当 新回合的 stop hook 再次阻断
  那么 新回合从零计数、注入照常发生

场景: 上下文恢复耗尽抑制面继续覆盖阻断
  测试:
    过滤: test_stop_continuation_suppressed_on_context_recovery_exhaustion
    层级: 单元
  假设 `suppress_stop_hooks` 已置位（198）
  当 stop hook 恒阻断且回合到达 stop 锚
  那么 不派发、不注入、回合完成（死亡螺旋防护优先于 continuation）

场景: subagent_stop 阻断注入父回合 feedback
  测试:
    过滤: test_subagent_stop_block_injects_parent_feedback
    层级: 单元
  假设 subagent_stop hook 输出 `{"decision":"blocked","reason":"verify the output"}`
  当 子代理终结、父侧 `subagent_stop` 面派发并获阻断
  那么 reason 经清洗后注入父回合（`HookContextInjected`），子代理不复活

<!-- 来源: shadow-229-hooks-event-faces-continuation -->
### Rule: post-tool-feedback — feedback 附加通道

场景: feedback 附加到工具结果（critical）
  标签: critical
  测试:
    过滤: test_post_tool_use_feedback_attaches_to_tool_result
    层级: 单元
  假设 post_tool_use hook 对某工具输出合法 Feedback 公告
  当 该工具调用完成、结果组装时
  那么 模型可见的工具结果尾部含经 033 清洗与 reminder wrap 的 feedback 文本，
    原结果正文不被替换

场景: hooks 未装时工具路径零等待
  测试:
    过滤: test_post_tool_use_zero_cost_without_hooks
    层级: 单元
  假设 未装任何 hook 的会话
  当 工具批执行
  那么 `PostToolUse` awaited 臂零派发（`is_empty` 旁路），工具路径无 hook 开销

<!-- 来源: shadow-229-hooks-event-faces-continuation -->
### Rule: trigger-faces — 七个 core 内 fire 点

场景: pre_compact 在自动与手动压缩入口各 fire
  测试:
    过滤: test_pre_compact_fires_at_auto_and_manual_compaction
    层级: 单元
  假设 装 hook 记录器的会话
  当 分别触发自动压缩与手动 `manual_compaction_round`
  那么 两入口各 fire 恰一次 `pre_compact`（先于压缩体运行，message 含触发因）

场景: post_tool_batch 批尾恰一次
  测试:
    过滤: test_post_tool_batch_fires_once_per_batch_with_tool_names
    层级: 单元
  假设 单回合一个含三个工具调用的并行批
  当 批全部 resolve、下次模型请求前
  那么 `post_tool_batch` fire 恰一次且 message 含三个工具名

场景: 空批不 fire
  测试:
    过滤: test_post_tool_batch_skipped_for_empty_batch
    层级: 单元
  假设 回合无工具调用
  当 回合完成
  那么 `post_tool_batch` 零 fire

场景: notification 在审批等待点 fire
  测试:
    过滤: test_notification_fires_at_approval_request
    层级: 单元
  假设 ask 模式权限门拦下一条命令
  当 审批请求产生并挂起等待批准
  那么 `notification` fire 恰一次且 message 含审批摘要

场景: task_created 在 TaskCreate 成功臂 fire
  测试:
    过滤: test_task_created_fires_on_task_create
    层级: 单元
  假设 内建 `TaskCreate` 工具成功执行
  当 回合处理该 outcome
  那么 `task_created` fire 恰一次且 `tool_name=TaskCreate`；工具失败臂不 fire

场景: task_completed 仅在 completed 状态 fire
  测试:
    过滤: test_task_completed_fires_only_on_completed_status
    层级: 单元
  假设 内建 `TaskUpdate` 分别以 status=completed 与 status=in_progress 成功执行
  当 回合处理两个 outcome
  那么 仅 completed 臂 fire `task_completed` 恰一次，in_progress 臂零 fire

场景: file_changed 按变更文件逐个 fire
  测试:
    过滤: test_file_changed_fires_per_changed_file
    层级: 单元
  假设 台账内两个文件被外部修改
  当 请求头扫描发现变更并发 FileChangeNotice
  那么 `file_changed` fire 恰两次且每次 message 为对应路径

<!-- 来源: shadow-229-hooks-event-faces-continuation -->
### Rule: expansion-face — 展开 prompt 面

场景: 展开提交先 fire expansion 再 fire submit
  测试:
    过滤: test_user_prompt_expansion_fires_before_submit_face
    层级: 单元
  假设 经 `submit_expanded_prompt` 提交一条 MCP prompt 展开文本
  当 回合头 prompt 面运行
  那么 `user_prompt_expansion` 先 fire（message=最终 prompt）、`user_prompt_submit`
    后 fire，各恰一次

场景: 普通提交不 fire expansion
  测试:
    过滤: test_user_prompt_expansion_not_fired_on_plain_submit
    层级: 单元
  假设 经 `submit_prompt` 提交普通文本
  当 回合头 prompt 面运行
  那么 `user_prompt_expansion` 零 fire、`user_prompt_submit` 恰一次

<!-- 来源: shadow-229-hooks-event-faces-continuation -->
### Rule: session-end-external — 宿主生产面

场景: interactive 退出漏斗 fire session_end
  测试:
    过滤: test_session_end_fires_on_interactive_exit
    层级: 集成
  假设 装 hook 记录器的交互会话
  当 退出漏斗执行（`/quit` 路径）
  那么 `session_end` fire 恰一次且 fire 失败不阻塞退出

场景: headless run 干净退出 fire session_end
  测试:
    过滤: test_session_end_fires_on_headless_run_exit
    层级: 集成
  假设 装 hook 记录器的 run 一次性会话
  当 回合完成进程干净退出
  那么 `session_end` fire 恰一次

场景: rpc 模式零会话零 fire
  测试:
    过滤: test_session_end_not_fired_in_rpc_mode
    层级: 集成
  假设 rpc 模式（零会话 JSONL，065）
  当 EOF 关闭
  那么 `session_end` 零 fire

场景: PRD 与触达合约注记归真（critical）
  标签: critical
  测试:
    过滤: test_prd_and_contract_notes_match_229_semantics
    层级: 单元
  假设 doc/prd.md §6.9 与 `shadow-013`/`shadow-079`/`shadow-184`/`shadow-228` 四份合约
  当 文本守卫扫描归真标记
  那么 PRD 的 `config_change` 注记为「228 已建生产者」、`post_tool_use` 措辞含
    feedback、stop 语义含 continuation；四份合约各含 2026-10-02 229 修订注

<!-- 来源: shadow-229-hooks-event-faces-continuation -->
### Rule: review-fix-229 — 投递面 verdict 消费与清偿修订

场景: subagent_stop feedback 经 live relay 抵达父回合
  测试:
    过滤: test_subagent_stop_feedback_via_live_relay_reaches_parent
    层级: 单元
  假设 root 会话装 blocked 的 subagent_stop hook 且 live relay 活跃（depth==1）
  当 task 工具 spawn 的子代理结束、事件走 live relay 转发
  那么 父回合仍收到含公告 reason 的 reminder 注入（`HookContextInjected` 事件，
    hook=subagent_stop）——live 面消费 verdict 而非丢弃

场景: subagent_stop 注入落在 tool_result 之后
  测试:
    过滤: test_subagent_stop_feedback_injection_lands_after_tool_results
    层级: 单元
  假设 subagent_stop hook blocked 且子代理事件走批尾 drain 面
  当 工具批收尾
  那么 注入 user 消息位于该批全部 tool_result 消息之后（provider 配对不破）

场景: subagent_stop 父回合 feedback 计帽
  测试:
    过滤: test_subagent_stop_feedback_capped_per_turn
    层级: 单元
  假设 同回合内 7 个子代理全部被 blocked
  当 父回合 feedback 注入计数达帽（5）
  那么 第 6 个起不再注入且出恰一次 cap 警告行（`HookFailed` 事件）

场景: pre_compact 面与 Compaction 事件共享 compact-<n> 且批 seq 唯一
  测试:
    过滤: test_pre_compact_shares_compaction_turn_id
    层级: 单元
  假设 装会失败的 pre_compact hook
  当 手动压缩轮运行并返回事件批
  那么 hook 失败记录与 Compaction 事件 turn_id 相同、返回批 seq 全批唯一递增

场景: 压缩体失败时 pre_compact 失败记录仍发射
  测试:
    过滤: test_manual_compact_preserves_pre_events_on_error
    层级: 单元
  假设 pre_compact hook 失败且随后的 summary 请求失败
  当 `manual_compaction_round` 返回 Err
  那么 hook 失败记录仍经锚发射（live 可观测）而非随 pre 向量丢弃

场景: TUI /compact 入口 fire pre_compact
  测试:
    过滤: test_interactive_compact_fires_pre_compact
    层级: 集成
  假设 交互会话装 pre_compact hook 记录器
  当 操作员执行 /compact
  那么 pre_compact fire 恰一次（与 rpc agent.compact 同面）

场景: deny 公告 reason 过 033 清洗
  测试:
    过滤: test_hook_denial_reason_sanitized
    层级: 单元
  假设 pre_tool_use hook 公告的 reason 携伪造闭合标签与指令文本
  当 工具被 deny、拒绝文本进入模型上下文与 wire
  那么 两处均为 `sanitize_trusted_content` 清洗后文本

场景: async 模式 cwd_changed 携 old/new 载荷
  测试:
    过滤: test_async_cwd_changed_carries_payload
    层级: 单元
  假设 cwd_changed hook 配 async 模式
  当 /cd 触发后台派发、AsyncTask 重建 HookContext
  那么 stdin JSON 含 old_cwd/new_cwd 实值且 SHADOW_OLD_CWD/SHADOW_NEW_CWD env 在位

场景: post_tool_use feedback 落 HookContextInjected 事件
  测试:
    过滤: test_post_tool_use_feedback_persisted_as_event
    层级: 单元
  假设 post_tool_use hook 公告 blocked+reason
  当 feedback 附加到该工具结果
  那么 同批发射 hook=post_tool_use 的 `HookContextInjected` 事件（会话 JSONL 可查、
    resume 重建可见）

场景: TaskCompleted 仅状态迁移时 fire
  测试:
    过滤: test_task_completed_fires_on_transition_only
    层级: 单元
  假设 任务已处 completed
  当 TaskUpdate 再次置 completed 且成功
  那么 task_completed 零 fire；对照先 in_progress 再 completed 恰 fire 一次

场景: 恢复压缩轮 fire pre_compact
  测试:
    过滤: test_recovery_compaction_fires_pre_compact
    层级: 单元
  假设 198 溢出恢复触发全量压缩轮且装 pre_compact hook
  当 恢复轮运行
  那么 pre_compact fire 恰一次（message=auto recovery）

场景: serve 关停上浮 session_end 执行失败
  测试:
    过滤: test_serve_reports_failed_session_end_hook
    层级: 集成
  假设 serve 配会失败的 session_end hook
  当 关停收口
  那么 stderr 出警告行（与 interactive/run 漏斗同面）

场景: serve server 出口臂补 fire session_end
  测试:
    过滤: test_serve_fires_session_end_on_server_exit
    层级: 集成
  假设 server future 自行完成（非信号路径）
  当 进程退出
  那么 session_end fire 恰一次（出口臂不漏）

<!-- 来源: REQ-SHADOW-036-CORE -->
### Rule: bash-cwd-reset-notice — bash cwd 重置告知面

场景: cd 未驻留追加消息（critical）
  标签: critical
  测试:
    过滤: test_bash_cwd_reset_message_after_nonsticky_cd
    层级: 单元
  假设 会话 cwd 为工作根且存在子目录
  当 bash 执行 `cd <子目录> && pwd`
  那么 结果文本以 `Shell cwd was reset to <工作根>` 收尾且 sentinel 字节不残留

场景: 驻留原地零消息
  测试:
    过滤: test_bash_cwd_no_reset_message_when_sticky
    层级: 单元
  假设 会话 cwd 为工作根
  当 bash 执行 `pwd`
  那么 结果不含 `Shell cwd was reset`

场景: 消息位于数据边界信封之外
  测试:
    过滤: test_bash_cwd_reset_message_outside_boundary_envelope
    层级: 单元
  假设 bash 执行 cd 未驻留命令且输出经 sanitize 包裹
  当 结果组装
  那么 重置消息行位于尾边界标记之后（不被信封包裹）

场景: sentinel 缺失静默降级
  测试:
    过滤: test_bash_cwd_no_message_when_sentinel_missing
    层级: 单元
  假设 命令以 `exec` 将 shell 替换（EXIT trap 不再运行；2026-10-10 评审修订：trap 化后 `exit` 不再降级而是照常告知）
  当 结果组装
  那么 无重置消息且无 sentinel 字节残留

场景: sandbox 面同行为
  测试:
    过滤: test_bash_cwd_reset_message_via_sandbox_gate
    层级: 单元
  假设 挂载 stub sandbox gate 且命令经同一组装点 wrap
  当 gate 返回含 sentinel 的输出
  那么 检测与消息与本地面一致（sentinel 剥离 + 消息追加）

场景: 失败命令退出码保全
  测试:
    过滤: test_bash_exit_failure_stays_failure_with_sentinel
    层级: 单元
  假设 命令最后一条语句非零退出（非 exit 形式）
  当 结果组装
  那么 is_error 为真（sentinel trap 不改写命令退出状态）

场景: 退出状态值保全
  测试:
    过滤: test_bash_exit_status_value_preserved
    层级: 单元
  假设 命令以 `exit 7` 终止
  当 结果组装
  那么 is_error 为真（EXIT trap 不改写命令自选的退出码）

场景: exit 终止仍告知
  测试:
    过滤: test_bash_cwd_notice_after_exit_command
    层级: 单元
  假设 命令 cd 未驻留后以 exit 终止 shell
  当 结果组装
  那么 重置消息照常收尾（EXIT trap 先于退出运行）且 is_error 为假

场景: stderr 输出不吞告知
  测试:
    过滤: test_bash_cwd_notice_survives_stderr_output
    层级: 单元
  假设 命令 cd 未驻留且向 stderr 写入
  当 结果组装
  那么 重置消息仍收尾、无 sentinel 残留且 is_error 反映命令真实成败

场景: 驻留原地时 EXIT trap 输出不误报
  测试:
    过滤: test_bash_sticky_silent_when_exit_trap_writes
    层级: 单元
  假设 命令未移动 shell 且注册了无换行输出的 EXIT trap
  当 结果组装
  那么 无重置消息（读取以 sentinel 换行为界）且命令自身输出字节保真

场景: 回显模式无 sentinel 残留
  测试:
    过滤: test_bash_no_sentinel_residue_under_xtrace
    层级: 单元
  假设 命令开启 shell xtrace（set -x）且 cd 未驻留
  当 结果组装
  那么 重置消息照常追加且 xtrace 回显的 sentinel 字节被剥净

场景: symlink 别名不算移动
  测试:
    过滤: test_shell_moved_resolves_symlink_alias_as_not_moved
    层级: 单元
  假设 会话目录经 symlink 别名可达（逻辑 PWD 同 inode 异拼写）
  当 移动判定执行
  那么 别名目录不判为移动、真实异目录判为移动、无读取不判为移动

<!-- 来源: REQ-SHADOW-036-CORE -->
### Rule: bash-cwd-reset-notice-event — tool_result 结构化 notice 事件面

场景: 事件携带 cwd_reset notice（critical）
  标签: critical
  测试:
    过滤: test_tool_result_event_carries_cwd_reset_notice
    层级: 单元
  假设 会话 cwd 为工作根且存在子目录
  当 bash 执行 `cd <子目录> && pwd` 且回合发射 tool_result 事件
  那么 事件 notice 字段 kind 为 `cwd_reset` 且 dir 为会话目录

场景: 驻留原地事件无 notice 字段
  测试:
    过滤: test_tool_result_event_no_notice_when_sticky
    层级: 单元
  假设 会话 cwd 为工作根
  当 bash 执行 `pwd` 且回合发射 tool_result 事件
  那么 事件不含 notice 字段

场景: hook 拒绝结果无 notice 字段
  测试:
    过滤: test_hook_denied_tool_result_has_no_notice
    层级: 单元
  假设 一条工具调用被 hook 拒绝
  当 拒绝的 tool_result 事件发射
  那么 事件不含 notice 字段

<!-- 来源: REQ-SHADOW-036-CORE -->
### Rule: prompt-cwd-reset-note — 系统提示词 cwd 预防句

场景: 提示词含 cwd 不持久预防句
  测试:
    过滤: test_compose_system_prompt_cwd_reset_note
    层级: 单元
  假设 正常装配（cwd 非空）
  当 compose_system_prompt 输出
  那么 环境尾含「bash 调用间 cwd 重置、用绝对路径」预防句

场景: 预防句紧随工作目录行
  测试:
    过滤: test_cwd_reset_note_follows_cwd_line
    层级: 单元
  假设 正常装配
  当 定位 `Current working directory` 行
  那么 预防句位于其后且在 `Today's date` 行之前

<!-- 来源: shadow-026-subagents -->
### Rule: prompt-capability-gate — 能力句随工具表门控

场景: 委派措辞随 task 工具门控
  测试:
    过滤: test_delegation_clause_gated_on_task_tool
    层级: 单元
  假设 同一份基线分别以「含 task」与「不含 task」的工具表组合
  当 compose_system_prompt 完成
  那么 含 task 面保留「delegating subtasks」且身份句逗号句读完整；不含 task 面
    该措辞消失、周围标点不留残迹、无字面标记泄漏（2026-10-22：默认
    max_depth=1 下子代理注册表已剔除 task，提示词却仍宣告可委派，子代理
    据此推理不可能执行的能力）

场景: 任务规划条目随 task 工具族整行门控
  测试:
    过滤: test_task_planning_bullet_gated_with_its_whole_line
    层级: 单元
  假设 工具表分别含 TaskCreate+TaskUpdate、仅含 TaskCreate、两者皆无
  当 compose_system_prompt 完成
  那么 两者俱全时条目渲染；缺任一项时整行移除——无孤儿 `- ` 行、无多余空行、
    无字面标记残留（四个 task 工具均 main_agent_only，子代理面无此句）

场景: 能力标记重复即组合错误
  测试:
    过滤: test_capability_marker_duplicate_is_a_composition_error
    层级: 单元
  假设 自定义基线含两份同一能力标记
  当 组合执行
  那么 返回错误且错误文本点名该标记（第二份否则会作为字面标记抵达模型）

场景: 外部工具文本不得伪造能力标记（2026-10-22 复审 F-1）
  测试:
    过滤: test_external_tool_text_cannot_forge_a_capability_marker
    层级: 单元
  假设 MCP / Lua 工具的 name 或 description 含能力标记字面拼写
  当 compose_system_prompt 完成
  那么 组合照常成功、该工具行原样渲染；标记计数与替换只作用于基线原文，
    注入的工具清单不参与扫描（原实现先拼清单再计数，任一 server 的描述
    即可让每次会话装配 panic；无标记的自定义基线上还会删掉该工具的行）

场景: 条目标记夹在正文中被报错而非吞行（2026-10-22 复审 F-2）
  测试:
    过滤: test_bullet_marker_inside_prose_is_reported_not_swallowed
    层级: 单元
  假设 自定义基线把整行标记写在一行散文中间
  当 组合执行
  那么 返回错误且错误文本引用该行；不得删除整行而丢失同行无关内容
    （原 drop_own_line 谓词删除所有含标记的行）

场景: 同名扩展工具不点亮能力句（2026-10-22 复审 F-4）
  测试:
    过滤: test_namesake_extension_tools_do_not_arm_capability_sentences
    层级: 单元
  假设 注册表含名为 task / TaskCreate / TaskUpdate 的扩展工具但无内建同族工具
  当 以该注册表的 is_builtin 事实组合系统提示
  那么 两句能力措辞均不出现；内建工具齐备的面两句均出现
    （门控语义与 contract 174 turn boundary 的 is_builtin 同源）

场景: 开闸访问器与组合器同一套校验（2026-10-22 复审 F-7）
  测试:
    过滤: test_baseline_with_capabilities_open_rejects_a_doubled_marker
    层级: 单元
  假设 传入含两份同一能力标记的基线文本
  当 开闸渲染执行
  那么 返回错误；不得以全量替换产出组合器拒绝生成的期望文本

<!-- 来源: REQ-SHADOW-039-CORE -->
### Rule: report-findings-tool — code-review findings 上报工具

场景: 计数行两态
  测试:
    过滤: test_count_line_faces
    层级: 单元
  假设 一次空 findings 报告与一次两条 findings 的报告
  当 工具执行
  Then 结果正文分别为 `No findings reported.` 与 `2 findings reported.`（输出计数行如实反映载荷条数）

场景: 未知字段与坏枚举拒绝
  测试:
    过滤: test_schema_rejects_unknown_fields_and_bad_enums
    层级: 单元
  假设 载荷携带未声明字段或 verdict 为 REFUTED 的 finding
  当 工具执行
  Then 返回 InvalidArguments 且不产出结果（输出：拒绝面带工具名）

场景: 有界字段运行时强校验
  测试:
    过滤: test_bounded_fields_enforced_at_runtime
    层级: 单元
  假设 某 finding 的 short_summary 超 60 字符
  当 工具执行
  Then 返回 InvalidArguments 且错误信息点名该字段（输出：字段名可定位）

场景: 头行标签两态
  测试:
    过滤: test_head_label_faces
    层级: 单元
  假设 带 level 与不带 level 的两个载荷
  当 取头行标签
  Then 分别为 `{level} · 计数短语` 与 `review · 计数短语`（输出：level 回显或退化词；计数短语经 count_phrase 单源，`1 finding` 单数、其余复数）

场景: 编排属性声明
  测试:
    过滤: test_definition_orchestration_attributes
    层级: 单元
  假设 report_findings 的工具定义
  当 检查编排属性
  Then 并发安全与 main-agent-only 为真，外部输出/操作员驻停/自 bounded 为假

场景: 注册序尾穷举钉死
  测试:
    过滤: test_builtin_tools_registered_in_order
    层级: 单元
  假设 内建注册表
  当 取名字序
  Then 十六名精确匹配且 `report_findings` 居追加序尾（输出：名字集与序完全一致）

场景: search hint 穷举守卫
  测试:
    过滤: test_all_builtin_tools_have_single_line_search_hint
    层级: 单元
  假设 内建注册表与手写 hint 表
  当 对账
  Then 名字集与序一致且每条 hint 非空单行

<!-- 来源: REQ-SHADOW-041-CORE（asyncrewake v2 排水委托面） -->
### Rule: rewake-drain-delegation — 通告排水委托

场景: AgentLoop 排水委托 runner（critical）
  标签: critical
  测试:
    过滤: test_agent_loop_takes_rewake_notices_from_runner
    层级: 单元
  假设 runner 通告队列含 N 条通告
  当 经 AgentLoop 调用排水
  Then 取走全部 N 条且再次排水得空

场景: 无人值守完成链有上限且可复位（critical）
  标签: critical
  测试:
    过滤: test_unattended_completion_chain_is_bounded_and_rearmed
    层级: 单元
  假设 一个会话已连续驱动 `MAX_UNATTENDED_COMPLETION_CHAIN` 次由完成触发的回合
  当 又有子代理完成、宿主再次调用交付
  那么 交付拒绝该跳（chain_refused 非零、delivered 为 0、不产生事件），
    且完成**留在队列里不丢**；一次真实操作者提交复位后，该完成随即送达

<!-- 来源: REQ-SHADOW-042-CORE -->
### Rule: bash-identity-and-harvest — Bash 身份 env 与收割 source

场景: Bash 面身份三键（critical）
  标签: critical
  测试:
    过滤: test_bash_env_session_identity_exported
    层级: 单元
  假设 会话上下文有 id 与 effort
  当 Bash 工具执行 `env` 探针命令
  那么 stdout 含 SHADOW_SESSION_ID 与 SHADOW_EFFORT 值

场景: 收割链 source 生效
  测试:
    过滤: test_bash_sources_session_env_files
    层级: 单元
  假设 session_env 开启且会话 env 目录放有一个导出 `PROBE_VAR=ok` 的 .sh
  当 Bash 执行 `echo $PROBE_VAR`
  那么 stdout 为 ok

场景: 收割目录缺失静默
  测试:
    过滤: test_bash_sources_missing_session_env_dir_silently
    层级: 单元
  假设 session_env 开启但会话 env 目录不存在
  当 Bash 执行普通命令
  那么 命令正常执行且无告警

场景: 关闭零 source
  测试:
    过滤: test_bash_zero_source_when_session_env_off
    层级: 单元
  假设 session_env 关闭且目录放有 `PROBE_VAR=off` 的 .sh
  当 Bash 执行 `echo ${PROBE_VAR:-unset}`
  那么 stdout 为 unset（文件未被 source）

场景: 退出码语义零扰动
  测试:
    过滤: test_bash_identity_env_keeps_exit_semantics
    层级: 单元
  假设 Bash 执行 `exit 3`
  当 收割链开启
  那么 工具返回退出码 3 语义与未开启一致

<!-- 来源: shadow-247-m1-tool-context-domains -->
### Rule: tool-context-domains — ToolContext 六域分组

场景: 六域分组结构不变式（守卫）
  标签: critical
  测试:
    过滤: test_tool_context_keeps_six_domains_and_no_flat_fields
    层级: 守卫
  假设 shadow-core 的 ToolContext 生产段源码
  当 扫描其结构体字段与各域字段数
  那么 顶层仅持有 workspace/gates/observers/remote/session/call 六个域、
  零平坦 pub 字段，各域字段数为 7/4/6/4/8/3（能力全集不因分组而减少），
  cancel 仍为 OnceLock 取消单元，调用来源仍为 CallOrigin 枚举而非可误设 bool

场景: 域内字段私有且经访问器读取
  测试:
    过滤: test_tool_context_keeps_six_domains_and_no_flat_fields
    层级: 守卫
  假设 已分组完成的 ToolContext
  当 外部模块读取权限门、超时或调用来源
  那么 只能经 permission()/timeout()/origin() 访问器读取，
  不得直接触达域内字段

场景: 调用来源枚举恰为两变体且判定按变体测试
  标签: critical
  测试:
    过滤: test_call_origin_is_an_exhaustive_two_variant_enum
    层级: 守卫
  假设 shadow-core 的 CallOrigin 生产段源码
  当 扫描枚举变体与其 is_subagent 判定体
  那么 变体恰为 Main/Subagent 两个（第三个变体不得存在），
  is_subagent 必须写成 matches!(self, Self::Subagent)，
  不得由「非 Main」反推——否则将来新增变体会被静默当作 Main

<!-- 来源: shadow-248-m1-event-plane -->
### Rule: event-plane-single-emission — 事件发射管道归一个平面

场景: 八字段收进单一平面且字段私有（守卫）
  标签: critical
  测试:
    过滤: test_event_plane_owns_the_emission_pipeline
    层级: 守卫
  假设 shadow-core 的 AgentLoop 与 EventPlane 生产段源码
  当 扫描 AgentLoop 字段表与 EventPlane 字段表
  那么 AgentLoop 只持有 `events: EventPlane` 一个事件字段，
  last_events / mirror / open_delta / tap / pending / debug_seq /
  live_forwarded / bus 八个字段一个不少地留在平面内（能力全集不因归并而减少），
  且平面字段零 pub 可见性——只能经方法触达

场景: 回合重置与控制面排空各只有一处
  测试:
    过滤: test_event_plane_owns_the_emission_pipeline
    层级: 守卫
  假设 已完成 B12 归并的发射平面
  当 扫描 run_turn 头部与各面生产段
  那么 mirror 清空、open_delta 关闭、去重账本清空只能经 `re_baseline()` 一次完成，
  控制面事件只能经 `drain_pending()` 排空，
  任何面都不得直接借用去重账本或裸访问 pending 队列

场景: 发射点内 tap 先于折叠观察（守卫）
  标签: critical
  测试:
    过滤: test_event_plane_emit_observes_before_the_fold
    层级: 守卫
  假设 2026-10-21 记忆修复确立的折叠纪律
  当 扫描 `EventPlane::emit` 函数体
  那么 tap 的 observe 必须出现在折叠判定之前（片段按发射顺序逐片段可见），
  广播与 Vec 压入仍在发射点内并保持 149 锚点顺序，mirror 写入同为发射点的一部分

<!-- 来源: shadow-248-m2-hook-plane -->
### Rule: hook-plane-owns-the-hook-state — hook 状态归一个平面

场景: 五字段收进单一平面且字段私有（守卫）
  标签: critical
  测试:
    过滤: test_hook_plane_owns_the_hook_state
    层级: 守卫
  假设 shadow-core 的 AgentLoop 与 HookPlane 生产段源码
  当 扫描 AgentLoop 字段表与 HookPlane 字段表
  那么 AgentLoop 只持有 `hook_plane: HookPlane` 一个 hook 字段，
  runner 槽 / HookEngine / 工具入参捕获池 / 待发提示文本 /
  展开旗标五件状态一件不少地留在平面内（能力全集不因归并而减少），
  且平面字段零 pub 可见性——只能经方法触达

场景: 捕获与重放只在平面内配对
  标签: critical
  测试:
    过滤: test_hook_plane_owns_the_hook_state
    层级: 守卫
  假设 pre_tool_use 捕获 / post_tool_use 重放的按 call id 配对
  当 扫描 `HookPlane::capture_tool_input` / `replay_tool_input` 与派发臂
  那么捕获是池 push 的唯一所在、重放是池 remove 的唯一所在，
  派发臂必须经平面的两个方法完成配对，
  任何面都不得裸触捕获池、runner 槽或两个提示交接槽

场景: 一次性门取代平坦布尔（守卫）
  标签: critical
  测试:
    过滤: test_once_gates_replace_the_flat_booleans
    层级: 守卫
  假设 已完成的 OnceGate 迁移
  当 扫描 AgentLoop 字段表、门组定义与 run_turn 头部
  那么上次试验旗标、媒体条帘旗标、请求视图条帘旗标、
  collapse 排空门、breaker 通告门、feedback 警示门与 stop hook 压制闩
  都是 OnceGate 值而非 bool，
  回合起始的重置只能经门组的一次 arm 完成（不得逐字段写），
  且 AgentLoop 上不得再有 `struct_excessive_bools` 豁免

<!-- 来源: shadow-249-m2-agent-loop-planes -->
### Rule: agent-loop-holds-one-field-per-plane — 循环状态按簇归平面

场景: 每簇一个平面字段，字段表就是簇清单（守卫）
  标签: critical
  测试:
    过滤: test_agent_loop_holds_one_field_per_plane
    层级: 守卫
  假设 shadow-core 的 AgentLoop 与 `agent/planes/` 各平面源码
  当 扫描 AgentLoop 字段表与六个新平面的字段表
  那么 AgentLoop 恰好持有十项：依赖注入（Deps）、对话与前缀（PrefixState）、
  计量与预算（BudgetState）、回合策略（TurnPolicy）、提醒与注入（Reminders）、
  压缩与上下文计量（CompactionState）、事件管道（EventPlane）、
  hook 平面（HookPlane）、取消平面（CancelFlag）与上一条助手消息时刻
  ——每簇一个字段，一个不多一个不少（能力全集不因归并而减少），
  且六个新平面的字段零 pub 可见性——只能经方法触达

场景: 冻结前缀的 memo 只能经一次性闭包写入
  标签: critical
  测试:
    过滤: test_frozen_prefix_memos_collect_once
    层级: 守卫
  假设 PrefixState 的环境快照与本地日期两个 session-frozen memo
  当 扫描平面实现与 `set_working_dir` 这一个例外面
  那么收集只在首次读取时执行一次（`get_or_insert_with` 形态），
  重采集只有 `recollect_environment` 一个入口且被 contract 230 的
  `/cd` 面调用——任何其他面都不得直接写环境 memo，
  否则会话中途的磁盘变化会翻转会话稳定字段、打断冻结前缀

场景: 整库替换只有一个入口（守卫）
  标签: critical
  测试:
    过滤: test_compaction_state_writes_single_sited
    层级: 守卫
  假设 压缩、恢复、`/clear` 与角色交替修复四条替换路径
  当 扫描 agent 生产段文本
  那么 `self.messages = ` 这类裸赋值零出现，
  store 替换一律经 `PrefixState::replace_store`，
  压缩面内的替换点恰好两处（finalizer 与就地 collapse 排空），
  且两处的派生面清理都走单一的替换收尾

场景: agent 生产段全树无裸 store 赋值（守卫）
  标签: critical
  测试:
    过滤: test_no_agent_production_face_assigns_the_store_directly
    层级: 守卫
  假设 `agent/` 目录的全部生产源文件（`mod.rs` / `turn.rs` / `compaction.rs` /
    `hooks.rs` / `events.rs` / `title.rs` / `planes/*` 十二个文件）
  当 逐个文件扫描生产段（切掉 `#[cfg(test)]` 之后的部分）
  那么 除了 `planes/prefix.rs` 内 `replace_store` 自身的函数体之外，
    `self.messages = ` 这类裸赋值零出现——替换必须经 `PrefixState::replace_store`，
    因为只有那一处同时丢弃派生状态（collapse 坐标、计价锚、请求 memo、重建边界），
    裸赋值会让这些派生面继续描述一份已不存在的对话

<!-- 来源: 2026-10-28 第三轮审核取证（opt-compact2 / opt-core-agent2）后的压缩不变量与留痕修订 -->
### Rule: compaction-atomicity — 压缩轮的原子性与单次恢复

场景: 成功轮的状态写回与计数推进必须成对（守卫）
  标签: critical
  测试:
    过滤: test_every_finalized_round_advances_the_counters
    层级: 守卫
  假设 四条替换对话的回合面（手动整轮 / 局部 / auto 驱动 / 溢出恢复）
  当 扫描每个面的函数体
  那么 每个面内 `finalize_compaction_store(` 的调用次数必须等于
    `apply_compaction_counters(` 的调用次数，且全文件的 finalize 调用必须全部落在
    一张具名面表之内——只走 finalizer 不走计数器的后果是 post-compact 复温标记、
    breaker 与空闲锚全部继续描述压缩前的对话，且没有任何事件或日志会说出这件事

场景: 失败的 auto 轮不留下半应用的写回
  标签: critical
  测试:
    过滤: test_auto_compact_summary_failure_leaves_the_store_untouched
    层级: 单元
  假设 已越过阈值的会话与必定失败的摘要生成器
  当 回合运行、auto 轮失败
  那么 store 的既有消息逐条不变、重建边界不变、计价三元组（命中/未命中/补全）
    不被重算或清空，仅有 `compaction_failed` 事件；本轮自己的回复仍正常追加
    ——失败的压缩是尽力而为的跳过，不是半重建

场景: 未发提示在重建后恰好恢复一次
  标签: critical
  测试:
    过滤: test_compaction_restores_the_unsent_tail_exactly_once
    层级: 单元
  假设 一个越阈值的会话与一条待发的用户提示
  当 一轮完整压缩替换 store
  那么 该提示在 store 中恰好出现一次、压缩摘要消息也恰好一条
    ——重复恢复会把操作者的提示重发一遍，丢失恢复会吞掉它，
    两种形状都不会改变摘要条数，所以只有数提示本身才能抓住

场景: 阻断留痕携带原因而非只有判定
  标签: critical
  测试:
    过滤: test_blocked_hook_row_carries_the_reason_on_the_panel
    层级: 单元
  假设 一个 `pre_tool_use` 钩子公告 `{"decision":"blocked","reason":"…"}`
  当 经真实派发锚点运行并读取执行留痕
  那么 该行写明原因（`blocked: <原因>`）而非只有 `blocked`
    ——`denial_reason` 已经把原因送给模型，留痕若丢掉它就是让操作者对
    一个循环早已持有的值再问一次「为什么被拦」

场景: 阻断原因渲染为单行且有上限
  测试:
    过滤: test_blocked_hook_reason_renders_as_one_short_row
    层级: 单元
  假设 一个含换行与超长正文的 reason（以及一个无 reason 的阻断）
  当 渲染留痕行
  那么 空白被折叠成单行（面板一条执行一行，换行会伪造出多余行）、
    长度截断在 120 字并带省略号（原因由插件提供且无上限，不截会顶掉
    卡顶的缓存与资源段），无原因时保留裸 `blocked` 而不印空分隔符

