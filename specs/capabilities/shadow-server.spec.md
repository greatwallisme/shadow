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
