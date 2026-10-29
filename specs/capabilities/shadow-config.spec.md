spec: capability
name: "shadow-config"
tags: [capability]
satisfies: [REQ-SHADOW-010-CONFIG, REQ-SHADOW-012-RELOAD, REQ-SHADOW-018, REQ-SHADOW-040-CONFIG, REQ-SHADOW-041-CONFIG, REQ-SHADOW-042-CONFIG, REQ-SHADOW-043-CONFIG, REQ-SHADOW-044-CONFIG, REQ-SHADOW-047-CONFIG]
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

<!-- 来源: shadow-228-hot-reload-wiring -->
### Rule: reload-manual — 手动 /reload 全量触达

场景: /reload 重扫 skills 与 agents 并重建提示层（critical）
  标签: critical
  测试:
    过滤: test_reload_command_rebuilds_skill_and_agent_layers
    层级: 集成
  假设 运行中的交互会话（装配期快照了 skills 与 agents）
  当 磁盘上新增一个 skill 与修改一个 agent 定义后提交 /reload
  那么 命令输出变更摘要含 1 added 与 1 modified
    并且 下一轮请求的系统提示含新 skill 行与新 agent 行

场景: /reload 重建权限模型即时生效
  测试:
    过滤: test_reload_rebuilds_permission_model
    层级: 单元
  假设 shadow.toml 的权限键在会话启动后被修改
  当 提交 /reload
  那么 下一次权限决策按新规则裁决
    并且 会话内 `PolicyGate` 持有的是重建后的模型

场景: /reload 更新 hooks 配置快照
  测试:
    过滤: test_reload_updates_hooks_snapshot
    层级: 单元
  假设 shadow.toml 的 hooks 段在会话启动后被修改
  当 提交 /reload
  那么 重载后触发的生命周期事件按新 hooks 配置派发

场景: /reload 零变更出零摘要
  测试:
    过滤: test_reload_no_changes_reports_zero
    层级: 集成
  假设 磁盘与装配基线一致
  当 提交 /reload
  那么 摘要各类计数为零且提示层不重建（前缀指纹不变）

场景: 无效 skill 或 agent 变更拒绝整类重载
  测试:
    过滤: test_reload_rejects_invalid_definition
    层级: 集成
  假设 磁盘上存在一个缺 description 的 skill 候选
  当 提交 /reload
  那么 错误行进摘要且 skills 层与 gate entries 保持旧定义
    并且 会话继续可用

场景: 破损 shadow.toml 拒绝配置类重载
  测试:
    过滤: test_reload_broken_config_keeps_old_config
    层级: 单元
  假设 shadow.toml 在会话启动后被改成非法 TOML
  当 提交 /reload
  那么 权限模型、hooks 快照、settings 均保持旧值
    并且 错误行进摘要且 skills/agents 重扫不受影响

场景: Restart 作用域键只报告不应用
  测试:
    过滤: test_reload_reports_restart_scope_keys
    层级: 单元
  假设 shadow.toml 的 provider 凭据或 sandbox 键被修改
  当 提交 /reload
  那么 摘要标出这些键为 requires-restart
    并且 provider 与沙箱实例保持原样

场景: T0 帧面 /reload 出 usage 契约
  测试:
    过滤: test_reload_t0_reports_usage_contract
    层级: 单元
  假设 非交互 dispatcher（T0 帧面）
  当 提交 /reload
  那么 返回 usage 契约文本且不触发重载（/effort /rewind 同形）

场景: /reload 回写 live layers 快照
  测试:
    过滤: test_reload_writeback_updates_layers_snapshot
    层级: 单元
  假设 应用回合补丁了 skills/agents listing（prompt_changed）
  当 `ReloadOutcome` 返回、调用面回写
  那么 live layers 快照持补丁后清单（后续 `rebuild_prompt_for_late_toolset`
    消费者读到新清单，不再回退装配期值）

场景: 热重载换装后工具名告警
  测试:
    过滤: test_reload_agents_swap_reports_tool_warnings
    层级: 集成
  假设 注册表无 `nosuchtool` 且磁盘 agent 定义声明 `tools: [nosuchtool]`
  当 /reload agents 换装臂执行（换装后重跑工具名核验）
  那么 换装生效且 outcome 警告含 AG-3 工具名核验告警（与启动面同词汇单源）

