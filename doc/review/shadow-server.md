# 审核报告：shadow-server（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码与测试 + 旧 finding 逐条复核 + 消费面核对；未跑 cargo） |
| crate 规模 | src 1773 LOC / 3 文件（`lib.rs` 902 + `driver.rs` 673 + `auth/mod.rs` 198）；`tests/serve.rs` 3528；共 5301 LOC（不含 Cargo.toml/CLAUDE.md） |
| 依赖位置 | server 为传输层，被 `shadow-cli/src/serve.rs` 装配消费；依赖 `shadow-sdk`（`AgentHarness`）、`shadow-rollout`（`SessionStore`）、`shadow-core`（挂起门 / `ToolContext` / `CancelHandle`）、`shadow-protocol`（`Event`）、`shadow-webui`（资产）、`shadow-audit`（审计投影）；`shadow-memory` 为声明未使用依赖 |
| 参照合约 | 主：029、031、162、231；关联 123、181、189、205、229、232 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未做真机 WS 端到端；未审 `shadow-core` 挂起门 / `shadow-audit` 投影实现内部；未审 CLI 其余入口（run/interactive/rpc） |

## 0. 结论摘要

`shadow-server` 的总体设计依然成立：传输层只做「忙或驱动」，真实执行经 `ServeDriver` trait 后的
`ServeHarness` 包装 CLI 装配好的 `AgentHarness`；`seq` 会话级单源、token 常量时间比较、图像四重
防线、权威批次先落盘后关流、结构性守卫防复发。231 控制面（cancel / 断开取消 / steer / 审批交互 /
`session_state`）与 232 装配面已落地，旧报告的 3 条 finding（死依赖 / token Debug / MCP 失真注释）
**全部仍然存在**，均未触达功能面。

本轮**新发现 8 条**，其中 2 条 P2 为真实缺陷：`drain_queued_submissions` 对文本条目返回语义取反
（触发即误关连接并丢弃后续排队消息，SER-1）、以及 WS 帧上限默认 16 MiB 低于自身校验放行的
最大上传（≈20 MB base64，SER-2）。P3 两条为多连接状态脱同步与慢客户端反压拖慢回合。

