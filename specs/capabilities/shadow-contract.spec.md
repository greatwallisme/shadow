spec: capability
name: "shadow-contract"
tags: [capability]
satisfies: [REQ-SHADOW-023]
---

## 意图

外部契约冻结与版本化迁移的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-034-contract-stability -->
### Rule: freeze — 冻结

场景: CLI 契约稳定
  测试:
    过滤: test_cli_contract_stable
    层级: 集成
  假设 v1 已发布
  当 运行 `contract_regression` 契约回归
  那么 既有标志与命令语义保持兼容

场景: 破坏性变更版本化
  测试:
    过滤: test_breaking_change_versioned
    层级: 单元
  假设 一个破坏性变更
  当 发布
  那么 变更带 `versioned` 版本号且旧版本自动迁移

场景: doctor 契约可见面
  测试:
    过滤: test_doctor_reports_contract_status
    层级: 集成
  假设 仓库携带冻结面台账与上游基线
  当 运行 `doctor`
  那么 打印各冻结面已登记版本与三个上游基线条目

<!-- 来源: shadow-034-contract-stability -->
### Rule: migration — 迁移

场景: 会话格式自动迁移
  测试:
    过滤: test_session_format_migration
    层级: 单元
  假设 旧版会话 JSONL 含 `version`
  当 加载
  那么 自动迁移到当前版本且事件不丢失

场景: 未知版本拒绝
  测试:
    过滤: test_unknown_version_rejected
    层级: 单元
  假设 会话文件版本高于当前支持
  当 加载
  那么 返回明确错误且拒绝加载

场景: 越界版本拒绝不截断
  测试:
    过滤: test_header_version_truncation_rejected
    层级: 单元
  假设 会话文件版本号超出 u32 表示范围
  当 `migrate_header` 加载该头行
  那么 报 `UnknownVersion` 且 `found` 等于原始全宽版本号
  并且 不执行任何迁移步

场景: 畸形版本拒绝不折叠
  测试:
    过滤: test_header_malformed_version_rejected
    层级: 单元
  假设 会话头行 version 字段存在但非非负整数（负数/浮点/字符串/布尔）
  当 `migrate_header` 加载该头行
  那么 报 `BadHeader` 且不静默折叠为 v0
  并且 version 缺失或 null 仍按 v0 legacy 走迁移链

场景: 读路径全行过单变换
  测试:
    过滤: test_read_path_routes_lines_through_contract_migration
    层级: 单元
  假设 磁盘上存在 v0 会话文件含头行与事件行
  当 rollout `read_session` 加载
  那么 应用的迁移步集合与 `migrate_session` 对同字节输出一致
  并且 事件行逐字保留
  并且 迁移表当前无 `StepKind::EventRewrite` 步（绊线钉）

场景: 事件级迁移步按构造成效
  测试:
    过滤: test_event_rewrite_step_transform_folds_every_event_line
    层级: 单元
  假设 合成迁移表含携带变换的 `StepKind::EventRewrite` 步
  当 迁移链按合成表迁移该步版本区间内的会话文件
  那么 事件行按步序叠加变换输出且头行版本照常推进
  并且 变换未触及的事件行保持零拷贝借用
  并且 已在当前版本的文件事件行逐字借用（变换不适用）

场景: 列表事实同走单变换
  测试:
    过滤: test_list_face_routes_lines_through_contract_migration
    层级: 单元
  假设 磁盘上存在 v0 会话文件含头行与事件行
  当 rollout `read_list_facts` 扫描同一文件
  那么 事实字段与 `migrate_session` 迁移行派生的事实一致
  并且 事件计数与首条 prompt 来自迁移后事件行

场景: 列表面对未来版本文件降级
  测试:
    过滤: test_list_face_refuses_future_version_file
    层级: 单元
  假设 磁盘上存在版本号超出当前支持的会话文件
  当 rollout `read_list_facts` 扫描该文件
  那么 返回 `VersionTooNew` 词汇错误由调用方映射 degraded `too-new` 行
  并且 不在迁移纪律之外派生事实
  （2026-09-28 RO-9 修订：原「返回 `Corrupt` 词汇错误」改为 `VersionTooNew`，
  与 load 面同一词汇）

<!-- 来源: shadow-034-contract-stability -->
### Rule: upstream — 上游

场景: 上游变更映射 owner
  测试:
    过滤: test_upstream_change_mapped
    层级: 单元
  假设 provider API 字段变更
  当 上游兼容性基线检测
  那么 变更映射到 owner 模块且 port 行为

场景: 上游回归失败
  测试:
    过滤: test_upstream_regression_fails
    层级: 集成
  假设 provider API 行为漂移
  当 运行上游兼容回归
  那么 测试失败且退出码非 0

