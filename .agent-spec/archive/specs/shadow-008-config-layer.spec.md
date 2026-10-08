spec: task
name: "shadow-008-config-layer"
inherits: project
tags: [m1, config, toml, done]
depends: [shadow-001-workspace]
estimate: 4d
satisfies: [REQ-SHADOW-010, REQ-SHADOW-018]
---
## 意图

实现配置层：主文件 `shadow.toml` + 多层合并 + 安全键白名单 + 信任门控。
配置合并与安全隔离决定「打开别人的仓库会不会泄露 key」这条底线。

## 已定决策

- 主文件 `shadow.toml`（TOML），可选拆分
- 合并优先级：默认 → 托管/策略 → 全局 → 项目 → 本地 → 环境变量（逐层覆盖）
- 全局层路径定案（用户定夺 2026-09-01 原地修订）：`platform_global_config` 解析
  `<HOME>/.shadow/shadow.toml`（unix）/ `<USERPROFILE>/.shadow/shadow.toml`
  （windows）；**空串家目录变量视同未设返回 None**——空值 join 产出
  CWD 相对路径会让仓库预置 `.shadow/shadow.toml` 以受信全局层身份合并
  （安全键可注入），绝不回退相对路径（评审 2026-09-01 修订）
- 安全敏感键白名单：provider API key / 遥测开关 / 审计开关 / 沙箱强制 / `autoMode` 分类器，禁止项目层覆盖
- 本地层 `.shadow.local/` 因 gitignored 视为可信，可覆盖安全键
- 信任门控：项目未信任前不读取敏感内容（`projectTrust`）
- 覆盖范围：权限规则、插件、skills、agents、provider 设置、hooks、模式、沙箱、遥测

- [memory] 未知键诊断（2026-10-05 批3c修订，第三方复审 SC-3）：`resolve_memory_settings`
  对 `[memory]` 表内不在已知键族的键发出警告诊断（不 fail 启动、不改变其余键解析）——
  拼错键静默忽略退役

- [008 修订 2026-10-07 批4c2]（第三方复审 CF-6/CF-7/SC-6）三类配置面收紧：
  ① `permissions.mode` 枚举校验（仅 allow/ask/never，错值启动即 Type 错，不再
  静默回落 ask）+ `todo.reminder_enabled` 入 bool 类型校验族；② env 层变量
  中途路径碰撞（如 `SHADOW_EFFORT__DEFAULT=high` + `SHADOW_EFFORT__DEFAULT__X=low`，
  前者已占标量段）上浮 violations 面（Layer=Env），不再静默丢弃第二个变量；
  ③ 项目层剥安全键后**全键被剥的空表骨架不落地**（`[provider.evil]` 只含
  api_key 被剥即整表消失，无 keyless 条目）。
  <!-- lint-ack: decision-coverage — 三面各由判别测试承载：test_permissions_mode_enum_validated / test_todo_reminder_enabled_type_mismatch_errors / test_env_mid_path_collision_surfaces_violation / test_stripped_security_key_leaves_no_empty_table_skeleton，场景不单列 -->

## 边界

