spec: capability
name: "shadow-config"
tags: [capability]
---

## 意图

shadow.toml 配置合并/安全/热重载的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-008-config-layer -->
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

<!-- 来源: shadow-008-config-layer -->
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

<!-- 来源: shadow-008-config-layer -->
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

<!-- 来源: shadow-008-config-layer -->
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

<!-- 来源: shadow-019-config-hot-reload -->
### Rule: reload-trigger — 触发

场景: watch 自动重载接线生效（critical）
  （2026-09-11 修订：原「watch 自动重载」场景的无重复触发子句拆至纯核场景——
    墙钟集成层证明该精确计数是调度假设，>200ms 停顿下合法分裂）
  标签: critical
  测试:
    过滤: test_watch_auto_reload
    层级: 集成
  假设 修改一个 skill 文件
  当 watch 监听到变更（稳定阈值后）
  那么 变更被上报且归因到该文件，drain 窗口内任何再报仍为同文件
    （异路径幻影才是缺陷）

场景: 防抖合并无重复触发（注入时钟确定性）
  测试:
    过滤: test_debounce_core_coalesces_burst_into_one_report
    层级: 单元
  假设 窗内两次写（注入时钟相隔 5ms，防抖 200ms）
  当 静默 tick 依注入时间推进
  那么 窗内零中途上报、阈值后恰好一次（批内去重）、其后静默零再报

场景: 长写者不中途上报与分裂双窗各报一次
  测试:
    过滤: test_debounce_core_long_writer_never_flushes_mid_write
    层级: 单元
  假设 事件间隔恒小于防抖窗的长写者与间隔超窗的两段 burst（注入时钟）
  当 静默 tick 推进
  那么 长写者写入期间零上报（不读半文件）、停笔后恰好一次；
    分裂成两窗时每窗各恰好一次、无第三次

场景: 防抖批内多路径去重与再武装
  测试:
    过滤: test_debounce_core_tracks_distinct_paths_in_one_window
    层级: 单元
  假设 同窗多路径事件与 flush 后同路径再写（注入时钟）
  当 静默 tick 推进
  那么 每路径按首见序各出现一次；flush 后新事件重新武装新窗

场景: /reload 手动重载
  测试:
    过滤: test_manual_reload
    层级: 集成
  假设 运行中的会话
  当 执行 `/reload`
  那么 输出新增/修改/删除的变更摘要

<!-- 来源: shadow-019-config-hot-reload -->
### Rule: reload-scope — 作用域

场景: 权限键即时生效
  测试:
    过滤: test_permission_keys_apply_immediately
    层级: 集成
  假设 修改 `shadow.toml` 权限类键
  当 重载
  那么 下一项权限决策立即生效

场景: 进行中子代理不打断
  测试:
    过滤: test_running_subagent_not_interrupted
    层级: 集成
  假设 一个运行中的子代理
  当 重载 agent 定义
  那么 子代理按旧定义跑完，下次 spawn 用新定义

场景: 缓存前缀重建
  测试:
    过滤: test_cache_prefix_rebuild_on_reload
    层级: 单元
  假设 工具集或系统提示变更
  当 重载
  那么 下一轮请求 `prefix_rebuild` 且变更归因可诊断

<!-- 来源: shadow-019-config-hot-reload -->
### Rule: reload-report — 报告与安全

场景: 变更摘要输出
  测试:
    过滤: test_reload_change_summary
    层级: 单元
  假设 变更了 1 个 skill、删除 1 个 agent
  当 执行 `/reload`
  那么 摘要含 1 新增 1 删除

场景: 无效变更被拒绝
  测试:
    过滤: test_invalid_change_rejected
    层级: 单元
  假设 一个非法 skill frontmatter 变更
  当 重载
  那么 变更被拒绝且旧定义保持生效

场景: 大小写变体键分类归一
  测试:
    过滤: test_reload_classifies_case_variant_keys_normalized
    层级: 单元
  假设 shadow.toml 以 `[Sandbox]` 大小写变体书写
  当 reload 计算变更分类
  那么 该键判为 restart 作用域（与装载层小写化语义一致，非热加载）

<!-- 来源: shadow-041-m1r3-reuse-cleanup -->
### Rule: fnv1a-single-source — 哈希实现单源

场景: 四 crate 调用同一实现
  测试:
    过滤: test_fnv1a_single_source
    层级: 单元
  假设 检查 shadow-core / shadow-flags / shadow-instructions / shadow-lua 的源码
  当 搜索 `fn fnv1a` 定义
  那么 生产代码中仅存在一处定义，其余 crate 引用共享实现

场景: 全仓常数针扫描封死任意命名的第二份副本（2026-09-22 评审修订）
  测试:
    过滤: test_fnv1a_single_source
    层级: 守卫
  假设 全 workspace 的 Rust 源码（测试段除外）
  当 守卫以 FNV offset basis 与 prime 常数为针递归扫描
  那么 仅 shadow-protocol/src/hashing.rs 生产段携带该常数（config 的
    fingerprint 副本已委托 `shadow_protocol::fnv1a`，任意命名的新副本一律红灯）

场景: 哈希输出不变
  测试:
    过滤: test_fnv1a_output_unchanged
    层级: 单元
  假设 输入字节序列 "shadow-prefix"
  当 调用共享 `fnv1a`
  那么 输出等于重构前的既定值（字节稳定契约）

