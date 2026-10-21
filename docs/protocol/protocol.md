# shadow 进程外协议规范（Protocol Specification）

> 版本：v1（冻结，contract 022 / REQ-SHADOW-017）。语言无关：任何客户端
> 实现只要满足本规范即可互操作。官方仅维护 Rust 实现（`shadow-sdk`）：进程内库
> + `client` 协议客户端 + `handle_rpc`/`serve` 服务端参考面 + 一致性套件
> （2026-09-28 修订，SD-11 名实归真）。

## 传输

- `shadow rpc`：JSON-RPC 2.0 消息按行（`\n`）在 stdin/stdout 上交换。
- `shadow-sdk` 参考传输面：`serve`（混合分发，与 `shadow rpc` 同语义）与单行
  参考 dispatch `handle_rpc`（串行子集：无即时臂），供嵌入方与套件驱动
  （2026-09-28 修订，SD-6 定夺）。
- 每行一个完整 JSON 对象；响应按请求 `id` 对应。空行与纯空白行是**传输噪声**：
  两传输面（`shadow rpc` 与 `serve`）一律静默跳过、不产生任何帧（2026-10-05 修订，
  sdk N-1 归真——`serve` 原对空行答 `-32700` 与 `shadow rpc` 分叉）。
- 无 `id` 的**合法**请求（含 `method`）为 JSON-RPC 2.0 通知：服务端**不得应答**
  （不写任何响应线），方法效果照常生效（2026-09-28 修订，SD-4 归真）。无效行
  （无 `method` 的对象、裸标量、非法 JSON）不属于通知：按解析错误处理（见错误码
  表；2026-09-28 修订，策略与文档对表）。
- stdout 只写数据；诊断走 stderr。

## 消息形状

请求：

```json
{ "jsonrpc": "2.0", "id": 1, "method": "agent.run", "params": {} }
```

> 入站 `jsonrpc` 字段宽松接受（2026-10-07 批4c2 定夺 Q40）：缺失或非
> `"2.0"` 的请求按 `"2.0"` 处理——服务端只对「确知且需要分版本」的字段
> 设门禁，`jsonrpc` 在单一实现下无区分价值；出站响应恒写 `"2.0"`。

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
| `-32700` | 解析错误：非法 JSON、无 `method` 的行（顶面或批内元素，含非对象元素；`id` 在场则回显）、空批 `[]`（单个错误信封，2026-09-28 修订，码向 doc 收敛） |
| `-32000` | 服务端错误（未知方法 / 操作失败 / 该传输面不实现的方法） |

## 方法

| 方法 | params | result | 说明 |
| --- | --- | --- | --- |
| `ping` | — | `{ "ok": true }` | 存活探针 |
| `agent.inject` | `{ "message": "..." }` | `{ "ok": true }` | 注入用户提示 |
| `agent.run` | — | `{ "ok": true, "events": [ ... ] }` | 驱动一个回合，返回类型化事件流 |
| `agent.cancel` | — | `{ "ok": true }` | 取消在飞回合（回合运行中即时生效，经共享取消句柄） |
| `agent.reset` | — | `{ "ok": true }` | 清除取消状态，恢复控制平面 |
| `agent.compact` | — | `{ "ok": true, "events": [ ... ] }` | 手动压缩回合 |
| `agent.stop` | `{ "subagent_id"?: "..." }` | `{ "ok": true, "stopped": "<id>" }` / `{ "ok": true, "running": [ "<id>", ... ] }` | 终止**单个**子代理，父回合继续运行（2026-10-20）。带 `subagent_id` 时停止该委派并回显 `stopped`；省略（或空串）时改为列出当前可终止的 id。未知或已结束的 id 回 `-32000`（`no running delegation with id ...`），不谎报成功。排队路径（非即时臂）：需要经 agent 上下文取 runner，且必须与它所收窄的回合保持到达序一致；整回合的 `agent.cancel` 仍走即时臂 |
| `agent.answer` | `{ "call_id", "outcome" }` | `{ "ok": true }` | 作答 park 中的 `AskUserQuestion`（contract 189）；`outcome` 为 `{ "kind": "answered", "answers": [...], "annotations": [...] }` / `{ "kind": "declined" }` / `{ "kind": "clarify", "feedback": "..." }`。**仅 shadow rpc 传输面实现**——`shadow rpc` 二进制与编程客户端；`shadow-sdk` 进程内 `AgentHarness` 的 gate 注入面为后续合约（当前 SDK 会话中该工具返回无交互面错误） |
| `mcp.servers` | — | `{ "servers": [ { "name", "transport", "trusted", "tools": [ { "name", "description" } ] } ] }` | 已接线 MCP 服务器报告（contract 183）；tools 元素为 `{name, description}` 摘要（2026-09-14 修订，v1 为字符串数组）。**仅 shadow rpc 传输面实现**——MCP 接线报告属 CLI 装配面，`shadow-sdk` 参考面无从产报告（2026-09-28 修订，SD-1 归真） |

未知方法必须返回 `-32000` 错误且进程保持存活（contract 022 非法消息拒绝）。

