spec: task
name: "shadow-019-config-hot-reload"
inherits: project
tags: [m2, config, hot-reload, done]
depends: [shadow-008-config-layer, shadow-017-skills, shadow-018-agents, shadow-013-hooks-system]
estimate: 5d
satisfies: [REQ-SHADOW-012]
---
## 意图

实现配置与扩展的热加载：watch 文件监听 + `/reload` 双触发，按作用域区分热加载 / 即时生效 / 重启，
进行中的工作不打断，变更触发缓存前缀重建。

## 已定决策

- 双触发：文件监听自动重载 + 手动 `/reload`（2026-10-01 修订：接线语义由合约 228 承接——本约保持原语层，watcher / 分类 / 摘要 / diff 四原语锚定不变；`test_running_subagent_not_interrupted` 重写为真原语钉（agent 变更分类 HotReload 且归因到名字），真实「不打断」行为钉由 228 在 shadow-core 侧承载）
- 作用域：热加载（skills / agents / hooks / slash-commands / 插件）；即时生效（`shadow.toml` 权限类键、settings.env）；重启（provider key 等安全键、沙箱初始化）
- 进行中的子代理不打断，下次 spawn 用新定义；已注入 skill 下一轮生效
- 缓存联动：工具集/系统提示变化 → `prefix_rebuild`；仅 Anthropic 触发后台预热并提示
- 变更摘要：`/reload` 输出新增/修改/删除的 skill / agent / 插件数量
- watch 参数：settings `depth:0`、1s 稳定阈值；skills/agents `depth:2`、300ms 防抖；Rust 用 notify crate
  （[019 修订 2026-10-06 批4b CF-2 归真] 上行分层 watch 参数**未建成**：现行实现为单
  notify watcher + `watcher_relevant_path` 事件过滤（settings 两文件 + skills
  `SKILL.md` + agents `*.md`）+ `DebounceCore` 单一 300ms 防抖统一阈值，无 settings /
  skills 分层 depth 与分层稳定阈值；分层 watch 面归后续设计项，不随本约承诺）
- **防抖纯核 + 集成面硬化（2026-09-11 修订，全量运行偶发失败根治）**：合并决策抽为
  `DebounceCore` 纯状态机（事件/静默 tick 以注入时钟驱动），「窗内合并一次上报、
  长写者不中途上报、分裂成两窗各报一次、批内去重」全部在纯核确定性钉死；真实
  watcher 的集成面只证接线（变更在稳定阈值后被上报且归因到文件，drain 容忍
  同文件合法再报、仅拒绝异路径幻影）。根因=原「无重复触发」只在墙钟集成测试
  证明，相邻两写同处防抖窗是调度假设而非保证——首次全量运行伴随整树重编译的
  IO 压力下 >200ms 调度停顿把一个 burst 合法分裂成两窗（编译风暴锤击复现实锤，
  81 通过 1 失败与 608 边界数学精确吻合），防抖器行为正确、断言失败非产品缺陷。
  钉定场景：`test_debounce_core_coalesces_burst_into_one_report`、
  `test_debounce_core_long_writer_never_flushes_mid_write`、
  `test_debounce_core_tracks_distinct_paths_in_one_window`、`test_watch_auto_reload`。
<!-- lint-ack: decision-coverage — 钉定场景已逐名引用于本决策条内（见上四个反引号选择器），matcher 未关联结构化选择器行文，豁免为格式性而非覆盖性缺口 -->

- 分类大小写归一（2026-10-05 批3c修订，第三方复审 SC-2）：reload 分类与 restart 判定在
  flatten 键段统一 ASCII 小写化后比较（与装载层 `lowercase_keys_at` 同规则单点）——
  `[Sandbox]` 等大小写变体键不再因原文比对被误判为热加载（该 restart 的报 restart）

## 边界

### 允许修改
- crates/shadow-config/src/reload/**

### 禁止做
- 不在进行中打断正在运行的子代理
- 不静默重建缓存而不提示归因
- 不把安全键变更列为即时生效

## 完成条件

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

## 排除范围

- Feature Flags（合约 024）
- 项目指令文件注入（合约 023）
