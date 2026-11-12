spec: capability
name: "shadow-sdk"
tags: [capability]
satisfies: [REQ-SHADOW-017-SDK, REQ-SHADOW-056-SDK]
---

## 意图

把 shadow 当作**库**和**子进程**嵌进别人程序的两个入口（合约 017/022）。

这个 crate 不实现 agent——它实现的是「谁持有会话、谁读事件」这一层的形状。三条面：

- **进程内**（`AgentHarness`）：宿主给一个 tool registry 与 provider，拿到的是类型化事件流与四个
  控制动作（inject / cancel / compact / submit）。harness 负责把上下文、权限门、读取状态账本、
  子代理运行时、会话限额、系统提示基线装配成一次可执行的运行。
- **进程外**（`shadow rpc` / `handle_rpc` / `serve`）：一行一个 JSON 帧的 stdio 协议，方法表来自
  `shadow-protocol::rpc` 的单源词表，**不得在此自建第二份**。
- **官方客户端**（`RpcClient`）：`request` / `batch` / `close`，把同行请求按 id 关联到各自的
  future，通知单独分路。

保证的东西按重要性排：**第一，回合永远不会被一个被丢弃的 future 拖死。** 请求或批 future 被
drop（select / timeout / abort）时必须释放它占住的 pending 槽，否则长连接会按取消次数泄漏表项。
**第二，一个 park 中的回合不对任何输入沉默。** 回合被 park 住（等 MCP 应答之类）时，再次提交必须
立刻被拒并说明原因，而不是排进队列等到天荒地老；先 cancel 再 submit 同样是立刻拒绝。
**第三，流关闭不等于丢失已到达的数据。** 批请求在流中途关闭时，已经收到的兄弟元素必须仍然返回
——「连接断了」不该抹掉已经拿到的结果。

协议细节上有一条容易忽略但必须钉死：id 关联必须做归一化——服务端把数字 id 回成等价的浮点或字符
串形式仍要能路由；批里没有 `method` 的元素回 -32700 而不是拖累整批；空行跳过；通知永远不应答
（应答一条通知等于凭空造出一个 id）。