| 编号 | 严重度 | 一句话 | 位置 | 新旧 |
| --- | --- | --- | --- | --- |
| SER-1 | P2 | `drain_queued_submissions` 文本分支把「存活」当「已断开」，触发即误关 WS 并丢弃后续排队消息 | `src/lib.rs:827-834` | 新 |
| SER-2 | P2 | `ws_handler` 未设帧上限，axum 默认 `max_frame_size` 16 MiB < 本合约允许的 ≈20 MB 上传消息 | `src/lib.rs:211-216`、`280-315` | 新 |
| SER-3 | P3 | 多连接下非提交连接收不到任何回合帧，`session_state` 仅连接时发一次 → 该端状态永久脱同步 | `src/lib.rs:394-412`、`690-711` | 新 |
| SER-4 | P3 | 有界 mpsc(64) + `await tx.send` 令慢客户端反压直接拖慢回合（回合任务持单飞租约与 harness 锁） | `src/driver.rs:492,517,534` | 新 |
| SER-5 | P4 | `serving on` 在 listener 实际 bind 之前打印，bind 失败时先出现误导行 | `serve.rs:158` vs `lib.rs:162-172` | 新 |
| SER-6 | P4 | 5 种 WS 客户端帧（`user_input`/`question_answer`/`user_input_image`/`cancel`/`approval`）无协议文档，仅存在于代码与 CLAUDE.md | `src/lib.rs:222-273` | 新 |
| SER-7 | P4 | `GET /index.html` 无路由 → axum 404，尽管资产表显式把 `/index.html` 映射到 `/` | `src/lib.rs:121-138` vs `shadow-webui/src/lib.rs:73-80` | 新 |
| SER-8 | P4 | CLAUDE.md 边界称 WS 错误帧含「idle 心跳与 token 失效路径」，实现中两者均不存在 | `CLAUDE.md:39` | 新（待核实） |
| SV-1 | P3 | `shadow-memory` 仍是声明未使用的死依赖，注释仍称其「a real, called dependency」并引用幽灵符号 `sanitize_root` | `Cargo.toml:37-42` | 旧·仍存在 |
| SV-2 | P4 | `TokenAuth` 派生 `Debug` 仍会明文打印 token（`ServeState` 同派生） | `auth/mod.rs:10-14`、`lib.rs:45-48` | 旧·仍存在 |
| SV-3 | P4 | serve 丢弃 MCP 三返回但注释仍称其为 `mcp.servers` 来源（serve 无该面） | `serve.rs:473-479` | 旧·仍存在 |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据 |
| --- | --- | --- | --- |
| SV-1 | `shadow-memory` 死依赖 + 假注释（`sanitize_root` 幽灵符号） | **仍存在** | `crates/shadow-server/Cargo.toml:37-42` 依赖与注释原样；`grep -rn 'shadow_memory' crates/shadow-server/` 零命中；`grep -rn 'sanitize_root' crates/` 仍仅命中该注释第 38 行。注：`shadow-cli/src/serve.rs` 测试用 `shadow_memory::MemoryStore`，但那是 shadow-cli 自己的依赖，不能为 server 的边证成 |
| SV-2 | `TokenAuth` 派生 `Debug` 泄漏 token | **仍存在**（当下不泄漏） | `src/auth/mod.rs:10` `#[derive(Debug, Clone, PartialEq, Eq)]`，`token: String` 在 `auth/mod.rs:12`；`ServeState` 亦 `#[derive(Debug)]`（`src/lib.rs:45`）且含 `auth`。全仓 grep 无 `?state`/`?auth` 打印点，故当前生产路径仍不泄漏，属纪律缺口 |
| SV-3 | serve 丢弃 MCP 报告，注释失真 | **仍存在** | `crates/shadow-cli/src/serve.rs:473-479`：注释「reports are the serve-side `mcp.servers` increment source」+ `let (_mcp_reports, _mcp_failed, _wiring_warnings) = …` 三返回全弃；serve 的 `ClientMessage`/`ServerFrame` 无 `mcp.servers` 面 |

三条均为「死面 / 文档与现实不符」，非功能缺陷，与旧报告一致。SV-2 的当下不泄漏结论在 HEAD 复核仍成立
（唯一的 `display_token` 调用在 `serve.rs:163` 的一次性启动提示处）。

## 2. 本轮新发现

### SER-1（P2）`drain_queued_submissions` 文本分支返回语义取反

- 位置：`crates/shadow-server/src/lib.rs:818-843`（尤其 `827-834`），涉及 `submit_queued_text` `:846-857` 与
  `handle_image_input` `:568-580`，调用点 `:449-452`、`:482-484`。
- 详细：`submit_queued_text` 返回「存活」语义（`Ok` 臂返回
  `forward_stream_and_answers(...)`，后者 `None => return true` 表示流正常结束、客户端仍在，见 `:711`；
  `Err` 臂返回 `emit_error(...)`，`:865` 起 `send_event` 送达即 `true`）。两处调用点均按此读：
  `ws_session` 用 `!submit_queued_text(...)`（`:449`、`:482`），`handle_image_input` 用
  `Ok(decoded) => !submit_queued_text(...)`（`:579`）。唯独 `drain_queued_submissions` 把文本臂的返回值直接
  当 `gone`：

  ```rust
  let gone = match submission {
      QueuedSubmission::Text(text) => {
          submit_queued_text(socket, state, &text, Vec::new(), queued).await
      }
      QueuedSubmission::Image(text, images) => {
          handle_image_input(socket, state, &text, images, queued).await
      }
  };
  if gone { return false; }
  ```

  `handle_image_input` 是「true=已断开」（`:568-570` 文档与 `:579` 实现），而 `submit_queued_text` 是
  「true=存活」，两臂语义相反却共用 `gone`。后果：只要 `queued` 中出现一个 `Text` 条目，且其回合正常跑完
  （返回 `true`），`gone=true` → 函数返回 `false` → `ws_session` 的 `!drain(...)` 为真 → **连接被
  误关**；若该文本的 `try_submit` 因 Busy/Invalid 失败，`emit_error` 成功同样返回 `true`，仍误关。
  `queued` 出现文本条目的路径是真实可达的：`forward_stream_and_answers` 在 `completed` 后把尾窗 `user_input`
  压入 `queued`（`:765-767`），图片提交也可在图片回合的尾窗再压入文本。
