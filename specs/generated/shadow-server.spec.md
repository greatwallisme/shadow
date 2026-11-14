spec: capability
name: "shadow-server"
tags: [capability]
satisfies: [REQ-SHADOW-016-SERVE, REQ-SHADOW-028, REQ-SHADOW-047-SERVE, REQ-SHADOW-052-SERVE, REQ-SHADOW-053-SERVE]
---

## 意图

`shadow serve`（合约 029/031/162）：把会话经 WebSocket + JSON 暴露给远程客户端。

这个 crate 是**传输层，不是决策层**。它把类型化的 `shadow_protocol::Event` 在远程客户端与执行
驱动之间搬运，自己只加**一个**决定：这一帧该「忙」还是该「驱动」。业务判断一律不在这里——
历史上有过一条假回复路径（把用户自己的输入加个标签回显成回合事件），它让「远程控制」这根支柱
根本回答不了真问题；162 把它删掉，并且用结构扫描器钉死不许复活。

真正的回合在 `driver::ServeDriver` 里跑：它包住 `shadow_sdk::AgentHarness`（SDK 是嵌入面、CLI 是
第一个嵌入者、server 是第二个），于是系统提示装配、权限门、工具编排、rollout 持久化全都走 CLI
入口用的同一套装配。**流式是这里最容易被写错的一处**：一次 submit 必须立刻解析成一个 LIVE 事件流
——回合在派生任务里跑、每产出一个事件就转发一帧、在关闭前把权威批次落盘，所以客户端在回合还在跑
时就能读到帧，而且 wire 词汇与会话文件一致（失败的回合照样流它那条分类 `error` 与 `turn_completed`，
形状不越界）。客户端提前断流绝不能扰动回合：驱动任务继续跑完并持久化它产出的东西。

三组必须同时成立的保证：

1. **认证是准入，且 token 永不进日志/调试输出。** `/metrics` 同样要 token；未认证握手拒绝；
   `TokenAuth` 的 `Debug` 必须脱敏——一个会被 tracing 打出来的 token 就不是 token 了。
2. **序号是会话级的，不是连接级的。** 重连之后 seq 继续；单连接内 seq 单调；错误帧也带会话级 seq；
   有一个会话级守卫防止两处各自维护一套计数。客户端靠 seq 去重与续播，断了这条线就会重复或漏帧。
3. **慢/卡/死的连接不能拖垮回合。** 转发器有健康路径（按序转发、不降级）、滞后路径（快速丢弃并
   记一次 gap，不等待）、停滞路径（降级并公告**一次** gap）、终端路径（到期限放弃且不挂起、
   存活一次满队列、把许可交给待发公告）。被卡的提交者不得让整个回合停摆。