### 混合分发（contract 189，2026-09-11 评审修订）

状态方法（`agent.run` / `agent.inject` / `agent.reset` / `agent.compact` 及其余方法）
经单一有序队列按行到达序串行处理——stdin 到达序即生效序即响应写出序；
pipelining 写入 `agent.inject` 后紧跟 `agent.run`，inject 先生效、先响应（串行时代
的 FIFO 语义）。排队请求的响应延迟至前序回合完成（含 park 在问题上的等待——
人类作答时长级，客户端应按此设超时或避免在 park 期 pipelining 状态方法）。
`agent.cancel` 与 `agent.answer` 为即时臂：读入即在读者任务处理，不排队、不取
agent 互斥——回合 park 在问题上时二者即时生效。即时臂的**类别**随方法词表行
（`Cancel` / `Answer`）走，各传输面执行类别而非方法名特判（2026-09-28 复审修订）。
serve 参考面的 answer 即时臂=
即时 `-32000` 传输面不支持拒绝（无 gate 不解析 park，拒绝文本与排队路径单源；
2026-09-28 复审修订）。批请求整体排队，批内元素串行；批内无 `method` 的元素
（含无 `id` 元素与非对象元素）以元素级 `-32700` parse error 应答（`id` 在场则
回显）；空批 `[]` 以单个 `-32700` 信封应答（2026-09-28 复审修订，码向 doc 收敛）。
cancel 的「置位直至 reset、
pre-cancelled run 返回中断标记」语义不变（`shadow rpc` 与 `shadow-sdk` `serve`
两传输面一致；单行参考面 `handle_rpc` 无即时臂，pre-cancelled 语义一致——
2026-09-28 修订，SD-6 定夺）；到达序保障使
cancel 不会错落到后续回合。stdin EOF 时服务端先
取消在飞回合（park 中的问题按 declined 收尾）再退出。

### 问题通知（contract 189）

回合 park 在 `AskUserQuestion` 上时，服务端向 stdout 写一行 JSON-RPC 通知（无 `id`）：

```json
{ "jsonrpc": "2.0", "method": "agent.question",
  "params": { "call_id": "call-q", "questions": [ ... ] } }
```

`call_id` 是该次工具调用的真实 ToolCall id；`questions` 复用 `shadow-protocol`
的 `QuestionPayload` 形状。客户端经 `agent.answer` 以同一 `call_id` 作答。

### 调试通知（contract 191）

`shadow rpc --debug` 会话内，provider 请求/响应摘要、重试退避决策、配置热加载
diff 与逐回合缓存用量以 **live-only** 的 `debug_trace` 事件流经事件总线，rpc 面
在回合应答**之前**把它们逐帧写到 stdout（同一序列化出站通道，无 `id`）：

```json
{ "jsonrpc": "2.0", "method": "agent.debug",
  "params": { "category": "provider_request", "message": "request model=... body=..." } }
```

`category` 取 `shadow-protocol` 五类常量词表（`provider_request` /
`provider_response` / `retry_backoff` / `config_reload` / `cache_usage`）；
`message` 的脱敏以字段名为准——命中敏感键清单的字段（键名与值）经
`strip_sensitive_leaves` 整体剔除；该剔除不扫描消息正文的文本内容（用户粘贴
进对话的凭证文本不属于字段级剔除范围，与 redaction 单源同界）。
`debug_trace` 严格 live-only：不落会话 JSONL、无 wire 版本步进、不进 `agent.run`
响应的 `events` 数组（经通知帧转发即不再重复）。无 `--debug` 时零发射。

## 事件流

`agent.run` 的 `events` 数组复用 `shadow-protocol` 的 [`Event`] 类型化契约，
`type` 判别字段为 snake_case。核心事件：

| type | 载荷 | 说明 |
| --- | --- | --- |
| `turn_started` | `model`, `provider` | 回合开始 |
| `text_delta` | `index`, `text` | 流式文本块 |
| `reasoning_delta` | `text` | 思维链增量（思考模式；持久化用于回放；TUI 以 dim 时间线块渲染，不并入正文） |
| `tool_call` | `call_id`, `tool_name`, `arguments` | 模型请求工具调用 |
| `tool_result` | `call_id`, `ok`, `budget_kind`, `reference`, `tool_name`?, `duration_ms`?, `notice`? | 工具结果；`notice` 为结构化 harness 提示（REQ-SHADOW-036，wire v29 纯增量）：`{"kind":"cwd_reset","dir":"<会话目录>"}`=bash shell 的 cd 未驻留、已重置回会话目录（TUI 结果卡与 WebUI 时间线消费；无提示时字段缺省） |
| `bash_exec` | `command`, `output`, `exit_code`, `excluded`, `timed_out` | 用户 `!` 直执行终态（不经审批/沙箱；`exit_code: null` 且 `timed_out` 区分超时与取消；`excluded` 的输出不进入模型上下文重建；命令与终态入审计投影） |
| `error` | `kind`, `message` | 中断 / 故障 |
| `workspace_dirs_changed` | `dirs` | 附加工作目录全集合快照（合约 232，wire v28）：`--add-dir`/`[workspace] additional_directories` 种子非空时与每次 `/add-dir` 成功臂各落一条；resume 取最后一条恢复集合，fork 经父前缀继承 |