- 影响：本应「尾窗文本作为独立回合执行」（231 F-2 的承诺）在窗口命中时变成「回合跑完即断开」，后续排队
  提交与重连前消息全部丢失；现有 `test_serve_post_completion_input_runs_as_turn`
  （`tests/serve.rs:3050`）自述该 µs 级窗口「not deterministically hittable from a black-box TCP test」，
  故该缺陷可长期绿着不被发现。
- 建议修法：文本臂改用 `!submit_queued_text(...)`，或把 `submit_queued_text` 统一改成与
  `handle_image_input` 一致的「gone」语义并同步两处调用点；给 `drain_queued_submissions` 加一条
  `Text` 条目直驱（不经尾窗竞态）的判别性单测，或直接对函数返回语义加结构守卫。

### SER-2（P2）WS 帧上限默认值低于自身放行的最大上传

- 位置：`crates/shadow-server/src/lib.rs:211-216`（`ws_handler` 直接用 `ws.on_upgrade(...)`，未调
  `max_frame_size`/`max_message_size`）；校验常量 `:280`（`UPLOAD_MAX_BYTES = 3_750_000`）、`:283`
  （`UPLOAD_MAX_COUNT = 4`）、`:313`（`max_base64_len = 5_000_000`）。
- 详细：`validate_upload` 放行的上限是 4 图 × 5,000,000 base64 字符 = 20,000,000 字节（≈19.07 MiB）的
  单条 `user_input_image` 文本消息。axum 0.8.9 经 tokio-tungstenite 0.29 使用 tungstenite 默认
  `WebSocketConfig`（`Cargo.lock`：axum 0.8.9 → `tokio-tungstenite 0.29.0`），其默认
  `max_message_size = 64 << 20`、`max_frame_size = Some(16 << 20)`
  （`~/.cargo/registry/.../tungstenite-0.29.0/src/protocol/mod.rs:101-102`）。当浏览器把整条消息作为
  单个 WS 帧发出时，≈19 MiB 帧超过 16 MiB 帧上限 → 传输层直接报协议错误关连接，**永远到不了**
  `validate_upload` 的友好 `invalid_prompt` 错误帧。
- 待核实：浏览器对大消息的分帧策略（Chrome/Firefox 可能自行分帧），故实际触发取决于客户端；但服务端
  「放行的最大消息 > 传输默认帧上限」这一不一致是确定的。
- 建议修法：在 `ws_handler` 显式 `ws.max_frame_size(20 << 20).max_message_size(24 << 20)`（或按上限推导
  一个常量），使传输上限不低于校验上限；或把 `UPLOAD_MAX_COUNT`/单图上限下调到 16 MiB 帧可容纳。

### SER-3（P3）多连接下非提交连接状态永久脱同步

- 位置：`crates/shadow-server/src/lib.rs:394-412`（`session_state` 仅在连接建立后发一次）、`:690-711`
  （回合帧只写「提交该回合」的 socket）。
- 详细：`session_state` 的 `turn_in_flight` 只在该连接 upgrade 后快照一次；回合的 `TurnStream` 是
  `try_submit` 返回值，仅由调用它的 `ws_session` 的 `forward_stream_and_answers` 消费，服务端**没有**把
  事件广播给其它连接。于是第二个连接（或多标签页）在回合进行中连入时读到 `turn_in_flight=true`，
  此后既收不到该回合的 `turn_completed`，也收不到任何后续状态帧，UI（`app.js:391-397` 依
  `turn_started`/`turn_completed` 置 `turnRunning`）将永久停在「Stop」直到该连接自己重连。若提交连接
  先离开而非最后一条（`test_serve_remaining_connection_keeps_turn` 的存活者恰是提交者，未覆盖此形），
  存活连接只能看着一个它无法渲染的回合跑完。
- 影响：231 明确支持多连接（最后一条断开才算断开），但只实现了「摘要一次性恢复」，未实现状态再广播。
  属设计缺口 / 易用性问题，非崩溃。
