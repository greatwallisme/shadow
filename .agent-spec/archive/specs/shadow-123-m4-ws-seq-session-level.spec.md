spec: task
name: "shadow-123-m4-ws-seq-session-level"
inherits: project
tags: [m4, review-fix, server, class-level, protocol, done]
depends: [shadow-029-remote-server]
estimate: 0.5d
---

## 意图

处置 M4 四轮评审协议 finding：**WS `seq` 计数器每连接从 0 起**——`ws_session` 的 `seq` 是函数局部变量
（server/lib.rs:176），注释宣称「Session-wide monotonic event counter」但实际每连接重新从 0 分配；
WebUI 断线自动重连（app.js 指数退避）后新连接重发 seq 1..N——以 seq 做去重/排序/断点续传的消费方把
重连后的帧当作旧帧丢弃或错误重排，事件流乱序且无法区分（HLD §2.2 会话内追加序语义破坏）。

事实链：`let mut seq: u64 = 0;`（176）在 `ws_session` 内每连接初始化；`turn_events`/`emit_error` 从该局部
计数器取号；测试仅断言单连接内单调（tests/serve.rs:98），重连场景无覆盖。

**生命周期推演（强制前置③）**：seq 属于**会话**而非连接——连接的打开/关闭/重连不重置会话序；
「每连接从 0 起」即半完成形态（序语义只覆盖单连接生命周期）。

## 已定决策

- **会话级 seq 单源**：seq 计数器移入 `ServeState`（共享状态，原子或互斥保护）——每个新连接从
  共享计数器继续取号，重连不重号；`ws_session` 不再持有局部计数器。
- **错误帧同源**：`emit_error`（传输/协议错误帧）同样从会话级计数器取号——错误帧与正常帧共用
  会话序（既有 029 语义不动）。
- **结构守卫**：断言 `ws_session` 无局部 `seq` 初始化（seq 只来自会话状态）——回退到每连接从 0 起
  测试必须红。
- **零回归纪律**：029 既有场景原样通过——`test_ws_single_connection_seq_monotonic`、
  `test_ws_invalid_frame_errors_then_close`（单连接内语义不变）。

## 边界

### 允许修改
- crates/shadow-server/src/lib.rs（seq 移入 ServeState + 测试）
- crates/shadow-server/tests/serve.rs（重连序列测试 + 守卫）

### 禁止做
- 不允许每连接 seq 从 0 起（半完成形态：序只覆盖单连接生命周期）
- 不允许错误帧与正常帧分属不同计数器（会话序单源）
- 不允许改动帧的 JSON 形状（029 客户端契约不动）

## 完成条件

场景: 重连后 seq 不重号（critical）
  测试:
    过滤: test_ws_reconnect_seq_continues
    层级: 集成
  假设 连接 1 收到 seq 1..3 后断开
  当 客户端重连（连接 2）
  那么 连接 2 首帧 seq 为 4（不重复 1..3）
  并且 两连接事件 seq 全集无重复

场景: 错误帧同用会话序
  测试:
    过滤: test_ws_error_frame_session_seq
    层级: 集成
  假设 连接 2 已收到若干正常帧
  当 连接 2 收到非法帧触发 emit_error
  那么 错误帧 seq 取自会话计数器（与正常帧连续，不重置）

场景: 结构守卫（无局部计数器）
  测试:
    过滤: test_ws_seq_session_level_guard
    层级: 集成
  当 检查 ws_session 生产代码
  那么 seq 不在此函数内初始化（取自会话状态）

场景: 单连接语义零回归
  测试:
    过滤: test_ws_single_connection_seq_monotonic
    层级: 集成
  当 单连接内连续帧（既有场景 `test_ws_single_connection_seq_monotonic`、
      `test_ws_invalid_frame_errors_then_close` 原样通过）
  那么 seq 单调递增

<!-- lint-ack: verification-metadata-suggestion — 重连序列由双连接夹具计算验证，无需人工审核 -->
<!-- lint-ack: bdd-rule-grouping — 场景按序语义维度平铺 -->
