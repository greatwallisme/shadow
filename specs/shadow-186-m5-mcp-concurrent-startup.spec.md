spec: task
name: "shadow-186-m5-mcp-concurrent-startup"
inherits: project
tags: [performance, mcp, startup]
depends:
  - shadow-161-m4-mcp-production-wiring
  - shadow-183-tui-mcp-completion
estimate: 1d
---

## 意图

启动实测（2026-09-07，release ee42c04）：完整配置（双 npx MCP）启动到可交互
4.7~4.8s，无 MCP 基线 0.49s——MCP 接线独占 88%。两个根因：`wire_mcp_servers_with_reports`
（shadow-mcp wiring.rs）对 server 逐个 for-await 串行握手（2×npx 成本相加）；且接线发生在
`build_agent` 内、`run_tui` 首帧之前（interactive.rs:337），MCP 冷启动整体阻塞终端出现。
本合约把 MCP 接线并发化（限流 4），并把 interactive 入口的首帧与 MCP 接线解耦——TUI 先行
渲染可交互，MCP 握手移入后台任务，工具迟到注册进 registry 并在 timeline 可见。对齐 codex
启动形态（codex 连接层 join_set 后台接线 + 渐进 McpStartupUpdateEvent 事件），
CPU 保护取限流而非 codex 的无上限 join（实测 8 核 10 server：无上限 97% / 限流 4 66% /
串行 41%）。

## 已定决策

- 并发上限 `MCP_CONNECT_CONCURRENCY = 4`：`tokio::sync::Semaphore` 许可制，固定常量，
  不加配置键（实测数据定夺：限流 4 峰值 66%，无上限 97%，串行 41% 且最慢）。
- 注册序 = 声明序：并发只作用于「握手」（spawn+initialize+list_tools），注册
  （`register_mcp_tools`）按配置声明顺序归位——005 的 schema 字节序（key 序由插入序定）
  与 183 的报告序不得因并发完成序漂移。
- interactive 后台化边界：`build_agent` 不再 await MCP 接线，返回一个携带
  `JoinHandle`/接收通道的后台接线任务；事件循环新增一条 wiring 臂消费「就绪 server」，
  在循环内完成注册、`toolset_changed_rebuild`（合约 062 既有通道，`&self` 可从共享路径
  调用）与 timeline 提示。注册与 prompt 重建必须在事件循环臂内做，不在后台任务里做
  （TUI 只渲染不决策；`&mut agent` 归属事件循环）。
- run/rpc/serve 语义不变：三入口保持 await 全部就绪（一次性执行模式，工具表必须先于
  首请求完整），自动吃到并发化收益（串行和 → max）。
- 迟到注册的缓存纪律：迟到注册后调用 `toolset_changed_rebuild` 重建系统提示词并清
  `schema_memo`（下回合请求重读工具表）；若首个用户回合在 MCP 就绪前发出，该回合工具表
  不含 MCP 工具（模型看不到），就绪后的下一回合自然补上——不加等待门槛。
- timeline 提示形态：每 server 一条 notice，`mcp <name> ready (N tools)`；失败
  `mcp <name> failed: <kind>`（沿用 183 的 warning 分类字符串）。
- `ToolRegistry` 内建可变性：`tools`/`extension_tiers` 改 `RwLock` 包裹（或等价内锁
  结构），`get` 改返回 `Option<Arc<dyn Tool>>`，`schema()`/`names()` 读锁遍历。既有
  13 处 `.get()` 调用面随签名迁移。注册路径仍走 `register_extension`（077 冲突守卫
  语义不变）。
- `wire_mcp_into_registry` 签名拆分（`test_guard_wire_mcp_split_single_source`
  守卫）：拆出「解析声明 + 生成握手 future 列表」与「消费报告并注册」两段，
  interactive 用分段形态，run/rpc/serve 用等价聚合形态（内部同一实现，两入口
  不得漂移出双源）。