- 建议修法：在回合开始/结束（或 `session_state` 变化）时向所有活跃连接广播一帧轻量 `session_state`，
  或让非提交连接也能订阅事件流；至少在重连摘要之后对状态变化补发。

### SER-4（P3）慢客户端反压拖慢回合

- 位置：`crates/shadow-server/src/driver.rs:492`（`mpsc::channel::<Event>(64)`）、`:517`/`:534`/`:565`
  （`tx.send(...).await`）；消费端 `src/lib.rs:860` 起 `send_event`。
- 详细：驱动任务在 `tokio::select!` 的 `delivery = live.recv()` 分支处理体里 `await` 一次
  `tx.send(event)`；消费端是提交连接的 `forward_stream_and_answers` → `send_event` → `socket.send().await`。
  当远端读取慢、socket 发送背压时，mpsc（容量 64）填满，驱动任务阻塞在 `tx.send`；而该 await 发生在
  select 分支处理体内，`&mut drive`（承载 `turn_guard.start()` 的整个回合循环）在此期间**不再被 poll**，
  于是回合（含 provider 流）被客户端拖慢。同时该任务持有单飞租约与 harness 锁，其它提交只能拿到 busy。
- 影响：一个慢/挂起的远端会把 agent 回合从「服务端主导」变成「客户端主导」，与 162「权威批次先落盘」
  的稳健初衷相悖（虽不丢数据：`stream_lagged` 已承认慢客户端会掉帧）。
- 建议修法：转发改非阻塞 `try_send`（满则丢弃并复用既有 `stream_lagged` 提示，与本仓已接受的降级语义
  一致），或把写 socket 的 backpressure 与回合推进解耦（独立转发任务 + 有界丢弃缓冲），使客户端读取
  速度不再影响回合推进。

### SER-5（P4）`serving on` 先于 bind 打印

- 位置：`crates/shadow-cli/src/serve.rs:158`（`out(format!("shadow: serving on http://{addr}"))`）与
  `crates/shadow-server/src/lib.rs:162-172`（`serve()` 内才真正 `TcpListener::bind`，`serve.rs:175` 才被调用）。
- 详细：CLI 在调用 `shadow_server::serve` 之前就打印了「serving on」；listener 尚未 bind。端口被占用等
  bind 失败时，操作者会先看到「serving on」再看到错误，脚本若以该行作为「可连接」信号会竞态。
- 建议修法：把提示挪到 bind 成功之后（例如让 `serve()` 先返回 listener 句柄，或改为先 bind 再打印）。

### SER-6（P4）WS 客户端帧词汇无协议文档

- 位置：客户端帧定义 `crates/shadow-server/src/lib.rs:222-273`（`ClientMessage` 五变体）。
- 详细：`docs/protocol/protocol.md` 只记 rpc 方法表（`grep session_state|"cancel"|"approval"` 零命中），
  5 种 WS 帧与 `session_state` 控制帧形状仅在源码与 crate CLAUDE.md 中。第三方按协议接入缺权威文档面。
- 建议修法：在协议文档补一节 WS 帧词汇与 `session_state` 形状（不动 rpc 冻结表，符合 231 边界）。

### SER-7（P4）`/index.html` 无路由

- 位置：路由表 `crates/shadow-server/src/lib.rs:121-138` 只有 `/`、`/app.js`、`/style.css`、`/healthz`、
  `/meta`；而资产表 `crates/shadow-webui/src/lib.rs:73-80` 显式把 `/index.html` 归一为 `/`。
- 详细：`asset_response` 的 `WebAssets::get` 能处理 `/index.html`，但 router 没有该路由，`GET /index.html`
  由 axum 直接 404，走不到资产归一逻辑。属小可用性缺口。
- 建议修法：加 `.route("/index.html", get(index_handler))`（或统一到 `/`）。

### SER-8（P4）CLAUDE.md 边界面与实现不符（待核实）

