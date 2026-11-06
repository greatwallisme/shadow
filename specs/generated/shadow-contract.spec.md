spec: capability
name: "shadow-contract"
tags: [capability]
satisfies: [REQ-SHADOW-023]
---
## 意图

外部契约稳定性（合约 034）。v1 之后六个表面冻结，只能经版本化迁移变更，禁止静默破坏。本 crate 的
价值不在「登记表」本身，而在于**每个面都绑了一个具名守卫**——哪一面的漂移在哪一处变红是明确的：

| 冻结面 | 守卫位置 |
| --- | --- |
| CLI flags 与子命令语义 | 本 crate `cli.rs` 快照 + `regression_report`；活表面门在 `shadow-cli` 的 CLI 合约回归测试 |
| SDK 类型表面 | wire 面 = SDK conformance 套件（022）；Rust 类型面 = `shadow-sdk/tests/sdk_surface.rs` 结构守卫；本 crate 只登记变更 |
| session JSONL 格式 | 本 crate 的迁移链 + 版本钉定断言 |
| 配置 schema | `shadow-config` 的未知键硬报错 + 本 crate 登记 |
| 权限流语义 | `shadow-execpolicy` 的冻结流快照 |
| MCP 配置格式 | `shadow-config` 的配置词表快照 |

三条机制：`cli.rs` 按名字集合比对（重复名会让比对命中错误副本而掩盖另一副本的漂移，所以唯一性
自检是前置条件）；`versioning.rs` 要求每个破坏性变更带版本号与自动迁移说明，两个会话台账（面向
用户的 changelog 与面向加载的迁移表）必须携带同一批 `(version, kind, description)`——描述分叉过
几天才被发现，所以描述也进比对；`migration.rs` 加载时迁移，事件级步由 `StepKind::EventRewrite`
标记并携带变换，未命中行保持借用零拷贝。