审计面还有一条独立约束：审计写入失败只警告，绝不影响回合；审计关闭时零文件；
`AuditLog` 必须有生产消费方（结构守卫），两个入口共享同一个投影实现。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-server/**：src/{lib.rs,driver.rs,auth/mod.rs} 与 tests/serve.rs

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁在传输层做业务决策——本 crate 只把事件在客户端与驱动之间搬运，唯一的自有权决定是「忙或驱动」
- 禁复活假回复路径（回显用户输入冒充回合事件）；结构扫描器钉死，撤销它等于撤销 162
- 禁让客户端提前断流扰动回合——驱动任务必须跑完并持久化
- 禁在回合结束前就关闭流——关闭意味着会话文件已完整，先关后写会让客户端读到半截
- 禁让 wire 词汇与会话文件不一致（失败的回合必须流它那条分类 error 与 turn_completed 边界）
- 禁让认证可绕过——`/ws` 与 `/metrics` 都要 token；未认证握手必须被拒
- 禁让 token 出现在 `Debug` / 日志 / 错误文案里（`TokenAuth` 的 Debug 必须脱敏）
- 禁让 seq 变成连接级——重连后必须继续、单连接内必须单调、错误帧也带会话级 seq，且只允许一个 会话级计数器（两处各自维护即分叉）
- 禁让转发器在滞后时等待（滞后路径必须快速丢弃并记一次 gap）；禁重复公告 gap；禁让终端路径挂起
- 禁让一个被卡的提交者停摆整个回合
- 禁让审计写入失败影响回合；禁在审计关闭时创建文件
- 禁让 `AuditLog` 没有生产消费方（结构守卫）；禁让两个入口各自实现一份投影
- 禁让 WebSocket 帧上限低于校验层上限（否则合法帧在校验前就被拒）
- 禁在本 crate 承载静态资产内容——它们来自 `shadow-webui`，本 crate 只按资产自带的 MIME 与 Cache-Control 响应

## 完成条件

### Rule: serve-up — 服务

场景: serve 启动监听 等 4 项见证
  标签: critical
  测试:
    过滤: test_serve_listens_on_addr
    过滤: test_serve_ws_message_drives_real_turn
    过滤: test_serve_queued_text_survives_turn_completion
    过滤: test_serve_ws_frame_limit_ge_validation_limit
    层级: 集成
  假设 serve 启动监听：执行 `shadow serve --addr :127.0.0.1:PORT`；WS 双向流式：已认证的 `WebSocket` 客户端连接（`JSON` 协议）；排队文本回合完成不断开连接：已认证 WS 客户端，队列含尾窗文本提交
  当 serve 启动监听：检查端口监听；WS 双向流式：发送一条消息；排队文本回合完成不断开连接：排队文本回合正常跑完；上传帧上限不低于校验上限：装配 WS 连接
  那么 以下各条同时成立：
    - serve 启动监听：端口处于监听状态
    - WS 双向流式：收到 `text_delta` 事件回显且流式连续
    - 排队文本回合完成不断开连接：连接保持打开（第三方复审 SER-1：`drain_queued_submissions` 文本臂与图片臂返回语义相反共用 `gone`，存活被误判断开—— 返回语义收口为统一「gone」约定，调用面单点取反消除）
    - 上传帧上限不低于校验上限：传输层 max_frame_size/max_message_size 由上传校验常量推导 （4 图 × 5,000,000 base64 字符 ≈19MiB > tungstenite 默认帧上限 16MiB ——合法上传被传输层先拒、永远到不了 `validate_upload` 的友好错误帧 （第三方复审 SER-2））

### Rule: serve-safe — 安全

场景: 未认证握手被拒 等 2 项见证
  测试:
    过滤: test_unauthenticated_handshake_rejected
    过滤: test_invalid_ws_frame
    层级: 集成
  假设 未认证握手被拒：无 token 或 token 无效；无效 WS 帧：客户端发送非法 WS 帧
  当 未认证握手被拒：WS 握手；无效 WS 帧：处理
  那么 以下各条同时成立：
    - 未认证握手被拒：连接被拒绝
    - 无效 WS 帧：连接关闭且错误进入会话事件流

### Rule: auth — 认证

场景: 有效 token 握手 等 3 项见证
  标签: critical
  测试:
    过滤: test_valid_token_handshake
    过滤: test_invalid_token_rejected
    过滤: test_missing_token_rejected
    层级: 集成
  假设 有效 token 握手：配置或生成了本地 token；无效 token 拒绝：token 错误；缺 token 拒绝：未携带 token
  当 有效 token 握手：携带有效 token 发起 WS 握手；无效 token 拒绝：WS 握手；缺 token 拒绝：WS 握手
  那么 以下各条同时成立：
    - 有效 token 握手：连接成功且会话可交互
    - 无效 token 拒绝：连接被拒绝且返回认证错误
    - 缺 token 拒绝：连接被拒绝

### Rule: real-driver — 真实执行链

场景: WS 消息得到真实模型回复 等 6 项见证
  标签: critical
  测试:
    过滤: test_serve_tool_call_executes_and_streams_result
    过滤: test_serve_ask_tool_denied_with_reason_frame
    过滤: test_serve_session_persisted_across_reconnect
    过滤: test_serve_session_events_persisted_to_rollout
    过滤: test_serve_concurrent_request_busy_frame
    层级: 集成
  假设 本地 mock provider 与一个 serve 会话；一个脚本化的 read 工具调用；一个 ask 类工具；一次断线与同标识重连
  当 WS 消息得到真实模型回复：本地 mock provider 下经 WebSocket 发送一条用户消息；工具调用经真实编排：模型脚本发起一次 read 工具调用；ask 调用被拒绝且说明原因：serve 会话中触发 ask 类工具；断线后会话可恢复：连接中断后以同一会话标识重连并继续提问；会话事件逐条落盘可加载：一回合完成后读取会话 JSONL；并发请求返回忙帧：回合进行中到达第二条用户消息
  那么 以下各条同时成立：
    - WS 消息得到真实模型回复：收到的帧序列为真实回合产物：TurnStarted 后跟文本增量与 turn_completed 终局帧，内容与 mock 脚本一致而非输入回显
    - 工具调用经真实编排：服务端真实执行并推送工具结果帧，后续文本基于结果生成
    - ask 调用被拒绝且说明原因：返回拒绝错误帧（不执行、不挂起等待审批）
    - 断线后会话可恢复：新回合的上下文包含断线前历史（rollout 落盘生效）
    - 会话事件逐条落盘可加载：prompt 事件与回合事件批次均在盘上且事件数与推送帧数一致
    - 并发请求返回忙帧：第二请求收到忙类错误帧且首回合不受影响

场景: 忙判定串行化语义 等 6 项见证
  标签: critical
  测试:
    过滤: test_serve_try_submit_serializes
    过滤: test_serve_frames_stream_during_turn
    过滤: test_serve_turn_completed_terminal_frame
    过滤: test_serve_failed_turn_classified_error_stream
    过滤: test_serve_empty_prompt_invalid_frame
    过滤: test_serve_assembly_applies_prompt_layers_structural
    层级: 单元
  假设 serve 装配含全层提示词：shadow-cli serve.rs 生产段源码
  当 忙判定串行化语义：两个连接同时提交而回合已在飞；流式推送先于回合完成：provider 脚本在首 chunk 后挂起（hold 窗口）；回合终局判定不依赖帧形：回合含 narration 文本加工具调用多阶段流；失败回合分类词汇一致：provider 脚本整回合失败；空文本提交被协议类拒绝：客户端发送空 text 的 user_input；serve 装配含全层提示词：扫描 apply_memory_instructions 与 MemoryRecaller::new 装配调用
  那么 以下各条同时成立：
    - 忙判定串行化语义：恰一连接胜出驱动，其余收到忙判定；回合结束后判定复位；在飞回合持续期间（真实驱动内部挂起窗口）重复请求持续忙
    - 流式推送先于回合完成：客户端在挂起期间已收到首帧（流式非批处理——F5 断层禁绝）
    - 回合终局判定不依赖帧形：每回合恰一条 turn_completed 帧且为该回合法线终局（M4 首帧误判禁绝）
    - 失败回合分类词汇一致：客户端收到分类 error 帧（provider 类）与 turn_completed{failure} 帧、盘面落同批事件——线面=盘面同一词汇，无 turn_failed 塌缩帧（M1 禁绝）
    - 空文本提交被协议类拒绝：收到 invalid_prompt 类错误帧且不启动回合、不占忙槽（M5 塌缩禁绝）
    - serve 装配含全层提示词：两调用存在且先于 ServeHarness 构造（F1 空层断层禁绝——结构守卫）

### Rule: closure-guards — 暗坑排除守卫

场景: echo 形态删除结构守卫 等 3 项见证
  标签: critical
  测试:
    过滤: test_transport_echo_removed_structural
    过滤: test_harness_has_server_consumer_structural
    层级: 守卫
  假设 echo 形态删除结构守卫：shadow-server 生产段源码；孤儿复扫归零守卫：全 workspace 非 tests 文件源码
  当 echo 形态删除结构守卫：扫描 transport-echo 与 builtin 字面量及 turn_events 函数；孤儿复扫归零守卫：扫描 AgentHarness 与 gated_context_with_model 的生产引用；鉴权门保持：无有效 token 建立 WS 连接
  那么 以下各条同时成立：
    - echo 形态删除结构守卫：三者均不存在（伪驱动形态禁绝复活）
    - 孤儿复扫归零守卫：shadow-server 生产段存在真实消费点（P-02 排除标准第二条机械化）
    - 鉴权门保持：握手被拒且不产生任何会话状态

### Rule: ws-control-face — WS 控制面（contract 231 收编）

场景: cancel 帧中止在飞回合 等 6 项见证
  测试:
    过滤: test_serve_cancel_frame_interrupts_turn
    过滤: test_serve_cancel_when_idle_is_noop
    过滤: test_serve_cancel_resolves_parked_question_declined
    过滤: test_serve_last_disconnect_cancels_inflight_turn
    过滤: test_serve_remaining_connection_keeps_turn
    过滤: test_serve_shutdown_close_does_not_cancel_turn
    层级: 集成
  假设 cancel 帧中止在飞回合：会话有一回合在飞且无挂起；cancel 幂等：无回合在飞；cancel 释放在场提问挂起：回合停在 AskUserQuestion 提问挂起；最后一条连接断开取消在飞回合：唯一连接有一回合在飞；多连接时任一断开不误杀：两个连接共存且回合在飞；停机关闭连接不触发断开取消：shutting_down 标记已置且回合在飞
  当 cancel 帧中止在飞回合：客户端发送 {"type":"cancel"}；cancel 幂等：客户端发送 {"type":"cancel"}；cancel 释放在场提问挂起：客户端发送 {"type":"cancel"}；最后一条连接断开取消在飞回合：该连接断开；多连接时任一断开不误杀：其中一条连接断开；停机关闭连接不触发断开取消：服务停机关闭全部连接
  那么 以下各条同时成立：
    - cancel 帧中止在飞回合：回合在 checkpoint 中止且客户端收到 interrupted 分类 error 帧与 turn_completed 帧；会话文件含该回合完整事件可 resume
    - cancel 幂等：无错误帧、连接保持、会话状态零变化
    - cancel 释放在场提问挂起：提问按 QuestionOutcome::Declined 释放且回合中止且 turn_completed 落盘
    - 最后一条连接断开取消在飞回合：回合被取消、已产出事件与 turn_completed 落盘、会话文件完整
    - 多连接时任一断开不误杀：回合继续跑完且存活连接照常收帧
    - 停机关闭连接不触发断开取消：不发取消、drain 等在飞回合收尾后退出（D-2=a 语义原样）

场景: 运行中文本输入 mid-turn 注入 等 6 项见证
  测试:
    过滤: test_serve_in_turn_text_injects_mid_turn
    过滤: test_serve_steer_cap_full_rejects
    过滤: test_serve_in_turn_image_submission_queues
    过滤: test_serve_approval_parks_turn
    过滤: test_serve_approval_allow_executes_tool
    过滤: test_serve_approval_deny_denies_tool
    层级: 集成
  假设 运行中文本输入 mid-turn 注入：回合在飞；steer 帽满拒绝而非静默丢：QueuedPrompts 已满 32 行且回合在飞；运行中图片提交维持回合后排队：回合在飞；审批挂起：serve 以 permission_mode=ask 装配且 ParkApprovalGate 在位且工具调用判定为 ask；审批放行：有一审批挂起；审批拒绝：有一审批挂起
  当 运行中文本输入 mid-turn 注入：客户端发送 {"type":"user_input","text":"转向提示"}；steer 帽满拒绝而非静默丢：客户端发送 {"type":"user_input","text":"溢出行"}；运行中图片提交维持回合后排队：客户端发送 {"type":"user_input_image","text":"带图","images":[]}；审批挂起：工具到达审批点；审批放行：客户端发送 {"type":"approval","allow":true}；审批拒绝：客户端发送 {"type":"approval","allow":false}
  那么 以下各条同时成立：
    - 运行中文本输入 mid-turn 注入：该文本经 QueuedPrompts 在回合下一次 provider 请求前注入且以 UserPrompt 事件落当前回合流；回合结束后不重复执行该文本
    - steer 帽满拒绝而非静默丢：客户端收到 busy 类错误帧且原行不入队
    - 运行中图片提交维持回合后排队：该提交在回合结束后按到达序执行（既有语义）
    - 审批挂起：客户端收到 permission_request decision=ask 帧且回合挂起不执行工具
    - 审批放行：工具执行且回合继续到 turn_completed
    - 审批拒绝：工具不执行且 PermissionDenied 帧下发且回合以拒绝原因继续

场景: 审批挂起中断连回退拒绝 等 6 项见证
  测试:
    过滤: test_serve_approval_disconnect_falls_back_deny
    过滤: test_serve_approval_cancel_falls_back_deny
    过滤: test_serve_non_ask_mode_denies_immediately
    过滤: test_asset_response_carries_cache_control_from_the_asset
    过滤: test_webui_versioned_asset_url_resolves_by_bare_path
    过滤: test_serve_session_state_reports_inflight_and_pending_approval
    层级: 集成
  假设 审批挂起中断连回退拒绝：有一审批挂起；审批挂起中 cancel 回退拒绝：有一审批挂起；非 ask 模式不装门即时拒绝：serve 装配 permission_mode 非 ask；静态资源响应携带资产缓存策略：装配内嵌资产集；版本化子资源 URL 按裸路径解析：serve 已启动且 index 引用带 v 查询参数的子资源；连接建立下发会话状态摘要：既有连接的会话回合在飞且 ParkApprovalGate 挂起
  当 审批挂起中断连回退拒绝：最后一条连接断开；审批挂起中 cancel 回退拒绝：客户端发送 {"type":"cancel"}；非 ask 模式不装门即时拒绝：ask 类调用到达；静态资源响应携带资产缓存策略：构造 index 与 app.js 的资产响应；版本化子资源 URL 按裸路径解析：请求该版本化 URL；连接建立下发会话状态摘要：新连接建立
  那么 以下各条同时成立：
    - 审批挂起中断连回退拒绝：门按 Approval::Deny 释放（绝不放行）且回合按断开取消语义收尾
    - 审批挂起中 cancel 回退拒绝：门按 Approval::Deny 释放且回合中止
    - 非 ask 模式不装门即时拒绝：走 153 headless 即时 Deny、无挂起、无需 approval 帧
    - 静态资源响应携带资产缓存策略：响应头 Cache-Control 分别为 no-cache 与 immutable 长 缓存且 Content-Type 面不变
    - 版本化子资源 URL 按裸路径解析：以 200 与脚本内容类型返回且缓存策略为 immutable 长 缓存（查询参数不参与解析）
    - 连接建立下发会话状态摘要：首帧为 session_state 且 turn_in_flight=true 且 pending_approval 携工具名与被审文本

场景: 空闲会话的状态摘要为空挂起 等 5 项见证
  标签: critical
  测试:
    过滤: test_serve_session_state_idle_reports_no_pending
    过滤: test_serve_post_completion_input_runs_as_turn
    过滤: test_forwarder_records_the_last_delivered_seq
    过滤: test_serve_session_state_reports_pending_question
    过滤: test_serve_turn_death_releases_ghost_parks
    层级: 集成
  假设 空闲会话的状态摘要为空挂起：无回合在飞且无挂起；完成帧后尾窗输入按回合执行：一回合已完成且 turn_completed 帧已转发、流尚未关闭；总线环溢出不吞掉终止帧：一回合的转发器已送达若干帧，随后队列填满、下一帧超出预算被丢弃；摘要帧携带挂起提问载荷：既有连接的会话停在 AskUserQuestion 提问挂起；回合死亡释放幽灵挂起：一挂起未经理应答即随回合收尾遗留
  当 空闲会话的状态摘要为空挂起：新连接建立；完成帧后尾窗输入按回合执行：客户端发送 user_input；总线环溢出不吞掉终止帧：读取转发器记录的「已送达最大 seq」；摘要帧携带挂起提问载荷：新连接建立；回合死亡释放幽灵挂起：驱动任务收尾释放臂运行
  那么 以下各条同时成立：
    - 空闲会话的状态摘要为空挂起：首帧为 session_state 且 turn_in_flight=false 且 pending_approval 与 pending_question 均为 null
    - 完成帧后尾窗输入按回合执行：该文本不进 steer 注入而是作为独立回合提交执行（2026-10-03 F-2 修订）
    - 总线环溢出不吞掉终止帧：只有真正到达 sink 的帧才推进该锚点，被丢弃的帧不推进 （环溢出后的权威补齐靠它定位已送达前缀：把锚点错记成丢弃帧的 seq 就会跳过本该补发的尾部事件，而终止帧 `turn_completed` 正是尾部之一—— 它一旦丢失，连接会按契约在没有边界的情况下关闭，表现为客户端 看到 socket 被重置）
    - 摘要帧携带挂起提问载荷：首帧 session_state 的 pending_question 携 call_id 与 questions 数组（F-10）
    - 回合死亡释放幽灵挂起：审批按 Deny、提问按 Declined 清空槽位且摘要帧不再携带幽灵载荷（F-4）

### Rule: context-ring-face — 状态摘要携带实时上下文占用（Web UI §3.15）

Web UI 的输入条要画上下文环（`46% · 460k / 1M`，>70% 警告、>90% 危险）。事件词汇表里没有
这个数，而 `turn_usage` 只有缓存命中与输出 token，推不出占用率——所以它走控制帧，取自
`agent.ctx_snapshot()`（TUI 页脚读的同一对数字）。

句柄在构造时预取，读取不碰任何互斥量：在飞的回合整段持有 harness 锁，读锁会等到回合结束，
而那正是这个数字失去意义的时刻。

场景: 摘要帧携带实时上下文对数
  标签: critical
  测试:
    过滤: test_session_state_carries_the_live_context_pair
    层级: 集成
  假设 一条新建立的、已装配好 provider 能力的 serve 连接
  当 读取首帧 session_state
  那么 `context` 是 `{used, window}` 两个 JSON 数字，且 `window` 是本次会话的有效窗口
    （活的会话上不会是 0——客户端把 0 读作「尚未发布」）。渲染侧的见证是
    shadow-webui 合约的 `context-ring` 场景，不在此处重复认领

### Rule: effort-face — 状态摘要携带只读的 effort（Web UI §3.15）

输入条把推理档位显示在模型旁边，且**只读**：改档位要新的 wire 面，而会话中途换档会改请求前缀
（缓存前缀稳定是第一法则）。

值必须来自装配时解析的 `[effort] default`——与 session_end 钩子拿到的是同一次解析，
两个面才不会对「这个进程跑在哪一档」各说各话。未配置时是 JSON `null` 而不是空串：
客户端据此隐藏 chip，空串会渲染成一个空标签。

场景: 摘要帧携带配置的 effort
  标签: critical
  测试:
    过滤: test_session_state_carries_the_configured_effort
    层级: 集成
  假设 一个配置了 `[effort] default = "high"` 的 serve 进程，以及一个未配置的进程
  当 各自读取首帧 session_state
  那么 配置时 `effort` 等于该值；未配置时是 JSON `null`（不是空串）

### Rule: metrics-endpoint — /metrics 端点

场景: 无 token 拒绝 等 3 项见证
  标签: critical
  测试:
    过滤: test_metrics_requires_token
    过滤: test_metrics_snapshot_shape
    过滤: test_metrics_endpoint_in_contract
    层级: 集成
  假设 无 token 拒绝：serve 运行中；有 token 返回快照：serve 运行中且采样器已产出样本；端点清单契约：serve 端点清单
  当 无 token 拒绝：无 token 请求 GET /metrics；有 token 返回快照：带合法 token 请求 GET /metrics；端点清单契约：契约检查运行
  那么 以下各条同时成立：
    - 无 token 拒绝：返回 401
    - 有 token 返回快照：返回 200 且 JSON 含最新 RSS/CPU/uptime/告警计数
    - 端点清单契约：/metrics 在册且鉴权级别为 token

### Rule: debug-channel — `/ws/debug` 独立通道

调试行不搭会话流：它自己的 socket、自己的鉴权门、自己的背压语义。混进 `/ws` 会让调试客户端
有机会渲染一个回合，或回答一个审批门。

场景: 带 token 流式收行、无 token 拒绝 等 2 项见证
  标签: critical
  测试:
    过滤: test_ws_debug_streams_rows_and_refuses_without_token
    过滤: test_ws_debug_says_why_it_is_empty_at_silent
    层级: 集成
  假设 一个 armed 的调试 fan-out 与一个 silent 会话
  当 分别连接 `/ws/debug`
  那么 以下各条同时成立：
    - 无 token 握手被拒（与 `/ws` 同一道 token 门）
    - armed：行以 `type=debug` 帧到达，携带 channel / level / message
    - silent：先收到一帧 `type=debug_unavailable` 说明原因，随后关闭——空 socket 会被读作
      「暂时还没有事件」
    - 落后时收到一帧 `type=debug_gap` 带 drop 计数，且继续接收仍保留的行（文件才是持久副本）

通道能收到什么，取决于宿主把同一个 sink 装到了哪些面：装配侧必须把 `/ws/debug` 订阅的那个
fan-out 也装到 provider / tool context / loop / store，否则通道只会有 sandbox 与采样器行——
一个开着却几乎空着的调试通道比没有更误导。

### Rule: serve-seq — 会话级序号

场景: 重连后 seq 继续 等 4 项见证
  标签: critical
  测试:
    过滤: test_ws_reconnect_seq_continues
    过滤: test_ws_single_connection_seq_monotonic
    过滤: test_ws_error_frame_session_seq
    过滤: test_ws_seq_session_level_guard
    层级: 集成
  假设 重连后 seq 继续：一个客户端断开后重新连接同一会话；单连接内 seq 单调：一条连接上连续收到多个帧；错误帧也带会话级 seq：一次会产出错误帧的请求；序号单源守卫：生产源码
  当 重连后 seq 继续：新连接收到帧；单连接内 seq 单调：检查 seq 序列；错误帧也带会话级 seq：检查错误帧；序号单源守卫：扫描计数器与 seq 的来源
  那么 以下各条同时成立：
    - 重连后 seq 继续：seq 从会话已有的位置继续（不从 1 重新开始）——客户端靠它去重与续播
    - 单连接内 seq 单调：严格单调递增，无重复无回退
    - 错误帧也带会话级 seq：它携带会话级 seq（错误帧是时间线的一部分，不能游离在序号体系之外）
    - 序号单源守卫：只存在一套会话级序号实现（两处各自维护即分叉，重连时必然对不上）

### Rule: serve-asset — 内嵌资产与最小档

场景: 资产响应携带资产自身的 Cache-Control 等 6 项见证
  测试:
    过滤: test_index_html_spelled_url_serves_the_document
    过滤: test_webui_asset_load_failure
    过滤: test_webui_question_dialog_assets
    过滤: test_webui_remote_drive
    层级: 单元
  假设 资产响应携带资产自身的 Cache-Control：索引与两个内容寻址子资源；`/index.html` 拼写也能取到文档：显式用 `/index.html` 请求；版本化资产 URL 按裸路径解析：页面引用 `?v=<hash>` 形式的子资源 URL；资产缺失不崩服务：请求一个不存在的资产路径；提问对话框资产在服务内可用：服务已启动；浏览器远程驱动：已认证的浏览器连接
  当 资产响应携带资产自身的 Cache-Control：逐个请求；`/index.html` 拼写也能取到文档：处理；版本化资产 URL 按裸路径解析：请求该 URL；资产缺失不崩服务：处理；提问对话框资产在服务内可用：请求与提问对话框相关的资产；浏览器远程驱动：发起一条消息
  那么 以下各条同时成立：
    - 资产响应携带资产自身的 Cache-Control：响应的 Cache-Control 逐字取自该资产（server 不自己决定缓存策略）
    - `/index.html` 拼写也能取到文档：返回索引文档（与 `/` 同一份）
    - 版本化资产 URL 按裸路径解析：按去掉查询后的裸路径解析到对应资产
    - 资产缺失不崩服务：返回错误响应，服务继续可用
    - 提问对话框资产在服务内可用：可取到对应内容（对话框是服务端资产的一部分）
    - 浏览器远程驱动：远端会话产生事件且 UI 收到回显

场景: 最小档装配与标记
  测试:
    过滤: test_serve_assembles_with_minimal_profile
    过滤: test_minimal_webui_shows_marker
    层级: 集成
  假设 `--minimal` 会话
  当 装配 serve 并打开 UI
  那么 装配成功，UI 显示最小档标记（让操作者看得出自己开的是最小面）

### Rule: serve-driver-162 — 真实驱动与回合并发

场景: WS 消息驱动真实回合 等 6 项见证
  标签: critical
  测试:
    过滤: test_serve_ws_message_drives_real_turn_162
    过滤: test_serve_second_connection_receives_turn_frames
    过滤: test_serve_wedged_submitter_does_not_stall_the_turn
    过滤: test_serve_slow_connection_lag_reports_gap
    过滤: test_serve_inturn_input_queued_after_turn
    过滤: test_serve_question_answer_roundtrip
    过滤: test_serve_question_answer_unknown_callid
    过滤: test_serve_raw_answer_assembled_with_annotations
    过滤: test_serve_image_turn_question_answer
    过滤: test_serve_disconnect_resolves_parked_question
    层级: 集成
  假设 WS 消息驱动真实回合：一条已认证的 WS 连接；第二个连接也收到回合帧：回合进行中又有第二个客户端连上；被卡的提交者不影响回合：一个提交者卡住不再读；慢连接的 gap 上报：一个读得慢的连接；回合内输入与结束后的输入：回合进行中再提交一条输入，以及回合完成后再提交一条；问题作答往返：一个 park 在提问上的回合；一个指向不存在 call_id 的作答；一次带注解的原始作答； 一次带图片的回合提问；以及作答前客户端断开
  当 WS 消息驱动真实回合：提交一条消息；第二个连接也收到回合帧：它开始读；被卡的提交者不影响回合：回合继续推进；慢连接的 gap 上报：帧积压超出窗口；问题作答往返：分别处理
  那么 以下各条同时成立：
    - WS 消息驱动真实回合：真的跑起一个 agent 回合（不是回显），帧随回合产出而流出
    - 第二个连接也收到回合帧：也能收到该回合的帧（广播面不因连接先后而分裂）
    - 被卡的提交者不影响回合：回合照常完成（一个慢消费者不得停摆整条时间线）
    - 慢连接的 gap 上报：该连接收到一次 gap 公告（告诉客户端「你漏了帧」，而不是静默不一致）
    - 回合内输入与结束后的输入：回合内输入排到本回合之后执行、完成后的输入作为新回合运行（两条路径都不丢输入）
    - 问题作答往返：正常作答完成往返、未知 call_id 被具名拒绝、原始作答按注解装配、带图片的回合同样可作答、 断连时 park 的提问被解析（不留一个永远等不到答案的回合）

场景: 用户输入图片校验 等 2 项见证
  测试:
    过滤: test_ws_user_input_image_full_chain
    过滤: test_ws_user_input_image_caps_reject
    过滤: test_ws_user_input_image_media_type_whitelist
    过滤: test_ws_user_input_image_preflight_length_reject
    过滤: test_ws_user_input_image_empty_degrades
    层级: 集成
  假设 用户输入图片校验：一条合法图片消息；超过数量上限；不在媒体类型白名单；超过预检长度；以及空图片集；帧上限不得低于校验上限：WS 帧上限与校验层上限两个常量
  当 用户输入图片校验：处理；帧上限不得低于校验上限：比较
  那么 以下各条同时成立：
    - 用户输入图片校验：合法链路完整走通；后四种分别被拒或降级（空集降级为纯文本，不当作错误）
    - 帧上限不得低于校验上限：帧上限不低于校验上限——否则一个合法帧在校验之前就被传输层拒掉

### Rule: serve-recall-pump — 召回选择器的启动与收尾

场景: 提交启动选择器且每条结局都收尾
  测试:
    过滤: test_serve_submit_pumps_the_recall_slot_structural
    过滤: test_serve_assembly_applies_prompt_layers_structural
  层级: 集成
  假设 serve 的装配建好了召回器并装上端口；一个被提交的 prompt；三种回合结局（成功、失败、harness 中途被丢弃）
  当 serve 提交一条用户消息并驱动真实回合
  那么 选择器在 prompt 被接受**之后**才启动（被拒的 prompt 不付选择器的钱）；回合结束时收尾落在结局分支**之后**，三种结局都关闭槽位（只在成功分支收尾会让旧选择活到下一次提交）；执行体自身不装配召回器——它只借 CLI 装配建好的那一个

### Rule: serve-audit — 审计写入

场景: 回合追加审计记录 等 4 项见证
  测试:
    过滤: test_serve_turn_appends_audit_records
    过滤: test_audit_write_failure_warns_only
    过滤: test_audit_disabled_zero_files
    过滤: test_audit_log_has_production_consumer_structural
    过滤: test_two_entries_share_single_projection_structural
    层级: 集成
  假设 回合追加审计记录：一次完成的回合；审计写失败只警告：审计写入会失败；审计关闭时零文件：审计被关闭；审计有生产消费方且投影单源：生产源码
  当 回合追加审计记录：读审计日志；审计写失败只警告：跑一个回合；审计关闭时零文件：跑回合；审计有生产消费方且投影单源：扫描
  那么 以下各条同时成立：
    - 回合追加审计记录：该回合的记录已追加
    - 审计写失败只警告：只产出一条警告，回合照常完成（审计不得成为回合的单点故障）
    - 审计关闭时零文件：不创建任何审计文件
    - 审计有生产消费方且投影单源：`AuditLog` 在生产路径上被真正调用（不是只被测试用），且两个入口共享同一份投影实现

### Rule: serve-auth-token — token 与认证

场景: token 的 Debug 脱敏 等 2 项见证
  标签: critical
  测试:
    过滤: test_token_auth_debug_redacts_token
    过滤: test_unauthenticated_handshake_rejected_162
    层级: 单元
  假设 token 的 Debug 脱敏：一个 `TokenAuth` 携带真实 token；未认证握手被拒：不带 token 的 WS 握手
  当 token 的 Debug 脱敏：用 `{:?}` 格式化；未认证握手被拒：处理
  那么 以下各条同时成立：
    - token 的 Debug 脱敏：输出不含 token 明文——会被 tracing 打出来的 token 就不是 token
    - 未认证握手被拒：被拒绝，不建立连接

### Rule: serve-forwarder — 转发器四条路径

场景: 健康路径按序转发且不降级 等 6 项见证
  测试:
    过滤: test_forwarder_healthy_path_forwards_in_order_without_degrading
    过滤: test_forwarder_lagging_path_drops_fast_without_waiting
    过滤: test_forwarder_stall_degrades_and_announces_one_gap
    过滤: test_forwarder_terminal_gives_up_after_its_deadline_without_hanging
    过滤: test_forwarder_terminal_survives_a_full_queue_once_it_drains
    过滤: test_forwarder_terminal_hands_its_permit_to_the_pending_announce
    过滤: test_forwarder_gap_frame_does_not_advance_the_replay_anchor
    层级: 集成
  假设 健康路径按序转发且不降级：一个正常读取的客户端；滞后路径快速丢弃：客户端读得慢、队列积压；停滞路径只公告一次 gap：一次持续停滞；终端路径不挂起：一个彻底不读的客户端；一个满队列但随后开始读的客户端；以及一个待发公告；gap 帧不推进重播锚点：一次 gap 公告；记录最后投递的 seq：若干帧已投递
  当 健康路径按序转发且不降级：回合产出事件；滞后路径快速丢弃：新帧到达；停滞路径只公告一次 gap：处理；终端路径不挂起：终端期限到期 / 队列被排空；gap 帧不推进重播锚点：重连后重播；记录最后投递的 seq：检查记录
  那么 以下各条同时成立：
    - 健康路径按序转发且不降级：帧按序送达且不触发任何降级
    - 滞后路径快速丢弃：快速丢弃而**不等待**慢消费者（等待会把整条时间线拖住）
    - 停滞路径只公告一次 gap：降级并只公告**一次** gap（每帧都公告等于把日志变噪音）
    - 终端路径不挂起：到期限时放弃且不挂起；排空后仍能存活一次；许可交给待发公告（公告不得被饿死）
    - gap 帧不推进重播锚点：锚点不因 gap 帧前移——否则客户端会跳过它其实没收到的帧
    - 记录最后投递的 seq：最后投递的 seq 被记住（续播的锚点）
### Rule: session-history-face — 会话历史与切换面（contract 192 远程面）

三个只读面加一个写面，全部落在 `/ws` 之外的 HTTP 上：`GET /api/sessions`（列表）、
`GET /api/sessions/{id}/events`（事件窗口）、`POST /api/sessions/{id}/activate`（切换驱动目标）。
历史面承载的是**对话内容本身**——提示文本、工具参数（可能含整份文件体）、模型名——所以它必须
与 `/ws` 共用同一道 token 门，绝不是第二道更弱的检查。切换是唯一的写面：成功后下一回合追加到目标
会话，因此它同时受单飞槽保护（回合在飞时拒绝，而不是把会话从正在跑的回合脚下换掉）。

分页游标是**会话文件自己的稠密 `seq`**，不是传输层的连接序号；两者是不同的序列，混用会请求一个
不存在的窗口。仓储层错误一律映射成稳定的 wire 词，绝不把 `Display`（含绝对路径）放进响应体。

场景: 历史面与切换面同受 token 门 等 2 项见证
  标签: critical
  测试:
    过滤: test_sessions_list_requires_the_token
    过滤: test_sessions_list_names_the_current_session
    层级: 集成
  假设 历史面与切换面同受 token 门：serve 已启动且有一个当前会话；列表面要能区分「被驱动的」与「仅列出的」：同上
  当 历史面与切换面同受 token 门：不带 token 请求 `GET /api/sessions`、`GET /api/sessions/{id}/events` 与 `POST /api/sessions/{id}/activate`；列表面要能区分「被驱动的」与「仅列出的」：带 token 请求 `GET /api/sessions`
  那么 以下各条同时成立：
    - 历史面与切换面同受 token 门：三个面都答 401（含那个写面——切换是唯一非 GET 的 `/api/sessions` 面）
    - 列表面要能区分「被驱动的」与「仅列出的」：响应含 `current_session_id` 且等于被驱动的会话，`sessions` 中的行含该 id（缺了它，客户端点了行也无法决定是否显示输入框）

场景: 事件窗口以文件 seq 分页并拒绝表达不了的查询 等 2 项见证
  标签: critical
  测试:
    过滤: test_session_events_serve_the_tail_window_with_file_seqs
    过滤: test_session_events_refuses_bad_queries_and_ids
    层级: 集成
  假设 事件窗口以文件 seq 分页并拒绝表达不了的查询：一回合已跑完且批次已落盘；`limit=0`、`limit=100000`、`before` 与 `after` 同时给出，以及一个 URL 编码的穿越形状 id
  当 事件窗口以文件 seq 分页并拒绝表达不了的查询：请求 `GET /api/sessions/{id}/events?limit=3`；请求上述四种查询
  那么 以下各条同时成立：
    - 事件窗口以文件 seq 分页：返回 3 条、`seq` 稠密连续、`first_seq`/`last_seq` 各指名窗口自己的两端、`has_more_before`=true、`has_more_after`=false
    - 事件窗口拒绝表达不了的查询：四种都答 400 而不是静默截断或猜一端；穿越形状的 id 在任何 store 探针之前就被字符集规则拒掉，且响应体不带路径

场景: 切换驱动目标 等 3 项见证
  标签: critical
  测试:
    过滤: test_activate_switches_the_driven_session
    过滤: test_activate_refuses_unknown_and_busy
    过滤: test_session_events_reports_a_degraded_session_without_content
    层级: 集成
  假设 切换驱动目标：同一 store 内有第二个（空）会话；一个 URL 编码的穿越形状 id、一个未知 id 与一回合在飞；一个不存在但格式合法的 id
  当 切换驱动目标：`POST /api/sessions/{target}/activate`，随后提交一回合；分别对穿越形状 id / 未知 id / 回合在飞时再切换；请求该不存在 id 的事件窗口
  那么 以下各条同时成立：
    - 切换后下一回合落到目标：响应 `session_id` 与 `current_session_id` 都等于目标，列表面的 `current_session_id` 随之为目标；提交的回合**不**落进被离开的会话（其事件数不变）且目标事件数增长
    - 穿越形状 id 答 400 且响应不带路径：字符集规则在驱动之前运行，绝不落到 store 探针之后；这是一条写面，
      放过去就意味着进程后续的追加（以及它之前的那次 resume 读）被指向 store 之外的路径
    - 未知 id 答 404、回合在飞答 409/`busy`：单飞槽在整段激活期间被持有，会话不会从正在跑的回合脚下被换掉
    - 不可读的会话不从事件面泄内容：答 404/`not_found`，响应体不带文件系统路径（列表已经把它标成降级，事件面必须同口径）

### Rule: webui-browser-gates — 真浏览器门禁（Phase 0）

资产源面的字符串断言看不见白屏、控制台错误与布局塌陷。这三类缺陷必须在真实浏览器里判定，
且判定必须能变红——一个不会红的门禁不是门禁。门禁的宿主是服务面（它供出静态资产并起真
Chromium），所以见证测试在本 crate 的集成测试里；`shadow-webui` 契约只声明它供出的资产形状。

场景: 空时间线不呈现白屏 等 6 项见证
  标签: critical
  测试:
    过滤: test_webui_phase0_page_is_not_blank
    过滤: test_webui_phase0_no_console_errors
    过滤: test_webui_phase0_screenshot_matches_baseline
    过滤: test_webui_screenshot_ignores_the_blinking_caret
    过滤: test_webui_harness_launches_with_deterministic_painting
    过滤: test_webui_phase0_assets_keep_their_cache_posture
    层级: 集成
  假设 空时间线不呈现白屏：serve 起在临时端口，浏览器首次打开首页且尚无任何事件；控制台零报错：同一次加载；截图与基线逐像素一致：同一页在 1280×900 视口，且该页带 `autofocus` 输入框与未完成的异步取数；资产缓存姿态不变：内嵌资产表
  当 空时间线不呈现白屏：页面加载完成；控制台零报错：页面加载并等待迟到的资源错误；截图与基线逐像素一致：截取视口；资产缓存姿态不变：读取索引与子资源的 Cache-Control
  那么 以下各条同时成立：
    - 空时间线不呈现白屏：`#empty-state` 存在且其文本非空（空时间线不得是一张白纸）
    - 控制台零报错：没有任何异常、`console.error` 或资源 404（`/favicon.ico` 也必须有应答）
    - 截图与基线逐像素一致：差异像素数为零，并在失败时点名第一个差异坐标
    - 截图只反映页面本身，不反映拍摄时刻：抓图前冻结插入符（`#message` 带 `autofocus`，颜色与正文同色，闪烁相位不得进入基线）、等到 `document.fonts.ready` 与可渲染帧，且光栅化确定性（同一页同一视口下逐字节相同）——否则门禁会在负载下随机变红，那种红不指向任何缺陷
    - 资产缓存姿态不变：索引为 `no-cache`，内容寻址子资源为同一份 immutable 常量，且索引内含空态


### Rule: webui-browser-lifecycle — 每个浏览器进程与其 profile 目录都必须被回收

真浏览器门禁每跑一个测试就起一个 Chromium，所以门禁夹具自己必须是**无残留**的。
Chromium 不是单个进程：它派生 zygote 与 helpers，直接子进程被 `SIGKILL` 之后它们仍在往
`--user-data-dir` 里写文件，于是「删目录」会撞上 `Directory not empty`。
实测在没有进程组回收时：2,050 次启动留下 543 个目录；机制运转得足够久之后，
2 GB 的 `/tmp` `tmpfs` 被 13,528 个目录（474 MB）填满，**无关的测试开始失败**。

这是夹具自身的生命周期，不是页面行为：它必须在真实进程表里判定，而不是断言启动旗标
（断言 `process_group(0)` 的源码检查会在 helper 仍在写目录时照样变绿）。
它的异常侧是并发——单个浏览器单独释放时死得够快，有界重试仍然赢；16 个并发才是泄漏出现的条件。

场景: 并发释放后无进程与目录残留 等 2 项见证
  标签: critical
  测试:
    过滤: test_webui_browser_release_leaves_no_process_or_profile
    过滤: test_webui_stale_profile_residue_is_reclaimed_within_bounds
    过滤: test_webui_stale_reclaim_terminates_processes_naming_the_profile
    过滤: test_webui_reclaim_age_gate_protects_a_live_runs_process
    层级: 集成
  假设 16 个浏览器同时启动（一台 16 核机器跑测试二进制的并发度）；每个都带唯一的 `--user-data-dir`；一次从未成功可用的启动（DevTools 端口不出现、CDP 握手失败或目标挂载失败）
  当 全部浏览器对象被释放；那次启动失败；清扫在一个装着本夹具残留与一份别的 `tmp` 目录的根上、分别以「无界年龄」与「零年龄」各跑一次
  那么 以下各条同时成立：
    - 每个 profile 目录都被回收：16 个目录没有一个仍然存在（有界重试覆盖 helper 的退出延迟）
    - 没有进程还指着它：进程表里没有任何命令行包含该 profile 的绝对路径（Linux 判定；其余平台删目录成功本身就是更强的证据——打开的句柄会阻止删除）
    - 启动失败不留下进程：失败路径同样按进程组终止，浏览器不会因为没人持有句柄而继续跑
    - 失败消息点名原因：错误文本带浏览器退出状态与其 stderr 末尾若干行——只有「connection reset by peer」而不带浏览器自己的话，等于没归因
    - 陈旧残留有界：早于 1 小时的 profile 目录在下次启动时被回收，残留不会无界增长
    - 清扫只动自己的前缀且年龄门是真门：年龄门设成无限时一个都不删（并发跑着的测试拥有新鲜目录，不得被抢走），设成零时只删本夹具前缀的那个，同根下的其他 `tmp` 目录原样保留
    - 年龄门同时护住进程：清扫会按路径杀掉仍指着该目录的浏览器 helper（陈旧目录的删除失败正是因为有进程在写），所以这个杀进程的动作必须与删除同处年龄门之内——门外的杀会 SIGKILL 掉并发跑着的测试自己的浏览器，而目录新鲜、属主存活，按名字匹配不构成击杀授权

场景: 浏览器的临时目录落在夹具目录内
  标签: critical
  测试:
    过滤: test_webui_browser_tmp_entries_stay_inside_the_profile
    过滤: test_webui_browser_tmp_entries_are_reclaimed_with_the_profile
    层级: 集成
  假设 一个由夹具启动的真实浏览器；夹具在启动前把该子进程的临时根指向自己拥有的目录；整机共享的临时根在启动前后各清点一次浏览器单例目录
  当 浏览器启动并在它的临时根内创建单例条目；浏览器对象被释放
  那么 以下各条同时成立：
    - 单例条目落在夹具目录内：启动后该目录下出现浏览器自己命名的条目——判据是效果而不是旗标，断言「夹具设了变量」在浏览器不收下时照样会绿，而读回 `/proc/<pid>/environ` 也不成立（Chromium 覆盖那块初始环境内存，读回的是 argv 残片）；这些条目由浏览器命名，形状不在本仓的 `{family}-p{pid}-{seq}` 约定内，事后按名清扫无法判定归属，只有把临时根收进夹具目录才能覆盖
    - 随夹具一并回收：浏览器对象释放后，私有临时根与 profile 一起消失，不需要第二套机制、也没有名字要猜
    - 共享临时根零新增：整机临时根里没有因这次启动新增的浏览器单例目录（被 SIGKILL 的属主不会清掉它们，这正是要把它们移进夹具目录的理由）

### Rule: webui-history-replay — 会话面驱动真实浏览器回放（Phase 3）

侧栏与回放不是「接口通了」就算完成：会话行必须从 store 真的被读出来，刷新之后时间线必须
真的重建。这两条只能在真实浏览器里判定。

场景: 侧栏列出 store 的会话并回放历史 等 2 项见证
  标签: critical
  测试:
    过滤: test_webui_session_sidebar_lists_rows_from_the_store
    过滤: test_webui_reload_replays_the_session_history
    层级: 集成
  假设 侧栏列出 store 的会话并回放历史：一个已含提示与助手文本的会话文件，serve 挂上同一个 store；刷新后回放同一段历史：同一页面重新加载
  当 侧栏列出 store 的会话并回放历史：打开页面；刷新后回放同一段历史：整页刷新
  那么 以下各条同时成立：
    - 侧栏列出会话：`#session-list` 出现该会话的行，且该行标为当前驱动会话
    - 首屏回放历史：时间线里出现文件中的助手文本（打开即有内容，不是白纸）
    - 刷新后仍能回放：刷新后同一段文本再次出现，且控制台零报错——这条直接钉住「刷新 = 白纸」

### Rule: webui-question-dialog-geometry — 提问对话框落在视口内并内部滚动

提问对话框是从底边向上生长的 `position: fixed` 盒子。不给它高度上限时，内容一多就整块长到
视口之外：fixed 盒子不受视口裁剪，也没有滚动面，于是**上面的问题根本到不了**——不是难读，
是不可达。协议允许的最大载荷是 4 问 × 4 选项，且每个选项都带说明与可选预览。

这条规则钉的是「最大载荷下第一问与动作行同时可达」，因为它只在真实布局里成立：源码断言
看得见 `overflow-y` 写在哪个选择器上，看不见内容是否真的还在视口内。

场景: 最大提问载荷下首问与动作行都可达 等 1 项见证
  标签: critical
  测试:
    过滤: test_webui_question_dialog_scrolls_within_viewport
    层级: 集成
  假设 协议允许的最大载荷：4 个问题、每个 4 个长选项，停靠在 serve 的提问门上；视口 1280×900，对话框由 `session_state` 的 `pending_question` 自动重开
  当 浏览器打开页面并等待对话框出现
  那么 以下各条同时成立：
    - 对话框整体落在视口内：`getBoundingClientRect()` 的顶边 ≥ 0、底边 ≤ `innerHeight`
    - 首问在初始滚动位置可见：滚动位置为 0 时第一个 `.qtitle` 完全落在视口内（内容不再从上方被裁掉）
    - 长内容在对话框内部滚动：问题区 `scrollHeight > clientHeight`，拉到底能看见最后一个问题
    - 动作行不随内容滚走：提交与拒绝在初始滚动位置即可见（修复前它是唯一可见的部分，不得回退）

### Rule: workspace-tree-face — 工作区目录树（右栏「文件」面板）

本仓**第一条按路径读文件系统**的 HTTP 面。它返回的是目录结构，不是内容，但它把「路径」变成了
一个用户可控的输入——所以硬化是同一条规则的一部分，不是后续加固：

1. **与 `/ws` 同一个 token 门**，不是第二道更弱的检查；
2. **路径必须落在工作区根内**，判据是 **`canonicalize` 之后的包含检查**（`resolved.starts_with(root)`）
   ——这是唯一的裁判：字符串前缀比较挡不住 `a/../../etc`，而符号链接只有解析后才知道指向哪；
3. **三重上限**：深度、条目数、文件名长度，超出即拒绝而不是截断（截断会让面板看起来「文件少了」）；
4. **只返回名字与类型**，绝不返回文件内容。

**哪些检查是真的防线（变异验证过）**：token 门、containment 检查、深度上限——去掉任一条，对应见证
立即变红。反过来说，绝对路径与 `..` 的两条字符串检查**是早退（early-out），不是独立防线**：去掉它们
全部见证仍然全绿，因为 `root.join("/etc")` 与 `root.join("../..")` 解析后都落在根外，containment 检查
照样拒绝。保留它们只为一件事——对已知无效的形状少做一次文件系统调用，且跨平台行为更可预测。
把它们当成第二条防线来数，就是夸大。

场景: 树在根内返回结构而不返回内容 等 2 项见证
  标签: critical
  测试:
    过滤: test_workspace_tree_lists_entries_without_content
    过滤: test_workspace_tree_respects_limits
    层级: 集成
  假设 树在根内返回结构而不返回内容：一个工作区根，含两个文件与一个子目录（子目录里再有一个文件）；三重上限：一棵超过深度上限的目录、一个超过条目上限的目录、以及一个超长文件名
  当 树在根内返回结构而不返回内容：请求 `GET /api/workspace/tree?path=.`（带 token）；三重上限：分别请求
  那么 以下各条同时成立：
    - 结构完整：根下三个条目都在，`type` 区分 `file` 与 `dir`，子目录带自己的条目
    - 不返回内容：响应里没有文件正文（文件里放入一个独特标记串，响应中不出现它）
    - 三重上限被拒绝：三者都返回 400 并点名越界的那一个，而不是静默截断

场景: 路径逃逸被拒 等 4 项见证
  标签: critical
  测试:
    过滤: test_workspace_tree_refuses_traversal
    过滤: test_workspace_tree_refuses_absolute_paths
    过滤: test_workspace_tree_refuses_symlink_escape
    过滤: test_workspace_tree_requires_the_token
    层级: 集成
  假设 路径逃逸被拒：`..%2F..%2Fetc`、`/etc`、一个符号链接指向根之外、以及一次不带 token 的请求
  当 分别请求
  那么 以下各条同时成立：
    - `..` 形状：400 `invalid_path`，且响应体不带根路径
    - 绝对路径：400 `invalid_path`（绝对路径直接落在根之外，不许被「加上根前缀」当成相对路径）
    - 符号链接逃逸：400 `invalid_path`——`canonicalize` 之后在根外，这才是判据；只比字符串前缀会放它过去
    - 无 token：401（与 `/ws` 同一个中间件，不是另一套检查）


### Rule: serve-slash-channel — 斜杠命令在远程面有真实消费方

WebUI 输入框的 `/` 菜单必须只列**拿得到执行**的命令。serve 此前把每一行都当提示词发给模型，
所以 `/compact` 会被当成一句话问给模型——菜单里列它就是在骗人。这条规则建立远程面的命令通道：

1. **目录随会话摘要下发**：`session_state` 首帧带 `slash`（名字与描述），客户端据此开菜单，
   不从别处猜；
2. **派发在 CLI 侧，且判定可 await**：命令语义（技能展开、压缩、插件命令）属于 CLI 装配，不进
   传输层；服务端只问一个注入的判定函数「这一行是什么」，再按答案决定提交什么。插件命令的答案就是
   它 Lua 体返回的文本，所以判定是**异步**的（它可以执行命令体），`submit` 必须 await 它——把判定
   写成纯函数就等于宣布插件命令没有消费方，那正是 `/plan` 被当普通文本发给模型的原因；
3. **拒绝要出声**：认得出是命令但这里执行不了的行，回 `invalid_prompt` 错误帧，绝不静默当提示词
   发出去（那会烧一轮 token，且模型会认真回答一条它并不理解的命令）。

场景: 命令目录下发且斜杠行在服务端派发 等 3 项见证
  标签: critical
  测试:
    过滤: test_serve_session_state_carries_the_slash_catalog
    过滤: test_serve_slash_line_submits_the_expansion_not_the_raw_line
    过滤: test_serve_unknown_slash_line_is_refused_not_submitted
    层级: 集成
  假设 命令目录下发且斜杠行在服务端派发：装配注入的命令目录与一个**先让出执行权再**把 `/hello` 展开成「展开后的正文」的判定函数（判定被 await 的见证）；未知名：一个目录里没有的 `/nope`
  当 建立 WS 连接；提交 `/hello`；提交 `/nope`
  那么 以下各条同时成立：
    - 目录随首帧下发：`session_state.slash` 是数组，每项带 `name` 与 `description`
    - 展开而不是原文：模型收到的是展开后的正文，会话文件里的 `user_prompt` 也是展开后的文本——
      远程面的斜杠行不该以命令本身进入模型上下文；判定函数在返回前让出过执行权，这条因此同时
      证明 `submit` 真的 await 了它（同步实现不可能产生这个结果）
    - 未知名被拒绝：回 `invalid_prompt` 错误帧，且**没有**开新回合（会话文件不增长）

场景: 后台子代理经轮询可见并于完成后清场
  标签: critical
  测试:
    过滤: test_session_state_publishes_live_delegations_and_ticks_them
    层级: 集成
  假设 一个 detached（`background: true`）委派正在运行；它结束后运行集合为空
  当 建立 WS 连接并观察会话摘要帧
  那么 以下各条同时成立：
    - 摘要携活集合：`session_state.delegations` 每项带 `subagent_id` / `agent_name` /
      `parent_call_id` / `elapsed_ms`，且 `elapsed_ms` 从**入册时刻**算起（不是 0）
    - 活着就持续发：活集合非空期间，连接每秒收到一次摘要——后台子代理**不产生自己的帧**
      （live 通道按 tool segment 重新武装，它的 `subagent_start` 到不了客户端），
      没有这个心跳，带上的计时不动、完成也不会清场
    - 完成后清场：集合变空后先补一帧空集合（否则带永远显示「运行中」），
      此后空闲会话不再有周期性摘要（不付每秒一帧的代价）

### Rule: serve-new-session — 新会话入口（`POST /api/sessions`）

Web 界面上的「新会话」。在此之前，开始一段新对话的唯一办法是重启 `serve`——界面连
「正常人打开后想做的第一件事」都答不了。创建语义（新建 store 文件、清空会话内对话、
重指会话级身份、重连记忆源）住在驱动里：传输层不得长出第二份更弱的「开始一个会话」。

这是一条**写面**：它与 `/activate` 共用同一道 token 门，并且受同一个单飞槽保护——回合在飞时
答 409，而不是把一个正在跑的回合脚下的会话清掉。响应同时给出新 id 与当前会话指针，客户端一次
请求即可更新。

场景: 创建新会话并切换驱动目标 等 3 项见证
  标签: critical
  测试:
    过滤: test_new_session_creates_and_switches_the_driven_session
    过滤: test_new_session_requires_the_token
    过滤: test_new_session_refused_seed_leaves_the_driven_session_untouched
    层级: 集成
  假设 创建新会话并切换驱动目标：serve 已启动并驱动着一个会话；同一进程上再发一次创建；一次不带 token 的创建；一个装配侧接线（记忆源重指）会拒绝创建的驱动器
  当 创建新会话并切换驱动目标：`POST /api/sessions`，随后提交一回合；不带 token 请求同一面；在拒绝型驱动器上创建
  那么 以下各条同时成立：
    - 新文件且已切换：响应 `session_id` 与 `current_session_id` 相等且不等于原会话，store 中确有该文件，列表面的 `current_session_id` 随之为新 id
    - 回合落到新会话：提交的回合**不**落进被离开的会话（其事件数不变），且新会话事件数增长
    - 未认证答 401：这是写面，裸请求不得重指进程后续的追加目标
    - 接线拒绝即整体拒绝：可失败的接线先于不可逆的对话清空执行，答 409 `seed_failed`（带原话），列表面的 `current_session_id` 与共享指针都仍是原会话

场景: 元信息面发布调试级别
  标签: critical
  测试:
    过滤: test_meta_reports_the_debug_level
    层级: 集成
  假设 元信息面发布调试级别：一个默认（`silent`）进程与一个装了 `trace` 广播的进程
  当 元信息面发布调试级别：分别请求 `GET /meta`
  那么 以下各条同时成立：
    - 级别原样发布：`debug_level` 等于该进程解析出的级别（`silent` / `trace` / `verbose`），未知客户端读不到字段时只是不显示入口
    - 该面仍不携带凭据与会话内容：它只多这一个词，token 门与内容边界都不变

### Rule: serve-project-lock-meta — `/meta` 发布项目锁冲突

项目锁由 CLI 装配持有，传输层不重新扫描磁盘：`ServeState` 只携带装配时解析出的冲突列表，`/meta`
把它原样投影成结构化字段。浏览器用这些字段翻译成自己的语言——传输层不发送整句中文/英文。
该面**没有 token 门**，所以字段集只取横幅真正读到的那些：锁文件里还记着每个持有者的项目根，但
浏览器从不读它，把一个绝对路径发给未认证读面（`--addr` 允许非回环）是没有消费者的泄露。

场景: 冲突发布为结构化字段
  标签: critical
  测试:
    过滤: test_meta_publishes_project_lock_notice
  层级: 集成
  假设 一个装配时带两个冲突条目的 serve；一个没有冲突的 serve
  当 分别请求 `GET /meta`
  那么 有冲突时 `project_lock` 是数组，每项带 `pid` / `surface` / `mode` / `started_at`，且不含
    项目绝对路径；无冲突时是空数组；该面仍不携带 token 与会话内容

