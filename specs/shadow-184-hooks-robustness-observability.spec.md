spec: task
name: "shadow-184-hooks-robustness-observability"
inherits: project
tags: [hooks, robustness, observability]
depends:
  - shadow-163-m4-hooks-production-firing
estimate: 1d
---

## 意图

hooks 全事件实机测试揭出 8 项缺陷（fire-and-forget 竞态丢事件、配置合法但永不触发、
手动压缩绕过钩子锚、运行时失败零提示、解析错误被掩盖、prompt 形式语义未实现、
agent 钩子子代理事件不落流、数组语法错误消息不指引）。本合约一次修复全部八项，
使 hooks 通道达到「配置即诚实、失败即可见、触发即确定」的状态。

## 已定决策

- F1 stop 竞态：turn 收尾（`TurnCompleted` 发出之后）对 stop face 同步 `await`，
  每钩子自身 `timeout_ms` 是唯一上界；turn 内其余 face 保持 fire-and-forget 不变
- F2 无生产者事件拒配：`hooks_from_config` 对 `session_end` / `user_prompt_expansion` /
  `pre_compact` / `config_change` 返回错误（exit 2），消息列出该事件名并给出当前
  可触发事件全集；`shadow.toml.example` 词汇表同步标注这四个名字「暂不支持」
- F3 手动压缩过锚：`compact_session` 返回的 `Compaction` 事件在 rpc / TUI 两个
  调用方处经 `dispatch_hooks`（post_compact face）派发后再对外返回
- F4 失败可观测：`shadow-protocol` 新增 `EventKind::HookFailed { hook, event, reason }`
  （wire v9，`min_session_version()=9`，入审计投影）；钩子运行时失败（spawn 失败 /
  非零退出 / 信号死亡 / 超时 / agent spawn 失败 / http 失败）产出该事件；
  TUI 收到后插一条 Warn notice；事件随会话 JSONL 落盘
- F5 解析错误呈现顺序：`shadow run` / `rpc` / `interactive` / `serve` 在构造
  provider 之前先调用 `hooks_from_config`，配置错误先于任何 provider 诊断出现
- F6 prompt 形式展开语义：`user_prompt_submit` 上的 prompt 形式钩子，其 stdout
  （去尾换行、非空时）作为展开后的 prompt 进入回合；其余事件配 prompt 形式为
  启动错误（「prompt 形式仅支持 user_prompt_submit」）
- F7 agent 钩子事件回流：`HookSubagentBridge` spawn 后 drain 子代理生命周期事件，
  经 `dispatch_hooks`/事件总线进入会话事件流（与 `task` 工具路径同语义）
- F8 数组语法指引：`[[hooks.x]]` 数组形态的报错消息补「每个事件只允许一个
  `[hooks.<event>]` 段；多个钩子请合并进同一段的单一形态」

## 边界

### 允许修改
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/subagent/**
- crates/shadow-hooks/src/**
- crates/shadow-config/src/lib.rs
- crates/shadow-protocol/src/event.rs
- crates/shadow-protocol/src/lib.rs
- crates/shadow-tui/src/render/mod.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/serve.rs
- crates/shadow-cli/src/lib.rs
- shadow.toml.example
- specs/shadow-184-hooks-robustness-observability.spec.md

### 禁止做
- 禁止修改 16 事件词汇表的既有触发语义（session_start 每会话一次、
  pre_tool_use 唯一 decision face 等）
- 禁止给 fire-and-forget face 增加同步等待（只有 F1 的 stop face 例外）
- 禁止引入新外部依赖
- 禁止把钩子 stdout 直接送入模型上下文（展开语义只作用于回合 prompt 面）

## 排除范围

- session_end / user_prompt_expansion / pre_compact / config_change 的生产者实现
- 钩子输出的 sandbox 化
- remote（serve WS）面对 HookFailed 的专门 UI

## 完成条件

<!-- lint-ack: decision-coverage — F8 的报错消息行为由 test_array_syntax_error_names_single_section_rule 验证，backtick 启发词未连接属误报 -->
<!-- lint-ack: precedence-fallback-coverage — 「配置错误先于 provider 错误」的顺序行为由 test_config_error_precedes_provider_error 直接验证 -->

场景: stop 钩子在回合完成前被等待
  测试: test_stop_hook_awaited_before_turn_returns
  假设 配置 stop 钩子写文件
  当 一次回合完成
  那么 钩子文件在该回合返回前已存在

场景: 无生产者事件配置被拒绝
  测试: test_unreachable_hook_event_rejected
  当 配置 hooks.session_end
  那么 启动失败且错误消息含 "session_end"

场景: 其余 12 个合法事件配置仍被接受
  测试: test_reachable_hook_events_still_accepted
  当 逐个配置 12 个可触发事件
  那么 全部解析成功

场景: 手动压缩触发 post_compact
  测试: test_manual_compact_fires_post_compact_hook
  假设 配置 post_compact 钩子写文件
  当 调用 compact_session
  那么 钩子文件存在

场景: 钩子非零退出产出 HookFailed 事件
  测试: test_hook_failure_emits_hook_failed_event
  假设 user_prompt_submit 钩子为 exit 7
  当 回合运行
  那么 事件流出现 HookFailed 且 reason 含 "7"

场景: 钩子超时产出 HookFailed 事件
  测试:
    过滤: test_hook_timeout_emits_hook_failed_event
    层级: 单元（替身: 真 shell 进程）
  假设 pre_tool_use 钩子为 sleep 30 且 timeout_ms=100
  当 工具调用
  那么 事件流出现 HookFailed 且 reason 含 "timed out"

场景: HookFailed 落盘需要 wire v9
  测试: test_hook_failed_min_session_version
  当 构造 HookFailed 事件
  那么 min_session_version 为 9 且 is_audit_event 为真

场景: TUI 收到 HookFailed 插入警告通知
  测试: test_tui_hook_failed_notice
  当 TUI 应用 HookFailed 事件
  那么 notice 级别为 warn 且文本含钩子标签

场景: 配置错误先于 provider 错误出现
  测试: test_config_error_precedes_provider_error
  假设 配置含未知钩子事件且未配置 api_key
  当 shadow run --json 启动
  那么 错误消息是钩子配置错误而非 no API key

场景: prompt 形式在 user_prompt_submit 展开回合 prompt
  测试: test_prompt_form_expands_user_prompt
  假设 user_prompt_submit 配 prompt 形式输出固定文本
  当 提交任意用户消息
 那么 进入回合的 prompt 是钩子 stdout

场景: prompt 形式挂到其他事件被拒绝
  测试: test_hook_prompt_form_restricted_to_user_prompt_submit
  当 配置 pre_tool_use 的 prompt 形式
  那么 启动失败且错误消息含 "user_prompt_submit"

场景: agent 钩子的子代理事件进入会话事件流
  测试: test_agent_hook_subagent_events_drained
  假设 post_tool_use 配 agent 形式
  当 工具完成且钩子 spawn 子代理
  那么 事件流出现 SubagentStart

场景: 数组语法错误消息含指引
  测试: test_array_syntax_error_names_single_section_rule
  当 配置 [[hooks.pre_tool_use]] 数组形态
  那么 错误消息含 "one hooks.<event> section" 指引（每个事件只允许一个段）

场景: 16 事件守卫测试同步新 unreachable 集
  测试: test_hook_event_unreachable_set_matches_rejection
  当 跑词表守卫测试
  那么 unreachable 集与 hooks_from_config 拒配集逐字一致