迁移的拒绝语义是硬边界：未来版本、超 u32 的版本、存在但非整数的 version 全部拒绝（折叠成 v0 会
让守卫形同不存在），只有**缺失**的 version 才是 v0 遗留文件。`upstream.rs` 是同一思路对上游：
钉住的 API 版本映射到 owner 模块，`excluded` 区变更记「有意忽略」，未映射漂移即失败——适配器集合
从文件系统枚举，不是写死名单（写死名单让新适配器天然逃过门）。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-contract/**：src/{cli,versioning,migration,upstream,lib}.rs 与 tests/contract.rs

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁在未登记 changelog 的情况下改冻结表面（新增命令、改 flag 语义、改 wire 格式都必须登记）
- 禁迁移链出现版本空洞或重复（会让合法旧会话变成「无迁移路径」或使走链顺序相关）
- 禁 changelog 与迁移表的 `(version, kind, description)` 三元组不一致
- 禁 `EventRewrite` 步缺少变换，或变换挂在 header-identity 步上
- 禁把事件级变换作用到未命中的行（未命中行必须保持借用零拷贝）
- 禁对未来/超界/畸形 version 做截断、折叠或静默跳过
- 禁上游漂移无 owner 映射时让门通过（未映射即失败）
- 禁冻结快照里出现重复命令名或重复 provider（会让比对命中错误的副本而掩盖真实漂移）

## 完成条件

<!-- 来源: shadow-034-contract-freeze -->

### Rule: contract-cli — CLI 冻结表面

场景: 漂移双向可比对
  测试:
    过滤: test_regression_report_detects_drift
    层级: 集成
  假设 冻结快照自身与改过 flag、加过命令的三个副本
  当 比对
  那么 与自己比对兼容；删 flag 报 flags 变更；新增命令报不兼容（必须走版本化发布）

场景: 冻结表命令名唯一
  测试:
    过滤: test_cli_surface_has_unique_command_names
    层级: 单元
  假设 冻结命令表
  当 收集命令名并去重
  那么 表非空且名字互不重复（重名会让比对命中错误副本而掩盖另一副本的漂移）

<!-- 来源: shadow-034-contract-freeze -->

### Rule: contract-session-ledger — 会话迁移台账

场景: 版本连续且唯一（critical）
  标签: critical
  测试:
    过滤: test_session_migration_versions_are_contiguous_and_unique
    层级: 单元
  假设 会话迁移链
  当 收集版本号排序
  那么 非空、从 1 起连续无洞无重复，且链头等于 `CURRENT_SESSION_VERSION`

场景: 两个台账三元组一致（critical）
  标签: critical
  测试:
    过滤: test_shipped_changelog_matches_migration_registry
    层级: 单元
  假设 面向用户的 changelog 与面向加载的迁移表
  当 比较会话表面的 `(version, kind, description)` 三元组
  那么 两份完全一致，迁移表的版本集恰为 `1..=CURRENT`（描述分叉也会转红）

场景: 出厂 changelog 携带真实基线
  测试:
    过滤: test_shipped_changelog_registered
    过滤: test_breaking_change_versioned
    层级: 单元
  假设 出厂的 changelog；以及一次没有迁移说明的破坏性变更登记与一次带说明的登记
  当 查询最新版本并登记
  那么 会话与 CLI 两个表面的最新版本等于钉定值，且会话迁移已登记；空说明登记被拒，合法登记成功后
    旧版本可按步迁移

场景: 事件级步与变换成对
  测试:
    过滤: test_event_rewrite_kind_implies_transform_invariant
    层级: 守卫
  假设 出厂迁移表
  当 逐条检查 `StepKind`
  那么 `EventRewrite` 标记与变换的存在性严格等价（有标记必有变换，无标记必无变换）

<!-- 来源: shadow-034-contract-freeze -->

### Rule: contract-migration — 会话加载迁移

场景: v0 头部迁移且事件逐字保留（critical）
  标签: critical
  测试:
    过滤: test_session_format_migration
    层级: 集成
  假设 一个无 model 字段的 v0 头行与一条用户消息行
  当 迁移整份文件
  那么 头行版本升到当前版本，事件行逐字不变

场景: 未来版本拒绝
  测试:
    过滤: test_unknown_version_rejected
    层级: 单元
  假设 版本为 `CURRENT + 1` 的头行
  当 迁移
  那么 返回错误且文案含「newer than supported」

场景: 超 u32 版本不截断
  测试:
    过滤: test_header_version_truncation_rejected
    层级: 单元
  假设 版本为 u32 上限加一与加二的头行
  当 迁移
  那么 返回 `UnknownVersion` 且带上原始超界值（绝不折成 0 再跑整条迁移链）

场景: 畸形版本拒绝、缺失版本仍是 v0
  测试:
    过滤: test_header_malformed_version_rejected
    层级: 单元
  假设 版本写成负数、小数、字符串、布尔，以及完全不写版本
  当 迁移
  那么 前四种返回 `BadHeader`；缺失版本按 v0 遗留文件正常迁移

场景: model 为空时对每个文件版本都归一
  测试:
    过滤: test_model_null_normalizes_for_every_file_version
    过滤: test_model_null_post_pass_is_unconditional_not_a_step
    层级: 单元
  假设 版本分别为 0、1、5、17 与当前版本的头部，且 `model: null`
  当 迁移并解析
  那么 每个版本都解析出空串 model；当前版本文件应用零步却仍被归一（证明它是无条件后处理而非某一步的副作用）

场景: 事件级变换折叠应用且未命中零拷贝
  测试:
    过滤: test_event_rewrite_step_transform_folds_every_event_line
    层级: 单元
  假设 一份合成迁移表（两步事件改写，后步看到前步输出）与三条行（头、会被改的事件、无关事件）
  当 迁移
  那么 应用步为对应两行，改后的行是链输出（后步在前步结果上继续），无关行保持借用（零拷贝）

场景: v1 头部经加法步迁移
  测试:
    过滤: test_session_version_two_registered_and_v1_loads
    层级: 集成
  假设 v1 头行
  当 迁移并查询 changelog
  那么 v2 扩展已登记，v1 头部经恒等步迁到当前版本且头部内容保留

场景: 退役事件改写不携带内部编号
  测试:
    过滤: test_retired_skill_denied_rewrite_carries_no_internal_id
    层级: 集成
  假设 一条携带 `skill_tool_denied` 的旧事件行
  当 迁移到当前版本
  那么 该行被改写成 `debug_trace` 且保留 seq；改写文案只描述历史事实，不含合约编号或需求编号

场景: v2 头部经恒等步全链迁移（critical）
  标签: critical
  测试:
    过滤: test_session_version_three_registered_and_v2_loads
    过滤: test_session_version_three_registered_and_v2_loads_216
    层级: 集成
  假设 v2 头行
  当 迁移
  那么 版本走到当前值，沿途各加法扩展（bash_exec / turn_usage / 整块文本 / 压缩摘要 / 图像引用 /
    钩子记录 / 子代理可观测 / 缓存 / 恢复面 / 检查点 / 部分压缩 / 诊断 / 启动画像 / 流重试 等）都已登记

场景: v5 之后各版本登记与类型往返
  测试:
    过滤: test_session_version_registration_ledger_roundtrip
    过滤: test_session_version_registration_ledger_roundtrip_216
    层级: 集成
  假设 两个台账与一批 v6 起引入的事件类型
  当 迁移并做 snake_case serde 往返
  那么 版本以字面量钉定（这些就是逐步迁移步），类型往返一致，合成的未来版本头返回 `VersionTooNew`

场景: v12 头部应用 v13 及其后全部步
  测试:
    过滤: test_session_version_v13
    过滤: test_session_version_v13_216
    层级: 集成
  假设 v12 头行
  当 迁移
  那么 应用步恰为 v13 到当前版本的完整序列，头部版本走到当前值

场景: v7 文件迁移且加法形态缺席可读
  测试:
    过滤: test_v7_session_migrates_to_v8_untouched
    过滤: test_v7_session_migrates_to_v8_untouched_216
    层级: 集成
  假设 一份 v7 文件（无图像字段、无钩子记录、无子代理记录）
  当 迁移
  那么 头部版本升到当前值、事件行逐字保留；图像引用形态本身也能被当前读取面正常反序列化

场景: v10 文件逐字节不变
  测试:
    过滤: test_v10_session_reads_unchanged
    层级: 集成
  假设 一份 v10 文件（无 origin 键）
  当 迁移并读取
  那么 事件行逐字节相同，缺失的 origin 读成空（加法字段缺席即 None）

场景: v21 文件在 v22 读取面加载
  测试:
    过滤: test_v21_file_loads_under_v22
    层级: 集成
  假设 v21 头行与一条不带时长的工具结果
  当 迁移
  那么 头部版本走到当前值、事件逐字保留，缺失的 `duration_ms` 反序列化为空（不造假零）

场景: v22 加法步登记与往返
  测试:
    过滤: test_session_version22_registration_and_roundtrip
    层级: 集成
  假设 v22 步与 `tool_call_started` / 带时长的 `tool_result` 两类行
  当 迁移并查询
  那么 步已登记且说明里点出该类型，两类行逐字通过迁移，合成未来版本头被拒

场景: v23 加法步登记与往返
  测试:
    过滤: test_session_version23_registration_and_roundtrip
    层级: 集成
  假设 v23 步与技能激活 / 技能工具拒绝两类行
  当 迁移并查询
  那么 步已登记且说明里点出两类类型，changelog 会话表面最新版本等于当前值

场景: v27 步与未来头拒绝
  测试:
    过滤: test_wire_v27_migration_and_probe
    层级: 集成
  假设 v27 步（lua 运行报告类型）与一个未来版本头
  当 迁移
  那么 步说明点出该类型，changelog 走到当前值，未来头返回 `UnknownVersion`

场景: 后续加法步逐个登记
  测试:
    过滤: test_v28_registered_in_migration_chain
    过滤: test_v29_registered_in_migration_chain
    过滤: test_v30_registered_in_migration_chain
    过滤: test_v32_registered_in_migration_chain
    层级: 集成
  假设 工作目录变更、工具结果 notice 字段、钩子重唤醒、资源告警四个加法步
  当 查询两个台账并迁移各自版本的头部
  那么 每步在两个台账里都登记且说明点出对应类型/字段；旧版本头部沿恒等步前移；更新的头部被判版本过新

<!-- 来源: shadow-034-contract-freeze -->

### Rule: contract-upstream — 上游兼容基线

场景: owner 路径存在且覆盖全部适配器
  测试:
    过滤: test_upstream_baseline_owners_exist_and_cover_adapters
    层级: 集成
  假设 基线表与 `shadow-provider/src` 下的适配器集合
  当 校验
  那么 每个 owner 路径都真实存在，且适配器集合（从文件系统枚举，不是硬编码名单）被基线完全覆盖
    （未覆盖的适配器按定义是未跟踪漂移）

场景: 漂移映射到 owner 或被报告为未映射
  测试:
    过滤: test_upstream_change_mapped
    过滤: test_upstream_regression_fails
    层级: 单元
  假设 一次 openai 字段改名、一次全新 provider 的行为漂移
  当 跑回归
  那么 前者映射到 openai 适配器 owner 且门通过；后者未映射、门失败并记 unmapped

场景: 排除区变更有意忽略
  测试:
    过滤: test_upstream_excluded_area_reported_ignored
    层级: 单元
  假设 排除区（openai 的 `/v1/responses`）内的一次上游变更，以及排除区外的一次变更
  当 跑回归
  那么 前者记为「有意忽略」且不失败；后者映射到 owner

场景: 基线 provider 唯一
  测试:
    过滤: test_upstream_baselines_have_unique_providers
    层级: 单元
  假设 基线表
  当 收集 provider 名并去重
  那么 表非空且 provider 互不重复（回归解析取首个匹配，重名会让后一条静默失效）
