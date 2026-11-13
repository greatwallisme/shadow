# shadow-server — `shadow serve` 远程服务器（合约 029/031/162/231）

tokio + axum。暴露会话 over WebSocket + JSON：

- `GET /`、`/app.js`、`/style.css` — 内嵌 Web UI（零构建 Vanilla JS，资产在 `shadow-webui`）
- `GET /healthz` — 健康检查（无认证）
- `GET /meta` — 进程级元信息（无认证，带 `startup_profile` / `debug_level` / `project_lock`）：
  WebUI 用第一个显示 Minimal 标记，用第二个决定调试入口是否存在（`trace`/`verbose` 才有），
  用第三个（REQ-SHADOW-052）在页面上显示同一项目里其他可写 shadow 进程——`project_lock` 是
  结构化字段数组（pid / surface / mode / started_at），句子由浏览器 i18n 表翻译；无冲突时
  是空数组。该面无凭据、无会话内容，锁列表由 CLI 装配时解析后注入，传输层不扫磁盘。字段集只取
  横幅真正读到的那些：锁文件里的项目根不在其中——这个面无 token 门且 `--addr` 允许非回环，
  发一个没有消费者的绝对路径就是纯泄露
- `GET /ws?token=...` — 认证双向事件流（`auth.rs` `TokenAuth`；`token_auth_middleware` 前置于
  WS upgrade extractor，未认证拿不到升级）
- `GET /metrics?token=...` — 进程资源快照（REQ-SHADOW-047-SERVE）：与 `/ws` 同一
  `token_auth_middleware` 门；载荷由装配侧注入的 `MetricsSource` 闭包产出，仅数值与枚举词；
  诊断关闭时答 `{"enabled": false}`
- `GET /ws/debug?token=...` — 调试行独立通道（REQ-SHADOW-DEBUG）：同一 token 门，订阅
  `ServeState.debug`（装配侧注入的 `shadow_debug::BroadcastSink`）。帧形 `type=debug`
  （channel/level/message/fields，单源 `shadow_debug::frame_json`）；落后一帧
  `type=debug_gap` 带计数并继续（文件才是持久副本）；`silent`/`off` 时先答
  `type=debug_unavailable` 再关——一个空 socket 会被读作「暂时还没有事件」。它与 `/ws` 完全
  分离：调试客户端不能渲染回合、不能回答审批门
- 传输面只做一类自有决策：忙或驱动（`driver.rs` `ServeRunner` 单飞忙判定）；执行决策全在
  装配侧——`driver.rs` `ServeDriver` trait 之后的 `ServeHarness` 包装 CLI 装配好的
  `shadow_sdk::AgentHarness`（128 嵌入者先例），回合真实驱动（162）、逐事件流式推送、
  权威批次落盘（先落盘后关流）
- `POST /api/sessions?token=...` — 新建会话并切换（`serve-new-session` 合约）：写面，同一
  token 门 + 同一单飞槽（回合在飞答 409）。创建语义在驱动里（`ServeHarness::new_session`：
  新 store 文件 → `clear_session` → 重指会话身份 → 注入的记忆接线），传输层不得自己拼一份；
  响应同时给 `session_id` 与 `current_session_id`
- `driver.rs` 职责面：`ServeDriver` trait（对象安全，`submit` 收 TurnLease + prompt 文本，
  返回 live `TurnStream`；`cancel_handle` 构造期预取）、`TurnGuard` 原子 CAS 单飞 + owned RAII
  lease（lease 随回合任务移交，回合+落盘全程持槽）、`SubmitError::{Busy,Invalid}` 两类（回合
  失败不再是提交错误类：失败回合流内携带分类 error 事件 + `turn_completed` 终局边界，
  线面=盘面同一词汇）
- 控制面（合约 231）：客户端帧词汇 `cancel` / `approval`，服务端摘要帧 `session_state`
  （连接建立后先发，携带在飞标志与挂起审批/提问载荷——重连恢复的单一数据源）。
  **使用语义两则**：
  - steer（运行中 `user_input`）的注入点在**下一次 provider 请求前**（core 224 管线）——
    模型一口气流完的单请求回合没有注入点，插话落到下一回合才生效（TUI 同语义）
  - 审批门仅在 `permission_mode = "ask"` 时装配（`ParkApprovalGate`，core 同族挂起门）；
    其余模式无门，走 153 headless 即时 Deny；断连与 cancel 的回退臂恒 Deny，绝不放行
- 取消与断开：`cancel` 幂等（idle 真 no-op，不留陈旧标志——auto-reset 在
  `ServeHarness::submit` 顶部 lease 持有下清偿，reset 与 lease 释放间无可插窗）；
  最后一条连接断开且回合在飞 → 取消（多连接不误杀；`shutting_down` 标志豁免停机
  路径，D-2=a drain 语义不变）；驱动任务尾统一释放回合死亡遗留的挂起（审批
  Deny / 提问 Declined，与回退臂同纪律——幽灵挂起不再被 session_state 广播）；
  `turn_completed` 帧转发后、流关闭前尾窗到达的 `user_input` 不进 steer，按回合
  后提交执行（steer 面只载能被注入的活回合文本）

## 边界

- WS 错误帧也必须带正确 `seq`（2026-10-06 批4b SER-8 归真：原注「含 idle 心跳与 token
  失效路径」所指两条路径在实现中不存在——WS 面无 idle 心跳、无 token 失效帧；M4 评审
  修复点的实际内容是错误帧携带 `seq` 本身）
- 审计管道接 `shadow-audit`；敏感键 redaction 单源在 `shadow-protocol`
- CLI 装配接线在 `shadow-cli/src/serve.rs`（provider/registry/权限门/沙箱/MCP/提示词层/
  MemoryRecaller 全部经 crate::run 单源 helper，server 零装配决策）；新端点改动须同步契约检查
- 提交拒绝两类永不塌缩：busy（传输面应答）与 invalid_prompt（协议面拒绝）；回合失败走事件流
  （`error` + `turn_completed{failure}`），禁止再引入 `turn_failed` 类塌缩帧（162 评审定案）
- 流终局判据是 `turn_completed` 事件（protocol 单源），不是 `text_delta` 也不是 `turn_usage`
  （usage 帧仅 provider 回报时出现）

## 验证

```bash
cargo test -p shadow-server                   # 全量 128 个（lib 内联 + serve + webui_e2e）
cargo test -p shadow-server --test serve      # 只跑传输/驱动面，快循环
cargo test -p shadow-server --test webui_e2e  # 16 个 CDP 见证；需 chromium（SHADOW_WEBUI_BROWSER 可指路径）
cargo clippy -p shadow-server --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-server.spec.md 补场景，再改代码。
agent-spec lifecycle --code . specs/generated/shadow-server.spec.md   # 跨 crate 一律 --code .
```
