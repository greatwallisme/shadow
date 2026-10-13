spec: capability
name: "shadow-sdk"
tags: [capability]
satisfies: [REQ-SHADOW-017-SDK]
---

## 意图

双轨 SDK 契约的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-022-sdk -->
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

场景: new_with_limits 装配携带 collapse 配置
  测试:
    过滤: test_sdk_harness_carries_collapse
    层级: 单元
  假设 embedder 传入解析后的 SessionLimits 与 CollapseSettings
  当 经 new_with_limits 构造 harness
  那么 内层 loop 的 collapse 配置与传入值一致（构造参单源，无事后 setter）

<!-- 来源: shadow-022-sdk -->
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

<!-- 来源: shadow-022-sdk -->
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

<!-- 来源: shadow-022-sdk -->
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

<!-- 来源: shadow-022-sdk -->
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