<!-- 来源: shadow-228-hot-reload-wiring -->
### Rule: reload-auto — watcher 自动应用（非安全面）

场景: watcher 自动应用 skills 变更（critical）
  标签: critical
  测试:
    过滤: test_watcher_auto_applies_skill_change
    层级: 集成
  假设 交互会话武装了非 debug 门控的 watcher
  当 磁盘上修改一个 skill 文件并越过稳定阈值
  那么 提示层与 gate entries 自动重建且下一轮请求携带新 listing
    并且 TUI 通知行出变更摘要

场景: watcher 自动应用 agents 变更下次 spawn 生效
  测试:
    过滤: test_watcher_auto_applies_agent_change
    层级: 集成
  假设 交互会话武装了 watcher
  当 磁盘上修改一个 agent 定义并越过稳定阈值
  那么 下次 spawn 用新定义
    并且 `available_agents` 提示层重建

场景: watcher 永不自动应用权限键与 settings
  测试:
    过滤: test_watcher_never_auto_applies_privilege_keys
    层级: 集成
  假设 交互会话武装了 watcher
  当 磁盘上修改 shadow.toml 的权限键并越过稳定阈值
  那么 `PolicyGate` 持有的模型保持装配期原样
    并且 出「/reload 以应用」提示行（权限应用只走手动）

场景: 进行中的子代理不被重载打断
  测试:
    过滤: test_reload_running_subagent_keeps_spec
    层级: 单元
  假设 一个子代理已按旧定义 spawn 且在运行中
  当 重载替换了该名字的 agent 定义
  那么 在跑子代理按旧定义完成（其 system_prompt 为 spawn 时副本）
    并且 重载后同名 spawn 用新定义

场景: rpc 模式武装同一 watcher
  测试:
    过滤: test_rpc_arms_reload_watcher_structural
    层级: 集成
  假设 rpc 装配面源码
  当 检查 watcher 武装点
  那么 rpc 与 interactive 走同一武装函数且不受 debug 门控

<!-- 来源: opt.md 2026-10-23 CPU/内存整改（watcher 面，63110e3 + 2026-10-24 lua 消费者） -->
### Rule: watcher-bounds — 事件批处理的有界与去重

场景: 去重集合不是二次方
  测试:
    过滤: test_distinct_path_batch_is_not_quadratic
    层级: 单元
  假设 一个连续写入批次携带大量不同路径
  当 去重累积该批次
  那么 全批处理耗时随路径数线性增长（旧 `Vec::contains` 线性扫描在只增不减的
    pending 上是二次方：实测 10k/20k/40k = 4.0/16.3/66.5 s，1:4:16）

场景: 重复路径按首见序去重
  测试:
    过滤: test_duplicate_batch_dedupes_in_first_seen_order
    层级: 单元
  假设 同一路径在一个批次内重复出现
  当 批次 flush
  那么 该路径只出现一次且顺序为首次出现序（确定性，不依赖哈希序）

场景: 原始事件通道有界
  测试:
    过滤: test_event_queue_is_bounded
    层级: 单元
  当 检查原始事件通道容量
  那么 通道为有界（`EVENT_QUEUE_CAP`，且常量断言 ≤4096）——无界通道曾让
    生产快于消费时 RSS 从 84 MB 涨到 2.49 GB

场景: 监视根缺失被跳过
  测试:
    过滤: test_missing_root_is_skipped
    层级: 单元
  假设 白名单里的某个路径类在磁盘上不存在（如可选树 `.shadow/agents`）
  当 武装 watcher
  那么 该根被跳过，其余存在根照常监视（一个可选树缺失不得禁用整个 watcher）

场景: 阶段观察器上报 watcher 步骤
  测试:
    过滤: test_phase_observer_reports_the_watcher_step
    层级: 单元
  假设 武装了阶段观察器的 watcher
  当 一次写入驱动去抖插入与随后的静默 flush
  那么 观察器收到 `watcher.debounce.insert` 与 `watcher.flush`（闭包注入，
    使 shadow-config 不依赖 shadow-diag——分层是 diag 在 config 之上）

