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
