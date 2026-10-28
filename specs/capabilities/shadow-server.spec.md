spec: capability
name: "shadow-server"
tags: [capability]
satisfies: [REQ-SHADOW-016-SERVE, REQ-SHADOW-028, REQ-SHADOW-047-SERVE]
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

<!-- 来源: shadow-231-serve-ws-control-face -->
### Rule: shadow-231-serve-ws-control-face — 无归组场景收编（M3 全量搬定夺）


场景: cancel 帧中止在飞回合
  测试:
    过滤: test_serve_cancel_frame_interrupts_turn
    层级: 集成
  假设 会话有一回合在飞且无挂起
  当 客户端发送 {"type":"cancel"}
  那么 回合在 checkpoint 中止且客户端收到 interrupted 分类 error 帧与 turn_completed 帧
  并且 会话文件含该回合完整事件可 resume

场景: cancel 幂等
  测试:
    过滤: test_serve_cancel_when_idle_is_noop
    层级: 集成
  假设 无回合在飞
  当 客户端发送 {"type":"cancel"}
  那么 无错误帧、连接保持、会话状态零变化

场景: cancel 释放在场提问挂起
  测试:
    过滤: test_serve_cancel_resolves_parked_question_declined
    层级: 集成
  假设 回合停在 AskUserQuestion 提问挂起
  当 客户端发送 {"type":"cancel"}
  那么 提问按 QuestionOutcome::Declined 释放且回合中止且 turn_completed 落盘

场景: 最后一条连接断开取消在飞回合
  测试:
    过滤: test_serve_last_disconnect_cancels_inflight_turn
    层级: 集成
  假设 唯一连接有一回合在飞
  当 该连接断开
  那么 回合被取消、已产出事件与 turn_completed 落盘、会话文件完整

场景: 多连接时任一断开不误杀
  测试:
    过滤: test_serve_remaining_connection_keeps_turn
    层级: 集成
  假设 两个连接共存且回合在飞
  当 其中一条连接断开
  那么 回合继续跑完且存活连接照常收帧

场景: 停机关闭连接不触发断开取消
  测试:
    过滤: test_serve_shutdown_close_does_not_cancel_turn
    层级: 集成
  假设 shutting_down 标记已置且回合在飞
  当 服务停机关闭全部连接
  那么 不发取消、drain 等在飞回合收尾后退出（D-2=a 语义原样）

场景: 运行中文本输入 mid-turn 注入
  测试:
    过滤: test_serve_in_turn_text_injects_mid_turn
    层级: 集成
  假设 回合在飞
  当 客户端发送 {"type":"user_input","text":"转向提示"}
  那么 该文本经 QueuedPrompts 在回合下一次 provider 请求前注入且以 UserPrompt 事件落当前回合流
  并且 回合结束后不重复执行该文本

场景: steer 帽满拒绝而非静默丢
  测试:
    过滤: test_serve_steer_cap_full_rejects
    层级: 集成
  假设 QueuedPrompts 已满 32 行且回合在飞
  当 客户端发送 {"type":"user_input","text":"溢出行"}
  那么 客户端收到 busy 类错误帧且原行不入队

场景: 运行中图片提交维持回合后排队
  测试:
    过滤: test_serve_in_turn_image_submission_queues
    层级: 集成
  假设 回合在飞
  当 客户端发送 {"type":"user_input_image","text":"带图","images":[]}
  那么 该提交在回合结束后按到达序执行（既有语义）

场景: 审批挂起
  测试:
    过滤: test_serve_approval_parks_turn
    层级: 集成
  假设 serve 以 permission_mode=ask 装配且 ParkApprovalGate 在位且工具调用判定为 ask
  当 工具到达审批点
  那么 客户端收到 permission_request decision=ask 帧且回合挂起不执行工具

