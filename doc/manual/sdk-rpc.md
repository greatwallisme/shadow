# SDK 与 `shadow rpc`

两条轨道，同一份语义：

- **Track A · 进程内**：`shadow-sdk` 的 `AgentHarness`——把 core 的 agent 循环当库用。
- **Track B · 进程外**：`shadow rpc` 的 JSON-RPC 2.0 over stdio。官方 Rust 客户端是
  `shadow-sdk::RpcClient`；协议规范在 `docs/protocol/protocol.md`（语言无关）。

选哪条：**同进程、要最高性能或要嵌进已有 Rust 应用 → Track A**；**跨语言、要隔离、
要像子进程一样起停 → Track B**。

## 1. `shadow rpc`

```bash
shadow rpc                 # 从 stdin 读，往 stdout 写
shadow rpc --debug         # 额外发 agent.debug 通知
shadow rpc --minimal       # 最小启动档
```

每行一个完整 JSON 对象。stdout 只写数据，诊断走 stderr。

### 请求 / 响应

```json
{"jsonrpc":"2.0","id":1,"method":"agent.run"}
{"jsonrpc":"2.0","id":1,"result":{"ok":true,"events":[]}}
{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"..."}}
```

- 无 `id` 的合法请求是**通知**：方法效果照常生效，但**不应答**。
- 空行与纯空白行是传输噪声，静默跳过，不产生任何帧。
- 无效行（无 `method` 的对象、裸标量、坏 JSON）按解析错误处理（`-32700`）。

### 方法

| 方法 | params | 说明 |
| --- | --- | --- |
| `ping` | — | 存活探针 |
| `agent.inject` | `{message}` | 注入用户提示 |
| `agent.run` | — | 驱动一个回合，返回类型化事件数组 |
| `agent.cancel` | — | 取消在飞回合（即时臂） |
| `agent.reset` | — | 清除取消状态 |
| `agent.compact` | — | 手动压缩回合 |
| `agent.stop` | `{subagent_id?}` | 终止**单个**子代理；省略则列出可终止的 id。未知 id 报 `-32000`，不谎报成功 |
| `agent.answer` | `{call_id, outcome}` | 作答 park 中的提问（仅 `shadow rpc` 传输面） |
| `mcp.servers` | — | 已接线 MCP 服务器与工具摘要（仅 `shadow rpc` 传输面） |

未知方法返回 `-32000` 且**进程保持存活**。

### 排队模型

- 状态方法（`agent.run` / `inject` / `reset` / `compact` 等）经**单一有序队列**按
  到达序串行处理：到达序即生效序即响应写出序。
- `agent.cancel` 与 `agent.answer` 是**即时臂**：读入即处理，不排队。所以回合 park
  在提问上时，取消与作答立刻生效。
- 排队请求的响应会延迟到前序回合完成——包括 park 在提问上的等待（人类作答级别）。
  客户端应按这个量级设超时，或避免在 park 期 pipelining 状态方法。

### 取消语义

- 取消落在在飞回合上：该次 `agent.run` 返回 `{"ok":false,"interrupted":true}`。
- 取消后的下一次 `agent.run` 不驱动 provider，直接返回 `interrupted` 标记。
- 此时 `agent.inject` 报错 `cannot inject after cancel; call reset first`。
- `agent.reset` 之后恢复正常。

### 通知（服务端主动推送，无 `id`）

| 通知 | 何时 | 形状 |
| --- | --- | --- |
| `agent.question` | 回合 park 在 `AskUserQuestion` | `params.call_id` + `params.questions`，用同一 `call_id` 经 `agent.answer` 作答 |
| `agent.debug` | 仅在 `--debug` 下 | `params.category` + `params.message`；category 取自 `shadow-protocol` 的 `DEBUG_CATEGORY_*` 常量词表（`provider_request` / `provider_response` / `retry_backoff` / `config_reload` / `cache_usage` / `provider_warmup` / `resource_alert`）。`docs/protocol/protocol.md` 目前只列了前五类，以代码常量为准 |

