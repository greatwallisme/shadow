spec: task
name: "shadow-191-debug-surface"
inherits: project
tags: [cli, observability, provider, redaction, prd-6-x, done]
depends: [shadow-190-cache-observability-wiring, shadow-009-cli-modes]
estimate: 2d
---
## 意图

<!-- lint-ack: output-mode-coverage — 文件输出面以否定断言覆盖：场景「DebugTrace 不落会话文件」钉住 --debug 的文件语义为零落盘，stdout/stderr/通知三面各有专属场景 -->

落地 PRD §880 的 `--debug` 可见面（请求/响应、缓存诊断、热加载事件，PRD §392/§616/§482 同引）：一个全局 CLI 开关，打开后 provider 请求/响应摘要、重试退避轨迹、配置热加载 diff、逐回合缓存用量以脱敏事件形式对用户可见；关闭时零发射零噪声，默认零遥测不变。与 shadow-190 衔接：CacheBreakAlert 告警与 TurnUsage 用量事件已是事件流公民，`--debug` 之下 TUI 以 dim 行补显逐回合 token 流，非 debug 隐藏。

## 已定决策

- 入口为 `shadow --debug` 全局 clap flag，interactive、run、rpc 三模式共享（`shadow run --debug`、rpc 会话同参）；serve 不在范围——其日志面走既有配置，不复用会话事件通道（由 `test_debug_flag_parses_all_modes` 验证）
- 载体为新增 `EventKind::DebugTrace { category: String, message: String }`：live-only——`persists_mid_turn` 恒 false、不进会话 JSONL、无 wire 版本步进（落盘文件永不包含该 kind，旧读端零影响）；机制上 core `DebugTraceTx` 直接 broadcast send（绕过 emit_event：无 Vec push、无 hook dispatch），run/rpc 回合前 subscribe、回合后 drain，落盘由构造与 `persists_mid_turn` 否定臂（会话落盘唯一强制点）双层保证（JSONL 中该 kind 计数为零）；事件 `turn_id` 取 `"debug"` 常量（live-only 簿记行不属任何回合，TUI dim 渲染臂与 rpc 通知 params 均不消费 turn_id）；默认（无 --debug）零发射、装配点零额外分配（由 `test_debug_disabled_zero_emission` 验证）
- category 词表为 shadow-protocol 单源常量，五类对齐 PRD §880 与 §616：`provider_request`、`provider_response`、`retry_backoff`、`config_reload`、`cache_usage`（由 `test_debug_categories_single_source` 验证）
- provider 侧经 `DebugSink` 注入：shadow-provider 新增轻量 sink 类型（`Arc` 闭包或等价 trait），各适配器构造器 `with_debug_sink` 注入，`Provider` trait 公共形状零变化；适配器在请求发出前上报脱敏后请求摘要（模型、消息数、tools 数、完整脱敏 body）与 usage 到达时的响应摘要（由 `test_debug_provider_request_emitted` 验证）
- 脱敏单源红线：所有上报内容先经 shadow-protocol 敏感键 redaction 同源函数再进 message——API key、凭证形字段不得出现在任何 DebugTrace（由 `test_debug_provider_request_redacted` 验证敏感键零出现）
- retry_backoff 在 shadow-provider `backoff.rs` 共享路径的每次重试决策处上报：attempt 序号、退避延迟、错误分类（080 共享内核单点上报，三适配器同源）；实现轮修订：三适配器重试循环各自持有（deepseek/openai/anthropic），单点落在 backoff.rs 共享摘要构建助手（消息单源拼装），三决策点各自调用——同源指消息同源，非单一物理循环（由 `test_debug_retry_backoff_trace` 验证）
- config_reload 在 shadow-config 热重载通知处上报键级 diff 摘要（值经同一 redaction；019 热重载通道单点）；实现轮修订（用户定夺方案 A 2026-09-12）：会话内真实接线——interactive/rpc 装配 019 DebouncedWatcher 监视项目 shadow.toml，键级变更触发热重载重读 + 脱敏 diff 摘要 → config_reload DebugTrace（补 019 watcher 生产未接线缺口；`test_debug_config_reload_summary` 验证 diff→DebugTrace 全链路）
- cache_usage 类别承载 190 已有 TurnUsage 的 debug 冗余转发：`--debug` 下桥接层把逐回合 hit/miss/completion 转 DebugTrace 供 TUI dim 行，非 debug 不转发（避免双渲染）
- 渲染分面：TUI 以 dim 样式时间线行渲染 DebugTrace（CacheBreakAlert 在 190 已有常规告警行，不重复）；run 模式直印 stderr；rpc 模式经既有事件通知通道转发（由 `test_run_debug_stderr_output` 与 `test_tui_debug_dim_render` 验证）
- 装配点在 shadow-cli：按 --debug 构造 sink、桥接进 AgentLoop 事件流（core 增桥接 helper 只做转发，不下沉任何 UI 判断——core 不注入 UI 的既有红线）；sink 经 `Arc<OnceLock<DebugTraceTx>>` 槽绑定（provider 构造先于 bus 属主 AgentLoop，三模式共用 run.rs `build_provider` 构造点；关 debug 完全不注入 sink，恒 None 分支零分配）

