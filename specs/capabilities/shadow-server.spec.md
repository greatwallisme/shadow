spec: capability
name: "shadow-server"
tags: [capability]
---

## 意图

serve/WS/WebUI/审计的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-029-remote-server -->
### Rule: serve-up — 服务

场景: serve 启动监听（critical）
  标签: critical
  测试:
    过滤: test_serve_listens_on_addr
    层级: 集成
  假设 执行 `shadow serve --addr :127.0.0.1:PORT`
  当 检查端口监听
  那么 端口处于监听状态

场景: WS 双向流式
  测试:
    过滤: test_serve_ws_message_drives_real_turn
    层级: 集成
  假设 已认证的 `WebSocket` 客户端连接（`JSON` 协议）
  当 发送一条消息
  那么 收到 `text_delta` 事件回显且流式连续

场景: 排队文本回合完成不断开连接（2026-10-05 批2修订）
  测试:
    过滤: test_serve_queued_text_survives_turn_completion
    层级: 集成
  假设 已认证 WS 客户端，队列含尾窗文本提交
  当 排队文本回合正常跑完
  那么 连接保持打开（第三方复审 SER-1：`drain_queued_submissions`
    文本臂与图片臂返回语义相反共用 `gone`，存活被误判断开——
    返回语义收口为统一「gone」约定，调用面单点取反消除）

场景: 上传帧上限不低于校验上限（2026-10-05 批2修订）
  测试:
    过滤: test_serve_ws_frame_limit_ge_validation_limit
    层级: 单元
  当 装配 WS 连接
  那么 传输层 max_frame_size/max_message_size 由上传校验常量推导
    （4 图 × 5,000,000 base64 字符 ≈19MiB > tungstenite 默认帧上限 16MiB
    ——合法上传被传输层先拒、永远到不了 `validate_upload` 的友好错误帧
    （第三方复审 SER-2））

<!-- 来源: shadow-029-remote-server -->
### Rule: serve-safe — 安全

场景: 未认证握手被拒
  测试:
    过滤: test_unauthenticated_handshake_rejected
    层级: 集成
  假设 无 token 或 token 无效
  当 WS 握手
  那么 连接被拒绝

场景: 无效 WS 帧
  测试:
    过滤: test_invalid_ws_frame
    层级: 单元
  假设 客户端发送非法 WS 帧
  当 处理
  那么 连接关闭且错误进入会话事件流

<!-- 来源: shadow-031-auth-audit -->
### Rule: auth — 认证

场景: 有效 token 握手（critical）
  标签: critical
  测试:
    过滤: test_valid_token_handshake
    层级: 集成
  假设 配置或生成了本地 token
  当 携带有效 token 发起 WS 握手
  那么 连接成功且会话可交互

场景: 无效 token 拒绝
  测试:
    过滤: test_invalid_token_rejected
    层级: 集成
  假设 token 错误
  当 WS 握手
  那么 连接被拒绝且返回认证错误

场景: 缺 token 拒绝
  测试:
    过滤: test_missing_token_rejected
    层级: 集成
  假设 未携带 token
  当 WS 握手
  那么 连接被拒绝

<!-- 来源: shadow-031-auth-audit -->
### Rule: dream-audit-projection — dream 生命周期审计投影（2026-09-24 自 180 迁入）

场景: dream 生命周期进审计投影（critical）
  标签: critical
  测试:
    过滤: test_dream_events_in_audit_projection
    层级: 单元
  当 对 DreamStarted / DreamFinished 事件跑 is_audit_event 与 audit project
  那么 两变体均过门控且产出审计记录（trigger 与 ok/summary 摘要可见），
  summary 经导出脱敏 sanitize（credential 形态清洗）

<!-- 来源: shadow-162-m4-serve-real-execution-chain -->
### Rule: real-driver — 真实执行链

场景: WS 消息得到真实模型回复（critical）
  标签: critical
  测试:
    过滤: test_serve_ws_message_drives_real_turn
    层级: 集成
  当 本地 mock provider 下经 WebSocket 发送一条用户消息
  那么 收到的帧序列为真实回合产物：TurnStarted 后跟文本增量与 turn_completed
  终局帧，内容与 mock 脚本一致而非输入回显

场景: 工具调用经真实编排
  测试:
    过滤: test_serve_tool_call_executes_and_streams_result
    层级: 集成
  当 模型脚本发起一次 read 工具调用
  那么 服务端真实执行并推送工具结果帧，后续文本基于结果生成