`agent.debug` 严格 live-only：不落会话 JSONL、不进 `agent.run` 的 `events` 数组。
消息脱敏按字段名（命中敏感键清单的键名与值整体剔除），**不扫描正文文本**——你粘贴进
对话的凭证不属于字段级剔除范围。

## 2. 事件流

`agent.run` 的 `events` 复用 `shadow-protocol` 的 `Event` 类型，`type` 为 snake_case。
常用几类：

| type | 载荷 |
| --- | --- |
| `turn_started` | `model` / `provider` |
| `text_delta` | `index` / `text` |
| `reasoning_delta` | `text`（思维链，持久化用于回放，TUI 以 dim 块渲染不并入正文） |
| `tool_call` | `call_id` / `tool_name` / `arguments` |
| `tool_result` | `call_id` / `ok` / `budget_kind` / `reference` / `duration_ms` / `notice` |
| `error` | `kind` / `message` |
| `bash_exec` | `command` / `output` / `exit_code` / `excluded` / `timed_out` |

流式块有两个面（内存优化后的形态）：

- **实时流**：逐片段推送，同一块的全部片段共享该块的 `seq`——按 `seq` 去重/续传的
  消费方要把一个块当一个位置事件；拼接同 `seq` 的片段即得整块文本。
- **回合返回列表**：每个流式块恰一条事件，`text` 是整块拼接结果。
- 子代理（带 `origin`）的流式片段**只走实时流**，不进父回合返回列表；完整转写写在
  `sessions/<会话>/subagents/<子代理>.jsonl`。

## 3. `shadow-sdk`（Track A）

```rust
use shadow_sdk::{gated_context, AgentHarness};

// OpenAI 兼容 gateway：
use shadow_sdk::gated_context_with_model;
```

导出面：

| 项 | 用途 |
| --- | --- |
| `AgentHarness` | 包一个 core agent 循环，`start` / `inject` / `cancel` / `steer` 控制面 + 类型化事件流 |
| `gated_context` / `gated_context_with_model` | 构好 ToolContext 并挂上共享权限门（CLI 与 SDK 走同一道闸） |
| `RpcClient` | 进程外协议客户端：起 `shadow rpc`、按 id 关联应答、路由通知帧 |
| `handle_rpc` / `serve` | 参考服务端 dispatch（`serve` 混合分发，与 `shadow rpc` 同语义） |
| `ConformanceSuite` / `default_suite` | 语言无关一致性套件 |

**注意**：`AgentHarness` 目前没有 `AskUserQuestion` 的作答注入面——SDK 会话里该工具
返回"无交互面"错误。需要提问能力请走 `shadow rpc`。

## 4. 写自己的客户端（Track B）

三件事：

1. **按行切 JSON**，逐行反序列化；忽略空行。
2. **按 `id` 关联**响应；没有 `id` 的帧是通知，按 `method` 分发。
3. **按 `seq` 去重**事件（重连后服务端会续序）。

验证你的客户端是否符合规范：

```bash
cat crates/shadow-sdk/conformance/cases.jsonl   # 每行一个用例
```

用例是有状态串联的，必须在同一会话上下文、按行序串行运行。`transport` 字段标明适用
面（缺省两传输面都适用，`"rpc"` 表示仅 `shadow rpc`）；`needs_provider` 为真的用例
不进免 provider 驱动集。

本仓的 `shadow-cli` 集成测试就是用同一套件驱动真实 `shadow rpc` 二进制跑免 provider
用例全集——所以"套件过了"与"真二进制能用"是同一件事。

## 5. 与 `shadow serve` 的关系

`shadow serve` 的 WebSocket 面（`/ws?token=...`）不是 JSON-RPC，而是**双向事件流**：

- 服务端逐帧推送真实会话事件（`Event` 形状，一事件一帧，重连续序）。
- 客户端上行只有五种帧：`user_input` / `user_input_image` / `question_answer` /
  `cancel` / `approval`。

细节见 [webui.md](webui.md) 与 `docs/protocol/protocol.md` 的 WebSocket 一节。