- 位置：`crates/shadow-server/CLAUDE.md:39`「WS 错误帧也必须带正确 `seq`（含 idle 心跳与 token 失效路径）」。
- 详细：全 crate 只有 idle **超时关连接**（`src/lib.rs:355`、`:422-427`），无 idle 心跳帧；认证只在
  upgrade 前的中间件做一次（`src/lib.rs:143-154`），无逐帧 token 复检路径。该边界句引用的两个面当前都
  不存在，疑为历史遗留表述。因无法判定是否指代别的历史机制，标「待核实」。
- 建议修法：若确指 idle 超时关连接，改写为「idle 超时以 `Close` 收尾，不发带 seq 的错误帧」；否则补上
  所指机制或删除该半句。

## 3. 性能优化建议

1. **转发背压解耦**（对应 SER-4）：`driver.rs:492` 的 `mpsc::channel(64)` + `await tx.send` 是回合被客户端
   拖慢的根因；改 `try_send` + 既有 `stream_lagged` 降级，或提高容量并让转发独立于回合推进。这是本模块
   最高价值的性能项。
2. **每帧一次 `String` 分配**：`send_event`（`lib.rs:865-880`）用 `serde_json::to_string` 再
   `Message::Text(line.into())`；流式 `text_delta` 高频，可考虑 `to_vec` + `Utf8Bytes` 或复用缓冲，减少
   短命分配（收益随帧率线性）。
3. **排队/上传路径的整块 clone**：`drain_queued_submissions` 对每个条目 `queued[index].clone()`
   （`lib.rs:825`）会整块复制 `QueuedSubmission::Image` 的 base64（可达数 MB）；`validate_upload` 也把
   `media_type`/`data_base64` 各 clone 一次（`lib.rs:330`）。改为 `into_iter`/`mem::take` 或借用可去掉
   峰值拷贝。
4. **TCP_NODELAY**（待核实）：axum 0.8.9 的 `Serve` 未暴露 `tcp_nodelay`（`axum-0.8.9/src/serve/mod.rs`
   仅有测试内的 `tcp_nodelay_listener`），默认 Nagle 可能给大量小 `text_delta` 帧叠加尾延迟。若延迟敏感，
   需自定义 accept 环或经 hyper-util 设置；影响待实测确认。
5. **`session_state` 快照锁**：`lib.rs:394-412` 在每连接升级时同步取 `approvals.pending()`/`questions.pending()`
   两次锁；单次量小，若未来支持状态广播（SER-3）建议合并为一次快照读取。

## 4. 易用性优化建议

1. **协议文档**：补 WS 五帧与 `session_state` 形状（SER-6），并记录 `seq` 为会话级、`session_state` 无 seq。
2. **启动提示时序**：`serving on` 移到 bind 成功之后（SER-5），避免脚本误判与失败误导。
3. **错误帧载荷**：`emit_error`（`lib.rs:883-898`）的 `turn_id` 恒为空串；建议对回合内错误带回当前
   `turn_id`，便于客户端归位。
4. **状态再广播**：多连接场景补 `session_state` 变化广播或事件订阅（SER-3），消除第二标签页「Stop 卡死」。
5. **`/index.html`**：补路由（SER-7）。
6. **注释归真**：`serve.rs:473` 的 `mcp.servers` 注释（SV-3）与 `Cargo.toml:37-41` 的 `sanitize_root`
   注释（SV-1）应改为与实现一致，减少审读噪声。

## 5. 稳定性优化建议

1. **先修 SER-1**：误关连接是「静默丢消息」类缺陷，且现有测试概率性覆盖不到；建议同时加判别性单测。
2. **修 SER-2**：显式设置帧上限，避免合法最大上传被传输层无提示拒绝；并给上限加一条边界用例。
3. **`None` 臂的 prompt 落盘**：`driver.rs:615-616` 在 harness 中途被 drop 时「nothing to persist beyond the
   prompt already sent」，即 prompt 只上了线、未落盘。停机路径下若回合被 drop，会话文件会缺该回合
   prompt；建议在该臂也补落 `checkpoint + prompt`，或至少注明这是进程退出时的可接受损失。
4. **steer 滞留**：serve 文本只在 `after_tool_results` 后注入（`shadow-core/src/agent/turn.rs:821`），
   单请求回合的插话不会在本回合注入、且下一回合首请求前也不注入，可能在更晚的回合工具轮次才被注入或
   长期滞留（`lib.rs` 装配的 `drain_while(|_| true)` 只在 core 调用源时消费）。文档称「落到下一回合才
   生效」比实现乐观；建议补一条「回合结束后核验/转投 steer 队列」的兜底，或文档如实。