最后是**冻结面**：SDK 的 Rust pub 表面与 wire 一致面都在 034 的六冻结面之内，
`tests/sdk_surface.rs` 是结构守卫，协议文档与 `RPC_METHODS` 词表必须逐条对得上——
文档里写了代码里没有的方法，就是给使用者一个不存在的承诺。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-sdk/**：：；`src/harness.rs`（`AgentHarness`：进程内嵌入面、上下文装配、四个控制动作）；`src/rpc.rs`（`handle_rpc` / `serve` 的行协议分派，方法表消费 `shadow-protocol::rpc` 词表）；`src/client.rs`（`RpcClient`：request / batch / close、pending 槽与 id 归一化）；`src/conformance.rs`（wire 一致性套件与参考 dispatch）；`src/lib.rs`、`src/bin/rpc_demo.rs`（示例二进制，供跨进程覆盖用）；`tests/sdk.rs`、`tests/sdk_surface.rs`（冻结 pub 表面结构守卫）、`tests/protocol_doc_guard.rs`；crates/shadow-contract/src/versioning.rs：中 `Surface::Sdk` 的登记（仅当 pub 表面变更时

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁在此自建 JSON-RPC 方法词表或应答策略——`shadow-protocol::rpc` 是单源，文档也必须与 `RPC_METHODS` 逐条对齐（写了代码里没有的方法等于给使用者一个不存在的承诺）
- 禁让被丢弃的请求 / 批 future 泄漏 pending 槽——drop 必须释放（含批请求占住的全部槽）
- 禁让 park 中的回合对新输入沉默——park 期间再次 submit 必须立刻被拒并说明原因
- 禁让流关闭抹掉已到达的兄弟元素（批请求必须返回已收到的部分）
- 禁把 id 关联做成严格类型比较——数字 / 归一化浮点 / 字符串形式的等价 id 都要能路由到原请求
- 禁应答通知——通知没有 id，应答一条通知等于凭空造一个
- 禁让批里无 `method` 的元素拖累整批——该元素单独回 -32700
- 禁对空行应答
- 禁让 `close` 只关一半——僵死子进程必须被收割
- 禁在 harness 装配里替宿主决定权限模型或沙箱策略（`gated_context` 不自动附沙箱，由嵌入者经 `with_sandbox` 显式接）
- 禁让 `new_with_limits` 丢失 collapse 配置或覆盖宿主的会话限额
- 禁让空 registry 的失败变成不可读的 marker 断言——panic 消息必须点名空工具列表
- 禁让嵌入者的自定义基线绕开 `normalize_custom_baseline`（缺陷告警必须与 CLI 面同源）
- 禁让自定义基线以空文本被接受（158 明令禁止空系统提示）

## 完成条件

### Rule: in-process — 进程内

场景: AgentHarness 嵌入 等 6 项见证
  标签: critical
  测试:
    过滤: test_agent_harness_embed
    过滤: test_sdk_control_plane
    过滤: test_sdk_harness_wires_runtime_capabilities
    过滤: test_sdk_harness_context_matches_execution
    过滤: test_sdk_harness_applies_session_limits
    过滤: test_sdk_harness_seeds_default_prompt
    过滤: test_sdk_harness_prompt_survives_window_rebuild
    层级: 集成
  假设 AgentHarness 嵌入：一个 Rust 应用依赖 `shadow-core`；控制面操作：SDK 持有会话句柄；harness 装配接线运行时能力：一个按生产装配构造的 harness；harness 上下文与执行一致：一个 harness；会话限额真正落到 agent：一组显式的会话限额；系统提示基线就位：一个未显式给提示词的 harness，以及一次窗口重建
  当 AgentHarness 嵌入：调用 `AgentHarness` 发起请求；控制面操作：发出 `cancel`；harness 装配接线运行时能力：inject 后跑一个回合；harness 上下文与执行一致：检查其上下文与真正执行时使用的那份；会话限额真正落到 agent：装配 harness；系统提示基线就位：取系统提示
  那么 以下各条同时成立：
    - AgentHarness 嵌入：返回类型化事件流（`turn_started` / `tool_call` / `text_delta`）
    - 控制面操作：回合停止且事件流含中断标记
    - harness 装配接线运行时能力：运行时能力（工具注册表、上下文、权限门）都已接上并产出事件
    - harness 上下文与执行一致：两者是同一份（不得出现「对外声明一个上下文、实际执行用另一个」）
    - 会话限额真正落到 agent：上下文窗口、压缩窗口、最大输出、流重试预算等逐项落到 agent 上
    - 系统提示基线就位：含 `# Shadow` 与工作原则段、工具列表已展开；窗口重建后基线仍在

场景: 提示词覆盖胜出且空值被拒 等 5 项见证
  测试:
    过滤: test_sdk_harness_override_wins_and_empty_rejected
    过滤: test_sdk_harness_empty_registry_panic_names_empty_listing
    过滤: test_sdk_context_with_ssh
    过滤: test_sdk_gated_context_no_config
    过滤: test_sdk_harness_carries_collapse
    层级: 集成
  假设 提示词覆盖胜出且空值被拒：宿主提供一份自定义提示词，以及一份空提示词；空 registry 的 panic 点名空列表：一个没有任何工具的 registry；ssh 注入点：SDK 上下文经 `with_ssh` 注入端点；gated_context 不读配置：默认构造的 `gated_context`；new_with_limits 装配携带 collapse 配置：embedder 传入解析后的 SessionLimits 与 CollapseSettings
  当 提示词覆盖胜出且空值被拒：装配；空 registry 的 panic 点名空列表：装配 harness；ssh 注入点：检查上下文；gated_context 不读配置：检查上下文；new_with_limits 装配携带 collapse 配置：经 new_with_limits 构造 harness
  那么 以下各条同时成立：
    - 提示词覆盖胜出且空值被拒：自定义者覆盖基线生效；空值被拒绝（空提示词会把工具与原则一起抹掉）
    - 空 registry 的 panic 点名空列表：panic 消息里点名空工具列表（而不是给一个不可读的 marker 断言）
    - ssh 注入点：ssh 字段就是注入的端点，且会话槽已装配（不每次重拨）
    - gated_context 不读配置：ssh 为空、沙箱未附（库不读 shadow.toml，也不替宿主决定隔离策略）
    - new_with_limits 装配携带 collapse 配置：内层 loop 的 collapse 配置与传入值一致（构造参单源，无事后 setter）

### Rule: out-of-process — 进程外

场景: shadow rpc 驱动会话 等 6 项见证
  测试:
    过滤: test_rpc_drives_session
    过滤: test_invalid_rpc_rejected
    过滤: test_handle_rpc_notification_not_answered
    过滤: test_handle_rpc_batch_queued_serial
    过滤: test_handle_rpc_compact_returns_events
    过滤: test_handle_rpc_inject_after_cancel_pinned_text
    层级: 集成
  假设 shadow rpc 驱动会话：`shadow rpc` 子进程已启动；非法 RPC 消息拒绝：发送格式非法的 RPC 消息；通知不应答：无 `id` 的 JSON-RPC 通知行；批请求串行处理：顶层数组批请求含混排元素；手动压缩回合：SDK 参考面已注入对话；inject after cancel 钉定文本：会话已取消未 reset
  当 shadow rpc 驱动会话：以 JSON-RPC over stdio 发送请求；非法 RPC 消息拒绝：处理；通知不应答：`handle_rpc` 处理；批请求串行处理：`handle_rpc` 处理；手动压缩回合：发送 `agent.compact`；inject after cancel 钉定文本：发送 `agent.inject`
  那么 以下各条同时成立：
    - shadow rpc 驱动会话：收到一致的事件流响应
    - 非法 RPC 消息拒绝：返回错误响应且进程不崩溃
    - 通知不应答：返回 `None` 不写响应线且方法效果照常生效
    - 批请求串行处理：批内元素串行执行并回元素级响应数组且全通知批零响应
    - 手动压缩回合：返回 `ok:true` 且 `events` 数组（截断压缩不经 provider）
    - inject after cancel 钉定文本：`-32000` 错误文本逐字等于 shadow-protocol 钉定常量（无 `harness error:` 库面前缀） <!-- lint-ack: external-io-error-strength — 本场景验 in-process 错误映射无外部 I/O；传输面真实验证由「conformance 套件驱动真实传输」承担（inject-after-cancel-rejected 用例对真 shadow rpc 二进制逐字核对同一钉定文本） -->

场景: 取消后 submit 拒绝 等 3 项见证
  测试:
    过滤: test_harness_submit_prompt_after_cancel_rejected
    过滤: test_rpc_method_table_matches_vocabulary
    过滤: test_batch_methodless_element_answers_parse_error
    层级: 集成
  假设 取消后 submit 拒绝：harness 已 cancel 未 reset；方法表与词表一致：一条调用未在词表内方法的请求；批里无 method 元素单独回解析错误：一个批里既有正常请求元素、也有缺 `method` 的元素
  当 取消后 submit 拒绝：调用 `submit_prompt`（含 with_images 变体）；方法表与词表一致：分发；批里无 method 元素单独回解析错误：分发
  那么 以下各条同时成立：
    - 取消后 submit 拒绝：返回 `ERR_INJECT_AFTER_CANCEL` 同钉定文本错误且不开新回合
    - 方法表与词表一致：回 -32000 且消息点名该方法与可用集合（方法表来自单源词表，不自建）
    - 批里无 method 元素单独回解析错误：正常元素照常应答，缺 method 的元素单独回 -32700（不得拖累整批）

### Rule: mixed-dispatch — serve 混合分发

场景: serve 运行中即时取消 等 6 项见证
  测试:
    过滤: test_serve_immediate_cancel_during_run
    过滤: test_serve_parked_answer_rejected_immediately
    过滤: test_serve_precancelled_run_returns_interrupt_marker
    过滤: test_serve_skips_blank_lines
    过滤: test_serve_cross_process_matches_handle_rpc
    过滤: test_serve_reader_error_cancels_parked_turn_and_reaps
    层级: 集成
  假设 serve 运行中即时取消：serve 会话回合在飞且 provider 尚未产出首个块；serve park 中 answer 即时拒绝：serve 会话回合 park 在问题上（嵌入方接 gate）；serve pre-cancelled run 中断标记：serve 会话已取消未 reset；serve 空行跳过不应答：serve 会话就绪；跨进程两面一致：同一批帧序列分别喂给 `handle_rpc` 与 `serve`；读者出错时取消已 park 的回合并被回收：一个回合已 park 住等待应答
  当 serve 运行中即时取消：读者侧写入 `agent.cancel` 行；serve park 中 answer 即时拒绝：读者侧写入 `agent.answer` 行；serve pre-cancelled run 中断标记：发送 `agent.run`；serve 空行跳过不应答：读者侧写入空行与纯空白行；跨进程两面一致：收集全部应答；读者出错时取消已 park 的回合并被回收：输入流读取失败
  那么 以下各条同时成立：
    - serve 运行中即时取消：该 `agent.run` 即时返回 `{"ok":false,"interrupted":true}` 且回合不再继续
    - serve park 中 answer 即时拒绝：即时返回 `-32000` unsupported 拒绝（不入队不被 park 阻塞）且该拒绝文本与排队路径单源
    - serve pre-cancelled run 中断标记：返回 `ok:true` 且 `events[0]` 为真 `Event` 形状（`type:"error"` + `interrupted`，含 `seq`/`ts`/`turn_id`）
    - serve 空行跳过不应答：两行均无任何应答帧（噪声不入 -32700）且后续合法请求照常应答
    - 跨进程两面一致：两者逐条相同（serve 与 rpc 是同一份 wire 契约），且通知不产生应答条目
    - 读者出错时取消已 park 的回合并被回收：serve 及时结束、已 park 的回合被取消、任务被回收（不泄漏也不 panic）

场景: 批中含请求时按数组应答 等 2 项见证
  测试:
    过滤: test_rpc_client_batch_reports_each_element
    层级: 单元
  假设 批中含请求时按数组应答：一个批里含两个请求与一个通知；批中的应答全部产出：客户端发一个两元素的批
  当 批中含请求时按数组应答：分发；批中的应答全部产出：服务端逐元素应答
  那么 以下各条同时成立：
    - 批中含请求时按数组应答：应答是数组且恰两个元素（通知不占位），元素 id 与请求对应
    - 批中的应答全部产出：批结果里两个元素都在（每个元素都要被报告，不能只回第一个）

### Rule: client — 官方客户端

场景: 客户端 id 关联与通知分路 等 6 项见证
  测试:
    过滤: test_rpc_client_correlates_ids_and_routes_notifications
    过滤: test_rpc_client_correlates_string_id_replies
    过滤: test_rpc_client_drop_aborts_reader
    过滤: test_rpc_client_close_kills_stuck_child
    过滤: test_dropped_request_future_releases_pending_slot
    层级: 单元
  假设 客户端 id 关联与通知分路：客户端经内存流连接协议服务；客户端批请求按元素出料：客户端发送含成败混合元素的批请求；客户端 string id 回复关联：对端把数字 `id` 规范化为字符串回传；客户端裸 drop 收停读者任务：客户端经内存流构建且未调用 `close`；close 收割僵死子进程：客户端子进程忽略 stdin 关闭不退出；丢弃的请求 future 释放 pending 槽：一个请求 future 被丢弃（超时 / abort）
  当 客户端 id 关联与通知分路：并发发起请求并接收无 `id` 通知；客户端批请求按元素出料：批响应返回；客户端 string id 回复关联：该回复到达；客户端裸 drop 收停读者任务：客户端被 drop；close 收割僵死子进程：调用 `close`（子进程收割超时兜底）；丢弃的请求 future 释放 pending 槽：连接继续存活
  那么 以下各条同时成立：
    - 客户端 id 关联与通知分路：响应按请求 `id` 关联返回且通知进独立通道不串扰
    - 客户端批请求按元素出料：逐元素得到各自 `Result`（成功值或错误码）且顺序同请求序（首错不再弃兄弟响应）
    - 客户端 string id 回复关联：仍按同一请求关联解析（不误入通知通道）
    - 客户端裸 drop 收停读者任务：读者任务被收停（底层流被释放）不永久悬挂
    - close 收割僵死子进程：收割超时后子进程被 kill 且 `close` 在有界时间内返回成功
    - 丢弃的请求 future 释放 pending 槽：它占住的 pending 槽被释放，后续请求仍可关联

场景: 丢弃的批 future 释放全部槽 等 4 项见证
  测试:
    过滤: test_dropped_batch_future_releases_all_slots
    过滤: test_rpc_client_correlates_float_normalized_ids
    过滤: test_rpc_client_unmatched_id_frame_stays_observable
    过滤: test_rpc_client_batch_keeps_received_siblings_when_stream_closes
    层级: 集成
  假设 丢弃的批 future 释放全部槽：一个含多个元素的批 future 被丢弃；浮点归一 id 关联：请求用整数 id、服务端回等价的浮点形式；未匹配 id 的帧保持可观察：服务端回一个与任何在途请求都不匹配的 id；流关闭保留已到达的兄弟元素：一个批请求，服务端只回了部分元素后关闭流
  当 丢弃的批 future 释放全部槽：检查 pending 表；浮点归一 id 关联：收到应答；未匹配 id 的帧保持可观察：处理；流关闭保留已到达的兄弟元素：批 future 结束
  那么 以下各条同时成立：
    - 丢弃的批 future 释放全部槽：该批占住的全部槽都被释放（批是多人占位，只释放一个是泄漏）
    - 浮点归一 id 关联：仍关联到原请求（id 归一化，不做严格类型比较）
    - 未匹配 id 的帧保持可观察：该帧不被静默吞掉（可观察），而已匹配的请求照常解析
    - 流关闭保留已到达的兄弟元素：已收到的元素被返回（连接断了不该抹掉已拿到的结果）

### Rule: conformance — 一致性

场景: conformance 套件跑通 等 6 项见证
  测试:
    过滤: test_conformance_suite_passes
    过滤: test_protocol_drift_rejected
    过滤: test_conformance_rejects_field_drift
    过滤: test_conformance_silent_case_passes
    过滤: test_protocol_doc_matches_rpc_methods
    过滤: test_conformance_cases_reference_known_methods
    层级: 集成
  假设 conformance 套件跑通：一个对照协议实现的非 Rust 客户端；协议漂移被拒：协议实现偏离规范；套件断言强化：实现把请求回成缺 `ok` 或错 `jsonrpc` 版本的 result；通知用例零响应：套件含无 `id` 通知用例（期望零响应）；协议文档与词表逐条对齐：协议文档与 `RPC_METHODS` 词表；conformance 用例只引用已知方法：conformance 套件的用例表
  当 conformance 套件跑通：运行 conformance 套件；协议漂移被拒：运行 conformance 套件；套件断言强化：运行 conformance 套件；通知用例零响应：对不回通知的合规实现运行；协议文档与词表逐条对齐：双向比对；conformance 用例只引用已知方法：逐条核对所引用的方法名
  那么 以下各条同时成立：
    - conformance 套件跑通：全部协议用例通过
    - 协议漂移被拒：漂移用例失败且退出码非 0
    - 套件断言强化：字段漂移用例失败且漂移被具名归因
    - 通知用例零响应：`silent` 用例通过且对误回响应的实现失败
    - 协议文档与词表逐条对齐：文档里列出的每个方法都在词表中，词表里每个方法都被文档覆盖（任一方向的偏差都会给使用者 一个不存在的承诺或漏掉一个真实方法）
    - conformance 用例只引用已知方法：全部落在词表内（用例引用一个不存在的方法会永远"通过"）
### Rule: surface-stability — pub 表面冻结

SDK 是外部嵌入者写代码时直接对着写的那一层，任何重命名或删除都是破坏性变更；
`serve` 面同理，它必须始终可调用。

场景: 冻结的 pub 表面与 serve 可调用 等 2 项见证
  标签: critical
  测试:
    过滤: test_sdk_type_surface_frozen
    过滤: serve_face_stays_callable
    层级: 集成
  假设 当前 sdk crate 的 pub 表面；一个 serve 面的调用点
  当 结构守卫扫描；编译期调用
  那么 以下各条同时成立：
    - pub 类型面与本版本冻结清单逐一相符（增删改都会让守卫红）（034 六冻结面之一：增删改任一 pub 项即红）
    - serve 面保持可调用（签名与可见性不变）

<!-- 来源: REQ-SHADOW-056 自定义系统基线 prompt -->

### Rule: sdk-custom-baseline — 嵌入者的自定义基线

SDK 是第四个装配点（158 已经把它纳入），因此自定义基线也必须在这里可达：一个嵌入者
如果不能用同一份基线组合自己的前缀，他与 CLI 跑出来的行为差异就无从归因。

入口是一个 builder 方法而不是构造函数重载：`new` / `new_with_limits` 的签名属于冻结表面，
加参数是破坏性变更；builder 是纯加法。基线文本在组合期被规范化（与 CLI 同一条
`normalize_custom_baseline`），因此缺陷告警走同一个诊断面。

空文本被拒绝：空系统提示是 158 明令禁止的形态，静默接受它等于把一个没有身份的会话交给嵌入者。

场景: 自定义基线进入 SDK 前缀 等 3 项见证
  标签: critical
  测试:
    过滤: test_sdk_custom_baseline_replaces_default
    过滤: test_sdk_custom_baseline_rejects_empty_text
    过滤: test_sdk_custom_baseline_normalizes_placeholders
  层级: 集成
  假设 一个带自定义基线的 harness；一次传入空文本；一次传入缺 `{{TOOLS}}` 的基线
  当 装配
  那么 以下各条同时成立：
    - 自定义基线：首个请求的 system 字段以该文本开头，工具清单按 harness 的注册表展开
    - 空文本：返回分类错误，不落一个空系统提示
    - 缺占位符：规范化补上工具段，告警与 CLI 面同源