场景: 持续写入下观测者仍上报计数
  测试:
    过滤: test_observer_reports_events_under_continuous_writes
    层级: 单元
  假设 一个持续写入流（从不让防抖窗安静）
  当 越过上报间隔
  那么 观测者仍发布事件计数——上报由时间驱动而非空闲驱动，因为写风暴永远
    不会空闲，而那正是计数存在的状态

场景: 软链接子项被替换后监视仍然存活
  测试:
    过滤: test_watcher_stays_live_after_a_symlink_child_is_replaced
    层级: 单元
  假设 监视根下某个子项是软链接，且该软链接被 unlink + relink 重新指向
  当 随后写入该软链接的目标文件
  那么 变更仍被上报——notify 经子项 inode 挂内核监视，inode 被替换后内核丢弃
    该监视且从不自愈，须由结构性事件触发重挂牌
  论证: 2026-10-29 实测（本 checkout）——relink 后编辑 8 秒排空 0 事件，稍后
    第二次编辑仍 0；同层新建的兄弟软链接正常触发；普通目录删除重建后仍正常。
    此即 ln -sfn 重新同步一个 skill 后的静默失明。`#[cfg(unix)]`：std 无
    Windows 等价物（Windows 建软链接需特权或开发者模式），而该失效本身是
    inotify 行为；重挂牌动作平台中立

场景: 结构性事件才触发重挂牌
  测试:
    过滤: test_structural_event_predicate
    层级: 单元
  假设 分类一次文件系统事件
  当 判定它是否属于结构性变更
  那么 Create / Remove / Modify(Name) 为真，Modify(Data) 与整个 Access 族为假
    ——普通数据写入若也重挂牌，等于每次保存都重装全部内核监视

<!-- 来源: shadow-228-hot-reload-wiring -->
### Rule: reload-hook — config_change 生产者

场景: config_change 钩子段启动放行
  测试:
    过滤: test_config_change_hook_section_accepted
    层级: 单元
  假设 shadow.toml 配置了 [hooks.config_change] 段
  当 启动解析
  那么 接受该段且不再报错（184 F2 拒绝语义退役）

场景: 重载应用点派发 config_change
  测试:
    过滤: test_config_change_hook_fires_on_reload
    层级: 单元
  假设 会话配置了 config_change 命令钩子
  当 /reload 完成应用
  那么 钩子收到携带变更摘要的 payload（经 shadow-hooks runner，core 循环外）

场景: config_change 钩子失败不阻塞重载应用
  测试:
    过滤: test_config_change_hook_failure_non_blocking
    层级: 单元
  假设 config_change 钩子命令必然失败
  当 /reload 完成应用
  那么 重载应用本身成功且失败行进摘要（184 F4 后台臂同形）

<!-- 来源: shadow-228-hot-reload-wiring -->
### Rule: reload-cache — 缓存归因与预热

场景: 重载后前缀变更归因诚实
  测试:
    过滤: test_reload_prefix_change_attributed_honestly
    层级: 单元
  假设 重载改变了 skills 提示层
  当 下一轮请求发生缓存失效
  那么 归因为 system-prompt 变更而非 server-side eviction

场景: Anthropic 预热触发且提示
  测试:
    过滤: test_reload_triggers_anthropic_warmup
    层级: 单元
  假设 provider 具备 `warm_up_supported` 能力且重载改变了前缀
  当 重载应用完成
  那么 后台预热以新前缀发起且出「缓存已重建」提示行
    并且 不具备该能力的 provider 不预热也无提示行

<!-- 来源: shadow-228-hot-reload-wiring -->
### Rule: reload-retire — 独立命令退役

场景: shadow reload 子命令退役
  测试:
    过滤: test_shadow_reload_subcommand_retired
    层级: 单元
  假设 cli 子命令表
  当 检查 reload 面
  那么 子命令与 `.shadow/reload-fingerprints.json` baseline 机制均已删除
    并且 034 契约快照同步（若钉有该面）

<!-- 来源: shadow-228-hot-reload-wiring -->
### Rule: reload-review — 2026-10-02 评审清偿语义修正

场景: agents 类 diff 不触及装配面内置 default spec
  测试:
    过滤: test_reload_agent_class_scoped_to_customs
    层级: 集成
  假设 生产装配的运行时目录表以内置 default spec 为头（无自定义 agent）
  当 提交 /reload（磁盘零变更）
  那么 摘要各类计数为零（default 不幻报 deleted）
    并且 default spec 在 swap 后仍可解析、裸 task 兜底名不漂移
    并且 新增一个 custom agent 的 reload 只报该 custom