场景: 审批放行
  测试:
    过滤: test_serve_approval_allow_executes_tool
    层级: 集成
  假设 有一审批挂起
  当 客户端发送 {"type":"approval","allow":true}
  那么 工具执行且回合继续到 turn_completed

场景: 审批拒绝
  测试:
    过滤: test_serve_approval_deny_denies_tool
    层级: 集成
  假设 有一审批挂起
  当 客户端发送 {"type":"approval","allow":false}
  那么 工具不执行且 PermissionDenied 帧下发且回合以拒绝原因继续

场景: 审批挂起中断连回退拒绝
  测试:
    过滤: test_serve_approval_disconnect_falls_back_deny
    层级: 集成
  假设 有一审批挂起
  当 最后一条连接断开
  那么 门按 Approval::Deny 释放（绝不放行）且回合按断开取消语义收尾

场景: 审批挂起中 cancel 回退拒绝
  测试:
    过滤: test_serve_approval_cancel_falls_back_deny
    层级: 集成
  假设 有一审批挂起
  当 客户端发送 {"type":"cancel"}
  那么 门按 Approval::Deny 释放且回合中止

场景: 非 ask 模式不装门即时拒绝
  测试:
    过滤: test_serve_non_ask_mode_denies_immediately
    层级: 集成
  假设 serve 装配 permission_mode 非 ask
  当 ask 类调用到达
  那么 走 153 headless 即时 Deny、无挂起、无需 approval 帧

<!-- lint-ack: bdd-implementation-detail-step — 两场景为资产字符串守卫（shadow-webui 既有测试形态），断言对象就是资产内的 UI 机制本身 -->
场景: WebUI 停止态资产守卫
  测试:
    过滤: test_app_js_stop_state_sends_cancel_frame
    层级: 单元
  假设 加载 app.js 资产
  当 检查发送按钮两态实现
  那么 turn_started 后按钮呈停止态且点击发送 cancel 帧、turn_completed 后归位发送态

<!-- [修订 2026-10-14 批6-NU-8] 静态资源响应透传资产自带 Cache-Control（策略单源在
     shadow-webui）：index no-cache、版本化子资源 immutable 长缓存；实机冒烟实证
     响应头与 ?v= 引用（2026-10-14）。 -->
场景: 静态资源响应携带资产缓存策略
  测试:
    过滤: test_asset_response_carries_cache_control_from_the_asset
    层级: 单元
  假设 装配内嵌资产集
  当 构造 index 与 app.js 的资产响应
  那么 响应头 Cache-Control 分别为 no-cache 与 immutable 长 缓存且 Content-Type 面不变

场景: 版本化子资源 URL 按裸路径解析
  测试:
    过滤: test_webui_versioned_asset_url_resolves_by_bare_path
    层级: 集成
  假设 serve 已启动且 index 引用带 v 查询参数的子资源
  当 请求该版本化 URL
  那么 以 200 与脚本内容类型返回且缓存策略为 immutable 长 缓存（查询参数不参与解析）

场景: WebUI 审批对话框资产守卫
  测试:
    过滤: test_app_js_permission_dialog_sends_approval_frame
    层级: 单元
  假设 加载 app.js 资产
  当 检查审批对话框实现
  那么 permission_request 帧触发对话框且两键分别发送 approval 帧 allow true 与 false

场景: 连接建立下发会话状态摘要（在飞+挂起审批）
  测试:
    过滤: test_serve_session_state_reports_inflight_and_pending_approval
    层级: 集成
  假设 既有连接的会话回合在飞且 ParkApprovalGate 挂起
  当 新连接建立
  那么 首帧为 session_state 且 turn_in_flight=true 且 pending_approval 携工具名与被审文本

场景: 空闲会话的状态摘要为空挂起
  测试:
    过滤: test_serve_session_state_idle_reports_no_pending
    层级: 集成
  假设 无回合在飞且无挂起
  当 新连接建立
  那么 首帧为 session_state 且 turn_in_flight=false 且 pending_approval 与 pending_question 均为 null