场景: 排除区变更报有意忽略
  测试:
    过滤: test_upstream_excluded_area_reported_ignored
    层级: 单元
  假设 基线条目 `excluded` 声明排除区域
  当 变更 detail 提及该区域时运行基线回归
  那么 处置报 `intentionally ignored` 且 `passed` 保持为真
  并且 排除区外的变更仍映射到 owner 模块

<!-- 来源: shadow-034-contract-stability -->
### Rule: frozen-guards — 冻结面守卫

场景: permission 流词表冻结
  测试:
    过滤: test_permission_flow_surface_frozen
    层级: 单元
  假设 permission 面为冻结表面
  当 快照测试在 `shadow-execpolicy` 对 Decision/ApprovalPolicy/PermissionKind 词表穷尽匹配
  那么 加变体即编译失败且默认策略与 `--no-approve` 拦截语义被钉死

场景: MCP 配置词表冻结
  测试:
    过滤: test_mcp_config_vocabulary_frozen
    层级: 单元
  假设 MCP 配置格式为冻结表面
  当 快照测试钉 `[mcp.servers]` 键表/方案集/默认值/声明形态
  那么 跨形态杂键与越界方案报分类错误且默认 trusted 关闭超时 10s

场景: 双会话台账一致
  测试:
    过滤: test_shipped_changelog_matches_migration_registry
    层级: 单元
  假设 changelog 与迁移表各持一份会话版本历史
  当 守卫测试比对两侧 `(version, kind)` 序列
  那么 版本集合相等钉满 1 到当前版本全链
  并且 两侧 `StepKind` 逐条相等（首个 `EventRewrite` 步落地即红）

场景: SDK 类型面结构守卫
  测试:
    过滤: test_sdk_type_surface_frozen
    层级: 集成
  假设 SDK 类型表面为六冻结面之一
  当 结构守卫钉定 `AgentHarness` 控制面/pub 自由函数/再导出清单与台账登记
  <!-- 2026-09-28 复审修订注（F-5 清偿，用户定夺=真钉签名）：守卫增签名钉——async 面经签名包装函数钉 `Output`、同步面经 fn 指针类型断言，「改」字（签名变更）执法落地为编译红 -->
  那么 增删改 pub 项即守卫红
  并且 `Surface::Sdk` v1 基线与 v2/v3 登记在案（v3 = client 面 `request_batch` 按元素出料 + `Drop` 收停 + string `id` 关联，2026-09-28 复审）
  <!-- 2026-09-28 二轮复审修订注：v3 描述扩充（同版描述归真，签名无新变更不入 v4）——`request_batch`「无首错弃断」扩及流关闭路径（已收兄弟结果保留、未答元素按元素 `Closed`）、id 关联补 integral-float 形态 -->

<!-- 来源: shadow-141-m4-tui-bang-shell-exec -->
### Rule: bang-execution — 直执行主路径
场景: 提交感叹号行执行并产出事件（critical）
  标签: critical
  测试:
    过滤: test_bang_submit_executes_and_emits_bash_exec
    层级: 单元
  假设 交互循环就绪且 provider 为记录调用次数的桩
  当 提交行 "!echo hello"
  那么 产生一条 BashExec 事件且 command 为 "echo hello"、output 含 "hello"、exit_code 为 0、timed_out 为 false
  并且 turn_id 以 "exec-" 编号前缀开头
  并且 provider 调用次数为零（本轮不发起查询）

场景: 双感叹号变体打上排除标记
  测试:
    过滤: test_bang_bang_marks_excluded
    层级: 单元
  当 提交行 "!!echo quiet"
  那么 BashExec 事件 excluded 为 true 且 command 为 "echo quiet"

场景: 普通行与含感叹号尾随的行不走直执行
  测试:
    过滤: test_non_bang_lines_unaffected
    层级: 单元
  当 分别提交 "hello world" 与 "what a day!"
  那么 两者均作为普通 prompt 进入既有路径且无 BashExec 事件

场景: 非零退出码保全
  测试:
    过滤: test_bash_exec_exit_code_preserved
    层级: 单元
  当 提交行 "!sh -c \"exit 3\""
  那么 BashExec 事件 exit_code 为 3

场景: Esc 或 Ctrl-C 取消杀进程组
  测试:
    过滤: test_esc_kills_running_bang_process
    层级: 单元
  假设 一条 "!sleep 30" 正在运行
  当 按 Esc（Ctrl-C 走同一取消通道）
  那么 命令进程组终止且终态事件 exit_code 为 null、timed_out 为 false