场景: 配置文件编辑唤醒 watcher 出提示行
  测试:
    过滤: test_watcher_signals_config_change_for_hint
    层级: 集成
  假设 交互会话武装了 watcher
  当 磁盘上修改 shadow.toml 的权限键并越过稳定阈值
  那么 watcher 信号驱动自动回合且出「/reload 以应用」提示行
    并且 权限模型保持装配期原样（安全门不变）

场景: watcher 谓词限项目树与两份配置文件
  测试:
    过滤: test_watcher_relevant_path
    层级: 单元
  假设 watcher 触发判定
  当 全树任意位置的 SKILL.md 或 agents 目录外的 markdown 变更
  那么 仅项目 skills 树、项目 agents 树与两份配置文件触发
    并且 docs/agents/、node_modules/ 等树外路径不触发

场景: 检测线程死亡消费面告警并退役
  测试:
    过滤: test_reload_watcher_death_signals_closed_channel
    层级: 单元
  假设 watcher 创建失败（目录不可观察）
  当 检测线程退出且通道关闭
  那么 接收端读到关闭信号（消费面据此一次性告警并退役该臂）
    并且 通道关闭不产生任何变更信号

场景: Minimal 会话不武装 watcher
  测试:
    过滤: test_minimal_session_never_arms_reload_watcher
    层级: 集成
  假设 interactive 装配面源码
  当 检查 watcher 武装点
  那么 Minimal profile 在 spawn 点前置返回（207 零后台面）
    并且 接收臂带存在性前置（通道关闭即退役）

场景: config 基线随应用回合推进
  测试:
    过滤: test_reload_config_baseline_advances_on_apply
    层级: 集成
  假设 权限键在会话启动后被修改且已 /reload 应用
  当 无进一步磁盘变更再次提交 /reload
  那么 摘要为零（不幻影重报）且权限模型不重换装（allowlist 保留）
    并且 config_change 钩子不重复 fire

场景: 改回原样重应用不脱钩
  测试:
    过滤: test_reload_revert_to_baseline_reapplies
    层级: 集成
  假设 权限键修改已应用（会话基线=修改后文本）
  当 磁盘改回启动前原样并提交 /reload
  那么 权限模型按磁盘原样重建（不报零变更）

场景: auto 面 config 提示行同一漂移至多一次
  测试:
    过滤: test_watcher_config_hint_fires_once_per_edit
    层级: 集成
  假设 auto 面已对一次配置漂移出过提示行
  当 后续 watcher 信号驱动新自动回合（漂移文本未变且未应用）
  那么 不再重复提示行（独立文本闩，diff 基线不受污染）
    并且 手动 /reload 应用后新漂移重新提示

场景: hooks 快照未换装不派发 config_change
  测试:
    过滤: test_config_change_hook_fires_only_on_applied_swap
    层级: 单元
  假设 会话配置了 config_change 命令钩子
  当 auto 面观测到 hooks 段变更（或破损 TOML 被拒）
  那么 钩子不 fire（旧快照不谎报已重载）
    并且 手动 /reload 实际换装后才 fire

场景: 预热请求以合法前缀发起
  测试:
    过滤: test_warmup_request_prefix_is_legal
    层级: 单元
  假设 provider 侧 warm-up 裁剪语义（094）
  当 重载面构造的预热请求（系统 prompt+工具表+user 结尾）进入 build_body
  那么 消息表以 user 结尾（合法可缓存前缀存在）且工具表在 wire body 上

场景: 预热失败出警告行
  测试:
    过滤: test_reload_warmup_failure_surfaces_warning
    层级: 单元
  假设 provider 具备预热能力但预热请求失败
  当 重载应用完成
  那么 失败行进摘要（不静默、不出成功提示行）

场景: 非重载 face 启动告警 config_change 无生产者
  测试:
    过滤: test_config_change_hook_without_producer_warns
    层级: 集成
  假设 run/serve 装配面解析出 config_change 钩子段
  当 启动装配
  那么 出「本会话无生产者、钩子不会 fire」告警（不拒绝装载）