## 边界

### Allowed Changes
- crates/shadow-cli/src/**
- crates/shadow-provider/src/**
- crates/shadow-provider/Cargo.toml（shadow-protocol 依赖：类别常量单源引用，方向向下合法）
- crates/shadow-protocol/src/event.rs
- crates/shadow-protocol/src/redact.rs（SENSITIVE_KEYS 叶谓词 pub 单源助手）
- crates/shadow-protocol/src/lib.rs（新 pub 助手再导出）
- crates/shadow-core/src/agent/**
- crates/shadow-tui/src/render/**
- crates/shadow-config/src/**
- crates/shadow-contract/src/cli.rs
- docs/protocol/protocol.md

### Forbidden
- 禁止把 DebugTrace 落盘或纳入 wire schema（会话文件不得因 debug 膨胀）
- 禁止默认发射任何 DebugTrace（默认零遥测为 PRD §12.6 硬约束）
- 禁止绕过 shadow-protocol redaction 单源直拼请求体
- 禁止修改 Provider trait 公共形状（sink 走构造器注入）
- 禁止把 --debug 做成 shadow.toml 配置键（PRD 定义为命令行旗标）
- 禁止在 serve 模式接线（日志面独立）

## Out of Scope
- serve 模式的日志面（既有配置体系）
- opt-in 遥测外发（PRD §12.6，DebugTrace 只进本地事件流）
- 请求/响应体落盘转储文件（只事件流可见）
- shadow-cli CLAUDE.md 所列冻结 CLI 表面之外的旗标语义变更（contract 快照按 additive 同步）

## 完成条件

### Rule: debug-emission — 开关控制的轨迹发射
场景: --debug 下 provider 请求事件脱敏可见
  测试:
    过滤: test_debug_provider_request_emitted
    层级: 单元
  假设 适配器注入了 debug sink 且 --debug 已开
  当 一次 provider 请求发出
  那么 出现 provider_request 类 DebugTrace 且 message 含模型与消息计数

场景: 脱敏红线零泄漏
  测试:
    过滤: test_debug_provider_request_redacted
    层级: 单元
  假设 请求 body 含 API key 形字段
  当 DebugTrace 生成
  那么 message 中不出现任何敏感键清单中的键名与值

场景: 无 --debug 零发射
  测试:
    过滤: test_debug_disabled_zero_emission
    层级: 单元
  假设 --debug 未开启
  当 会话完整跑一回合含一次可重试错误
  那么 事件流 DebugTrace 计数为零

场景: 重试轨迹逐次可见
  测试:
    过滤: test_debug_retry_backoff_trace
    层级: 单元
  假设 --debug 已开且上游返回一次可重试错误
  当 退避重试决策发生
  那么 retry_backoff 类 DebugTrace 含 attempt 序号与延迟毫秒数

场景: 热加载 diff 摘要可见
  测试:
    过滤: test_debug_config_reload_summary
    层级: 单元
  假设 --debug 已开且 shadow.toml 发生键级变更
  当 热重载完成
  那么 config_reload 类 DebugTrace 含变更键列表且值已脱敏

### Rule: debug-rendering — 三模式呈现
场景: run 模式 stderr 直印
  测试:
    过滤: test_run_debug_stderr_output
    层级: 集成
  假设 shadow run --debug 执行一次性回合
  当 DebugTrace 产生
  那么 stderr 出现对应轨迹行而 stdout 输出不受污染

场景: TUI dim 渲染
  测试:
    过滤: test_tui_debug_dim_render
    层级: 单元
  假设 TUI 会话 --debug 已开
  当 DebugTrace 到达
  那么 时间线以 dim 样式渲染该行

场景: rpc 模式通知转发
  测试:
    过滤: test_rpc_debug_notification_forwarded
    层级: 单元
  假设 rpc 会话 --debug 已开
  当 DebugTrace 产生
  那么 stdout 出现 agent.debug 形通知帧

### Rule: debug-hygiene — 不落盘与单源
场景: DebugTrace 不落会话文件
  测试:
    过滤: test_debug_trace_not_persisted
    层级: 单元
  假设 --debug 会话产生多条 DebugTrace
  当 会话落盘
  那么 JSONL 中该 kind 计数为零

场景: 类别词表单源
  测试:
    过滤: test_debug_categories_single_source
    层级: 守卫
  当 遍历五类 category 常量
  那么 适配器、backoff、config、桥接层引用同一常量集而非字面量

场景: 旗标三模式解析
  测试:
    过滤: test_debug_flag_parses_all_modes
    层级: 单元
  当 interactive、run、rpc 三模式分别带 --debug 启动
  那么 三模式装配点均收到同一开关值且互不串扰
