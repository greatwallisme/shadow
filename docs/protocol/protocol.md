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
| `agent.cancel` | — | `{ "ok": true }` | 取消在飞回合 |

未知方法必须返回 `-32000` 错误且进程保持存活（contract 022 非法消息拒绝）。

## 事件流

`agent.run` 的 `events` 数组复用 `shadow-protocol` 的 [`Event`] 类型化契约，
`type` 判别字段为 snake_case。核心事件：

| type | 载荷 | 说明 |
| --- | --- | --- |
| `turn_started` | `model`, `provider` | 回合开始 |
| `text_delta` | `index`, `text` | 流式文本块 |
| `tool_call` | `call_id`, `tool_name`, `arguments` | 模型请求工具调用 |
| `tool_result` | `call_id`, `ok`, `budget_kind`, `reference` | 工具结果 |
| `error` | `kind`, `message` | 中断 / 故障 |

`agent.cancel` 后下一次 `agent.run` 返回 `{ "ok": false, "interrupted": true }`
（事件流含 `error/interrupted` 标记）。

## 一致性（Conformance）

语言无关的一致性套件位于 `crates/shadow-sdk/conformance/cases.jsonl`：
每行一个 JSON 用例（`request` + 期望 `result` / `error{code}`）。任何客户端
实现可用同一套用例自检；偏离本规范的实现会在套件中暴露漂移用例。

[`Event`]: /root/project/shadow/crates/shadow-protocol/src/event.rs
