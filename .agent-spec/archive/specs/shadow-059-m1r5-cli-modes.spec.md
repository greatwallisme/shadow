spec: task
name: "shadow-059-m1r5-cli-modes"
inherits: project
tags: [m1, review-fix, cli, done]
depends: [shadow-009-cli-modes, shadow-048-m1r4-cli-modes]
estimate: 1d
---
## 意图

处置 M1 第五轮评审发现的 CLI 接线残余缺陷（6 项，全部 CONFIRMED）。核心问题：交互模式 Ctrl-C 置 cancel 标志
但循环永不 `agent.reset()` → 该轮后每次 prompt `run_turn` 立即 Err(Cancelled) 静默 no-op，唯一出路是退出；
`--resume` 只把恢复事件喂 render Model，AgentLoop 从不 `restore_messages`/`set_turn_counter` → 恢复对话失忆 +
交互轮从不持久化；交互轮错误被 `unwrap_or_default()` 吞（provider 401/超时/耗尽 → 无事件无错误输出，静默失败）；
`run --json` 前置失败（resume/provider/rules/sandbox/空注入）exit 非零但 stdout 零字节，违结构化报告契约；
全局 `--no-approve` 在交互模式静默丢弃（`interactive::run(resume)` 不传、build_agent 硬编码 false）→ 文档化
信任覆盖被接受不生效；JSON-RPC 对无 id 通知也回响应（违 §4.2 必须不回）且批请求（数组）被误路由 -32700
解析错。修复后交互取消可恢复、resume 接线完整、错误可见、--json 全失败路径结构化、--no-approve 生效、
RPC 2.0 通知/批语义正确。

## 已定决策

- Ctrl-C 取消后恢复：cancel 触发轮结束后 `agent.reset()`（或等价）清除取消状态，下一 prompt 可正常执行
- 交互 resume 接线：`--resume <id>` 时用恢复历史 seed AgentLoop（`restore_messages` + 设置 turn counter），
  且交互轮次写入 SessionStore（与 run 模式一致）
- 交互轮错误可见：`run_turn` 返回 Err 时渲染错误事件/写 stderr（不 `unwrap_or_default()` 静默丢弃），
  错误轮事件进入模型
- `run --json` 全失败路径输出结构化报告：resume 失败/provider 构建/rules 加载/sandbox init/空注入等前置失败
  一律 stdout `{"ok":false,...}` 且非零退出（2026-09-29 复审修订注，6f5c037 复审 F-4：resume
  失败的退出码两面统一为 2——选择阶段拒绝与装配后晚失败（超限文件等经 store.resume 的精确引用
  拒绝）同码，此前 run 面晚失败 exit 1 与 interactive exit 2 构成三态矩阵；晚失败形态无 512MB 级
  夹具不实用，以本注记档不入场景）
- 全局 `--no-approve` 生效：`interactive::run` 接收并应用（`gated_context(no_approve=true)`），与
  run/rpc 一致
- JSON-RPC 2.0 语义：无 id 的通知不返回响应；批请求（顶层数组）按 JSON-RPC 规范逐个处理并返回数组

## 边界

### 允许修改
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/lib.rs
- crates/shadow-cli/src/rpc.rs

### 禁止做
- 不改变 AgentLoop 核心取消/重置语义（合约 002/044 定义）
- 不改变 --json 成功路径的 stdout 契约（既有 `{"ok":true,...}` 形状保持）
- 不把日志/诊断写到 --json 模式的 stdout

## 完成条件

### Rule: interactive-cancel-resets — 取消后可继续交互

场景: Ctrl-C 后下一 prompt 正常执行（critical）
  标签: critical
  测试:
    过滤: test_interactive_ctrl_c_then_next_prompt_works
    层级: 集成
  假设 交互模式一轮在跑
  当 触发 Ctrl-C 取消该轮，然后提交新 prompt
  那么 新 prompt 正常执行（非静默 no-op）

### Rule: interactive-resume-wired — 交互 resume 接线完整

