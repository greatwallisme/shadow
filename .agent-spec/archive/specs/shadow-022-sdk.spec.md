spec: task
name: "shadow-022-sdk"
inherits: project
tags: [m2, sdk, protocol, done]
depends: [shadow-009-cli-modes, shadow-002-core-loop]
estimate: 6d
satisfies: [REQ-SHADOW-017]
---
## 意图

实现双轨 SDK：进程内 Rust 库（`shadow-core` API）+ 进程外协议面（`client` 客户端 +
`handle_rpc`/`serve` 服务端参考 dispatch），交付协议规范文档、Rust 官方客户端、
wire 单源信封与语言无关 conformance 测试套件。

## 已定决策

- 双轨：(A) 进程内 Rust 库，公开 `AgentHarness` / `Session` / `ToolRegistry` / `HookRegistry` 与类型化事件流 API；(B) 进程外协议客户端 `shadow rpc`（JSON-RPC over stdio）+ `shadow serve`（WS）
<!-- 2026-09-28 修订注（SD-8 定夺）：公开面归真为 `AgentHarness` + 类型化事件流 + `handle_rpc`/`serve`/`client`；`ToolContext` re-export 之外增补 `ToolRegistry`（shadow-core）与 `HookRegistry`（shadow-hooks，经新增 shadow-sdk→shadow-hooks 依赖边）门面再导出；`Session` 类型不存在（core 无此类型，会话面=类型化事件流），纸面承诺作废记档 -->
- 交付物：协议规范文档 + Rust 官方客户端 crate + 语言无关 conformance 测试套件
<!-- 2026-09-28 修订注（SD-11 定夺）：「Rust 官方客户端」实体化 = shadow-sdk `client` 面（spawn `shadow rpc` + stdio JSONL 收发 + 请求 id 关联 + 无 `id` 通知分路）；协议文档措辞同步归真（官方 Rust 实现 = 进程内库 + client + 服务端参考面 + 套件） -->
<!-- 2026-09-28 复审修订注（F-16/F-17/F-21 清偿，用户定夺=三项全修）：`request_batch` 改按元素出料 `Vec<Result<Value, RpcClientError>>`（混合成败批不再首错弃兄弟响应）；`route_element` 关联回退兼容 string `id` 回复；`RpcClient` 补 best-effort `Drop`（abort 读者任务；`close()` 仍为正 teardown 面）；以上 client 面变更登记 `Surface::Sdk` v3 -->
- 事件与控制契约：WS / JSON-RPC 覆盖 `turn_started` / `tool_call` / `text_delta` 等事件与 `start` / `inject` / `cancel` / `steer` 控制面
- wire 单源（2026-09-28 修订注，SD-1/SD-5 定夺）：JSON-RPC 信封解析、批请求帧、方法词表（携 Shared/RpcOnly 传输面标注）、错误码与钉定错误文本（`cannot inject after cancel; call reset first`）单源进 shadow-protocol `rpc` 模块；`shadow rpc`（CLI）与 SDK `handle_rpc`/`serve` 均为薄封装共同消费，两份手抄信封实现退役；SDK 参考面实现集恰为词表 Shared 面（`agent.answer`/`mcp.servers` = RpcOnly 有据不实现，一律 `-32000` 拒绝）；SDK 补齐 `agent.compact` 与批请求；取消中断标记构造器单源进 shadow-protocol（合成 `seq`/`turn_id` 语义 doc 随构造器）
<!-- 2026-09-28 复审修订注（F-2/F-8/F-11/F-13/F-14 清偿，用户定夺=码向 doc）：应答策略再下沉单源——`rpc::respond`/`respond_line`（classified 加 dispatch 闭包）为通知不应答、批组装或 None、空 `method` 拒绝的唯一策略点：批内（含顶面）无 `method` 元素一律元素级 `-32700` parse error（码向 doc 收敛，恢复改前行为），两面 dispatch 只剩方法表；即时臂属性入 RPC_METHODS 词表（immediacy 标注单源，两 crate 手写谓词退役）；出站通知帧统一 `notification_envelope` 真消费 -->
- 通知语义（2026-09-28 修订注，SD-4 定夺）：无 `id` 的 JSON-RPC 通知一律不应答（JSON-RPC 2.0 通知语义，与 `shadow rpc` 一致）；`handle_rpc` 签名改 `-> Option<String>`（`None` = 通知），单源信封按 `Option` 出料两面共用
<!-- lint-ack: precedence-fallback-coverage — 通知不应答无优先级/回退链可述：语义由「通知不应答」（handler 返回 None）与「通知用例零响应」（套件 silent 臂，正反两向）两场景覆盖 -->
- 混合分发 serve 面（2026-09-28 修订注，SD-6 定夺）：SDK 新增 `serve` 混合分发传输面——`agent.run` 在 spawned task、`agent.cancel` 经 `CancelHandle` 读者侧即时臂（不排队不取互斥）、stdin EOF 先取消在飞回合再退出，与 `shadow rpc` 同构兑现 189 语义；`agent.answer` 在 serve 面仍按 189 现状报传输面不支持（gate 注入面为后续合约）
<!-- 2026-09-28 复审修订注（F-1 清偿，用户定夺=读者侧即时拒绝）：serve 读者侧即时臂扩 `agent.answer`——park 中的回合在入队前即得 `-32000` unsupported 拒绝（拒绝文本与排队路径单源），RpcOnly 无 gate 语义不变；即时臂判定=词表 immediacy 标注单源 -->
<!-- 2026-09-28 二轮复审修订注（对 e811a93+dff0e7c 复审 20 findings 清偿）：respond 策略补全——空批 `[]` 以单个 `-32700` 信封应答（JSON-RPC 2.0 §6，恢复改前 SDK 行为），批内无 `method` 元素的元素级 `-32700` 扩及无 `id` 元素与非对象元素（`id` 在场回显），空 `method` 检查前置于通知臂在唯一策略点单点执法（`RpcMethodDispatch`「永不收 method 缺失输入」契约由构造成立），`InboundLine::Malformed` 收敛为纯「JSON 不可解析」（unit 变体）；即时臂类别化——`RPC_METHODS` 行携 `RpcImmediateArm`（None/Cancel/Answer），serve/CLI 按 arm 类别执行而非方法名特判，`is_immediate_method` 退役为 `immediate_arm`/`method` 单次扫描；协议模块补单源面——`request_envelope`（client 请求信封）、`classify_reply`/`ReplyLine`（响应侧分帧）、`unknown_method_message`（钉定文本）、`batch_envelope` 元素 trim（行分帧防劈裂）；serve 读侧 I/O 错误与 EOF 同纪律（先取消在飞回合+收停 worker 再出 Err）；compact 配方下沉 core `AgentLoop::manual_compaction_round` 单源（CLI rpc 臂与 `AgentHarness::compact` 薄消费）；client 面收尾——`request_batch` 流关闭路径按元素 `Closed`（已收兄弟结果保留，v3「无首错弃断」全域成立）、通知通道 unbounded 为设计取舍成文（读者任务永不阻塞）、未关联 `id` 帧走通知通道可观测、float 归一化 `id` 关联（v3 描述随迁）；conformance 用例 16→19（methodless-notification-element / non-object-element / empty-batch 三新 case 双面钉定），CLI 真二进制驱动补 `transport` 轴适用面过滤 -->
- conformance 套件强化（2026-09-28 修订注，SD-2 定夺）：断言升级（`result.ok` 值校验、`jsonrpc == "2.0"` 校验、通知零响应 `silent` 臂）+ 用例携适用面（`transport`，缺省两传输面）与 provider 依赖（`needs_provider`）标注 + 有状态串联须同会话按行序串行运行成文 + 免 provider 用例全集经 shadow-cli 集成测试驱动真实 `shadow rpc` 二进制（套件此前只对 scripted demo 自洽）
- 传输卫生三修（2026-10-05 批3c修订，第三方复审 sdk N-1/N-2/N-3）：空行语义收敛——`serve` 逐行读循环对空行/纯空白行跳过不应答（对齐 `shadow rpc` 既有语义，原空行答 -32700 退役；protocol.md 补记「空行为噪声不产生帧」，属向已冻结文档收敛的归真类修订）；`submit_prompt`/`submit_prompt_with_images` 补 `inject` 同款 post-cancel 守卫（取消未 reset 时提交返回 `ERR_INJECT_AFTER_CANCEL` 同钉定文本——原直通开新回合与「取消后控制面拒绝」矛盾）；`RpcClient::close` 子进程收割加超时兜底（超时先 `start_kill` 再 bounded wait，子进程不退出不再永久悬挂）
- 034 冻结落地（2026-09-28 修订注，SD-7 定夺）：`Surface::Sdk` v1 基线入 `shipped_changelog`（六面台账齐整）；SDK pub 面结构守卫钉定（shadow-sdk `tests/sdk_surface.rs`）；守卫声明归真——wire 守卫 = 022 conformance 套件、Rust 类型面守卫 = 结构守卫（versioning.rs / shadow-contract lib.rs / sdk CLAUDE.md / doctor 四处归真）；本战役破坏性签名变更（`handle_rpc`、`ConformanceSuite::run`）登记 v2
- SDK 入口管道措辞（2026-09-28 修订注，SD-9 定夺）：SDK 入口与 CLI 同过权限管道；沙箱路由由嵌入方经 `with_sandbox` 附加（默认 `local_direct` 等价于不挂），「同样过 SandboxGate」措辞退役
<!-- lint-ack: decision-coverage — 语言覆盖政策（官方仅维护 Rust、Python/TS 社区主导）属交付范围声明，非行为契约 -->

