spec: task
name: "shadow-034-contract-stability"
inherits: project
tags: [m4, contract, compatibility, done]
depends: [shadow-003-session-persistence, shadow-022-sdk, shadow-008-config-layer]
estimate: 4d
satisfies: [REQ-SHADOW-023]
---
## 意图

确立外部契约稳定性：CLI / SDK / 会话格式 / 配置 schema / 权限流程 / MCP 格式在 v1 后冻结，
破坏性变更版本化 + 自动迁移；跟踪上游 provider API 变更并 port 行为带测试。

## 已定决策

- 外部契约冻结范围：CLI 标志与命令语义、SDK 类型面、会话 JSONL 格式、配置 schema、权限流程语义、MCP 配置格式
- 破坏性变更必须版本化（`versioned`）+ 自动迁移，禁止静默替换
- 会话 JSONL 带 `version` 字段，加载时自动迁移
- v22 迁移步（2026-09-21 修订注）：shadow-219 词汇 v22（`tool_call_started` 事件
  + `tool_result.duration_ms`）按本合约迁移步机制登记，EVENT-line-only 加法、
  header 恒等
- 上游兼容性基线：固定 provider SDK / API 版本，映射到 owner 模块，port 行为并测试；有意排除项记录
- 契约回归：协议 conformance 扩展为「外部契约回归」（`contract_regression`），变更前跑兼容快照
- SC 清偿修订注（2026-09-22 审计）：迁移步携带 `StepKind` 标记（`HeaderIdentity` |
  `EventRewrite`），读路径全行过单变换 `migrate_session`——「不绕过迁移直读」
  由机器强制：事件级步必须随 `apply_step` 穷尽臂落变换，rollout `read_session`
  接线后按构造生效
- 评审清偿修订注（2026-09-22 当日复审）：`read_list_facts` 与 `read_session`
  双面写实为全部事件行消费者，rollout 接线 `migrate_session` 且事件行借入
  零拷贝；列表面对单变换拒绝的文件（未来版本/畸形头）走 degraded 行映射
  （2026-09-28 rollout 审核 RO-9 修订：未来版本不再折入 `Corrupt` 词汇——
  `read_list_facts` 在迁移前以首行原始 version 门禁返回 `VersionTooNew`，
  与 load 面同一词汇；调用方映射为 degraded `too-new` 行，畸形头仍走
  `Corrupt`。两侧对同一文件的 reason 语义一致化。
  2026-09-28 bff91a2 复审 F-5 修订：门禁收敛为单源 `gate_version` 双面消费，
  列表面在 typed header 解析**之前**以原始 version 门禁——版本超出
  `SessionVersion` u32 宽度的文件降级 `too-new` 行而非被 typed 解析失败
  静默隐藏（两侧一致化延伸到该宽度）；门禁错误携带调用方真实 session_id，
  不再 file_stem 重推导）
- SC 清偿修订注：六冻结面各注守卫落位——permission 冻结流快照（`shadow-execpolicy`
  无通配穷尽 match + 默认策略/`--no-approve` 拦截语义钉，生产装配面由
  `shadow-cli` 模式映射测试钉）、MCP 配置词表快照
  （`shadow-config` 键表/方案集/默认值/声明形态钉）、SDK 由 022 conformance
  套件守（本 crate 只登记）；SDK/permission/MCP 变更同样须登记台账
- 评审清偿修订注（2026-09-28，SD-7 定夺）：SDK 冻结落地——`Surface::Sdk` v1 基线入
  `shipped_changelog`（六面台账齐整），SDK pub 面结构守卫（shadow-sdk
  `tests/sdk_surface.rs`）为该面具名守卫：wire 守卫 = 022 conformance 套件、
  Rust 类型面守卫 = 结构守卫（versioning.rs Surface doc / 本 crate lib.rs 模块 doc /
  doctor 文案随迁归真）；首笔破坏性变更（`handle_rpc` / `ConformanceSuite::run`
  签名，SD-4 定夺）登记 v2
- SC 清偿修订注：`excluded` 有意忽略判定——排除区域取条目首个冒号前缀，
  变更 detail 提及该区域即报 `ignored` 且不影响 `passed`
- SC 清偿修订注：台账版本语义钉死——版本号=该面目标 schema 版本（v1=冻结基线，各面一致），会话双台账 `changelog` 与迁移表以 `(version, kind)` 对相等守卫防静默分叉（`register` 记录常量 `HeaderIdentity`，首个 `EventRewrite` 步落地须同步扩登记面，守卫即镜像强制）
- SC 清偿修订注：版本越界拒绝不截断——`u32::try_from` 失败即 `UnknownVersion`
  （`found` 为 u64 全宽），杜绝 2^32 截断绕过未来版本拒绝；生产读路径
  `VersionTooNew` 错误载荷同宽（u64），错误文案不再折叠
- 评审清偿修订注：畸形 version 拒绝——version 字段存在但非非负整数（负数/
  浮点/字符串/布尔）报 `BadHeader`，不静默折叠为 v0；缺失或 null 仍为 v0 legacy
- SC 清偿修订注：`doctor` 打印冻结面版本与上游基线（只读可见面，退出码仍绑
  config/凭据健康）

- 上游基线覆盖测试去硬编码（2026-10-05 批3c修订，第三方复审 contract N-4）：适配器全覆盖
  断言改 read_dir 枚举 shadow-provider/src 适配器目录（原硬编码三元组使新增适配器逃过
  覆盖检查——测试自身前提失效）

## 边界

### 允许修改
- crates/shadow-contract/**
- crates/shadow-rollout/src/store.rs
- crates/shadow-cli/src/lib.rs
- crates/shadow-cli/tests/cli.rs
- crates/shadow-execpolicy/src/model.rs
- crates/shadow-config/src/lib.rs

### 禁止做
- 不静默替换破坏性契约
- 不绕过 `version` 迁移直接读取旧格式
- 不跳过上游变更回归测试

## 完成条件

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

## 排除范围

- SDK 协议规范本身（合约 022）
- 配置热加载（合约 019）