<!-- 来源: shadow-041-m1r3-reuse-cleanup -->
### Rule: redaction-traversal-single-source — 脱敏遍历单源

场景: config/audit 共用遍历
  测试:
    过滤: test_redaction_traversal_single_source
    层级: 单元
  假设 检查 shadow-config 与 shadow-audit 的脱敏实现
  当 搜索递归键匹配遍历
  那么 两处均调用 `shadow-protocol` 的共享遍历函数而非各自维护

场景: 脱敏结果一致
  测试:
    过滤: test_redaction_output_consistent
    层级: 单元
  假设 同一敏感键集分别经 config 显示路径与 audit 导出路径
  当 比较脱敏结果
  那么 两处输出均为 `<redacted>` 且行为一致

<!-- 来源: shadow-047-m1r4-config-layer -->
### Rule: include-trust-gated — include 受信任门控

场景: 不可信项目 include 被拒绝（critical）
  标签: critical
  测试:
    过滤: test_untrusted_project_include_rejected
    层级: 集成
  假设 不可信项目 shadow.toml 含 `[include] files = ["/home/user/.aws/credentials"]`
  当 加载配置
  那么 不读取该绝对路径且返回明确错误或被忽略，配置不泄露其内容

场景: include 拒绝 `..` 逃逸
  测试:
    过滤: test_include_traversal_rejected
    层级: 集成
  当 include 路径含 `../` 逃逸到配置根外
  那么 被拒绝

场景: 同目录 include 正常
  测试:
    过滤: test_include_same_dir_ok
    层级: 集成
  当 include 同目录下合法 TOML 文件
  那么 正常合并

<!-- 来源: shadow-047-m1r4-config-layer -->
### Rule: env-merge-structure-safe — env 合并不破坏表结构

场景: SHADOW_PROVIDER 不整表替换（critical）
  标签: critical
  测试:
    过滤: test_env_single_segment_does_not_clobber_table
    层级: 单元
  假设 已配置 `provider.default` 与 `provider.deepseek.api_key`
  当 设置 `SHADOW_PROVIDER=deepseek` 并加载
  那么 `provider` 表结构保持，`provider.default` 与 api_key 不被清空

场景: env 合并顺序确定
  测试:
    过滤: test_env_merge_deterministic_order
    层级: 单元
  当 设置 `SHADOW_PROVIDER` 与 `SHADOW_PROVIDER__DEFAULT` 两变量
  那么 结果与设置顺序无关（确定性）

<!-- 来源: shadow-047-m1r4-config-layer -->
### Rule: empty-env-unset — 空 env 视为未设置

场景: 空 API key env 不产生空 key（critical）
  标签: critical
  测试:
    过滤: test_empty_env_api_key_ignored
    层级: 单元
  假设 设置 `SHADOW_PROVIDER__DEEPSEEK__API_KEY=`（空值）
  当 查询 api_key
  那么 返回未设置（回退下一层），不返回空字符串

<!-- 来源: shadow-047-m1r4-config-layer -->
### Rule: case-consistency — 大小写变体可诊断

场景: 大小写变体配置不再静默失效
  测试:
    过滤: test_case_variant_config_visible_or_diagnosed
    层级: 单元
  假设 配置含 `[Provider.DeepSeek] api_key`
  当 查询 `provider.deepseek.api_key`
  那么 命中或产生明确诊断，不静默缺失

<!-- 来源: shadow-047-m1r4-config-layer -->
### Rule: env-allowlist — 配置树不注入无关键

场景: SHADOW_POLICY_FILE 不成为配置键（critical）
  标签: critical
  测试:
    过滤: test_operational_env_not_injected_as_config_key
    层级: 单元
  假设 设置 `SHADOW_POLICY_FILE=/etc/shadow/policy.toml`
  当 加载配置
  那么 配置树不含顶层 `policyfile` 键，且该变量仍被作为操作参数消费

<!-- 来源: shadow-058-m1r5-config-layer -->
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

<!-- 来源: shadow-058-m1r5-config-layer -->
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

<!-- 来源: shadow-058-m1r5-config-layer -->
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

<!-- 来源: shadow-058-m1r5-config-layer -->
### Rule: case-collision-explicit — 大小写冲突不丢数据

场景: [Provider] 与 [provider] 并存报错或确定性合并（critical）
  标签: critical
  测试:
    过滤: test_case_variant_section_collision_diagnosed
    层级: 单元
  假设 `shadow.toml` 同时含 `[Provider] model="x"` 与 `[provider] model="y"`
  当 `lowercase_keys` 处理该表
  那么 返回明确冲突错误（或按确定性合并顺序合并，不静默丢 y）

<!-- 来源: shadow-058-m1r5-config-layer -->
### Rule: watcher-quiescence — 热加载读完整文件

场景: 长写入过程中不触发 reload（critical）
  标签: critical
  测试:
    过滤: test_watcher_flushes_on_quiescence
    层级: 集成
  假设 配置写入耗时超过防抖窗且持续写入
  当 监控目录
  那么 flush 发生在写静默后，reload 读到完整文件（不解析撕裂文件）

<!-- 来源: shadow-058-m1r5-config-layer -->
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

<!-- 来源: shadow-058-m1r5-config-layer -->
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
