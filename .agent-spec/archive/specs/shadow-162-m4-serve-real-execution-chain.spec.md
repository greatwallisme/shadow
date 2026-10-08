spec: task
name: "shadow-162-m4-serve-real-execution-chain"
inherits: project
tags: [m4, review-fix, server, sdk, done]
depends:
  - shadow-029-m4-remote-control
  - shadow-158-m4-default-system-prompt-baseline
  - shadow-160-m4-memory-recall-wiring
estimate: 2d
---

## 意图

排除暗坑台账 P-02：shadow-server 的 serve 模式是协议空壳——src 仅 auth/ 与
lib.rs，全 crate 无 AgentHarness/run_turn/provider 调用，turn_events() 以
"transport-echo"/"builtin" 字面量伪造回显事件；而 lib.rs 自己的注释明文要求
「driver MUST build its tool context with the shared permission gate and
sandbox routing before driving turns through this transport」——预期中的真实
执行驱动从未接上。远程控制支柱（PRD §remote control / 合约 029）当前不能
回答任何真实问题。本合约把 shadow_sdk::AgentHarness 接为 serve 的执行驱动，
WebSocket 消息驱动真实回合并把事件流按既有 ServerFrame 协议回传。

## 已定决策

- 执行体：ServeState 持有 driver 面 shadow_server::ServeDriver（对象安全
  trait，`submit` 一法），shadow-server 内置 ServeHarness——包装
  shadow_sdk::AgentHarness（128 先例：SDK 是嵌入面，CLI 是首个嵌入者，
  server 是第二个）；装配（provider/registry/权限门/沙箱/MCP/全层 compose
  提示词/MemoryRecaller）由 CLI serve.rs 经 crate::run 单源 helper 完成后
  注入，shadow-server 自身零装配决策
<!-- lint-ack: decision-coverage — 由真实执行链与工具编排两场景覆盖 -->；
  SDK 装配面为此补既有 CLI 同名同义的只读透传访问器：AgentHarness::model
  （provider.model() 单源）、submit_prompt（core 076 单条注入+UserPrompt
  事件返回）、subscribe（live bus 订阅透传）、agent_ref（只读 agent 视图，
  recaller observe 用）与 from_assembled 构造器（收编嵌入者装配好的 loop，
  自身零提示词装配——嵌入者的层决策在其装配闭包内经 CLI 单源 helper 完成，
  纯新增零既有语义变更）
- 消息路径：WS ClientMessage 到达 → 鉴权校验（auth/ 既有 token 面不动）→
  submit_prompt 注入 + driver.submit 驱动回合 → 事件在回合进行中逐条经
  next_seq 重排后映射为既有 ServerFrame 推送（162 评审修订：流式非批处理，
  live bus 订阅先于回合启动；事件流 seq 属 loop，帧 seq 属会话计数器，
  落盘时 rollout store 再单源盖章——三层各自单调，非互相重编号）→ 每回合
  以 protocol 单源 `turn_completed` 终局事件收尾（成功或失败恒发）；该事件
  自带 usage 摘要（provider 回报时）与分类 failure kind，`turn_usage` 帧
  仅 provider 回报时出现、永不参与终局判定；echo 形 turn_events 整体删除
- [162 评审修订] 提示词全层装配（F1 断层修复）：serve 装配必须与 run/rpc/
  interactive 同源同序——wire loop 后经 `apply_memory_instructions`（160
  单源）渲染 AGENTS.md 链、`[project] instructions`、memory 层与 skills
  清单进 composed prompt，并构建同源 MemoryRecaller（160 观察者：回合完成
  即 observe）；空层基线（SDK 默认 compose）对 serve 是装配断层，禁止
- [162 评审修订] 错误词汇单面（M1 修复）：失败回合的分类 `error` 事件
  （timeout/provider/interrupted/empty，core classify_loop_error 单源）
  经事件流上送客户端并落盘——线面与盘面共享同一词汇；提交面禁止塌缩类
  `turn_failed`：SubmitError 仅 Busy（传输面忙应答）与 Invalid（空文本
  协议拒绝，invalid_prompt 类）两类，回合失败不是提交错误
- 审批语义：serve 无交互审批 UI——装配面 permission_model(no_approve=false,
  mode) 默认 ask 下 ask 类调用走 153 headless 臂即时 Deny（context.approval
  恒 None，ParkedGate 形挂起不存在），绝不静默放行；PermissionDenied 事件
  即拒绝原因帧
  ；**2026-10-02 合约 231 修订（用户定夺）**：前句作废——serve 在
  permission_mode=ask 时装配 `ParkApprovalGate` 挂起审批门（`ParkQuestionGate`
  同族），ask 调用经 WS `approval` 帧往返交互（allow 放行 / deny 走本句既有
  PermissionDenied 拒绝面），153「绝不静默放行」红线原样；非 ask 模式与无门
  装配点仍走本句 headless 即时 Deny
<!-- lint-ack: decision-coverage — 由 ask 拒绝场景覆盖 -->
- 会话持久化：每连接一个 rollout 会话（ServeHarness::new 内 store.create，
  以 driver.model() 盖头），prompt 事件 + 回合权威批次 append_batch 落盘
  （先落盘后关流：流耗尽即盘面完整；155 投影单点自动生效）；断线后会话
  文件保留可 resume（持久层能力既有，serve 侧不再新建通道；同进程重连
  共享同一 ServeState 即同一会话延续；客户端断开语义经 2026-10-02 合约 231
  修订（用户定夺）：原句「断开不打断回合」作废——最后一条连接断开且回合在飞
  时取消在飞回合（`CancelHandle`，多连接时任一断开不取消；停机关闭不算断开，
  D-2=a drain 原样），已产出事件与 turn_completed 照常落盘、会话文件仍可 resume）