5. **慢客户端隔离**（SER-4）：让客户端读取速度不影响回合推进与单飞租约持有，是本模块最重要的稳定性
   加固。
6. **idle 超时**：`WS_IDLE_TIMEOUT`（`lib.rs:355`）只在空闲循环生效，回合转发期间不设超时——这是
   有意的（长回合），但建议确认与代理/负载均衡的读超时配合，避免中间设备先断。

## 6. 通过的检查项

- **红线·传输层（029）**：server 内无装配决策；provider/registry/权限门/沙箱/MCP/LSP/prompt 层均经
  `shadow-cli/src/serve.rs::assemble_driver` 复用 `crate::run` 单源 helper（`serve.rs:319` 起）。
- **红线·wire 形状**：`ServerFrame`（`lib.rs:333-349`）＝ `Event` 扁平 + 顶层 `type` 镜像
  `kind.type_name()`，零新增事件；`session_state`（`lib.rs:394-412`）为控制帧、明确不带会话序号；
  `renumber`（`lib.rs:550-567`）把 `ToolResult::Image` 塌成摘要、清空 `UserPrompt.images`。
- **红线·无 panic 面**：`grep` 全 src 仅 `driver.rs:509` 一处 `expect`（「runner 必传 live lease」构造
  不变量），无 `unwrap`/`todo!`/`unimplemented!`/`panic!`。
- **红线·lint 未放宽**：无 file 级 `#![allow/#![expect]`；4 处 item 级 `#[allow]`（`lib.rs:380,686`、
  `driver.rs:436`、`serve.rs:319`）均带 `reason`；workspace lints 的 pedantic/cargo/restriction 组原样。
- **合约选择器**：029 / 123 / 162 / 181 / 205 / 231 的活动 `过滤:` 选择器在 `crates/` 内逐名存在（旧稿
  中两个失效名已由 spec 修订注重指，非活动选择器）。
- **seq 单源（123）**：`ServeState::next_seq`（`lib.rs:107-109`）会话级共享；错误帧（`lib.rs:885`）与
  正常帧同源；重连续号。
- **认证（031）**：中间件前置于 upgrade（`lib.rs:124-132,143-154`）；`constant_time_eq` 无早退、
  长度差折入累加器（`auth/mod.rs:138-155`）；空 token 拒启（`auth/mod.rs:52-67`）。
- **图像（181）**：类型白名单 / 预检长度 / 解码上限 / 帧面剥字节四重防线齐备（`lib.rs:290-332,550-567`）。
- **关停（162 D-2=a / 231）**：`shutting_down` 在信号 future 内先置位（`serve.rs:220-254`），
  server future 先 drop 再 drain（`serve.rs:174-203`），断开取消只在最后一条且非停机时触发
  （`lib.rs:639-676`）。
- **结构性守卫**：`test_transport_echo_removed_structural`、`test_harness_has_server_consumer_structural`、
  `test_serve_assembly_applies_prompt_layers_structural`、`test_audit_log_has_production_consumer_structural`、
  `test_two_entries_share_single_projection_structural`、231 的两条装配守卫均在位。

## 7. 建议优先级