场景: resume 会话 agent 有记忆且新轮持久化（critical）
  标签: critical
  测试:
    过滤: test_interactive_resume_seeds_agent_and_persists
    层级: 集成
  假设 以 `--resume <id>` 启动交互模式且历史含事件
  当 提交新 prompt
  那么 provider 请求包含历史消息（agent 有记忆）且新轮被追加到会话存储

### Rule: interactive-error-visible — 交互轮错误可见

场景: provider 失败显示错误（critical）
  标签: critical
  测试:
    过滤: test_interactive_turn_error_visible
    层级: 集成
  假设 provider 返回 401 或超时
  当 交互模式执行一轮
  那么 错误事件被渲染/写到 stderr（用户可见，非静默无输出）

### Rule: json-all-failures-structured — --json 全失败路径结构化

场景: 全部前置失败路径均输出 ok:false JSON（critical）
  标签: critical
  测试:
    过滤: test_run_json_all_pre_turn_failures_emit_report
    层级: 集成
  假设 用临时目录下的真实配置分别触发 provider 构建失败、rules 加载失败、sandbox init 失败、
  空输入（本命名测试恰 spawn 此四类，2026-09-29 复审修订注归真：此前一行写五类含 resume
  失败，但该测试体从未 spawn 任何 resume 类——7 类改 5 类仍多算 1 类属同一超claim 病，
  6f5c037 复审 F-2；resume 失败的 report 不变量由下方 resume 失败/--continue 无会话/
  裸 --resume 三专场景与 192 的 resume 词法组各自的选择器钉定）
  当 每种场景下执行 `shadow run --json`
  那么 每种均 stdout 输出 `{"ok":false,...}` 且退出码非零（无零字节空 stdout）

场景: resume 失败输出 ok:false JSON
  测试:
    过滤: test_run_json_resume_failure_emits_report
    层级: 集成
  假设 `shadow run --json --resume bogus` （resume 失败）
  当 执行
  那么 stdout 输出 `{"ok":false,...}` 且退出码非零（非零字节空 stdout）

场景: --continue 无会话输出 ok:false JSON
  测试:
    过滤: test_run_json_continue_empty_store_reports
    层级: 集成
  假设 空 store（无可恢复会话）
  当 执行 `shadow run "hi" --json --continue`
  那么 stdout 输出 `{"ok":false,...}` 且退出码为 2（零字节 stdout 形态退役）

场景: run 裸 --resume 输出 ok:false JSON
  测试:
    过滤: test_run_json_bare_resume_reports
    层级: 集成
  假设 run 模式以无值 `--resume` 启动
  当 执行 `shadow run "hi" --json --resume`
  那么 stdout 输出 `{"ok":false,...}` 且退出码为 2

场景: 成功路径 stdout 仅 JSON
  测试:
    过滤: test_run_json_success_stdout_only_json
    层级: 集成
  当 `shadow run --json` 成功
  那么 stdout 为单一合法 JSON（无日志混入）

### Rule: no-approve-effective — --no-approve 交互生效

场景: --no-approve 下 bash 拒绝（critical）
  标签: critical
  测试:
    过滤: test_interactive_no_approve_denies_bash
    层级: 集成
  假设 交互模式带 `--no-approve` 启动
  当 触发本会 Ask 的 bash 命令
  那么 被拦截为 Deny（PermissionRequired/denied 事件），非放行

### Rule: rpc-20-semantics — RPC 2.0 通知与批

场景: 通知不回响应（critical）
  标签: critical
  测试:
    过滤: test_rpc_notification_no_response
    层级: 集成
  当 客户端发送 `{"jsonrpc":"2.0","method":"ping"}`（无 id）
  那么 服务器不写任何响应行（不返回 id:null 的响应）

场景: 批请求按元素处理
  测试:
    过滤: test_rpc_batch_processed_per_element
    层级: 集成
  当 客户端发送 `[{"jsonrpc":"2.0","id":1,"method":"ping"}]`
  那么 返回元素级响应数组（非 -32700 解析错误）

## 排除范围

- AgentLoop 取消/重置核心实现（合约 044 覆盖）
- --json 成功报告字段形状调整（合约 009 定义）
- TUI 渲染层（合约 060 覆盖）