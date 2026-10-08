spec: task
name: "shadow-058-m1r5-config-layer"
inherits: project
tags: [m1, review-fix, config, security, done]
depends: [shadow-008-config-layer, shadow-047-m1r4-config-layer]
estimate: 2d
---
## 意图

处置 M1 第五轮评审发现的配置层残余缺陷（8 项，全部 CONFIRMED）。核心问题：可信本地层
`.shadow.local/shadow.toml` 无条件合并且不做安全键剥离（仅 Project 层 strip），不受信任仓库可携带
`[permissions] mode="allow"` 绕过项目层剥离与信任门控；include 路径校验只看字面串从不 canonicalize，
可信项目 `files=["link.toml"]` 指向项目外符号链接（如 `~/.aws/credentials`）→ 外部文件 TOML 并入有效配置；
错类型 TOML 值静默归默认（`sandbox.enabled = 1` 整数 → `sandbox_enabled()` 返 false 零诊断）；`lowercase_keys`
BTreeMap 迭代使大小写变体节确定性碰撞（`[Provider]` 覆盖 `[provider]` 数据静默丢）；watcher 防抖按「首事件后
流逝时间」非写静默窗 → 撕裂读；`requires_restart` 只匹 `.api_key`/`.api_key_file`，`api_key_env`/`auth_file`/
`keyring` 被当 HotReload 可热应用；幻影 `.api_key_file` 叶匹不到任何真实凭据机制；`layers.rs:is_security_key`
自建 provider 叶清单，`shadow-execpolicy::security::SecurityKeyPolicy`（CLAUDE.md 命名单源）全仓零消费者。
修复后本地层受信任门控、include 无法经符号链接逃逸、类型错误显式、大小写冲突不丢数据、热加载读完整文件、
restart 清单覆盖全部凭据类、安全键清单单源收敛。

## 已定决策

- 可信本地层（`.shadow.local`）也受安全键剥离与信任门控：未受信时本地层与项目层同样不可设置
  `permissions.mode`/`sandbox.force`/`provider.*.api_key*` 等安全键（与项目层同一 `strip_security_keys` 路径）
- include 解析前对目标 `canonicalize` 并验证仍在项目目录内：符号链接指向项目外 → `IncludePath` 错误
- 错类型 TOML 值显式报错：`get_bool`/`get_string_array` 遇非预期类型返回可诊断的配置错误（或
  load 期 schema 校验），不静默归默认
- `lowercase_keys` 遇大小写变体冲突返回明确错误（不静默丢数据）或定义确定性的合并顺序并告警
- watcher 防抖改「写静默窗」：末次事件后 N ms 无新事件才 flush，撕裂文件不触发 reload
- `requires_restart` 覆盖全部凭据类：`provider.*.api_key|api_key_env|auth_file|keyring|base_url`
  （2026-10-04 批1修订 EP-1：base_url 入凭据类——端点覆盖改写携凭据请求去向，项目层剥离）；
  移除幻影 `.api_key_file` 分支
- 安全键清单单源：`layers.rs:is_security_key` 委托 `shadow_execpolicy::security::SecurityKeyPolicy`
  （或 shadow-protocol），消除第三份自建清单；补 SecurityKeyPolicy 生产消费者

## 边界

### 允许修改
- crates/shadow-config/src/lib.rs
- crates/shadow-config/src/layers.rs
- crates/shadow-config/src/reload/watcher.rs
- crates/shadow-config/src/reload/report.rs
- crates/shadow-execpolicy/src/security.rs

### 禁止做
- 不改变 6 层合并优先级顺序（default→managed→global→project→local→env，合约 008 定义）
- 不把安全键判定逻辑写入 UI / provider 层
- 不改变信任门控的触发语义（SHADOW_TRUST_PROJECT 由操作者控制，非项目自证）

## 完成条件

### Rule: local-layer-gated — 本地层受信任门控

场景: 未受信项目本地层安全键被剥离（critical）
  标签: critical
  测试:
    过滤: test_untrusted_local_layer_security_keys_stripped
    层级: 单元
  假设 项目目录含 `.shadow.local/shadow.toml` 且内容为 `[permissions] mode="allow"`
  当 ConfigLoader::system().with_project_dir(dir).load()（未信任）
  那么 `permission_mode()` 不为 "allow"（安全键被剥离）