1. **SER-1**（P2）修 `drain_queued_submissions` 文本臂返回语义 + 加判别性测试。
2. **SER-2**（P2）`ws_handler` 显式设置 `max_frame_size`/`max_message_size`，与上传校验上限对齐。
3. **SER-4**（P3）转发背压解耦（`try_send`/独立转发），让慢客户端不再拖慢回合。
4. **SER-3**（P3）多连接状态再广播或事件订阅，消除脱同步。
5. **SER-5**（P4）`serving on` 移到 bind 成功之后。
6. **SER-6**（P4）补 WS 协议文档。
7. **SER-7**（P4）补 `/index.html` 路由。
8. **SV-1**（P3）删除死依赖 `shadow-memory` 或落地其共享坐标函数并改注释。
9. **SER-8**（P4，待核实）订正 CLAUDE.md 边界面。
10. **SV-2**（P4）为 `TokenAuth` 手写 redacting `Debug`。
11. **SV-3**（P4）订正 `mcp.servers` 注释。
12. 性能项 §3.2–3.5 与 `None` 臂落盘、steer 滞留兜底（§5.3–5.4）按需排期。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：029（serve + WS + Web UI 托管）、031（token 认证 + 审计导出）、162（真实执行链 + 优雅停机）、231（cancel/审批/steer/`session_state` 控制面）、232（附加目录装配）均已按设计落地并有守卫；差距集中在**协议交付物**——PRD §11.3 要求协议规范文档为「WS / JSON-RPC 的事件与控制契约」，但 `protocol.md` 只记 `shadow rpc`，WS 五帧与 `session_state` 无文档；以及 PRD §10.2 标为 v1 的「CLI 远程模式（本地 CLI 连接远程 serve）」全仓零实现；231 多连接支持只做到摘要一次性恢复（SER-3）。roadmap 的 SSO/RBAC/集中策略/审计 dashboard、原生移动 App、IDE 集成 app-server JSON-RPC 均零实现（非 v1）。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| 029 已定决策（specs/shadow-029-remote-server.spec.md:16） | 命令 `shadow serve [--addr :PORT]` | CLI `Serve { --addr }`，默认 `127.0.0.1:8917`，支持 ephemeral `:0` | 一致 | `crates/shadow-cli/src/lib.rs:171-175` |
| 029 已定决策（:17,21） | WebSocket + JSON 双向流式；事件流经 WS 推送到客户端 | `ClientMessage`（serde internally-tagged `type`）与 `ServerFrame`（`Event` 扁平 + 顶层 `type`）；`forward_stream_and_answers` 流式转发 | 一致 | `crates/shadow-server/src/lib.rs:219-265, 341-350, 690-711` |
| 029 已定决策（:20）/031（:16） | WS 握手校验 token（启动生成或配置） | `ws_auth_middleware` 前置于 upgrade，401 拒绝；`TokenAuth::generate`/`from_config` + 常量时间比较 | 一致 | `crates/shadow-server/src/lib.rs:124-155`；`crates/shadow-server/src/auth/mod.rs:52-71, 138-155` |
| 029 已定决策（:19）/HLD §1.2（hld.md:34） | server 托管内建 Web UI（浏览器直连） | `/`、`/app.js`、`/style.css` 三路由托管 `shadow-webui` 嵌入资产 | 一致 | `crates/shadow-server/src/lib.rs:131-138`；`crates/shadow-webui/src/lib.rs:37-62` |
| 162 已定决策（specs/shadow-162…:25-45） | `ServeDriver` trait + `ServeHarness` 包装 CLI 装配的 `AgentHarness`；`turn_completed` 单源终局 | 实现；server 零装配决策，装配经 `serve.rs::assemble_driver` 复用 `crate::run` 单源 | 一致 | `crates/shadow-server/src/driver.rs`；`crates/shadow-cli/src/serve.rs:319` 起 |
| 162 已定决策（:81-87） | 优雅停机：拒新回合 → 对 recaller drain → 退出（D-2=a） | `shutdown_signal` 先置 `shutting_down`，server future 先 drop 再 drain（预算沿用 `extract_drain_timeout_secs`） | 一致 | `crates/shadow-cli/src/serve.rs:174-208, 220-260` |
| 231 已定决策（specs/shadow-231…:22-35,49-57） | cancel 幂等、断开取消、steer 排队、审批 `ParkApprovalGate` 往返、回退恒 Deny | 全部实现（`ClientMessage::{Cancel,Approval}` + `ConnectionGuard` + `ParkApprovalGate` 装配） | 一致 | `crates/shadow-server/src/lib.rs:249-273, 639-673`；`crates/shadow-cli/src/serve.rs:403-408` |
| 231 已定决策（:66-72） | `session_state` 摘要帧：连接建立后、事件流前发一次，恢复按钮态/pending | 实现（`session_state` 无会话序号，携 `turn_in_flight`/`pending_approval`/`pending_question`） | 一致 | `crates/shadow-server/src/lib.rs:394-417` |
| 231 已定决策（:35）/多连接语义 | 「最后一条连接断开才算断开」，多连接共存时任一断开不取消 | 连接计数实现（`ConnectionGuard` + 最后一条触发取消）；但**非提交连接收不到任何回合帧**，`session_state` 仅连接时发一次 → 状态永久脱同步 | 部分实现 | `crates/shadow-server/src/lib.rs:394-412, 643-673, 690-711` |
| PRD §11.3（prd.md:794）/022 交付物 | 协议规范文档 = 「WS / JSON-RPC 的事件与控制契约（§10.1 协议的超集）」 | `docs/protocol/protocol.md` 只记 `shadow rpc` 方法/事件；**WS 5 客户端帧与 `session_state` 控制帧无权威文档** | 部分实现（文档未回改） | `docs/protocol/protocol.md`（无 WS 段）；`crates/shadow-server/src/lib.rs:222-273, 394-412` |
| PRD §10.2（prd.md:760）/029（:19） | 「CLI 远程模式（本地 CLI 连接远程 serve）」v1 | 全仓**无 WebSocket 客户端**，CLI `Command` 枚举无「连接远程 serve」子命令（`RpcClient` 只 spawn 本地 `shadow rpc`）；029 完成条件亦无对应场景 | 未实现 / 待核实（是否被 030 SSH 远程取代） | `crates/shadow-cli/src/lib.rs:158-209`（Command 枚举）；`crates/shadow-sdk/src/client.rs`（无 WS）；grep 无 `tungstenite`/`ws://` 客户端 |
| 031 已定决策（specs/shadow-031-auth-audit.spec.md:17-19） | 审计复用会话 JSONL，记录工具调用/消息/权限决策；敏感字段清洗；可导出 | `shadow audit <id> [--out]` 导出 JSONL 投影；redact 单源；审计失败不阻塞（`AuditLog` 内 error 事件） | 一致（CSV 缺失见 shadow-protocol §8） | `crates/shadow-cli/src/run.rs:421-440`；`crates/shadow-audit/src/lib.rs:42-55` |
| PRD §10.4（prd.md:773）/031（:108） | SSO / RBAC / 集中策略 / 审计 dashboard | 零实现（grep 全仓无 SSO/RBAC/dashboard 相关代码） | 未实现（roadmap，非 v1） | 全仓 grep 零命中 |
| PRD §10.2（prd.md:763） | 原生移动 App | 零实现 | 未实现（roadmap，非 v1） | 全仓无实现 |
| PRD §10.2（prd.md:762）/§15（prd.md:953） | IDE 集成（app-server JSON-RPC，对齐 codex） | 零实现（grep 无 app-server） | 未实现（roadmap，非 v1） | 全仓 grep 零命中 |

