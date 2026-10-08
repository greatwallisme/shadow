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
