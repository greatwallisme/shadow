spec: task
name: "shadow-162-m4-serve-real-execution-chain"
inherits: project
tags: [m4, review-fix, server, sdk]
depends:
  - shadow-029-m4-remote-control
  - shadow-158-m4-default-system-prompt-baseline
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

- 执行体：ServeState 持有经 shadow_sdk::gated_context_with_model 构建的
  AgentHarness（128 先例：SDK 是嵌入面，CLI 是首个嵌入者，server 是第二个）
<!-- lint-ack: decision-coverage — 由真实执行链与工具编排两场景覆盖 -->；
  装配复用 CLI 同源语义——compose 系统提示词、权限门、沙箱路由一个不少
- 消息路径：WS ClientMessage 到达 → 鉴权校验（auth/ 既有 token 面不动）→
  提交 harness 驱动回合 → 事件逐条映射为既有 ServerFrame 推送 → 回合终局
  帧含 usage；echo 形 turn_events 整体删除
- 审批语义：serve 无交互审批 UI——ask 类工具调用一律拒绝并回错误帧说明原因
  （headless Deny 与 153 headless 臂同构），绝不静默放行
<!-- lint-ack: decision-coverage — 由 ask 拒绝场景覆盖 -->
- 会话持久化：每连接绑定一个 rollout 会话 id，事件批次经 append_batch 落盘
  （155 投影单点自动生效）；断线后会话保留可 resume
- 并发模型：单 harness 串行驱动（同一时刻至多一回合在飞），并发请求返回忙帧；
  不做多代理并发面
- 配置零新增键：监听地址/token/审计全部沿用 [serve] 既有键族（由鉴权门保持
  场景与 wire 协议禁令共同钉住）
<!-- lint-ack: decision-coverage — 排除性声明 -->
<!-- lint-ack: flag-combination-coverage — 单执行链无多旗标组合面 -->

## 边界

### 允许修改
- crates/shadow-server/src/**
- crates/shadow-sdk/src/harness.rs
- Cargo.toml

### 禁止做
- 不改 WS 握手/鉴权/ServerFrame wire 协议形状（031 快照面）
- 不删除 auth 门或为 echo 保留任何旁路（transport-echo 字面量被守卫禁绝）
- 不在 serve 路径绕过 compose 系统提示词装配
- 不做 serve 侧交互审批 UI（ask 一律拒绝，留待后续合约）

## 排除范围

- WebUI 页面功能扩展（资源托管不变）
- 多会话并发与连接池
- serve 侧 MCP/hooks 管理（163 面）

## 完成条件

### Rule: real-driver — 真实执行链

场景: WS 消息得到真实模型回复（critical）
  标签: critical
  测试:
    过滤: test_serve_ws_message_drives_real_turn
    层级: 集成
  当 本地 mock provider 下经 WebSocket 发送一条用户消息
  那么 收到的帧序列为真实回合产物：TurnStarted 后跟文本增量与终局 usage 帧，
  内容与 mock 脚本一致而非输入回显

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

场景: 并发请求返回忙帧
  测试:
    过滤: test_serve_concurrent_request_busy_frame
    层级: 集成
  当 回合进行中到达第二条用户消息
  那么 第二请求收到忙类错误帧且首回合不受影响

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
    过滤: test_serve_auth_gate_unchanged
    层级: 集成
  当 无有效 token 建立 WS 连接
  那么 握手被拒且不产生任何会话状态

## 排除范围

- serve 侧交互审批 UI 与多客户端广播
- WebUI 前端改造
- 横向扩容与连接池