- npx 文档建议：`shadow.toml.example` 的 MCP 段注释加一行「省去 `@latest` 后缀可避免
  每次启动强制查询 npm registry（实测 2~3s）；固定版本启动最快」（镜像守卫
  test_shadow_toml_example_is_byte_mirror_of_sample 自动同步）。

## 边界

### 允许修改

- crates/shadow-mcp/src/wiring.rs（并发化 + 报告分段）
- crates/shadow-mcp/src/lib.rs（导出面）
- crates/shadow-core/src/tools/mod.rs（ToolRegistry 内建可变性）
- crates/shadow-core/src/agent/mod.rs（`get` 迁移的调用面；不改 loop 语义）
- crates/shadow-cli/src/interactive.rs（后台接线任务 + 事件循环 wiring 臂）
- crates/shadow-cli/src/run.rs（`wire_mcp_into_registry` 分段 + 聚合形态）
- crates/shadow-cli/src/rpc.rs、crates/shadow-cli/src/serve.rs（调用点随迁）
- crates/shadow-core/src/tooling/**（`register_mcp_tools` 调用面随迁）
- shadow.toml.example（MCP 段注释）
- specs/shadow-186-m5-mcp-concurrent-startup.spec.md（本合约）
- 受影响合约的原地修订：012（接线语义）、161（装配序）、183（报告时机）、005（schema
  时机措辞）、062（迟到工具集通道先例措辞）——修订须在「已定决策」段留痕

### 禁止做

- 禁止给并发上限加配置键（`[mcp] max_concurrent_connect` 等）——定夺为固定常量。
- 禁止把注册/prompt 重建/timeline 提示放进后台任务（决策归属事件循环臂）。
- 禁止在 MCP 未就绪时阻塞用户输入或等待门槛（无 grace、无 pending 态机）。
- 禁止修改 077 冲突守卫语义（`register_extension` 的跳过逻辑）与 164 层级仲裁。
- 禁止改动 run/rpc/serve 的「首请求前工具表完整」语义。
- 禁止引入 dormant/required 分级与工具目录缓存（排除范围，理由见下）。

## 排除范围

- dormant/required 分级与 1s grace：shadow 配置面无 required 概念，限流已解 CPU 峰值，
  迟到注册已解可用性；若将来出 daemon/长驻形态再立项。
- 工具目录进程级缓存（codex `tool_catalog_cache` LRU 32/30min）：shadow 一会话一进程，
  冷进程缓存恒空，无收益。
- npx 本身慢的根治（registry 网络往返）：文档建议已覆盖，不劫持 npx 行为。
- 键盘探测/终端初始化优化：实测有界（≤100ms），非瓶颈。
- 会话内 MCP 热重载（`/mcp reload` 类）：另一独立特性。

## 完成条件

### 规则: concurrent-handshake — 并发握手限流 4 且注册序不漂移

场景: 多 server 并发握手且注册序保持声明序
  测试:
    过滤: test_wire_mcp_servers_concurrent_declaration_order
    层级: 集成
  假设 三个 mock stdio server 声明为 s1、s2、s3 且 s2 握手慢于 s1、s3
  当 并发接线完成
  那么 registry 中 s1、s2、s3 的工具注册序与声明序一致
  并且 报告列表的 server 顺序与声明序一致

场景: 并发上限为 4（第五个 server 等待许可）
  测试: test_mcp_connect_semaphore_caps_concurrency
  假设 五个 mock server 同时开始握手
  当 握手进行中
  那么 任意时刻同时在握手的 server 数不超过 4
  并且 全部五个最终完成握手

场景: 单 server 失败不阻塞其它 server（并发下逐个降级）
  测试: test_concurrent_wiring_degrades_failed_server_only
  假设 三个 mock server 其中 s2 启动即失败
  当 并发接线完成
  那么 s1 与 s3 的工具注册成功
  并且 s2 出现在 failed 列表且不产生报告

### 规则: interactive-first-frame — interactive 首帧不等 MCP

场景: 首帧先于 MCP 就绪渲染
  测试: test_interactive_first_frame_precedes_mcp_ready
  层级: 集成
  替身: mock stdio MCP server（握手延迟可编程）
  假设 一个握手需 500ms 的 mock server 已声明
  当 interactive 会话启动
  那么 首帧（提示符可交互）在 MCP 握手完成前渲染
  并且 首帧耗时与无 MCP 基线的差小于 200ms

场景: 就绪 server 迟到注册并提示
  测试: test_late_mcp_registration_notice_and_toolset_rebuild
  假设 MCP 握手在首帧后完成
  当 wiring 臂消费就绪报告
  那么 该 server 工具进入 registry 且下一请求工具表包含它们
  并且 timeline 出现 mcp `<name>` ready (N tools) 通知
  并且 系统提示词经 toolset_changed_rebuild 重建（schema 缓存被清）

场景: 首回合抢在 MCP 就绪前发出
  测试: test_first_turn_without_mcp_tools_still_completes
  假设 用户在 MCP 就绪前提交首回合
  当 该回合执行
  那么 回合正常完成且不因工具缺席报错
  并且 就绪后的下一回合工具表包含 MCP 工具

场景: 后台接线失败在 timeline 可见
  测试: test_background_mcp_failure_lands_on_timeline
  假设 声明的 server 握手即失败
  当 wiring 臂消费失败报告
  那么 timeline 出现 mcp `<name>` failed 通知
  并且 会话不中断、后续回合可继续提交

### 规则: entry-semantic-parity — run/rpc/serve 语义不变

场景: run 入口等待全部 MCP 就绪后再首请求
  测试: test_run_entry_awaits_all_mcp_before_first_request
  假设 两个 mock server 声明且握手需数百毫秒
  当 run 一次性执行
  那么 首请求的工具表已包含全部 MCP 工具

场景: rpc 与 serve 入口语义与 run 一致
  测试:
    包: shadow-cli
    过滤: test_rpc_serve_entries_await_mcp_semantics
    层级: 集成
  假设 rpc 与 serve 的装配路径声明了 mock server
  当 各自完成装配
  那么 两入口的 registry 工具表在首个请求处理前完整

### 规则: registry-internal-mutability — ToolRegistry 内建可变性

场景: 共享 Arc 下迟到注册可见
  测试: test_registry_late_registration_visible_through_shared_arc
  假设 ToolRegistry 已包装进 Arc 并被多方共享
  当 通过内部写锁注册新工具
  那么 所有共享方立即可 get 到该工具
  并且 schema 序保持注册序

场景: 既有 get 调用面迁移后行为等价
  测试: test_registry_get_migration_equivalence
  假设 registry 含内建与扩展工具
  当 调用迁移后的 get
  那么 返回 Option<Arc<dyn Tool>> 且查找语义与迁移前一致

### 规则: doc-npx-suggestion — npx 文档建议

场景: 样例模板含 @latest 建议
  测试: test_example_mcp_section_advises_against_latest
  假设 模板样例含 MCP server 声明段
  当 读取 shadow.toml.example 的 MCP 段
  那么 注释包含 @latest 后缀与 registry 查询成本提示
  并且 字节镜像守卫 test_shadow_toml_example_is_byte_mirror_of_sample 通过

场景: 分段与聚合接线形态同源
  测试: test_guard_wire_mcp_split_single_source
  假设 run.rs 同时存在 interactive 分段形态与 run/rpc/serve 聚合形态的 wire_mcp_into_registry 调用
  当 扫描两形态的调用链
  那么 两者消费同一握手与注册实现
  并且 聚合形态按声明序注册（与分段形态零漂移）

### 规则: catalog-cache — 磁盘目录缓存与 T0 完整表

场景: 目录命中时首请求工具表完整且无通知
  测试:
    过滤: test_catalog_hit_full_table_at_t0_and_silent_landing
    层级: 集成
  假设 一个 server 的目录缓存已存在且指纹匹配
  当 interactive 会话启动并立即检查 registry
  那么 该 server 的工具已在 registry 中（占位形态）
  并且 首请求的 wire 工具表包含它们（前缀从 T0 完整）
  并且 握手落地后 schema 字节零变化且 timeline 无 ready 通知

场景: 占位工具在握手前调用返回不可达
  测试: test_reserved_tool_reports_unreachable_before_landing
  假设 占位工具已注册但握手尚未完成
  当 调用该工具
  那么 返回 server 不可达执行错误（非 panic）
  并且 错误文本含 server 名与 handshake 字样

场景: 指纹失效降级为迟到注册
  测试:
    过滤: test_fingerprint_mismatch_degrades_to_late_landing
    层级: 集成
  假设 目录缓存存在但声明指纹已变化（配置被编辑）
  当 会话启动
  那么 目录不被读取（registry 无该 server 工具）
  并且 握手成功后经迟到注册路径进表（schema_memo 被清）
  并且 新目录随握手落盘

场景: 握手失败保留表位
  测试: test_handshake_failure_keeps_catalog_tools_in_table
  假设 目录命中且工具已 T0 注册，但该 server 握手失败
  当 会话继续
  那么 该 server 工具仍在 wire 工具表中（前缀不变）
  并且 timeline 出现该 server 的 failed 通知

场景: 握手成功刷新目录条目
  测试: test_handshake_success_persists_catalog
  假设 一个 server 握手成功并列出工具
  当 接线完成
  那么 目录条目按声明指纹落盘
  并且 下次启动同指纹可读取

### 规则: mcp-cli — 未启动预接线命令面

场景: add 握手成功后写配置与目录
  测试:
    过滤: test_mcp_add_handshakes_catalogs_then_writes
    层级: 集成
  假设 一个 mock stdio server 已就绪
  当 shadow mcp add <name> --command <argv> 执行
  那么 目录条目按指纹落盘且声明写入配置层
  并且 stdout 报告工具数量
  并且 下次会话启动 T0 即含该 server 工具

场景: add 握手失败则声明不落盘
  测试: test_mcp_add_failure_keeps_declaration_out
  假设 目标端口无监听
  当 shadow mcp add <name> --url <dead> 执行
  那么 退出码非 0 且配置层无该声明
  并且 报告传输类错误

场景: refresh 重握手并刷新条目
  测试: test_mcp_refresh_rehandshakes_and_updates
  假设 一个已声明的 server 目录条目已过期
  当 shadow mcp refresh <name> 执行
  那么 条目按新握手结果重写
  并且 失败时删除条目（下会话降级迟到注册）

场景: list 与 remove 维护目录
  测试: test_mcp_list_and_remove_faces
  假设 目录含若干条目
  当 shadow mcp list 执行
  那么 逐条报告 server 名与工具数
  当 shadow mcp remove <name> 执行
  那么 该条目删除且 list 不再显示

### 规则: regression-guards — 结构守卫

场景: 接线并发原语与上限守卫
  测试: test_guard_mcp_wiring_concurrency_limited
  假设 生产源码处于当前形态
  当 扫描 wiring.rs 的并发原语
  那么 存在 Semaphore 且常量值为 4
  并且 不存在逐 server 串行 await 的接线循环（分段聚合形态除外）

场景: 注册决策留在事件循环臂守卫
  测试: test_guard_mcp_registration_runs_in_event_loop_arm
  假设 interactive.rs 处于当前形态
  当 扫描后台任务与 wiring 臂
  那么 register_mcp_tools 与 toolset_changed_rebuild 的调用点位于事件循环 wiring 臂内
  并且 后台任务源码不含这两个调用
