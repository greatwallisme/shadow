spec: capability
name: "shadow-contract"
tags: [capability]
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