场景: 类型化拒绝判定不误拒信任提示
  测试:
    过滤: test_reload_untrusted_hint_does_not_reject
    层级: 单元
  假设 未信任项目的 skills 树存在候选
  当 提交 /reload
  那么 信任提示行照发但不触发整类拒绝（提示与解析错误分流）

场景: 不可读 skill 候选拒绝整类
  测试:
    过滤: test_reload_unreadable_skill_rejects_class
    层级: 单元
  假设 skills 树存在不可读候选（IO 失败族）
  当 提交 /reload
  那么 整类拒绝且旧定义保持（与解析失败同通道，不经显示文本判定）

<!-- 来源: REQ-SHADOW-040-CONFIG -->
### Rule: vault-reference-resolution — vault 引用解析与安全键/redaction 面

场景: 三通道引用判定与优先序
  测试:
    过滤: test_credential_source_vault_reference_channel
    层级: 单元
    包: shadow-config
  假设 provider 段分别配置 vault 引用、keyring、api_key_env
  当 取 credential_source
  Then 各自判定为 Vault/Keyring/EnvVar 且引用携带 scope 与 name（输出：通道与载荷正确）

场景: 裸名与近似前缀不构成引用
  测试:
    过滤: test_vault_reference_requires_explicit_scope
    层级: 单元
    包: shadow-config
  假设 值分别为 `vault://x`、`vault://user/`、`xxvault://user/k`
  当 解析引用
  Then 三者均非引用（裸名报含引用名的分类错误，近似前缀按普通字符串）（输出：判定边界可观测）

场景: 引用经注入解析器出值
  测试:
    过滤: test_vault_reference_resolves_via_injected_store
    层级: 单元
    包: shadow-config
  假设 注入含条目 `user/k` 的解析器且 api_key 配置为该引用
  当 取 api_key
  Then 得解析值；解析器缺条目时得含引用名的分类错误（输出：出值与错误均带上下文）

场景: 项目层引用放行与明文继续拦
  测试:
    过滤: test_project_layer_vault_reference_allowed_plaintext_still_blocked
    层级: 单元
    包: shadow-config
  假设 项目层分别写 `provider.deepseek.api_key = "vault://user/k"` 与明文值
  当 合并配置
  Then 引用生效、明文按安全键拒绝（输出：violation 仅报明文那次）

场景: redaction 保留引用且明文零出现
  测试:
    过滤: test_redaction_preserves_vault_reference_and_hides_resolved
    层级: 单元
    包: shadow-config
  假设 配置含 vault 引用且解析器注入了真实值
  当 取 Debug/Display/redacted_json 三面
  Then 引用字符串原样出现且解析值零出现（输出：三面均无明文）

<!-- 来源: REQ-SHADOW-041-CONFIG（asyncrewake v2 配置表达面） -->
### Rule: hook-asyncrewake-mode — 第三执行态配置表达

场景: asyncrewake 模式表达（critical）
  标签: critical
  测试:
    过滤: test_hook_mode_asyncrewake_expressible
    层级: 单元
  假设 某 hook 条目 `mode = "asyncrewake"`
  当 载入配置
  Then 该条目 mode 解析为第三执行态

场景: camelCase 拼写拒绝
  测试:
    过滤: test_hook_mode_rejects_camelcase_spelling
    层级: 单元
  假设 某 hook 条目 `mode = "asyncRewake"`
  当 载入配置
  Then 载入报错且报错文本列出 `sync` / `async` / `asyncrewake` 全部合法词汇

### Rule: hook-name-key — 钩子的操作者可见名字

场景: name 键解析、缺省与拒绝（critical）
  标签: critical
  测试:
    过滤: test_hook_config_name_resolves_and_rejects_blank
    层级: 单元
  假设 `[hooks.<event>]` 分别声明 `name = "audit"`、不声明、声明空白串、声明非字符串
  当 载入配置
  Then 第一种解析出该名字；缺省为无名（保持旧渲染）；空白与错误类型各自报具名错误
    （配置解析只读已知键，`name` 在加键前会被静默忽略——那是最糟的形态，看着像配了）

<!-- 来源: REQ-SHADOW-042-CONFIG -->
### Rule: hooks-session-env-key — session_env 配置键