## 边界

### 允许修改
- crates/shadow-sdk/**
- docs/protocol/**
- crates/shadow-protocol/src/rpc.rs
- crates/shadow-protocol/src/lib.rs
- crates/shadow-protocol/src/event.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/tests/cli.rs
- crates/shadow-contract/src/versioning.rs
- crates/shadow-contract/src/lib.rs

### 禁止做
- 不破坏对外协议契约（v1 后冻结，§13.5；实现向已冻结文档收敛的归真类修订除外）
- 不把 conformance 套件限定为仅 Rust
- 不在 SDK 层绕过会话核心直接改状态
- 不在 shadow-protocol 之外自建第二份 JSON-RPC 信封/方法词表/钉定错误文本（wire 单源）

## 完成条件

### Rule: in-process — 进程内

场景: AgentHarness 嵌入（critical）
  标签: critical
  测试:
    过滤: test_agent_harness_embed
    层级: 集成
  假设 一个 Rust 应用依赖 `shadow-core`
  当 调用 `AgentHarness` 发起请求
  那么 返回类型化事件流（`turn_started` / `tool_call` / `text_delta`）

场景: 控制面操作
  测试:
    过滤: test_sdk_control_plane
    层级: 集成
  假设 SDK 持有会话句柄
  当 发出 `cancel`
  那么 回合停止且事件流含中断标记

### Rule: out-of-process — 进程外

场景: shadow rpc 驱动会话
  测试:
    过滤: test_rpc_drives_session
    层级: 集成
  假设 `shadow rpc` 子进程已启动
  当 以 JSON-RPC over stdio 发送请求
  那么 收到一致的事件流响应

场景: 非法 RPC 消息拒绝
  测试:
    过滤: test_invalid_rpc_rejected
    层级: 单元
  假设 发送格式非法的 RPC 消息
  当 处理
  那么 返回错误响应且进程不崩溃

场景: 通知不应答
  测试:
    过滤: test_handle_rpc_notification_not_answered
    层级: 单元
  假设 无 `id` 的 JSON-RPC 通知行
  当 `handle_rpc` 处理
  那么 返回 `None` 不写响应线且方法效果照常生效

场景: 批请求串行处理
  测试:
    过滤: test_handle_rpc_batch_queued_serial
    层级: 单元
  假设 顶层数组批请求含混排元素
  当 `handle_rpc` 处理
  那么 批内元素串行执行并回元素级响应数组且全通知批零响应

场景: 手动压缩回合
  测试:
    过滤: test_handle_rpc_compact_returns_events
    层级: 单元
  假设 SDK 参考面已注入对话
  当 发送 `agent.compact`
  那么 返回 `ok:true` 且 `events` 数组（截断压缩不经 provider）

场景: inject after cancel 钉定文本
  测试:
    过滤: test_handle_rpc_inject_after_cancel_pinned_text
    层级: 集成
  假设 会话已取消未 reset
  当 发送 `agent.inject`
  那么 `-32000` 错误文本逐字等于 shadow-protocol 钉定常量（无 `harness error:` 库面前缀）
  <!-- lint-ack: external-io-error-strength — 本场景验 in-process 错误映射无外部 I/O；传输面真实验证由「conformance 套件驱动真实传输」承担（inject-after-cancel-rejected 用例对真 shadow rpc 二进制逐字核对同一钉定文本） -->

场景: 取消后 submit 拒绝
  测试:
    过滤: test_harness_submit_prompt_after_cancel_rejected
    层级: 集成
  假设 harness 已 cancel 未 reset
  当 调用 `submit_prompt`（含 with_images 变体）
  那么 返回 `ERR_INJECT_AFTER_CANCEL` 同钉定文本错误且不开新回合

### Rule: mixed-dispatch — serve 混合分发

场景: serve 运行中即时取消
  测试:
    过滤: test_serve_immediate_cancel_during_run
    层级: 集成
  假设 serve 会话回合在飞且 provider 尚未产出首个块
  当 读者侧写入 `agent.cancel` 行
  那么 该 `agent.run` 即时返回 `{"ok":false,"interrupted":true}` 且回合不再继续

场景: serve park 中 answer 即时拒绝
  测试:
    过滤: test_serve_parked_answer_rejected_immediately
    层级: 集成
  假设 serve 会话回合 park 在问题上（嵌入方接 gate）
  当 读者侧写入 `agent.answer` 行
  那么 即时返回 `-32000` unsupported 拒绝（不入队不被 park 阻塞）且该拒绝文本与排队路径单源

场景: serve pre-cancelled run 中断标记
  测试:
    过滤: test_serve_precancelled_run_returns_interrupt_marker
    层级: 集成
  假设 serve 会话已取消未 reset
  当 发送 `agent.run`
  那么 返回 `ok:true` 且 `events[0]` 为真 `Event` 形状（`type:"error"` + `interrupted`，含 `seq`/`ts`/`turn_id`）

场景: serve 空行跳过不应答
  测试:
    过滤: test_serve_skips_blank_lines
    层级: 集成
  假设 serve 会话就绪
  当 读者侧写入空行与纯空白行
  那么 两行均无任何应答帧（噪声不入 -32700）且后续合法请求照常应答

### Rule: client — 官方客户端

场景: 客户端 id 关联与通知分路
  测试:
    过滤: test_rpc_client_correlates_ids_and_routes_notifications
    层级: 单元
  假设 客户端经内存流连接协议服务
  当 并发发起请求并接收无 `id` 通知
  那么 响应按请求 `id` 关联返回且通知进独立通道不串扰

场景: 客户端批请求按元素出料
  测试:
    过滤: test_rpc_client_batch_reports_each_element
    层级: 单元
  假设 客户端发送含成败混合元素的批请求
  当 批响应返回
  那么 逐元素得到各自 `Result`（成功值或错误码）且顺序同请求序（首错不再弃兄弟响应）

场景: 客户端 string id 回复关联
  测试:
    过滤: test_rpc_client_correlates_string_id_replies
    层级: 单元
  假设 对端把数字 `id` 规范化为字符串回传
  当 该回复到达
  那么 仍按同一请求关联解析（不误入通知通道）

场景: 客户端裸 drop 收停读者任务
  测试:
    过滤: test_rpc_client_drop_aborts_reader
    层级: 单元
  假设 客户端经内存流构建且未调用 `close`
  当 客户端被 drop
  那么 读者任务被收停（底层流被释放）不永久悬挂

场景: close 收割僵死子进程
  测试:
    过滤: test_rpc_client_close_kills_stuck_child
    层级: 集成
  假设 客户端子进程忽略 stdin 关闭不退出
  当 调用 `close`（子进程收割超时兜底）
  那么 收割超时后子进程被 kill 且 `close` 在有界时间内返回成功

### Rule: wire-single-source — wire 单源

场景: 方法词表单源
  测试:
    过滤: test_rpc_method_table_matches_vocabulary
    层级: 单元
  假设 shadow-protocol 词表携带方法与传输面标注
  当 SDK 参考面对照词表自查
  那么 实现集恰为 Shared 面且 RpcOnly 方法一律 `-32000` 拒绝

场景: 批内无 method 元素 parse error
  测试:
    过滤: test_batch_methodless_element_answers_parse_error
    层级: 单元
  假设 批请求含缺 `method` 的元素
  当 两面参考 dispatch 应答
  那么 该元素得元素级 `-32700` parse error（码向 doc 收敛单点在 `rpc::respond`）

场景: 中断标记构造器单源
  测试:
    过滤: test_interrupt_marker_event_shape
    层级: 单元
  假设 取消中断标记为协议级合成事件
  当 shadow-protocol 单源构造器产出事件
  那么 事件为真 `Event` 形状（`type:"error"` + `interrupted`）且合成 `seq`/`turn_id` 语义成文于构造器 doc

### Rule: conformance — 一致性

场景: conformance 套件跑通
  测试:
    过滤: test_conformance_suite_passes
    层级: 集成
  假设 一个对照协议实现的非 Rust 客户端
  当 运行 conformance 套件
  那么 全部协议用例通过

场景: 协议漂移被拒
  测试:
    过滤: test_protocol_drift_rejected
    层级: 集成
  假设 协议实现偏离规范
  当 运行 conformance 套件
  那么 漂移用例失败且退出码非 0

场景: 套件断言强化
  测试:
    过滤: test_conformance_rejects_field_drift
    层级: 集成
  假设 实现把请求回成缺 `ok` 或错 `jsonrpc` 版本的 result
  当 运行 conformance 套件
  那么 字段漂移用例失败且漂移被具名归因

场景: 通知用例零响应
  测试:
    过滤: test_conformance_silent_case_passes
    层级: 集成
  假设 套件含无 `id` 通知用例（期望零响应）
  当 对不回通知的合规实现运行
  那么 `silent` 用例通过且对误回响应的实现失败

## 排除范围

- 远程 serve / WS 服务端（合约 029）
- 语言覆盖中 Python / TS 官方实现（社区主导）
- `agent.answer` 的 SDK gate 注入面（189 记档的后续合约）
