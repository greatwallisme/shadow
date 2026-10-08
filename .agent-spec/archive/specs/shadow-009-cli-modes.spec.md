spec: task
name: "shadow-009-cli-modes"
inherits: project
tags: [m1, cli, headless, done]
depends: [shadow-002-core-loop, shadow-003-session-persistence, shadow-010-tui-framework]
estimate: 4d
satisfies: [REQ-SHADOW-002]
---
## 意图

实现 CLI 门面三模式：交互（TUI）/ 一次性（`shadow run`）/ 程序化（`shadow rpc`），共享同一 agent 核心。
headless 既是产品功能，也是核心的测试逃生口与 SDK 铺垫。

## 已定决策

- 三模式：`shadow`（TUI）/ `shadow run "<prompt>" [--json]` / `shadow rpc`
- stdout 保留数据，交互/进度输出走 `stderr`
- `--json` 输出可被 `serde_json` 解析且不含日志污染
- `--resume <session_id>` 恢复既有会话
- 辅助命令：`shadow reload` / `shadow config` / `shadow doctor`
  （2026-10-03 修订注（193 原地修订，清理面）：新增 `shadow gc [--dry-run]`——Config/Doctor
  同型薄分发，对当前项目执行 sessions 与 blob 双清扫并输出文本报告；CLI 冻结面随
  shadow-contract 快照同步版本化）
- 非 TTY 自动降级 headless 或明确提示
- rpc 面 wire 单源随迁（2026-09-28 修订注，SD-1/SD-3/SD-5 定夺）：`shadow rpc` 的信封解析/批请求帧/方法词表/钉定错误文本改消费 shadow-protocol `rpc` 单源模块（本 crate 手抄信封退役）；取消中断标记改真 `Event` 构造器单源（含 `seq`/`ts`/`type` 判别的合法事件形状，手搓裸对象退役，既有测试断言随迁）；conformance 套件以适用面标注驱动真实 `shadow rpc` 二进制（免 provider 用例全集按行序串行，通知零响应 live 证实）
- rpc 面 wire 单源再收敛（2026-09-28 二轮复审修订注）：未知方法钉定文本与 `agent.debug` 出站帧改消费协议单源（`unknown_method_message` / `notification_envelope`，手抄副本退役）；即时臂改按词表 `RpcImmediateArm` 类别执行（方法名硬编码退役，语义不变）；`agent.compact` 臂改消费 core `AgentLoop::manual_compaction_round` 单源面（与 SDK harness 同配方）；真二进制套件驱动补 `transport` 轴适用面过滤（未来非 rpc 面用例不再误判）且收尾 `child.wait` 有界（满载纪律）；两真二进制测试沙箱收敛单 helper
- run 面配置误配与选择类失败纪律（2026-09-29 修订注，shadow-cli 审核 CLI-1/3/7 定夺）：`[features]` 误配（非布尔值/未知键，含 `features.checkpointing`）为分类启动失败——四入口（run/rpc/serve/interactive）在 `gated_context` 装配前预解析 `checkpointing_from_config`（139 类型严格同形：入口解析、工厂再武装），run `--json` 出 `{"ok":false,...}` 且退出码 2（panic 退出码 101 / 零字节 stdout 形态退役）。选择类失败（`--continue` 无可恢复会话、run 模式裸 `--resume`）统一走 `fail()`——`--json` 出 report，与「未知 id resume 失败」同形态。run 面错误串源头为裸文本：非 json 面 stderr 由 `fail()` 单点加 `shadow: ` 前缀、`--json` error 字段不带前缀（与 precheck 面 strip 后口径一致），双前缀形态退役
- 启动门禁单源与 precheck 源头裸化（2026-09-29 复审修订注，77ec1b2 F-1/F-2/F-8）：配置形启动门（`resolve_tool_limits` + `checkpointing_from_config`）收敛为单一 `run::resolve_startup_config_gates`，四入口一行消费——家族完备性（「四入口都要落漏一面即下轮 finding」）由结构执法不再靠评审警觉，下一门成员单点添加。`precheck_hooks` 错误串源头裸化（`config error: {e}` 不带 `shadow: ` 前缀），每一消费面各在其单点报告器加一层前缀（run `fail(json)` / rpc `fail(false)` / serve·interactive 调用点 `shadow: {e}` / mcp refresh `shadow mcp refresh: {e}`）——interactive 与 serve precheck 臂「先打印再上抛、调用点再打印」的双行双前缀形态退役，`shadow: shadow:` 全入口消灭（run 面 strip 工作区随源头裸化退役）
- 启动诊断顺序与晚失败退出码统一（2026-09-29 三审修订注，6f5c037 复审 F-3/F-4）：interactive 启动面 precheck 先行于 selection 分类（config 经装配参数传入 `build_agent`，损坏配置永远先报——与 run 面同序，184 F5「precheck 物理先行」纪律两面一致，此前面分类先于 precheck 使双故障时报出不同类别诊断）；run 面 resume 晚失败（选择阶段放行、装配后 `store.resume` 拒绝的超限/仅头文件形态）退出码 1→2 与选择类统一——全部 resume 失败 exit 2，interactive 面同码既有，059 决策注随迁
<!-- lint-ack: precedence-fallback-coverage — 本条为诊断顺序与退出码统一的设计记档：precheck 先行面由既有 precheck 场景（test_run_config_error_single_prefix / test_serve_broken_config_reports_once）与 run 面同序实现覆盖；晚失败形态需 512MB 级夹具不实用（059 决策注已记档不入场景），interactive 双故障先序无 headless 可 spawn 面 -->