场景: 默认关闭（critical）
  标签: critical
  测试:
    过滤: test_config_hooks_session_env_absent_default_off
    层级: 单元
  假设 shadow.toml 无 session_env 键
  当 配置解析
  那么 解析值为 false 且 hooks/core 零行为

场景: 开启生效
  测试:
    过滤: test_config_hooks_session_env_optin
    层级: 单元
  假设 shadow.toml `[hooks] session_env = true`
  当 配置解析并接线
  那么 值为 true 且两面开启

场景: 白名单登记
  测试:
    过滤: test_config_hooks_session_env_whitelisted
    层级: 单元
  假设 安全键白名单守卫跑扫描
  当 扫描含 session_env 键
  那么 无告警（键已登记）

<!-- 来源: REQ-SHADOW-043-CONFIG（ReloadKind::Command 转 live 与命令重扫报告面）；
     2026-10-14 批6-#2：原「Command 类保留为原语面（2026-10-01 取证修订）」场景随转 live
     退役（其 selector test_command_kind_reserved_as_primitive 已退役），HotReload 分类与
     摘要行断言由本 Rule「汇总面列出 commands 行」「命令变更作用域分类」两场景承继 -->
### Rule: command-reload-live — 命令重扫 live

场景: 命令重扫指纹 diff 产变更行
  测试:
    过滤: test_command_kind_rescan_reports_changes
    层级: 单元
  假设 新旧两份命令目录指纹分别含新增与删除条目
  当 计算 diff
  Then 变更行 kind 为 Command 且操作分别为 Added / Deleted（输出：变更行集合）

场景: 汇总面列出 commands 行
  测试:
    过滤: test_reload_summary_lists_commands
    层级: 单元
  假设 变更集合含 Command 类变更
  当 渲染汇总
  Then 汇总含 commands 行且计数正确（输出：汇总文本）

场景: 命令变更作用域分类
  测试:
    过滤: test_command_changes_classify_scope
    层级: 单元
  假设 一条 Command 类变更
  当 分类作用域
  Then 作用域语义与相邻 kind 一致且可被宿主换表消费（输出：作用域枚举）

<!-- 来源: REQ-SHADOW-044-CONFIG -->
### Rule: provider-retry-keys — 派发与中流重试次数配置键

场景: 两键解析默认与显式覆盖
  测试:
    过滤: test_provider_retry_keys_resolution
    层级: 单元
  假设 无配置层与带 `[provider.deepseek]` 两键的配置各一份
  当 解析 `max_retries` 与 `stream_max_retries`
  那么 缺省分别落 `DEFAULT_PROVIDER_MAX_RETRIES` 与
    `DEFAULT_STREAM_MAX_RETRIES` 且显式值覆盖两键

场景: 错类型与负值显式报错
  测试:
    过滤: test_provider_retry_keys_type_strict
    层级: 单元
  假设 `max_retries` 为字符串、`stream_max_retries` 为负值
  当 解析两键
  那么 分类错误命名全键名且启动失败，绝不静默回退（输出：错误诊断）

场景: 装配漏斗送达中流预算
  测试:
    过滤: test_apply_session_limits_transfers_stream_retry_budget
    层级: 单元
  假设 SessionLimits 携带解析后的 stream_max_retries
  当 apply_session_limits 装配
  那么 循环预算等于该值（`stream_retry_budget` 读数一致）

<!-- 来源: REQ-SHADOW-047-CONFIG -->
### Rule: diagnostics-section — 诊断配置段

场景: 默认全开且开销安全（critical）
  标签: critical
  测试:
    过滤: test_diagnostics_defaults
    层级: 单元
  假设 无 [diagnostics] 配置
  当 加载配置
  那么 enabled=true、log_level=warn、sample_interval_ms=1000、tui_footer=false 等默认值就位

场景: 未知键硬失败
  测试:
    过滤: test_diagnostics_unknown_key_rejected
    层级: 单元
  假设 [diagnostics] 含目录外键名
  当 启动解析配置
  那么 启动失败并点名键名与目录全集

场景: 类型错误拒绝
  测试:
    过滤: test_diagnostics_type_validation
    层级: 单元
  假设 sample_interval_ms 为字符串值
  当 加载配置
  那么 报类型校验错误并点名键