- [162 修订 2026-10-05 批3c] 事件前向面：回合事件经 `ServeState` broadcast 扇出到全部连接（第三方复审 SER-3，原单提交连接前向退役），慢连接 Lagged 记账（SER-4）——形状与场景钉 231；本约「每连接一个 rollout 会话」与单在飞串行模型不变
- 并发模型：单 harness 串行驱动（同一时刻至多一回合在飞），并发请求返回
  忙帧；不做多代理并发面。忙判定 = runner 的原子 Acquire/Release 标志 +
  compare_exchange 单次抢占，胜者 lease 为 owned `Arc` 形态随回合任务
  移交（RAII 释放：panic/早退不 wedge busy，槽恰在回合+落盘结束后释放；
  忙判定不经 driver 锁——第二连接拿忙应答零竞争）；162 评审修正：实现
  持 tokio Mutex 跨整回合 await（yield-now 让步不存在，初版 spec 该句
  失实），忙判定正确性由 guard 外置保证而非锁让步
- **优雅停机边界（2026-09-24 评审修订新增，用户定夺 D-2=a：原 exit-drain
  排除退役）**：serve 进程从 kill_on_drop 无漏斗形态升级为受控停机——
  SIGINT/SIGTERM 停机臂按「拒绝新回合 → 对 recaller 执行 drain → 退出」
  次序收场；drain 预算沿用 [memory] extract_drain_timeout_secs 单源
  （零新增配置键），drain 单源复用 CLI 退出臂既有 helper；在飞
  extract/dream 臂在预算内收尾落盘（生命周期/横幅事件成对）后进程退出；
  SDK 宿主（AgentHarness 持 recaller 的嵌入进程）同责复用同一点
- 配置零新增键：监听地址/token/审计全部沿用既有键族（由鉴权门保持场景与
  wire 协议禁令共同钉住）
<!-- lint-ack: decision-coverage — 排除性声明 -->
<!-- lint-ack: flag-combination-coverage — 单执行链无多旗标组合面 -->

## 边界

### 允许修改
- crates/shadow-server/src/**
- crates/shadow-sdk/src/harness.rs
- crates/shadow-cli/src/serve.rs（真实驱动装配入口：ServeState 在此以结构体
  字面量构造，driver 字段装配必然落点；装配 helper 复用 crate::run 单源，
  run.rs 本体零改动）
- [162 评审修订] crates/shadow-protocol/src/event.rs（turn_completed 单源
  扩展，174 事件扩展同构先例）、crates/shadow-core/src/agent/mod.rs
  （TurnCompleted 生产点 + classify_loop_error 单源 + last_turn_usage
  捕获）、crates/shadow-tui/src/render/mod.rs（事件收敛臂）
- [2026-09-24 评审修订] crates/shadow-cli/src/run.rs（退出臂 drain helper
  抽取为可复用单源，serve 停机臂与 SDK 宿主消费；既有 run 语义零变更）
- Cargo.toml

### 禁止做
- 不改 WS 握手/鉴权/ServerFrame wire 协议形状（031 快照面）
- 不删除 auth 门或为 echo 保留任何旁路（transport-echo 字面量被守卫禁绝）
- 不在 serve 路径绕过 compose 系统提示词装配
- [162 评审修订] 不在 serve 装配回退空层基线：apply_memory_instructions 与
  MemoryRecaller 缺席即装配断层（F1 形态禁绝）
- [162 评审修订] 不引入塌缩错误类：回合失败不得以 turn_failed 提交错误帧
  替代流内分类 error 事件（M1 形态禁绝）；空文本不得报回合失败
- 不做 serve 侧交互审批 UI（ask 一律拒绝，留待后续合约）
- 装配 helper 不得复制：provider/registry/权限门/沙箱/MCP 解析只准经
  crate::run 既有单源函数，禁止在 serve.rs 自建第二套装配（CLAUDE.md M4
  接线教训）
- SDK 表面零破坏：harness.rs 仅新增只读访问器与 from_assembled 构造器，
  禁止改 start/inject/cancel/steer 既有签名与语义（034 契约冻结面）

## 排除范围

- WebUI 页面功能扩展（资源托管不变）
- 多会话并发与连接池
- serve 侧 MCP/hooks 管理（163 面）
- [2026-09-24 评审修订：原排除退役] 原「serve 侧 exit-drain 与 dream 面卡：
  serve 进程长驻无退出边界」条款由优雅停机边界取代（见已定决策）——
  serve 现有受控停机面，recaller 的 drain 在停机臂接线；auto_dream_on_exit
  （退出自动 dream）仍属 CLI 一次性进程语义、serve 不接（drain ≠ 退出
  dream，只等在飞臂收尾）

## 完成条件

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

## 排除范围

- serve 侧交互审批 UI 与多客户端广播
- WebUI 前端改造
- 横向扩容与连接池
- [2026-09-24 评审修订：原排除退役] serve 侧 exit-drain 由优雅停机边界
  取代（drain 接线，见已定决策）；auto_dream_on_exit 退出自动 dream 仍
  排除（CLI 一次性进程语义，serve 停机只等在飞臂收尾不新开 dream）