## 边界

### 允许修改
- crates/shadow-cli/**

### 禁止做
- 不在 `--json` 模式向 stdout 输出非 JSON 内容
- 不把交互输出混入 stdout
- 不为单次 run 引入持久化状态以外的副作用

## 完成条件

### Rule: run-mode — 一次性模式

场景: run --json 输出结构化（critical）
  标签: critical
  测试:
    过滤: test_run_json_structured_output
    层级: 集成
  假设 一个 fixture 会话转录
  当 执行 `shadow run "读取 README" --json`
  那么 退出码为 0 且 stdout 可被 `serde_json` 解析

场景: 非 --json stdout 无污染
  测试:
    过滤: test_plain_stdout_clean
    层级: 集成
  假设 终端环境
  当 执行 `shadow run "hi"`（不带 --json）
  那么 stdout 不含 JSON 包装前缀且交互输出走 `stderr`

场景: 无效 flag 被拒绝
  测试:
    过滤: test_invalid_flag_rejected
    层级: 单元
  假设 传入未定义的 flag
  当 解析 CLI 参数
  那么 退出码非 0 且输出用法错误

场景: [features] 误配出分类 report（critical）
  标签: critical
  测试:
    过滤: test_run_json_features_misconfig_reports
    层级: 集成
  假设 全局层配置 `[features] checkpointing = 3`（非布尔误配）
  当 执行 `shadow run "hi" --json`
  那么 退出码为 2 且 stdout 输出 `{"ok":false,...}`（分类启动失败，无 panic 退出码 101）

场景: run 配置错误前缀单点
  测试:
    过滤: test_run_config_error_single_prefix
    层级: 集成
  假设 误配配置触发 run 前置失败（如 `[web.search]` 凭据环境变量未设）
  当 分别以带与不带 `--json` 执行 `shadow run`
  那么 非 json 面 stderr 恰好一层 `shadow: ` 前缀
  并且 json 面 error 字段不带 `shadow: ` 前缀

场景: serve 配置错误单点报告
  测试:
    过滤: test_serve_broken_config_reports_once
    层级: 集成
  假设 全局层配置 TOML 损坏
  当 执行 `shadow serve`
  那么 退出码为 2 且 stderr 携带 `shadow: config error` 分类诊断
  并且 诊断只打印一次且无双前缀（precheck 臂双行双前缀形态退役）

### Rule: rpc-mode — 程序化模式

场景: rpc 进程外通道
  测试:
    过滤: test_rpc_over_stdio
    层级: 集成
  假设 `shadow rpc` 子进程已启动
  当 以 JSON-RPC 2.0 over stdio 发送请求
  那么 收到一致的事件流响应

场景: 非法 RPC 载荷
  测试:
    过滤: test_invalid_rpc_payload
    层级: 单元
  假设 发送格式非法的 JSON-RPC 消息
  当 处理
  那么 返回错误响应且进程不崩溃

场景: conformance 套件驱动真实传输
  测试:
    过滤: test_conformance_suite_drives_real_shadow_rpc
    层级: 集成
  假设 conformance 用例携适用面与 provider 依赖标注
  当 同一套件按行序对真实 `shadow rpc` 二进制串行驱动免 provider 用例全集
  那么 全部通过且通知用例在有界窗内证零响应

场景: 客户端驱动真实 shadow rpc
  测试:
    过滤: test_rpc_client_drives_real_shadow_rpc
    层级: 集成
  假设 shadow-sdk 官方客户端 spawn 真实 `shadow rpc` 子进程
  当 依次发送 ping / inject / cancel / run / reset 请求
  那么 响应按请求 `id` 关联且 pre-cancelled run 返回真 `Event` 中断标记

### Rule: resume-mode — 恢复

场景: --resume 恢复
  测试:
    过滤: test_cli_resume_session
    层级: 集成
  假设 已持久化会话且已知 `session_id`
  当 执行 `shadow --resume <session_id>`
  那么 恢复历史事件并续接会话

### Rule: memory-session-faces — 记忆装配的会话面（2026-09-24 自 160/180 迁入）
场景: 周期字面量结构守卫（critical）
  标签: critical
  测试:
    过滤: test_no_hardcoded_cadence_constants_structural
    层级: 守卫
  假设 shadow-core 与 shadow-cli 生产段源码
  当 扫描抽取周期/回合帽/超时/dream 门参数（min_hours/min_sessions/
  scan_throttle）的数值来源
  那么 全部经 [memory] 键解析单点取得，无生产字面量（用户硬性要求钉死）

场景: 样例模板镜像守卫
  测试:
    过滤: test_example_template_documents_memory_section
    层级: 守卫
  假设 shadow.toml.example 全文
  当 扫描 [memory] 段
  那么 十一键样例与注释在场且与解析器键位一一对应（2026-09-23 修订：
  原六键 + auto_extract_noninteractive / auto_dream_on_turn_end /
  dream_min_hours / dream_min_sessions / dream_scan_throttle_secs）

场景: 未受信项目记忆 store 零开启（评审修订 2026-09-01）
  测试:
    过滤: test_untrusted_project_memory_store_not_opened
    层级: 集成
  假设 项目预置 `.shadow/memory/MEMORY.md` 与主题文件但 `projectTrust` 为 false
  当 解析会话记忆 store（`open_memory_store` 单点）
  那么 返回 None（零读、零注入、零写入），记忆层为空——仓库预置索引
  不进系统提示词；`[memory]` 开关保持 enabled 证明门是信任门非总开关

场景: 受信项目记忆 store 落项目内（评审修订 2026-09-01）
  测试:
    过滤: test_trusted_project_memory_store_opens_in_project
    层级: 集成
  假设 项目受信
  当 解析会话记忆 store 并种入一条记忆
  那么 store 目录为 `<项目根>/.shadow/memory` 且索引行渲染进记忆层
  （信任门不吞受信项目的记忆面）

场景: 无配置装配信任门关闭（评审修订 2026-09-01）
  测试:
    过滤: test_memory_gate_missing_config_is_closed
    层级: 单元
  假设 `config: None` 装配形态
  当 解析会话记忆 store
  那么 返回 None（无配置视同未受信，绝不默认信任）

场景: /dream 触发四阶段收敛并回显（critical）
  标签: critical
  测试:
    过滤: test_dream_command_runs_consolidation_and_reports
    层级: 集成
  假设 记忆目录含超帽索引与重复条目夹具
  当 执行 dream 命令
  那么 DreamPass 四阶段执行、报告回显时间线、索引被压缩重写

场景: 退出自动收敛按开关生效
  测试:
    过滤: test_auto_dream_on_exit_runs_passive_consolidation
    层级: 集成
  当 auto_dream_on_exit=true 时会话退出
  那么 DreamPass 经同一入口执行且不阻塞退出路径；false 时零执行

场景: 持锁二次执行返回忙
  测试:
    过滤: test_dream_busy_under_lock
    层级: 单元
  当 在锁已被占用的情况下执行 dream 命令
  那么 返回忙提示且存储状态不受损、锁释放后可正常执行

场景: /remember 写入并在下会话可见
  测试:
    过滤: test_remember_command_writes_and_next_session_injects
    层级: 集成
  当 执行带正文的 remember 命令后重新装配新会话
  那么 新增主题文件、索引多一行、新会话系统提示词含该索引行

场景: remember 缺参数返回用法错误
  测试:
    过滤: test_remember_without_text_fails_usage
    层级: 单元
  当 执行无正文的 remember 命令
  那么 返回用法类错误且存储零写入

场景: 纯 CJK 正文各占独立主题不互相覆盖
  测试:
    过滤: test_remember_cjk_text_gets_distinct_topics
    层级: 集成
  当 连续执行两条无安全字符集词的 /remember（纯中文正文）
  那么 两条各落 manual-N 主题文件与两行索引、前一条正文不被后一条覆盖

场景: dream 路由词边界
  测试:
    过滤: test_dream_route_requires_word_boundary
    层级: 单元
  当 提交 /dream、尾随空白的 /dream、/dreamxyz、/dreamscape reset
  那么 前两者路由 Dream、后两者落入通用斜杠命令臂不被劫持

场景: 注入旁路结构守卫
  测试:
    过滤: test_memory_only_via_compose_layer_structural
    层级: 守卫
  假设 shadow-cli 与 shadow-core 生产段源码文本
  当 扫描记忆内容进入系统提示词的通道
  那么 仅存在 compose 记忆层参数一条通道

场景: run 面 recall 落盘序与对话序一致（critical）
  标签: critical
  测试:
    过滤: test_run_recall_event_persisted_in_conversation_order
    层级: 集成
  当 一次性 run 触发召回并持久化
  那么 会话文件行序为 prompt → turn events → recall（resume 的
  reconstruct_messages 重建序与真实对话序逐字节一致）；--json 报告的
  events 数组含 recall 事件（三传输面一致）。测试必须驱动生产消费臂
  （真实 recaller + 真实 prefetch 结算 + 真实 inject + 真实会话 store
  append 后读文件断言）——手推事件序自证形态退役（2026-09-03 二次修订）

场景: rpc 面 park 时序
  测试:
    过滤: test_rpc_park_only_after_inject_validation
    层级: 单元
  当 agent.inject 校验失败（空消息等）
  那么 预取未 park（零残留）、后续 run 不消费错配选择

场景: rpc 面 parked 消费同权与清槽
  测试:
    过滤: test_rpc_run_paths_consume_parked_or_clear_on_reset
    层级: 单元
  当 可取消 run（单请求流，SDK 主路径）成功完成且 parked 槽有已结算选择
  那么 与普通 run 面同权消费（take → collect → inject → 事件 push——
  吞错零 push，三传输一致）
  并且 agent.cancel 后 agent.reset 必须清空 parked 槽（reset 前选择不得
  被 reset 后 run 消费，陈旧注入错配零残留）

场景: /dream 触发 LLM 反思四阶段（critical）
  标签: critical
  测试:
    过滤: test_dream_command_runs_reflection_and_reports
    层级: 集成
  假设 记忆目录含冗余与矛盾条目且 provider 脚本化返回反思回合
  当 执行 /dream
  那么 分叉代理跑四阶段、settle 重建索引压回上限、DreamStarted/DreamFinished
  事件落流、摘要回显时间线

场景: 退出臂 LLM dream 超时与零孤儿
  测试:
    过滤: test_exit_dream_respects_timeout_no_orphan
    层级: 集成
  当 auto_dream_on_exit=true 且 dream 超过 dream_timeout_secs
  那么 退出路径不等待超出上限、放弃不留孤儿任务；false 时零执行

场景: 截断 WARNING 时间线可见
  测试:
    过滤: test_index_truncation_notice_on_timeline
    层级: 单元
  当 装配期发生索引读时截断
  那么 时间线落一条截断 notice（帽别 + 丢弃量）

场景: dream 两键样例镜像守卫
  测试:
    过滤: test_example_template_documents_dream_keys_structural
    层级: 守卫
  假设 shadow.toml.example 全文
  当 扫描 [memory] 段
  那么 dream_max_turns / dream_timeout_secs 样例与注释在场且与解析器键位
  一一对应

场景: 超时零孤儿锁（critical）
  标签: critical
  测试:
    过滤: test_dream_timeout_releases_lock_no_orphan
    层级: 单元
  假设 反思回合持续超过 dream_timeout_secs（2006-09-03 二次修订：
  测试必须以受控时钟或可阻塞 provider 真实越过 deadline——瞬时完成的
  pass 恒真断言形态退役）
  当 反思循环超支自行收口（协作截止触发，非外部 drop future）
  那么 锁文件即刻释放（RAII guard Drop，不残留至 stale 窗口）、settle
  已执行（存储合法态）、返回 DreamSkip::TimedOut 成因、后续 /dream
  立即可用

场景: 超时成因分型回报
  测试:
    过滤: test_dream_outcome_reports_distinct_causes
    层级: 单元
  当 锁被占、prompt 注入被拒、stale 锁竞争失败、超支自行收口四种成因
  分别发生（二次修订：测试必须驱动真实路径产生各成因——同义反复断言
  形态退役；注入被拒系防御臂——反思注入 prompt 恒非空故生产路径不可达，
  其类型化回报经消费面文案穷尽与编译期枚举穷尽钉死；锁竞争经真实并发
  持锁面驱动竞争家族判定）
  那么 四种成因以可区分的类型化形态回报，文案不再统一折叠为
  busy/锁占用误导（DreamOutcome::default() 当失败用法的形态退役）
<!-- lint-ack: external-io-error-strength — 锁文件即被测行为面：Locked/竞争成因经真实临时 store 的锁文件与 fixture 边界驱动（fixture filesystem 系本地真实文件），无外部网络/真实服务依赖 -->

场景: interactive ok 类型化直传
  测试:
    过滤: test_interactive_dream_ok_from_typed_outcome
    层级: 单元
  当 /dream 完成并构造 DreamFinished 事件
  那么 ok 从类型化 DreamOutcome 直传、文案仅作展示（starts_with 前缀
  反推退役）

场景: TUI /dream shutdown 臂置停标记回渲染循环（critical）
  标签: critical
  测试:
    过滤: test_dream_shutdown_arm_sets_stop_and_redraws_structural
    层级: 守卫
  当 扫描 interactive 生产区 /dream 路由段
  那么 shutdown 臂置 stop 标记后即回渲染 select（段内无裸
  `(&mut dream_fut).await`、无立即 break 弃跑构造报告形态）、draw 臂在场
  持续绘制、DreamFinished 只由 future 自身的报告驱动上屏（复审 finding
  3/8：屏面冻结与硬编码 ok:false 形态退役）

场景: interactive 手动臂 dream 两事件落盘
  测试:
    过滤: test_interactive_dream_events_persisted_to_store
    层级: 集成
  当 interactive /dream 手动臂完成一次收敛
  那么 DreamStarted{trigger:"manual"} 与 DreamFinished{ok:直传, summary}
  在 model.apply 之外同批 append 进会话 store（审计导出可达），文件内
  两事件按 started → finished 序、seq 随批重编号连续
<!-- lint-ack: implicit-dep — trigger 词汇 manual / exit 由本合约已定决策「可见性事件」EventKind::DreamStarted.trigger 词汇表单源定义，场景内重复 Given 即漂移 -->

场景: run / interactive 退出臂事件落盘 trigger=exit
  测试:
    过滤: test_run_exit_dream_persists_events_trigger_exit
    层级: 单元
  当 run（headless）或 interactive 退出面以 auto_dream_on_exit 跑退出梦
  （会话 store 在场）
  那么 DreamStarted{trigger:"exit"} 与 DreamFinished{ok,summary} 落进会话
  文件（stderr 文案照旧）；超支自行收口时 DreamFinished.ok 携带内层
  settle 真值、summary 描述收口结果
<!-- lint-ack: implicit-dep — trigger 词汇 manual / exit 由已定决策「可见性事件」词汇表单源定义（同上场景 ack） -->

场景: 无会话 store 面零落盘
  测试:
    过滤: test_run_exit_dream_without_store_skips_persist
    层级: 单元
  当 rpc（065 豁免）或无会话 run 以退出梦收尾
  那么 stderr 文案照旧、会话文件零新增（零落盘、零事件推送）、锁照常
  释放