**明确 deferred / excluded（非差距）**

| 项 | 设计出处 | 定性 |
| --- | --- | --- |
| SSO / RBAC / 集中策略 / 审计 dashboard | 031 排除范围（specs/shadow-031…:108）、PRD §10.4 | roadmap 明确排除，非 v1 差距 |
| SSH 认证 / SSH 远程操作 | 031 排除（:109）、029 排除（:96） | 归合约 030，非差距 |
| token 认证与审计 | 029 排除（:95） | 归合约 031（已实现），非 029 差距 |
| SDK 协议规范 | 029 排除（:97） | 归合约 022，非差距 |
| WebUI 前端改造 / 多会话并发与连接池 / serve 侧 MCP-hooks 管理 | 162 排除范围（specs/shadow-162…:126-128, 264-268） | 明示排除，非差距 |
| serve WS 控制面的 add-dir 帧 / MCP roots 通知 / worktree 体系 | 232 排除范围（specs/shadow-232…:610-614） | 明示排除，非差距 |
| auto_dream_on_exit（退出自动 dream） | 162 排除（:270-271） | serve 停机只等在飞臂收尾，不新开 dream，非差距 |
| 反向穿透轻量 agent / 插件 marketplace / L10n / macOS-Windows 沙箱强化 | PRD §10.3（prd.md:768）、prd-non-v1-inventory 第 2/6/7/8 项 | roadmap 零实现；非本 crate v1 差距 |
