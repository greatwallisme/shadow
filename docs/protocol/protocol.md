# shadow 进程外协议规范（Protocol Specification）

> 版本：v1（冻结，contract 022 / REQ-SHADOW-017）。语言无关：任何客户端
> 实现只要满足本规范即可互操作，官方仅维护 Rust 客户端（`shadow-sdk`）。

## 传输

- `shadow rpc`：JSON-RPC 2.0 消息按行（`\n`）在 stdin/stdout 上交换。
- 每行一个完整 JSON 对象；响应按请求 `id` 对应。
- stdout 只写数据；诊断走 stderr。

## 消息形状

请求：

```json
{ "jsonrpc": "2.0", "id": 1, "method": "agent.run", "params": {} }
```

成功响应：

```json
{ "jsonrpc": "2.0", "id": 1, "result": { "ok": true, "events": [] } }
```

错误响应：

```json
{ "jsonrpc": "2.0", "id": 1, "error": { "code": -32000, "message": "..." } }
```

错误码：

| 码 | 含义 |
| --- | --- |
| `-32700` | 解析错误（非法 JSON） |
| `-32000` | 服务端错误（未知方法 / 操作失败） |

## 方法

| 方法 | params | result | 说明 |
| --- | --- | --- | --- |
| `ping` | — | `{ "ok": true }` | 存活探针 |
| `agent.inject` | `{ "message": "..." }` | `{ "ok": true }` | 注入用户提示 |
| `agent.run` | — | `{ "ok": true, "events": [ ... ] }` | 驱动一个回合，返回类型化事件流 |
| `agent.cancel` | — | `{ "ok": true }` | 取消在飞回合（回合运行中即时生效，经共享取消句柄） |
| `agent.reset` | — | `{ "ok": true }` | 清除取消状态，恢复控制平面 |
| `agent.compact` | — | `{ "ok": true, "events": [ ... ] }` | 手动压缩回合 |
| `agent.answer` | `{ "call_id", "outcome" }` | `{ "ok": true }` | 作答 park 中的 `AskUserQuestion`（contract 189）；`outcome` 为 `{ "kind": "answered", "answers": [...], "annotations": [...] }` / `{ "kind": "declined" }` / `{ "kind": "clarify", "feedback": "..." }` |
| `mcp.servers` | — | `{ "servers": [ ... ] }` | 已接线 MCP 服务器报告（contract 183） |

未知方法必须返回 `-32000` 错误且进程保持存活（contract 022 非法消息拒绝）。

### 并发分发（contract 189）

每行请求在独立任务中处理；`agent.run` 在回合全程持有 agent 互斥。响应可能跨 `id`
交错到达（JSON-RPC 2.0 按 `id` 对应）；批请求在其自身任务内保持元素串行。
`agent.cancel` 与 `agent.answer` 不等待该互斥——回合 park 在问题上时二者仍即时生效。
stdin EOF 时服务端先取消在飞回合（park 中的问题按 declined 收尾）再退出。

### 问题通知（contract 189）

回合 park 在 `AskUserQuestion` 上时，服务端向 stdout 写一行 JSON-RPC 通知（无 `id`）：

```json
{ "jsonrpc": "2.0", "method": "agent.question",
  "params": { "call_id": "call-q", "questions": [ ... ] } }
```

`call_id` 是该次工具调用的真实 ToolCall id；`questions` 复用 `shadow-protocol`
的 `QuestionPayload` 形状。客户端经 `agent.answer` 以同一 `call_id` 作答。

## 事件流

`agent.run` 的 `events` 数组复用 `shadow-protocol` 的 [`Event`] 类型化契约，
`type` 判别字段为 snake_case。核心事件：

| type | 载荷 | 说明 |
| --- | --- | --- |
| `turn_started` | `model`, `provider` | 回合开始 |
| `text_delta` | `index`, `text` | 流式文本块 |
| `reasoning_delta` | `text` | 思维链增量（思考模式；持久化用于回放；TUI 以 dim 时间线块渲染，不并入正文） |
| `tool_call` | `call_id`, `tool_name`, `arguments` | 模型请求工具调用 |
| `tool_result` | `call_id`, `ok`, `budget_kind`, `reference` | 工具结果 |
| `bash_exec` | `command`, `output`, `exit_code`, `excluded`, `timed_out` | 用户 `!` 直执行终态（不经审批/沙箱；`exit_code: null` 且 `timed_out` 区分超时与取消；`excluded` 的输出不进入模型上下文重建；命令与终态入审计投影） |
| `error` | `kind`, `message` | 中断 / 故障 |

`agent.cancel` 之后：
- 若取消落在在飞回合上，该次 `agent.run` 返回 `{ "ok": false, "interrupted": true }`（事件流含 `error/interrupted` 标记）。
- 取消后的下一次 `agent.run` 不驱动 provider 请求，直接返回 `{ "ok": true, "events": [error/interrupted 标记] }`；`agent.inject` 返回 `-32000` 错误（`cannot inject after cancel; call reset first`）。
- `agent.reset` 清除取消状态；此后 `agent.inject` / `agent.run` 恢复正常。

## 一致性（Conformance）

语言无关的一致性套件位于 `crates/shadow-sdk/conformance/cases.jsonl`：
每行一个 JSON 用例（`request` + 期望 `result` / `error{code}`）。任何客户端
实现可用同一套用例自检；偏离本规范的实现会在套件中暴露漂移用例。

[`Event`]: /root/project/shadow/crates/shadow-protocol/src/event.rs