场景: WebUI 会话状态恢复资产守卫
  测试:
    过滤: test_app_js_session_state_restores_controls
    层级: 单元
  假设 加载 app.js 资产
  当 检查 session_state 消费实现
  那么 前端据 turn_in_flight 置停止态、据 pending_approval 重建审批卡、据 pending_question 重开提问对话框

场景: 完成帧后尾窗输入按回合执行
  测试:
    过滤: test_serve_post_completion_input_runs_as_turn
    层级: 集成
  假设 一回合已完成且 turn_completed 帧已转发、流尚未关闭
  当 客户端发送 user_input
  那么 该文本不进 steer 注入而是作为独立回合提交执行（2026-10-03 F-2 修订）

场景: 总线环溢出不吞掉终止帧（critical）
  标签: critical
  测试:
    过滤: test_forwarder_records_the_last_delivered_seq
    层级: 单元
  假设 一回合的转发器已送达若干帧，随后队列填满、下一帧超出预算被丢弃
  当 读取转发器记录的「已送达最大 seq」
  那么 只有真正到达 sink 的帧才推进该锚点，被丢弃的帧不推进
  （环溢出后的权威补齐靠它定位已送达前缀：把锚点错记成丢弃帧的 seq
  就会跳过本该补发的尾部事件，而终止帧 `turn_completed` 正是尾部之一——
  它一旦丢失，连接会按契约在没有边界的情况下关闭，表现为客户端
  看到 socket 被重置）

场景: 摘要帧携带挂起提问载荷
  测试:
    过滤: test_serve_session_state_reports_pending_question
    层级: 集成
  假设 既有连接的会话停在 AskUserQuestion 提问挂起
  当 新连接建立
  那么 首帧 session_state 的 pending_question 携 call_id 与 questions 数组（F-10）

场景: 回合死亡释放幽灵挂起
  测试:
    过滤: test_serve_turn_death_releases_ghost_parks
    层级: 集成
  假设 一挂起未经理应答即随回合收尾遗留
  当 驱动任务收尾释放臂运行
  那么 审批按 Deny、提问按 Declined 清空槽位且摘要帧不再携带幽灵载荷（F-4）

场景: 装配仅在 ask 模式安装审批门
  测试:
    过滤: test_serve_assembly_arms_approval_gate_only_in_ask_mode
    层级: 单元
  假设 审查 shadow-cli serve 装配源
  当 检查审批门安装点
  那么 with_approval 仅在 mode=="ask" 分支且同一 Arc 供出 ServeState（F-5 结构守卫）

场景: 装配接线 steer 注入源
  测试:
    过滤: test_serve_assembly_wires_steer_source_into_loop
    层级: 单元
  假设 审查 shadow-cli serve 装配源
  当 检查 queued_prompt_source 装配点
  那么 闭包携 QueuedPrompts 句柄 drain 注入并逐行喂 note_user_prompt（F-6/F-14 结构守卫）

<!-- 来源: REQ-SHADOW-047-SERVE -->
### Rule: metrics-endpoint — /metrics 端点

场景: 无 token 拒绝（critical）
  标签: critical
  测试:
    过滤: test_metrics_requires_token
    层级: 集成
  假设 serve 运行中
  当 无 token 请求 GET /metrics
  那么 返回 401

场景: 有 token 返回快照（critical）
  标签: critical
  测试:
    过滤: test_metrics_snapshot_shape
    层级: 集成
  假设 serve 运行中且采样器已产出样本
  当 带合法 token 请求 GET /metrics
  那么 返回 200 且 JSON 含最新 RSS/CPU/uptime/告警计数

场景: 端点清单契约
  测试:
    过滤: test_metrics_endpoint_in_contract
    层级: 单元
  假设 serve 端点清单
  当 契约检查运行
  那么 /metrics 在册且鉴权级别为 token