场景: ask 调用被拒绝且说明原因
  测试:
    过滤: test_serve_ask_tool_denied_with_reason_frame
    层级: 集成
  当 serve 会话中触发 ask 类工具
  那么 返回拒绝错误帧（不执行、不挂起等待审批）

场景: 断线后会话可恢复
  测试:
    过滤: test_serve_session_persisted_across_reconnect
    层级: 集成
  当 连接中断后以同一会话标识重连并继续提问
  那么 新回合的上下文包含断线前历史（rollout 落盘生效）

场景: 会话事件逐条落盘可加载
  测试:
    过滤: test_serve_session_events_persisted_to_rollout
    层级: 集成
  当 一回合完成后读取会话 JSONL
  那么 prompt 事件与回合事件批次均在盘上且事件数与推送帧数一致

场景: serve 优雅停机 drain 在飞记忆臂（2026-09-24 修订新增）
  测试:
    过滤: test_serve_graceful_shutdown_drains_memory
    层级: 集成
  当 回合末 extract/dream 臂在飞时向 serve 进程递送 SIGTERM
  那么 进程先等待在飞臂在 drain 预算内收尾（生命周期/横幅事件成对落盘）
  再退出，会话文件零悬挂 DreamStarted

场景: 并发请求返回忙帧
  测试:
    过滤: test_serve_concurrent_request_busy_frame
    层级: 集成
  当 回合进行中到达第二条用户消息
  那么 第二请求收到忙类错误帧且首回合不受影响

场景: 忙判定串行化语义
  测试:
    过滤: test_serve_try_submit_serializes
    层级: 单元
  当 两个连接同时提交而回合已在飞
  那么 恰一连接胜出驱动，其余收到忙判定；回合结束后判定复位
  并且 在飞回合持续期间（真实驱动内部挂起窗口）重复请求持续忙

场景: 流式推送先于回合完成
  测试:
    过滤: test_serve_frames_stream_during_turn
    层级: 集成
  当 provider 脚本在首 chunk 后挂起（hold 窗口）
  那么 客户端在挂起期间已收到首帧（流式非批处理——F5 断层禁绝）

场景: 回合终局判定不依赖帧形
  测试:
    过滤: test_serve_turn_completed_terminal_frame
    层级: 集成
  当 回合含 narration 文本加工具调用多阶段流
  那么 每回合恰一条 turn_completed 帧且为该回合法线终局（M4 首帧误判禁绝）

场景: 失败回合分类词汇一致
  测试:
    过滤: test_serve_failed_turn_classified_error_stream
    层级: 集成
  当 provider 脚本整回合失败
  那么 客户端收到分类 error 帧（provider 类）与 turn_completed{failure}
  帧、盘面落同批事件——线面=盘面同一词汇，无 turn_failed 塌缩帧（M1 禁绝）

场景: 空文本提交被协议类拒绝
  测试:
    过滤: test_serve_empty_prompt_invalid_frame
    层级: 集成
  当 客户端发送空 text 的 user_input
  那么 收到 invalid_prompt 类错误帧且不启动回合、不占忙槽（M5 塌缩禁绝）

场景: serve 装配含全层提示词（critical）
  标签: critical
  测试:
    过滤: test_serve_assembly_applies_prompt_layers_structural
    层级: 守卫
  假设 shadow-cli serve.rs 生产段源码
  当 扫描 apply_memory_instructions 与 MemoryRecaller::new 装配调用
  那么 两调用存在且先于 ServeHarness 构造（F1 空层断层禁绝——结构守卫）

<!-- 来源: shadow-162-m4-serve-real-execution-chain -->
### Rule: closure-guards — 暗坑排除守卫

场景: echo 形态删除结构守卫（critical）
  标签: critical
  测试:
    过滤: test_transport_echo_removed_structural
    层级: 守卫
  假设 shadow-server 生产段源码
  当 扫描 transport-echo 与 builtin 字面量及 turn_events 函数
  那么 三者均不存在（伪驱动形态禁绝复活）

场景: 孤儿复扫归零守卫（critical）
  标签: critical
  测试:
    过滤: test_harness_has_server_consumer_structural
    层级: 守卫
  假设 全 workspace 非 tests 文件源码
  当 扫描 AgentHarness 与 gated_context_with_model 的生产引用
  那么 shadow-server 生产段存在真实消费点（P-02 排除标准第二条机械化）

场景: 鉴权门保持
  测试:
    过滤: test_unauthenticated_handshake_rejected
    层级: 集成
  当 无有效 token 建立 WS 连接
  那么 握手被拒且不产生任何会话状态
