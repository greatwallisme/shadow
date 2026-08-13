spec: task
name: "shadow-009-cli-modes"
inherits: project
tags: [m1, cli, headless]
depends: [shadow-002-core-loop, shadow-003-session-persistence, shadow-010-tui-framework]
estimate: 4d
satisfies: [REQ-SHADOW-002]
---
## 意图

实现 CLI 门面三模式：交互（TUI）/ 一次性（`shadow run`）/ 程序化（`shadow rpc`），共享同一 agent 核心。
headless 既是产品功能，也是核心的测试逃生口与 SDK 铺垫。

## 已定决策

- 三模式：`shadow`（TUI）/ `shadow run "<prompt>" [--json]` / `shadow rpc`
- stdout 保留数据，交互/进度输出走 `stderr`
- `--json` 输出可被 `serde_json` 解析且不含日志污染
- `--resume <session_id>` 恢复既有会话
- 辅助命令：`shadow reload` / `shadow config` / `shadow doctor`
- 非 TTY 自动降级 headless 或明确提示

## 边界

### 允许修改
- crates/shadow-cli/**

### 禁止做
- 不在 `--json` 模式向 stdout 输出非 JSON 内容
- 不把交互输出混入 stdout
- 不为单次 run 引入持久化状态以外的副作用

## 完成条件

### Rule: run-mode — 一次性模式

场景: run --json 输出结构化（critical）
  标签: critical
  测试:
    过滤: test_run_json_structured_output
    层级: 集成
  假设 一个 fixture 会话转录
  当 执行 `shadow run "读取 README" --json`
  那么 退出码为 0 且 stdout 可被 `serde_json` 解析

场景: 非 --json stdout 无污染
  测试:
    过滤: test_plain_stdout_clean
    层级: 集成
  假设 终端环境
  当 执行 `shadow run "hi"`（不带 --json）
  那么 stdout 不含 JSON 包装前缀且交互输出走 `stderr`

场景: 无效 flag 被拒绝
  测试:
    过滤: test_invalid_flag_rejected
    层级: 单元
  假设 传入未定义的 flag
  当 解析 CLI 参数
  那么 退出码非 0 且输出用法错误

### Rule: rpc-mode — 程序化模式

场景: rpc 进程外通道
  测试:
    过滤: test_rpc_over_stdio
    层级: 集成
  假设 `shadow rpc` 子进程已启动
  当 以 JSON-RPC 2.0 over stdio 发送请求
  那么 收到一致的事件流响应

场景: 非法 RPC 载荷
  测试:
    过滤: test_invalid_rpc_payload
    层级: 单元
  假设 发送格式非法的 JSON-RPC 消息
  当 处理
  那么 返回错误响应且进程不崩溃

### Rule: resume-mode — 恢复

场景: --resume 恢复
  测试:
    过滤: test_cli_resume_session
    层级: 集成
  假设 已持久化会话且已知 `session_id`
  当 执行 `shadow --resume <session_id>`
  那么 恢复历史事件并续接会话