流式块的两个面（2026-10-21 内存修订）：
- **实时流**（SDK `subscribe` / `agent.debug` 通知）逐片段推送 `text_delta` / `reasoning_delta`，同一流式块的全部片段**共享该块的 `seq`**——按 `seq` 去重/续传的消费方把一个块当作一个位置事件处理；拼接同 `seq` 片段即得整块文本。
- **回合返回列表**（`agent.run` 的 `events`）中每个流式块恰一条事件，`text` 为该块全部片段按到达序拼接，`text_delta.index` 为块首片段的序号；`seq` 仍为位置连续计数。
- 子代理（带 `origin`）的 `text_delta` / `reasoning_delta` 只走实时流（`seq` 取父回合当前尾 `seq`，不推进任何游标），不进入父回合返回列表；子代理完整转写由运行时写入其运行日志（`sessions/<会话>/subagents/<子代理>.jsonl`）。
- `resource_alert` 不再写入会话 JSONL（诊断日志与 incident bundle 承载）；旧会话中既有的 `resource_alert` 行照常可读。

`agent.cancel` 之后：
- 若取消落在在飞回合上，该次 `agent.run` 返回 `{ "ok": false, "interrupted": true }`（该臂不携 `events` 数组——2026-09-28 修订，形状归真）。
- 取消后的下一次 `agent.run` 不驱动 provider 请求，直接返回 `{ "ok": true, "events": [error/interrupted 标记] }`；标记为真 `Event` 形状（`type:"error"` + `interrupted`，含 `seq`/`ts`/`turn_id`，构造器单源）；`agent.inject` 返回 `-32000` 错误（`cannot inject after cancel; call reset first`，文本钉定且无库面前缀——SD-5 归真）。
- `agent.reset` 清除取消状态；此后 `agent.inject` / `agent.run` 恢复正常。

## `shadow serve` WebSocket 客户端帧（contract 029/231；2026-10-06 批4b SER-6 补文档）

`shadow serve` 的 WS 传输面（`GET /ws?token=...`，token 认证，contract 031）为双向流：
服务端逐帧推送真实会话事件（`Event` 形状，一事件一帧，帧 `seq` 取会话级计数器，重连续序）；
客户端上行恰为以下五种帧（`type` 蛇形判别，`shadow-server` `ClientMessage` 单源）：

| 帧 | 形状 | 语义 |
| --- | --- | --- |
| `user_input` | `{"type":"user_input","text":...}` | 用户消息入会话；在飞回合上提交得 `busy` 错误帧，在飞回合不受扰（contract 162） |
| `user_input_image` | `{"type":"user_input_image","text":...,"images":[{"media_type":...,"data_base64":...}]}` | 携图消息（contract 181）：base64 只走本帧一次，协议 `UserPrompt` 事件与下游帧只携摘要；`media_type` 限 png/jpeg/gif/webp、无 `data:` 前缀 |
| `question_answer` | `{"type":"question_answer","call_id":...,"answers":[...],"decline":bool}` | `AskUserQuestion` 上行（contract 189）：RAW 每问作答（checked 标签 + Other 文本）；`decline`=拒答（`answers` 被忽略）；outcome 由服务端 core 单源组装 |
| `cancel` | `{"type":"cancel"}` | 取消在飞回合（contract 231）：幂等，无回合=静默 no-op；回合在其下一检查点以自身 `interrupted` 错误事件 + `turn_completed` 收尾，本帧无应答；挂起的提问/审批由同臂释放=Declined/Deny |
| `approval` | `{"type":"approval","allow":bool}` | 挂起审批的裁决（contract 231）：`true` 放行，`false` 走既有 `PermissionDenied` 面；无挂起时回 `approval` 错误帧，不扰动会话 |

无效帧（非 JSON / 形状错 / 非文本）以 `error` 事件入流后断开该连接（029 `invalid ws frame`），
其余连接照常服务。断线即取消在飞回合并按 Deny 结算挂起审批（contract 231 disconnect-cancels）。

## 一致性（Conformance）

语言无关的一致性套件位于 `crates/shadow-sdk/conformance/cases.jsonl`：
每行一个 JSON 用例：`request` 加期望 `result`（可携 `result_field` 与 `ok`
断言）/ `error{code}` / `silent`（通知零响应）。断言恒验 `jsonrpc == "2.0"`
（2026-09-28 修订，SD-2 定夺）。用例可携 `transport`（适用面：缺省两传输面，
`"rpc"` = 仅 `shadow rpc`）与 `needs_provider`（需 live provider 的用例不进
真二进制驱动集）。**用例为有状态串联**：套件必须在同一会话上下文、按行序
串行运行（`cancel-accepted` 之后的用例依赖前序状态）。`shadow-cli` 集成测试
以同一套件对真实 `shadow rpc` 二进制驱动免 provider 用例全集（此前套件只对
scripted demo 自洽，同轮修订）。

[`Event`]: /root/project/shadow/crates/shadow-protocol/src/event.rs