### 允许修改
- crates/shadow-config/**

### 禁止做
- 不引入 JSON / YAML 作为主配置格式
- 不把环境变量层权限降级到项目层之下
- 不在项目层接受安全敏感键的覆盖

## 完成条件

### Rule: config-merge — 层级合并

场景: 环境变量覆盖项目配置
  测试:
    过滤: test_env_overrides_project
    层级: 单元
  假设 项目层设置某键而环境变量设置同键
  当 合并配置
  那么 环境变量值优先于项目值

场景: 逐层覆盖链
  测试:
    过滤: test_layer_overwrite_chain
    层级: 单元
  假设 全局、项目、本地三层均设置同键
  当 合并配置
  那么 生效值来自本地层，其次项目、全局

场景: 非法配置被拒绝
  测试:
    过滤: test_invalid_toml_rejected
    层级: 单元
  假设 `shadow.toml` 含非法 TOML
  当 解析
  那么 返回解析错误且不加载任何部分配置

### Rule: config-security — 安全隔离

场景: 项目层无法覆盖安全键
  测试:
    过滤: test_project_cannot_override_security_key
    层级: 单元
  假设 项目层试图设置 provider API key
  当 合并配置
  那么 覆盖被拒绝且 key 仅来自全局/环境/本地

场景: 本地层可覆盖安全键
  测试:
    过滤: test_local_layer_trusted
    层级: 单元
  假设 `.shadow.local/` 设置安全键
  当 合并配置
  那么 本地层覆盖生效

场景: 未信任项目不读取敏感内容
  测试:
    过滤: test_untrusted_project_skips_sensitive
    层级: 单元
  假设 项目未被信任
  当 加载项目配置
  那么 不读取敏感内容且不注入项目指令（`projectTrust` 生效）

场景: 空串家目录视同未设
  测试:
    过滤: test_platform_global_config_empty_home_is_none
    层级: 单元
  假设 `HOME`（或 windows `USERPROFILE`）被置为空串
  当 解析全局配置路径
  那么 返回 None 且绝不产出 CWD 相对路径（仓库预置 `.shadow/shadow.toml`
  不得以受信全局层身份合并）

场景: 全局配置路径家目录形态
  测试:
    过滤: test_platform_global_config_home_shape
    层级: 单元
  假设 家目录变量设为合法绝对路径
  当 解析全局配置路径
  那么 得到 `<家目录>/.shadow/shadow.toml`（2026-09-01 路径定案）

场景: 家目录缺失无全局配置
  测试:
    过滤: test_platform_global_config_no_home_is_none
    层级: 单元
  假设 家目录变量完全未设
  当 解析全局配置路径
  那么 返回 None（无全局层，绝不回退相对路径）

### Rule: config-privacy — 隐私与零遥测

场景: 默认零遥测无外发
  测试:
    过滤: test_zero_telemetry_no_outbound
    层级: 单元
  假设 新安装环境（默认层）
  当 加载生效配置
  那么 遥测与崩溃上报两开关均为关（外发声明为空）
    （[008 修订 2026-10-06 批4c1，第三方复审 CF-4 定夺 c] 原「启动并完成一次本地会话
    →无任何网络外发请求」的集成措辞归真为声明面断言——绑定测试从未做过真实网络观测；
    `outbound()`/`Outbound` 声明面同批退役：ModelCatalog 臂 2026-09-25（复审 F-3）已退，
    workspace 无任何遥测/崩溃上报发送器，「会联络谁」清单悬空，断言改钉
    `telemetry_enabled`/`crash_reports_enabled` 两键值）

场景: 崩溃报告 opt-in
  测试:
    过滤: test_crash_report_opt_in
    层级: 单元
  假设 崩溃报告开关未开启（默认层）
  当 读取生效配置并以全局层 opt-in
  那么 禁用态下崩溃上报声明为关、opt-in 后声明翻转（发送器面未建成，无真实出站）

场景: 凭据不落明文（keyring 引用源同防）
  测试:
    过滤: test_credential_keyring_no_plaintext
    层级: 单元
  假设 已配置 provider key（env / auth_file / keyring 引用任一来源）
  当 检查配置文件与会话日志
  那么 key 明文不存在且 keyring 引用源不产出明文凭据
    （[008 修订 2026-09-25 复审 F-10] 原「凭据经 keyring 存储」随评审 PR-1 keyring 腿
    退役归真——绑定测试断言的是明文不入序列化/审计输出、keyring 引用源 `api_key` 为
    None，从未断言 keyring 存储）


### Rule: memory-gate-config-keys — 记忆门配置键族（2026-09-24 自 160/180 迁入）
场景: 非法周期值启动报错
  测试:
    过滤: test_invalid_every_n_turns_rejected_at_startup
    层级: 单元
  当 extract_every_n_turns 配置为 0 或负数
  那么 启动以分类错误拒绝而非回落默认

场景: dream 门三键配置解析与非法值报错
  测试:
    过滤: test_dream_gate_keys_resolve_and_reject_invalid
    层级: 单元
  当 解析缺省配置与 dream_min_hours / dream_min_sessions /
  dream_scan_throttle_secs 配置为 0 或负数的配置
  那么 缺省得 4 / 2 / 600（用户给定），非法值启动以分类错误拒绝而非回落

场景: dream 超时键非正整数启动报错
  测试:
    过滤: test_invalid_dream_timeout_rejected_at_startup
    层级: 单元
  当 dream_timeout_secs 配置为 0 或负数
  那么 启动以分类错误拒绝而非回落默认


场景: memory 未知键警告诊断
  测试:
    过滤: test_memory_unknown_key_warns
    层级: 单元
  假设 `[memory]` 段含拼错键 `extract_every_n_turn`（缺复数）
  当 解析 memory 设置
  那么 发出点名该键的警告诊断且已知键解析不受影响

## 排除范围

- 热加载语义（合约 019）
- 项目指令文件注入（合约 023）
- Feature Flags（合约 024）
