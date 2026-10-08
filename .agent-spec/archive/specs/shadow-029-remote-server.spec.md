spec: task
name: "shadow-029-remote-server"
inherits: project
tags: [m4, remote, websocket, done]
depends: [shadow-002-core-loop, shadow-003-session-persistence]
estimate: 6d
satisfies: [REQ-SHADOW-016]
---
## 意图

实现远程服务：`shadow serve` 暴露 WS + JSON 协议与内建 Web UI，浏览器 / CLI 远程 / SDK 均可连接驱动会话。
本地优先，单二进制，WS 双向流式。

## 已定决策

- 命令：`shadow serve [--addr :PORT]`
- 协议：`WebSocket` + `JSON`（双向、流式友好、浏览器可直接连）
- 默认本地直连，`--addr` 指定监听地址
- 客户端形态：内建 Web UI（浏览器直连）、CLI 远程模式、SDK / API（第三方按协议）
- 认证：WS 握手校验 `token`（合约 031）
- 会话事件流经 WS 双向推送到客户端（`text_delta`）
- [029 修订 2026-10-05 批3c] serve 事件扇出改 `ServeState` broadcast 多连接全扇出（第三方复审 SER-3：原实现回合帧只进提交连接，非提交连接永久脱同步；慢连接 Lagged 记账不阻塞回合=SER-4）——细节与判别场景钉在 231 修订注
- [029 修订 2026-09-12] WS 双向流式 场景原选择器 `test_ws_bidirectional_streaming` 全库无匹配，重指真实覆盖测试 `test_serve_ws_message_drives_real_turn`（已认证 WS + JSON 协议 + 真实回合流式帧 + seq 严格递增，判据更强）
- [029 修订 2026-09-12] 浏览器远程驱动 场景原选择器 `test_webui_remote_drive` 全库无匹配，已补齐真实测试；v1 无头浏览器不在范围，浏览器面以资产契约钉住，驱动面以同一 wire 真实回合钉住

## 边界

### 允许修改
- crates/shadow-server/**
- crates/shadow-webui/**

### 禁止做
- 不把业务决策逻辑写入 server 层
- 不绕过 token 认证暴露会话
- 不引入非 WS 的主传输

## 完成条件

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

### Rule: webui — Web UI

场景: 浏览器远程驱动
  测试:
    过滤: test_webui_remote_drive
    层级: 集成
  假设 serve 已启动且已认证
  当 浏览器连接 Web UI 并发起一条消息
  那么 远端会话产生事件且 UI 收到回显

场景: Web UI 资源加载失败
  测试:
    过滤: test_webui_asset_load_failure
    层级: 集成
  假设 Web UI 静态资源缺失
  当 浏览器请求
  那么 返回错误响应且服务不崩溃

<!-- [029 修订 2026-10-07 批4d] 第三方复审 webui 面（NU-1/WU-2/NU-3/WU-5/WU-6/NU-4/NU-5/NU-6/WU-8）：内嵌资产行为面钉定——(1) turn_completed 帧闭合当前 assistant 块，下回合 text_delta 开新块不跨回合粘连；(2) 图片附件入队点判别上限（MAX_IMAGES 同步门仅提前反馈，批量拖放超额不入队）；(3) 客户端 MIME 白名单与字节预检对齐服务端 UPLOAD_MEDIA_TYPES 四种（png/jpeg/gif/webp）；(4) 提问对话框对非数组 questions 守卫不抛 TypeError；(5) question_answer 提交前校验 ws.readyState，断线作答不得静默蒸发；(6) 作答错误帧（error 事件 kind=question 且消息反引号提及活动对话框 call_id——按文本提指匹配非结构化关联；mismatch 臂消息含双 id、stale-replace 臂以 Declined 静默收场走 tool_result 臂面）关闭提问对话框（合约 189 决策行同面）；(7) FileReader onerror 可观测不静默丢弃；(8) 审批卡 settle 摘除 pending class、pending 卡在位时重复 permission_request 帧不追加信息行；(9) WebAssets::get 归一化（/ ↔ /index.html）与 MissingAsset 分支以 shadow-webui 内联单元测试覆盖，本场景层级改标集成（实绑测试在 shadow-server/tests/serve.rs，原标「单元」名不副实）——判别面 = shadow-server/tests/serve.rs 资产契约断言 + shadow-webui 内联测试 -->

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

## 排除范围

- token 认证与审计日志（合约 031）
- SSH 远程操作（合约 030）
- SDK 协议规范（合约 022）