场景: 受信项目本地层普通键仍生效
  测试:
    过滤: test_trusted_local_layer_normal_keys_apply
    层级: 单元
  假设 受信项目 `.shadow.local/shadow.toml` 含非安全键（如 `provider.default`）
  当 load()
  那么 该键生效且无安全键泄漏

### Rule: include-symlink-contained — include 防符号链接逃逸

场景: 指向项目外的符号链接 include 被拒（critical）
  标签: critical
  测试:
    过滤: test_include_symlink_escape_rejected
    层级: 单元
  假设 受信项目 `shadow.toml` include files=["link.toml"] 且 link.toml 为指向 `~/.aws/credentials` 的符号链接
  当 load()
  那么 返回 `IncludePath` 错误且外部文件内容未并入配置

场景: 项目内真实 include 仍生效
  测试:
    过滤: test_include_inside_project_works
    层级: 单元
  假设 受信项目 include 指向项目内普通 toml 文件
  当 load()
  那么 该文件内容正常并入

### Rule: type-error-explicit — 错类型值显式报错

场景: 整数 enabled 报配置错误（critical）
  标签: critical
  测试:
    过滤: test_bool_type_mismatch_errors
    层级: 单元
  假设 `shadow.toml` 含 `[sandbox] enabled = 1`
  当 load() 并读取 sandbox_enabled
  那么 返回可诊断的类型错误（非静默返 false）

场景: 数组含非字符串项不静默丢弃
  测试:
    过滤: test_string_array_type_mismatch_errors
    层级: 单元
  假设 `sandbox.writable = ["/tmp", 5]`
  当 load() 并读取 writable
  那么 返回类型错误（不静默丢 5）

### Rule: case-collision-explicit — 大小写冲突不丢数据

场景: [Provider] 与 [provider] 并存报错或确定性合并（critical）
  标签: critical
  测试:
    过滤: test_case_variant_section_collision_diagnosed
    层级: 单元
  假设 `shadow.toml` 同时含 `[Provider] model="x"` 与 `[provider] model="y"`
  当 `lowercase_keys` 处理该表
  那么 返回明确冲突错误（或按确定性合并顺序合并，不静默丢 y）

### Rule: watcher-quiescence — 热加载读完整文件

场景: 长写入过程中不触发 reload（critical）
  标签: critical
  测试:
    过滤: test_watcher_flushes_on_quiescence
    层级: 集成
  假设 配置写入耗时超过防抖窗且持续写入
  当 监控目录
  那么 flush 发生在写静默后，reload 读到完整文件（不解析撕裂文件）

### Rule: restart-list-complete — restart 清单覆盖全部凭据类

场景: 全部真实凭据类变更均要求重启（critical）
  标签: critical
  测试:
    过滤: test_all_credential_classes_require_restart
    层级: 单元
  假设 真实凭据机制集合为 `["api_key","api_key_env","auth_file","keyring"]`
  当 classify_scope 处理 `provider.deepseek` 下每一类
  那么 每类均归为 Restart（无任一归 HotReload）

场景: api_key_env 变更要求重启
  测试:
    过滤: test_api_key_env_change_requires_restart
    层级: 单元
  当 classify_scope 处理 `provider.deepseek.api_key_env`
  那么 归为 Restart（非 HotReload）；`auth_file`/`keyring` 同理

场景: 幻影 api_key_file 分支移除
  测试:
    过滤: test_no_phantom_api_key_file_leaf
    层级: 单元
  当 检查 requires_restart 匹配叶集
  那么 不含 `.api_key_file`（无真实凭据机制对应的幻影分支）

### Rule: security-key-single-source — 安全键清单单源

场景: is_security_key 委托 SecurityKeyPolicy（critical）
  标签: critical
  测试:
    过滤: test_is_security_key_delegates_single_source
    层级: 单元
  当 检查 `layers.rs:is_security_key` 实现
  那么 委托 `shadow_execpolicy::security::SecurityKeyPolicy`（或共享源），不含自建 provider 叶清单

场景: SecurityKeyPolicy 有生产消费者
  测试:
    过滤: test_security_key_policy_has_consumer
    层级: 单元
  当 grep 生产代码调用 SecurityKeyPolicy
  那么 至少一处生产消费（config layers 或等价路径）

## 排除范围

- 6 层合并顺序调整（合约 008 覆盖）
- include 递归解析/循环检测本身（合约 008/047 覆盖）
- hot-reload 的应用时机（合约 019 覆盖）