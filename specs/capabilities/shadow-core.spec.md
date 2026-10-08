spec: capability
name: "shadow-core"
tags: [capability]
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
  那么 稳态命中率按窗口内非首轮/非压缩后轮计算，破坏检测在窗口内仍能定位并归因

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
  假设 crates/shadow-core/src/tooling/mod.rs 生产段源码
  当 扫描 GrepTool 执行路径
  那么 存在对 ignore 遍历与 grep-searcher/grep-regex 匹配内核的使用
  （纯 regex 整文件读入的旧实现形态不存在于递归路径）

场景: 系统二进制禁令结构守卫
  测试:
    过滤: test_no_system_grep_spawn_structural
    层级: 守卫
  假设 crates/shadow-core/src/tooling/mod.rs 生产段源码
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

场景: 面板行三态样式
  测试:
    过滤: test_task_panel_row_styles
    层级: 单元
  假设 快照含三态任务
  当 渲染面板行
  那么 completed 删除线+暗、in_progress 加粗、pending 常规，均无 emoji

场景: 行预算与超预算折叠
  测试:
    过滤: test_task_panel_budget_and_overflow
    层级: 单元
  假设 六条任务、面板预算 3 行
  当 渲染
  那么 仅 3 行可见并以 `… +N pending, N in progress` 尾注折叠溢出计数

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

场景: [2026-09-29b 评审修订] 预算向卡片内高让位
  测试:
    过滤: test_tasks_panel_budget_yields_to_card_capacity
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 12 行终端、四个 pending 任务、任务面板打开
  当 TestBackend 渲染
  那么 可见任务行数不超过卡片内高（尾注保一行）、
    `… +N pending` 尾注完整可见、
    标题计数与可见行+尾注恒一致（行不再被静默裁剪）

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