场景: 执行超时被杀标注 timeout
  测试:
    过滤: test_bang_timeout_reports_timed_out
    层级: 集成
  假设 命令运行超过其执行超时预算
  当 执行器到点杀进程组并收集部分输出
  那么 终态事件 exit_code 为 null 且 timed_out 为 true，渲染状态行为 "timeout" 而非 "cancelled"

场景: 直执行预算取装配上下文超时
  测试:
    过滤: test_bang_command_rides_context_timeout
    层级: 单元
  假设 装配的 ToolContext 携带 exec_timeout_secs 解析出的 300 秒预算
  当 提交 "!sleep 400" 直执行
  那么 直执行超时以 300 秒上下文预算计（非 120 秒默认字面量），两面同源

场景: 超限输出按共享 cap 截断并标注
  测试:
    过滤: test_bang_output_truncation_marks_and_bounds
    层级: 单元
  假设 命令输出超过 bash 工具输出 cap 常数
  当 命令终态落事件
  那么 output 按共享 cap 截断（头部保留）且带共享截断标记、总量有界
  并且 渲染末行出现截断标注

场景: 空命令体拒绝
  测试:
    过滤: test_bare_bang_rejected_without_spawn
    层级: 单元
  当 提交行 "!"
  那么 不产生进程且界面出现错误提示

场景: 并发第二条直执行拒绝
  测试:
    过滤: test_second_concurrent_bang_rejected
    层级: 单元
  假设 一条直执行命令正在运行
  当 再次提交 "!echo x"
  那么 得到需先取消的错误提示且第二条未执行

<!-- 来源: shadow-141-m4-tui-bang-shell-exec -->
### Rule: context-injection — 下一轮上下文注入
场景: 活会话终态即注入重放文本
  测试:
    过滤: test_bang_replay_enters_live_context
    层级: 单元
  假设 交互循环持有活 AgentLoop 且直执行以 excluded=false 到达终态
  当 终态落定后读取 agent 消息存储
  那么 存储尾部含与 reconstruct 同格式的 Ran 重放 user 消息（下一轮 prompt 提交时模型可见）

场景: 重建转为 user 文本
  测试:
    过滤: test_reconstruct_maps_bash_exec_to_user_text
    层级: 单元
  假设 事件序列含 UserPrompt 与一条 excluded=false 的 BashExec
  当 reconstruct_messages 重建
  那么 产物含一条 user 消息：首行为反引号包裹的 Ran 命令行且含围栏输出与 exit 附注

场景: 排除变体不入重建产物
  测试:
    过滤: test_reconstruct_skips_excluded_bash_exec
    层级: 单元
  假设 事件序列仅含一条 excluded=true 的 BashExec
  当 reconstruct_messages 重建
  那么 产物不含该命令的任何文本（存活不变量）

<!-- 来源: shadow-141-m4-tui-bang-shell-exec -->
### Rule: audit-projection — 无门控执行面入审计
场景: 直执行投影为审计记录
  测试:
    过滤: test_audit_projects_bash_exec
    层级: 集成
  假设 一条 BashExec 事件（command 含待脱敏内容）
  当 audit 投影该事件
  那么 记录 kind 为 "bash_exec" 且 summary 含脱敏后的命令与终态、不含 output 正文

<!-- 来源: shadow-141-m4-tui-bang-shell-exec -->
### Rule: session-version-3 — 会话版本化
场景: v3 登记且 v2 会话照常加载
  测试:
    过滤: test_session_version_three_registered_and_v2_loads
    层级: 集成
  假设 CURRENT_SESSION_VERSION 为 3 且 versioning 登记 Session v3
  当 加载 v2 header 的会话文件
  那么 迁移归一为 v3 且既有事件保全

<!-- 来源: shadow-141-m4-tui-bang-shell-exec -->
### Rule: tui-bang-render — 时间线块渲染
场景: 独立块渲染（critical）
  标签: critical
  测试:
    过滤: test_tui_renders_bash_exec_block
    层级: 单元
  假设 渲染模型 apply 一条 exit_code 为 0 的 BashExec
  当 渲染一帧
  那么 时间线新增 BashExec 块：首行为美元符号加命令、正文含输出、末行含 "exit 0"

场景: wire 回放重建渲染逐字节一致
  测试:
    过滤: test_tui_bash_exec_wire_roundtrip_byte_equal
    层级: 单元
  假设 从 bash_exec 事件 JSON 反序列化出 Event 并 apply
  当 渲染一帧
  那么 与直接构造同一事件的渲染结果逐字节一致

场景: 排除变体以 dim 样式区分
  测试:
    过滤: test_tui_excluded_bash_exec_dim_styled
    层级: 单元
  假设 apply 一条 excluded=true 的 BashExec
  当 渲染一帧
  那么 该块前景使用 palette.dim 且与 excluded=false 块样式可区分
