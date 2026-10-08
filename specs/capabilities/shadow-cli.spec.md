spec: capability
name: "shadow-cli"
tags: [capability]
---

## 意图

CLI 模式与工程骨架的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-001-workspace -->
### Rule: workspace-build — 工程骨架

场景: workspace 构建通过（critical）
  标签: critical
  测试:
    过滤: test_workspace_cargo_build
    层级: 集成
  假设 仓库含 workspace Cargo.toml 与各 crate 目录
  当 执行 cargo build --workspace
  那么 退出码为 0

场景: 单二进制产出
  测试:
    过滤: test_single_binary_output
    层级: 集成
  假设 workspace 构建完成
  当 检查 release 目录下的构建产物
  那么 存在名为 shadow 的可执行文件

场景: 稳态内存基线
  测试:
    过滤: test_idle_rss_under_50mb
    层级: 集成
  假设 一个稳态会话（空闲与工作稳态同判）
  当 按 /proc 或 ps 口径测量 RSS
  那么 稳态 RSS 不高于 50MB

场景: 三平台构建
  测试:
    过滤: test_three_platform_build
    层级: 集成
  假设 linux / macOS / windows 三平台 CI 流水线
  当 对同一源码执行 cargo build --release
  那么 三平台均构建通过

场景: 无效 Cargo.toml 被拒绝
  测试:
    过滤: test_invalid_workspace_manifest_rejected
    层级: 单元
  假设 一个含非法 TOML 的 workspace Cargo.toml
  当 执行 cargo metadata
  那么 退出码非 0 且输出解析错误

<!-- 来源: shadow-001-workspace -->
### Rule: dependency-hygiene — 依赖纪律

场景: 依赖 smoke 测试
  测试:
    过滤: test_deps_smoke_tokio_serde
    层级: 单元
  假设 shadow-protocol 定义的事件 struct 与 tokio 运行时
  当 在 tokio 任务中 serde_json 序列化后再反序列化
  那么 字段与原始值逐项一致

场景: core 层无 UI 依赖
  测试:
    过滤: test_core_crate_no_tui_dep
    层级: 单元
  假设 shadow-core 的 Cargo.toml
  当 检索 ratatui / crossterm 依赖
  那么 依赖清单不存在 ratatui / crossterm

场景: 排除依赖缺席
  测试:
    过滤: test_no_banned_deps
    层级: 单元
  假设 workspace 全部 Cargo.toml 依赖清单
  当 检索 sqlite / responses api / ollama 关键词
  那么 匹配结果为空且不存在对应依赖

<!-- 来源: shadow-009-cli-modes -->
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

<!-- 来源: shadow-009-cli-modes -->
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

<!-- 来源: shadow-009-cli-modes -->
### Rule: resume-mode — 恢复

场景: --resume 恢复
  测试:
    过滤: test_cli_resume_session
    层级: 集成
  假设 已持久化会话且已知 `session_id`
  当 执行 `shadow --resume <session_id>`
  那么 恢复历史事件并续接会话

<!-- 来源: shadow-009-cli-modes -->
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

<!-- 来源: shadow-042-m1r4-permission-security -->
### Rule: permissions-mode-security-key — 自动放行开关安全键化

场景: mode=allow 被不可信项目配置时拒绝（critical）
  标签: critical
  测试:
    过滤: test_untrusted_project_cannot_set_mode_allow
    层级: 集成
  假设 项目处于不可信状态且其 shadow.toml 含 `permissions.mode` 值为 `"allow"`
  当 加载项目配置
  那么 该键被安全键剥离拒绝，`permission_mode()` 返回默认 `ask`

场景: 可信全局层可设置 mode=allow
  测试:
    过滤: test_global_layer_can_set_mode_allow
    层级: 集成
  假设 全局配置层含 `[permissions] mode = "allow"`
  当 加载全局配置
  那么 `permission_mode()` 返回 `allow` 且映射为 `ApprovalPolicy::Never`

<!-- 来源: shadow-042-m1r4-permission-security -->
### Rule: safe-pattern-shell-control-bypass — 安全模式防 shell 控制符逃逸

场景: 安全前缀后接控制符被拦截（critical）
  标签: critical
  测试:
    过滤: test_safe_prefix_followed_by_control_operator_blocked
    层级: 单元
  假设 未显式配置任何规则
  当 依次发起 `echo hi; rm -rf /`、`git status; rm -rf .`、`git status\nrm -rf /`、`ls -la | sudo dd of=/dev/sda`、`cat /etc/passwd && sudo shutdown now`
  那么 五个命令的决策均为 `ask` 或 `deny`，绝不等于 `allow`

场景: 纯安全命令仍放行
  测试:
    过滤: test_pure_safe_commands_still_allowed
    层级: 单元
  当 发起 `ls -la`、`echo hi`、`git status`、`cat file.txt`
  那么 决策均为 `allow`

<!-- 来源: shadow-042-m1r4-permission-security -->
### Rule: find-safety — find 只读参数白名单

场景: find -delete 被拦截（critical）
  标签: critical
  测试:
    过滤: test_find_delete_not_allowed
    层级: 单元
  当 发起 `find . -delete`、`find / -name '*.log' -exec rm {} \;`
  那么 决策均为 `ask` 或 `deny`

场景: find 只读用法仍放行
  测试:
    过滤: test_find_readonly_usage_allowed
    层级: 单元
  当 发起 `find . -name '*.rs' -type f -print`
  那么 决策为 `allow`

<!-- 来源: shadow-042-m1r4-permission-security -->
### Rule: git-readonly-no-write — git 只读白名单禁止写参数

场景: git diff --output 被拦截（critical）
  标签: critical
  测试:
    过滤: test_git_diff_output_not_allowed
    层级: 单元
  当 发起 `git diff --output=~/.shadow/todo.json`、`git log -p --output=src/lib.rs`
  那么 决策均为 `ask` 或 `deny`

<!-- 来源: shadow-042-m1r4-permission-security -->
### Rule: rules-layer-wired — 显式规则层接线

场景: deny 规则被加载并生效（critical）
  标签: critical
  测试:
    过滤: test_rules_file_deny_enforced
    层级: 集成
  假设 存在含 `deny = ["rm"]` 的 shadow.rules 文件
  当 经 `permission_model` 装配后发起 `rm -rf /`
  那么 决策为 `deny`

场景: 显式 allow 覆盖启发式
  测试:
    过滤: test_rules_file_allow_overrides_heuristic
    层级: 集成
  假设 存在含 `allow = ["npm install lodash"]` 的 shadow.rules 文件
  当 经 `permission_model` 装配后发起 `npm install lodash`
  那么 决策为 `allow`
    （2026-10-05 批2修订：本场景限**受信**项目层——第三方复审 execpolicy N2
    定夺=未受信项目层 shadow.rules 只允许收紧规则（deny/network 生效），
    allow 类规则剥离并进 violation 账，与 EP-1 base_url 剥离同形状；
    敌意仓库自授 allow 的面封死，配 trust 语义判别测试）

场景: IPv6 端点命中网络 deny（critical）
  标签: critical
  测试:
    过滤: test_network_rule_matches_ipv6_endpoint
    层级: 单元
  假设 网络 deny 规则含 IPv6 host "::1"
  当 evaluate("curl 'http://[::1]:8080/health'")
  那么 决策为 Deny（IPv6 端点被抽取、规则被咨询）

场景: 省端口 URL 命中端口限定网络 deny（critical）
  标签: critical
  测试:
    过滤: test_network_rule_matches_default_port_url
    层级: 单元
  假设 网络 deny 规则含 host "evil.example.com" 且限定端口 443
  当 evaluate("curl https://evil.example.com/x")
  那么 决策为 Deny（scheme 隐含端口参与匹配）

[2026-10-05 批2修订]（第三方复审 execpolicy N1）`network_endpoint` 端点抽取
只认 URL/主机形状候选：含 `://` 的 token、`@` 后段、或最后一个非选项 token；
带点的选项值（`curl -o out.html http://evil.com` → `out.html`）不得抢占端点——
显式网络 deny/allow 被选项值绕过的面根除，配报告三条复现命令的判别测试。

<!-- 来源: shadow-042-m1r4-permission-security -->
### Rule: approval-path-functional — 审批路径可用

场景: Ask 决策可经 approve 升级（critical）
  标签: critical
  测试:
    过滤: test_ask_decision_upgradable_via_approve
    层级: 集成
  假设 会话内存在一条 Ask 决策
  当 调用 approve 升级该命令
  那么 后续同命令评估为 `allow` 且 allowlist 记录该命令

<!-- 来源: shadow-042-m1r4-permission-security -->
### Rule: trust-gating-active — 信任门控接线

场景: 不可信项目指令被剥离（critical）
  标签: critical
  测试:
    过滤: test_untrusted_project_instructions_stripped
    层级: 集成
  假设 项目含 `[project] instructions` 且处于不可信状态
  当 加载配置并查询 project_instructions
  那么 返回空列表且项目指令不进入对话

场景: 可信项目指令可见
  测试:
    过滤: test_trusted_project_instructions_visible
    层级: 集成
  假设 项目含 `[project] instructions` 且 `with_project_trust(true)` 已调用
  当 加载配置并查询 project_instructions
  那么 返回项目指令内容

<!-- 来源: shadow-048-m1r4-cli-modes -->
### Rule: mode-config-consistent — 各模式配置装配一致

场景: doctor 展示项目层配置（critical）
  标签: critical
  测试:
    过滤: test_doctor_reads_project_layer
    层级: 集成
  假设 项目 shadow.toml 设 `permissions.mode="never"`
  当 运行 `shadow doctor`
  那么 输出反映 `mode="never"`（与 run 一致）

<!-- 来源: shadow-048-m1r4-cli-modes -->
### Rule: rpc-cancel-interrupts — rpc cancel 可打断

场景: cancel 打断 in-flight run（critical）
  标签: critical
  测试:
    过滤: test_rpc_cancel_during_parked_turn
    层级: 集成
  假设 客户端写入 `agent.run` 后立即写 `agent.cancel`
  当 运行 rpc
  那么 run 被打断并返回 `{"ok":false,"interrupted":true}`，且 run 立即返回（不等到超时或完成）

<!-- 来源: shadow-048-m1r4-cli-modes -->
### Rule: global-flags-not-dropped — 全局标志不静默丢弃

场景: rpc --resume 报错而非忽略
  测试:
    过滤: test_rpc_resume_flag_not_silently_dropped
    层级: 集成
  当 运行 `shadow rpc --resume s1`
  那么 返回明确错误（不支持 resume）而非静默忽略

场景: serve --no-approve 生效或报错
  测试:
    过滤: test_serve_no_approve_not_silently_dropped
    层级: 集成
  当 运行 `shadow serve --no-approve`
  那么 该模式接线到权限策略或返回明确错误

<!-- 来源: shadow-048-m1r4-cli-modes -->
### Rule: doctor-credential-truth — doctor 凭据诊断准确

场景: env 凭据被 doctor 识别（critical）
  标签: critical
  测试:
    过滤: test_doctor_detects_env_credential
    层级: 集成
  假设 仅设置 `DEEPSEEK_API_KEY` 环境变量
  当 运行 `shadow doctor`
  那么 报告凭据存在（不报 missing）

场景: auth_file 凭据被 doctor 识别
  测试:
    过滤: test_doctor_detects_auth_file_credential
    层级: 集成
  当 存在含合法 api_key 的 auth_file 且无 env
  那么 doctor 报告凭据存在

<!-- 来源: shadow-048-m1r4-cli-modes -->
### Rule: api-key-env-strict — api_key_env 配置错误显式化

场景: 未设置的 api_key_env 报错（critical）
  标签: critical
  测试:
    过滤: test_unset_api_key_env_errors_not_fallback
    层级: 集成
  假设 配置 `api_key_env="MY_CUSTOM_KEY"` 且该变量未设置，但 `DEEPSEEK_API_KEY` 已设置
  当 解析凭据
  那么 返回配置错误而非静默使用 `DEEPSEEK_API_KEY`

<!-- 来源: shadow-048-m1r4-cli-modes -->
### Rule: failed-turn-no-dangling-prompt — 失败不悬挂 prompt

场景: 失败轮次不残留未应答 prompt（critical）
  标签: critical
  测试:
    过滤: test_failed_turn_no_dangling_prompt_on_resume
    层级: 集成
  假设 一次 run 因 provider 401 失败
  当 检查会话文件并以该会话 resume
  那么 会话中该 prompt 有对应终止事件（或 prompt 未持久化），resume 不出现悬挂 `[user "p"]`

<!-- 来源: shadow-059-m1r5-cli-modes -->
### Rule: interactive-cancel-resets — 取消后可继续交互

场景: Ctrl-C 后下一 prompt 正常执行（critical）
  标签: critical
  测试:
    过滤: test_interactive_ctrl_c_then_next_prompt_works
    层级: 集成
  假设 交互模式一轮在跑
  当 触发 Ctrl-C 取消该轮，然后提交新 prompt
  那么 新 prompt 正常执行（非静默 no-op）

<!-- 来源: shadow-059-m1r5-cli-modes -->
### Rule: interactive-resume-wired — 交互 resume 接线完整

场景: resume 会话 agent 有记忆且新轮持久化（critical）
  标签: critical
  测试:
    过滤: test_interactive_resume_seeds_agent_and_persists
    层级: 集成
  假设 以 `--resume <id>` 启动交互模式且历史含事件
  当 提交新 prompt
  那么 provider 请求包含历史消息（agent 有记忆）且新轮被追加到会话存储

<!-- 来源: shadow-059-m1r5-cli-modes -->
### Rule: interactive-error-visible — 交互轮错误可见

场景: provider 失败显示错误（critical）
  标签: critical
  测试:
    过滤: test_interactive_turn_error_visible
    层级: 集成
  假设 provider 返回 401 或超时
  当 交互模式执行一轮
  那么 错误事件被渲染/写到 stderr（用户可见，非静默无输出）

<!-- 来源: shadow-059-m1r5-cli-modes -->
### Rule: json-all-failures-structured — --json 全失败路径结构化

场景: 全部前置失败路径均输出 ok:false JSON（critical）
  标签: critical
  测试:
    过滤: test_run_json_all_pre_turn_failures_emit_report
    层级: 集成
  假设 用临时目录下的真实配置分别触发 provider 构建失败、rules 加载失败、sandbox init 失败、
  空输入（本命名测试恰 spawn 此四类，2026-09-29 复审修订注归真：此前一行写五类含 resume
  失败，但该测试体从未 spawn 任何 resume 类——7 类改 5 类仍多算 1 类属同一超claim 病，
  6f5c037 复审 F-2；resume 失败的 report 不变量由下方 resume 失败/--continue 无会话/
  裸 --resume 三专场景与 192 的 resume 词法组各自的选择器钉定）
  当 每种场景下执行 `shadow run --json`
  那么 每种均 stdout 输出 `{"ok":false,...}` 且退出码非零（无零字节空 stdout）

场景: resume 失败输出 ok:false JSON
  测试:
    过滤: test_run_json_resume_failure_emits_report
    层级: 集成
  假设 `shadow run --json --resume bogus` （resume 失败）
  当 执行
  那么 stdout 输出 `{"ok":false,...}` 且退出码非零（非零字节空 stdout）

场景: --continue 无会话输出 ok:false JSON
  测试:
    过滤: test_run_json_continue_empty_store_reports
    层级: 集成
  假设 空 store（无可恢复会话）
  当 执行 `shadow run "hi" --json --continue`
  那么 stdout 输出 `{"ok":false,...}` 且退出码为 2（零字节 stdout 形态退役）

场景: run 裸 --resume 输出 ok:false JSON
  测试:
    过滤: test_run_json_bare_resume_reports
    层级: 集成
  假设 run 模式以无值 `--resume` 启动
  当 执行 `shadow run "hi" --json --resume`
  那么 stdout 输出 `{"ok":false,...}` 且退出码为 2

场景: 成功路径 stdout 仅 JSON
  测试:
    过滤: test_run_json_success_stdout_only_json
    层级: 集成
  当 `shadow run --json` 成功
  那么 stdout 为单一合法 JSON（无日志混入）

<!-- 来源: shadow-059-m1r5-cli-modes -->
### Rule: no-approve-effective — --no-approve 交互生效

场景: --no-approve 下 bash 拒绝（critical）
  标签: critical
  测试:
    过滤: test_interactive_no_approve_denies_bash
    层级: 集成
  假设 交互模式带 `--no-approve` 启动
  当 触发本会 Ask 的 bash 命令
  那么 被拦截为 Deny（PermissionRequired/denied 事件），非放行

<!-- 来源: shadow-059-m1r5-cli-modes -->
### Rule: rpc-20-semantics — RPC 2.0 通知与批

场景: 通知不回响应（critical）
  标签: critical
  测试:
    过滤: test_rpc_notification_no_response
    层级: 集成
  当 客户端发送 `{"jsonrpc":"2.0","method":"ping"}`（无 id）
  那么 服务器不写任何响应行（不返回 id:null 的响应）

场景: 批请求按元素处理
  测试:
    过滤: test_rpc_batch_processed_per_element
    层级: 集成
  当 客户端发送 `[{"jsonrpc":"2.0","id":1,"method":"ping"}]`
  那么 返回元素级响应数组（非 -32700 解析错误）

<!-- 来源: shadow-064-m1r7-resume-dangling-toolcall -->
### Rule: reconstruction-wellformedness-invariant — 重建输出满足 tool 配对不变量（类级）

本规则把「resume 重建的消息序列对任意事件尾都满足 tool 配对不变量」作为**一个类**约束：任何携带非空
`tool_calls` 的 assistant 消息，其后紧邻的 `tool` 消息段必须覆盖其全部 call_id。该不变量在重建路径内建断言，
任何未来事件形状违反即被捕获，而非等待下一轮评审发现新实例。

场景: 全部失败形状的重建输出满足配对不变量（critical，表驱动）
  标签: critical
  测试:
    过滤: test_reconstruct_output_always_wellformed
    层级: 单元
  当 对失败形状表逐条 reconstruct_messages：
    [TurnStarted, ToolCall(c1), Error(interrupted)]（悬挂于流末）
    [ToolCall(a), ToolCall(b), ToolResult(a), Error(interrupted)]（批量中途悬挂）
    [ToolCall(c1), TextDelta("doing"), Error(interrupted)]（有正文悬挂）
    [ToolCall(a), ToolResult(a), ToolCall(b), ToolResult(b)]（全解析）
    []（空事件集）
  那么 每条输出满足不变量：任何 `tool_calls` 非空的 assistant 消息，其后紧邻 `tool` 消息段覆盖其全部 call_id

场景: 重建路径内建 well-formedness 断言（结构守卫）
  测试:
    过滤: test_reconstruct_wellformedness_guard_active
    层级: 单元
  当 检查 reconstruct_messages 的生产代码路径
  那么 存在一个断言/显式校验（debug_assert 或等价）在产生消息时验证配对不变量——任何未来事件形状违反即被捕获，
  而非仅依赖测试用例覆盖

<!-- 来源: shadow-064-m1r7-resume-dangling-toolcall -->
### Rule: dangling-tool-call-reconstruction-clean — 悬挂 ToolCall 重建净化

场景: 纯悬挂 ToolCall（无正文）不进入重建消息（critical）
  标签: critical
  测试:
    过滤: test_reconstruct_drops_dangling_tool_call
    层级: 单元
  当 reconstruct_messages([TurnStarted, ToolCall(call_id="c1", tool_name="bash"), Error(kind="interrupted")])
  那么 返回消息中不存在任何 `tool_calls` 非空的 assistant 消息（悬挂调用被丢弃）

场景: 有正文的悬挂段保留正文、清空调用（critical）
  标签: critical
  测试:
    过滤: test_reconstruct_keeps_text_of_interrupted_segment
    层级: 单元
  当 reconstruct_messages([ToolCall(call_id="c1"), TextDelta("doing work"), Error(kind="interrupted")])
  那么 恰有一条 assistant 消息，其正文含 "doing work" 且 `tool_calls` 为空

场景: 部分解析批量只保留已解析调用
  测试:
    过滤: test_reconstruct_partial_batch_keeps_resolved_only
    层级: 单元
  当 reconstruct_messages([ToolCall(call_id="a"), ToolCall(call_id="b"), ToolResult(call_id="a"), Error(kind="interrupted")])
  那么 存在 assistant_tool_calls[a] + tool(a)；不存在任何携带 b 的 assistant 消息

<!-- 来源: shadow-064-m1r7-resume-dangling-toolcall -->
### Rule: normal-resume-unchanged — 正常 resume 逐字节回归

场景: 全解析会话重建结果与现状一致（回归）
  测试:
    过滤: test_reconstruct_normal_resume_unchanged
    层级: 单元
  当 reconstruct_messages([ToolCall(call_id="a"), ToolResult(call_id="a"), UserPrompt("继续"), TextDelta("好")])
  那么 重建为 assistant_tool_calls[a] + tool(a) + user("继续") + assistant("好")，顺序与字段与修复前一致

<!-- 来源: shadow-064-m1r7-resume-dangling-toolcall -->
### Rule: interrupted-session-resumes-and-continues — 悬挂会话可续轮

场景: 中断会话经 resume 后首个续轮请求无悬挂 tool_calls（集成）
  标签: critical
  测试:
    过滤: test_interrupted_session_resume_continuation_wellformed
    层级: 集成
  假设 一个 JSONL 会话含 [UserPrompt, TurnStarted, ToolCall(c1, "bash"), Error(interrupted)]（persist_terminal_events 产物）
  当 seed_from_store 重建消息并注入新提示后运行一个续轮（mock provider 捕获请求）
  那么 捕获的续轮请求消息中不存在 `tool_calls` 无匹配 tool 消息的 assistant 消息（无 provider 400 输入）

场景: 悬挂事件写入磁盘会话文件后 resume 净化（file-output 覆盖）
  测试:
    过滤: test_dangling_toolcall_persisted_to_file_then_resume_cleans
    层级: 集成
  假设 一个真实会话文件（.shadow/sessions 下），并向该文件写入 [TurnStarted, ToolCall(c1, "bash"), Error(interrupted)]
  当 从磁盘读取该文件并经 seed_from_store 重建消息
  那么 重建结果与「内存事件经 reconstruct_messages」一致（悬挂 c1 不进入任何 assistant 消息），
  且磁盘文件内容不被改写（净化只在消息层）

<!-- 来源: shadow-065-m1r7-interactive-persist -->
### Rule: prompt-persistence-symmetry — 有会话存储的 CLI 模式对提示持久化对称（类级）

本规则把「任何持有 SessionStore 的 CLI 注入模式，必须在 turn 前持久化用户提示、失败时持久化终态事件」作为
**一个类**约束。全量注入点枚举：run（持久化，基线）、interactive（本合约修复）、rpc（无会话存储，显式豁免）。
新增/扩展注入模式必须满足对称性，否则守卫失败。

场景: 持有会话存储的注入模式均产生 UserPrompt 事件（critical，表驱动）
  标签: critical
  测试:
    过滤: test_prompt_persistence_symmetric_across_modes
    层级: 集成
  当 逐一驱动 run 与 interactive 的持久化路径（各产生一轮）
  那么 两个模式都会话中均含 `UserPrompt` 事件（run 基线 + interactive 修复后对称）；
  rpc 模式无会话存储、显式豁免并在守卫注释说明（不伪造会话）

场景: 结构性守卫：每个生产注入点有对称持久化（结构守卫）
  测试:
    过滤: test_inject_sites_have_symmetric_persist
    层级: 单元
  当 扫描 CLI 生产源码（run.rs / interactive.rs / rpc.rs 的非测试段）的 `agent.inject` 调用点
  那么 每个生产注入点要么同路径持有 `user_prompt_event` 持久化，要么所在模式显式声明无会话存储
  （对称性守卫；新增注入模式未配持久化即失败）

<!-- 来源: shadow-065-m1r7-interactive-persist -->
### Rule: interactive-prompt-persisted — 交互用户提示持久化

场景: 交互 turn 后会话 JSONL 含用户提示（critical）
  标签: critical
  测试:
    过滤: test_interactive_turn_persists_user_prompt
    层级: 集成
  假设 交互持久化入口 + 一个新建会话 + ScriptedProvider
  当 注入提示 "帮我重构" 并持久化提示后记录该 turn
  那么 会话 resume 的事件中含一条 `UserPrompt`，其 text 为 "帮我重构"，且 turn_id 与该 turn 一致

场景: 交互会话 resume 重建 user-first 会话
  测试:
    过滤: test_interactive_resume_reconstructs_user_first
    层级: 集成
  假设 经交互路径产生连续两轮 [UserPrompt, TextDelta…] 的会话
  当 resume 并 reconstruct_messages
  那么 重建消息首条 role 为 "user"（不以 assistant 开头，续轮请求不被 provider 拒绝）

<!-- 来源: shadow-065-m1r7-interactive-persist -->
### Rule: interactive-failed-turn-persisted — 交互失败 turn 终态持久化

场景: 失败 turn 的终态事件持久化到会话（critical）
  标签: critical
  测试:
    过滤: test_interactive_failed_turn_persists_terminal_events
    层级: 集成
  假设 交互持久化入口 + failing provider + 新建会话
  当 注入提示后运行失败 turn 并持久化 last_events 终态事件
  那么 会话 resume 的事件含该失败的 `Error` 事件（prompt 有匹配 terminal event，resume 不重放悬空提示）

场景: 持久化入口与 run.rs 事件构造语义一致
  测试:
    过滤: test_interactive_persist_helper_shared_with_run
    层级: 单元
  假设 交互持久化入口与 run.rs 的持久化路径各有一个待比较的 turn
  当 分别构造用户提示事件并持久化
  那么 两者产生的 `UserPrompt` 事件 kind/text 语义一致（同一事件构造，非两套实现）

<!-- 来源: shadow-065-m1r7-interactive-persist -->
### Rule: single-user-prompt-per-turn — 每 turn 恰一条提示不重复

场景: 成功 turn 与提示各写一次、不重复
  测试:
    过滤: test_interactive_prompt_written_exactly_once
    层级: 集成
  假设 交互持久化入口 + 新建会话 + 两轮 ScriptedProvider
  当 连跑两轮（每轮先持久化提示再记录 turn）
  那么 会话 resume 的事件中 `UserPrompt` 恰两条，且与两轮提示一一对应

<!-- 来源: shadow-070-m1r7-cli-efficiency -->
### Rule: single-read-resume — resume 对同一会话至多一次读+解析（类级）

本规则把「resume 启动对同一会话文件至多一次读 + 一次解析 + 一次重建」作为**一个类**约束：seed 返回已加载
事件、渲染复用同一结果；任何 resume 路径新增第二次 `store.resume` 即违反，结构守卫与行为测试双绑定。

场景: seed 返回的事件与 store.resume 逐项一致（critical）
  标签: critical
  测试:
    过滤: test_seed_returns_events_matching_store_resume
    层级: 单元
  假设 一个含若干事件的会话
  当 seed_from_store 返回该会话
  那么 返回事件集与 `store.resume(id).events` 逐项一致（seq/kind/turn_id 相同）

场景: 渲染侧使用 seed 事件且不再二次 resume（结构约束）
  测试:
    过滤: test_resume_restores_without_second_resume_call
    层级: 集成
  当 解析 interactive.rs 生产源码（非测试段）
  那么 不包含对 `SessionStore::resume` 的调用（restore_events 已移除），
  渲染事件来自 seed 返回值

场景: 一次 resume 启动只读文件一次（行为证明）
  测试:
    过滤: test_resume_startup_reads_file_once
    层级: 集成
  假设 一个含 N 条事件的会话与可计数的读路径（文件读调用计数探针）
  当 完整 resume 启动（seed + 渲染构建）
  那么 读文件次数为 1（非 2），解析次数为 1

<!-- 来源: shadow-070-m1r7-cli-efficiency -->
### Rule: resume-render-equivalent — 渲染输出不回归

场景: resume 渲染的历史与 store 一致
  测试:
    过滤: test_resume_renders_restored_history
    层级: 集成
  假设 一个含多事件会话（含 UserPrompt/TextDelta/ToolCall/ToolResult）
  当 经 resume 路径构建 Model
  那么 Model 消费的事件序列与 store.resume 事件序列一致（渲染历史完整，不丢不重）

<!-- 来源: shadow-070-m1r7-cli-efficiency -->
### Rule: resume-error-path-preserved — resume 失败路径保持

场景: 未知/损坏会话的 seed 仍返回错误且不落空渲染
  测试:
    过滤: test_resume_seed_error_surfaces
    层级: 单元
  假设 一个不存在或损坏的会话 id
  当 seed_from_store 加载该会话
  那么 返回错误（非空成功、不吞错），调用方按既有失败路径给出诊断退出；不产生空渲染误以为成功

<!-- 来源: shadow-073-m1r8-compact-fork-continuation -->
### Rule: compact-switches-active-session — 压缩后活动会话指针切换到 child（类级）

「创建子会话的命令必须切换活动指针」按类约束：任何产生新会话 id 的路径（当前仅 /compact fork，
未来含 fork 类命令）修复后必须让后续持久化落到新会话；守卫按类扫描，不按命令名枚举。

场景: /compact 后下一条 prompt 写入 child 会话（critical）
  标签: critical
  测试:
    过滤: test_compact_switches_session_and_next_prompt_writes_child
    层级: 集成
  假设 交互路径含 store 与父会话（父会话已有若干事件）
  当 先执行 /compact（fork 成功、Compaction 事件写入 child），再提交一条新 prompt
  那么 UserPrompt 事件落在 child 会话文件（parent 不再增长），且 child 的 resume
  返回 父前缀 + Compaction + UserPrompt，seq 全链无碰撞

场景: 压缩后的后续 turn 事件批量写入 child
  测试:
    过滤: test_post_compact_turns_append_to_child
    层级: 集成
  假设 /compact 已完成切换（活动指针为 child）
  当 运行一个完整 turn（成功路径 append_batch）与一个失败 turn（persist_failed_turn）
  那么 两类事件的 seq 均从 child 的 fork_point + own_events + 1 续号，parent 文件字节不变

场景: 连续两次 /compact 形成 fork 链
  测试:
    过滤: test_repeated_compact_forks_from_child
    层级: 集成
  假设 第一次 /compact 后活动指针为 child1
  当 第二次 /compact 执行
  那么 第二次 fork 以 child1 为父（不是最初 parent），fork 链 resume 端到端
  （祖先后缀无过度包含），无孤儿文件残留（每个中间 child 都被自己的后续写活跃或为链节点）

场景: fork 失败时指针不切换且错误可见（错误路径）
  测试:
    过滤: test_compact_fork_failure_keeps_parent_session
    层级: 单元
  假设 store.fork 将失败（如父会话文件损坏）
  当 执行 /compact
  那么 错误报给用户、活动指针保持 parent、后续 prompt 仍写 parent、无半切换状态

场景: Compaction 事件持久化失败时指针不切换（错误路径）
  测试:
    过滤: test_compact_event_persist_failure_no_half_switch
    层级: 单元
  假设 fork 成功但 append_batch(child, compaction_events) 将失败
  当 执行 /compact
  那么 返回错误、活动指针保持 parent（child 文件已存在但不再被引用）、后续持久化仍写 parent

场景: 无会话存储时行为不变（负例）
  测试:
    过滤: test_compact_without_store_compacts_in_memory
    层级: 单元
  假设 store 为 None（或 session_id 为 None）
  当 执行 /compact
  那么 仅内存压缩生效（消息被替换、Compaction 事件返回给渲染层），无文件操作、无指针语义

场景: rpc agent.compact 豁免不回归（负例，066 豁免决策的覆盖）
  测试:
    过滤: test_rpc_compact_stores_no_session
    层级: 单元
  假设 rpc 模式（无会话存储）的 agent.compact 处理
  当 触发压缩
  那么 不做 fork、不写任何会话文件（rpc 豁免语义保持，本合约的指针切换不适用于 rpc）

<!-- 来源: shadow-073-m1r8-compact-fork-continuation -->
### Rule: no-orphaned-session-fork — 会话 fork 孤儿化不变量守卫（072 常驻类）

本规则进 `invariant_guards.rs` 常驻：按**类**检测「创建子会话但调用方未消费返回的 id」，
与命令名解耦（未来任何 fork 类命令自动被覆盖）。

场景: 守卫抓回本断层（守卫有效，阳性证明）
  标签: critical
  测试:
    过滤: test_guard_detects_dropped_fork_session_id
    层级: 单元
  假设 守卫对生产源码（非测试段）扫描 fork 调用点与其返回值消费
  当 对修复前的形态（fork 返回值被丢弃、session_id 无重赋值）运行守卫
  那么 该调用点被标记违反（证明守卫能抓本类断层，非空转）

场景: 修复后守卫通过（阴性证明）
  测试:
    过滤: test_guard_fork_session_id_consumed_after_fix
    层级: 单元
  当 对修复后的 interactive.rs 生产源码运行同一守卫
  那么 无违反报告

场景: 切换语义被结构性约束（指针切换不可绕过）
  测试:
    过滤: test_compact_command_signature_requires_session_slot
    层级: 单元
  当 检查 run_compact_command（或等价入口）的签名与非测试调用点
  那么 签名含可变会话指针（&mut Option<String> 或等价回写通道），且每个非测试调用点
  在 fork 成功路径上回写 —— 源码级结构断言（沿 072 non_test.contains 手法）

<!-- 来源: shadow-101-m3-subagent-production-wiring -->
### Rule: subagent-cli-wiring — task 工具生产可调用注册的 subagent

场景: 生产 `task` 工具调用注册定义成功（critical）
  标签: critical
  测试:
    过滤: test_production_task_tool_invokes_subagent
    层级: 集成
  假设 一个经 CLI build_agent 装配的 AgentLoop（context.subagent 已附件）
  当 模型调用 `task` 工具（prompt 触发注册的 general-purpose 定义）
  那么 task 工具返回子代理结果而非 SubagentUnavailable
  并且 子代理 subagent_start/subagent_stop 事件流入父会话事件流

场景: 默认 spec 装配（critical）
  标签: critical
  测试:
    过滤: test_default_subagent_spec_wired
    层级: 单元
  当 审查 CLI 接线点
  那么 context.subagent 为 Some 且其内 SubagentRuntime 注册了 general-purpose
    默认 spec（permission_mode、max_turns 等有生产合理默认）

场景: 三模式共享接线单点
  测试:
    过滤: test_build_agent_shares_subagent_wiring
    层级: 单元
  当 审查 interactive/run/rpc 的 build_agent
  那么 三模式经同一共享构建函数附件 context.subagent（不存在第三处零散附件）

场景: 026 运行时零回归
  测试:
    过滤: test_task_spawns_by_name
    层级: 单元
  当 026 既有 spawn 场景执行
  那么 子代理按名生成与结果封顶原样通过

<!-- 来源: shadow-101-m3-subagent-production-wiring -->
### Rule: bare-prompt-pass-through — TaskRunner 非对象 JSON 原样透传

场景: 裸文本 prompt 原样透传（critical）
  标签: critical
  测试:
    过滤: test_task_runner_bare_prompt_passthrough
    层级: 单元
  假设 prompt 为 `"hello world"`、`"42"`、`"[\"a\"]"` 之一（合法 JSON 字面量但
    非对象）
  当 TaskRunner.run 处理
  那么 子代理收到的 prompt 为原字符串（含引号/括号，不被剥离）
  并且 不按结构化 task 请求处理

场景: 结构化 task 请求仍解析（critical）
  标签: critical
  测试:
    过滤: test_task_runner_structured_obj_resolves
    层级: 单元
  假设 prompt 为 JSON 对象 `{"agent":"x","prompt":"do"}` 
  当 TaskRunner.run 处理
  那么 按 agent/prompt 结构化解析（既有语义保留）
  并且 agent 缺失回退默认 spec、prompt 缺失回退原始字符串

场景: 运行时零回归
  测试:
    过滤: test_task_runner_caps_and_events
    层级: 单元
  当 026 既有 runner 场景执行
  那么 结果封顶与事件缓冲原样通过

<!-- 来源: shadow-125-m4-ssh-config-endpoint-resolution -->
### Rule: typed-config-errors — 配置错误分类可区分
场景: 无 [ssh] 段 → Unconfigured
  测试:
    过滤: test_ssh_config_unconfigured_class
    层级: 单元
  假设 配置不含 [ssh] 段
  当 经 `ssh_endpoint_from_config` 解析 ssh 端点
  那么 返回 `Unconfigured` 分类错误（`test_ssh_config_unconfigured_class` 断言）
  并且 错误文本含 "shadow.toml" 配置指引

场景: 缺 user → Incomplete 点名缺失键
  测试:
    过滤: test_ssh_config_incomplete_missing_user
    层级: 单元
  假设 配置含 [ssh] 且仅 host 字段
  当 解析 ssh 端点
  那么 返回 Incomplete 分类错误
  并且 错误文本点名缺失键 "user"

场景: 缺 host → Incomplete 点名缺失键
  测试:
    过滤: test_ssh_config_incomplete_missing_host
    层级: 单元
  假设 配置含 [ssh] 且仅 user 字段
  当 解析 ssh 端点
  那么 返回 Incomplete 分类错误
  并且 错误文本点名缺失键 "host"

<!-- 来源: shadow-125-m4-ssh-config-endpoint-resolution -->
### Rule: strict-port — port 严格校验无回落
场景: 字符串 port 报 Invalid
  测试:
    过滤: test_ssh_config_invalid_port_string
    层级: 单元
  假设 配置 [ssh] port = "2222"（字符串）
  当 解析 ssh 端点
  那么 返回 Invalid 分类错误
  并且 错误文本点名键 "port" 与非法值

场景: 越界 port 报 Invalid
  测试:
    过滤: test_ssh_config_invalid_port_out_of_range
    层级: 单元
  假设 配置 [ssh] port = 0 或 65536
  当 解析 ssh 端点
  那么 返回 Invalid 分类错误（不回落 22）

场景: port 边界合法
  测试:
    过滤: test_ssh_config_port_bounds_valid
    层级: 单元
  假设 配置 [ssh] port = 1 与 port = 65535
  当 解析 ssh 端点
  那么 解析成功且端口分别为 1 与 65535

<!-- 来源: shadow-125-m4-ssh-config-endpoint-resolution -->
### Rule: key-path-base — key_path 路径基准与惯例同锚
场景: 相对 key_path 按配置目录解析
  测试:
    过滤: test_ssh_config_key_path_relative_to_config_dir
    层级: 单元
  假设 主配置文件位于 /etc/shadow/shadow.toml 且 key_path = "keys/id_rsa"
  当 解析 ssh 端点
  那么 key_path 为 /etc/shadow/keys/id_rsa（`parent.join` 惯例同锚，
      `test_ssh_config_key_path_relative_to_config_dir` 断言主配置文件目录锚定）

场景: ~ 展开 key_path
  测试:
    过滤: test_ssh_config_key_path_tilde_expansion
    层级: 单元
  假设 配置 key_path = "~/.ssh/id_rsa"
  当 解析 ssh 端点
  那么 key_path 展开为 home 目录下 .ssh/id_rsa（`test_ssh_config_key_path_tilde_expansion` 断言）

场景: agent 优先于 key_path
  测试:
    过滤: test_ssh_config_agent_flag_precedence
    层级: 单元
  假设 配置 agent = true 且同时存在 key_path
  当 解析 ssh 端点
  那么 key_path 为 None（走 SSH-agent 认证，`test_ssh_config_agent_flag_precedence` 断言）

场景: 无主配置文件时相对 key_path 报 Invalid
  测试:
    过滤: test_ssh_config_key_path_no_main_dir_invalid
    层级: 单元
  假设 项目目录无 shadow.toml（[ssh] 段来自全局层）且 key_path 为相对路径
  当 解析 ssh 端点
  那么 返回 Invalid 分类错误（`test_ssh_config_key_path_no_main_dir_invalid` 断言锚不为 CWD）

场景: 裸 ~ 展开为 home
  测试:
    过滤: test_ssh_config_key_path_bare_tilde
    层级: 单元
  假设 配置 key_path = "~"
  当 解析 ssh 端点
  那么 key_path 展开为 home 目录本身（`test_ssh_config_key_path_bare_tilde` 断言）

场景: ~user/ 前缀报 Invalid
  测试:
    过滤: test_ssh_config_key_path_user_prefix_invalid
    层级: 单元
  假设 配置 key_path = "~alice/keys"
  当 解析 ssh 端点
  那么 返回 Invalid 分类错误（点名不支持 `~user/` 形态，`test_ssh_config_key_path_user_prefix_invalid` 断言）

场景: host 类型错误报 Invalid
  测试:
    过滤: test_ssh_config_invalid_host_type
    层级: 单元
  假设 配置 [ssh] host = 123（整数）
  当 解析 ssh 端点
  那么 返回 Invalid 分类错误并点名键 "host"（`test_ssh_config_invalid_host_type` 断言类型与缺失可区分）

场景: key_path 类型错误报 Invalid
  测试:
    过滤: test_ssh_config_invalid_key_path_type
    层级: 单元
  假设 配置 [ssh] key_path = 123（整数）
  当 解析 ssh 端点
  那么 返回 Invalid 分类错误（`test_ssh_config_invalid_key_path_type` 断言不静默降级 agent 认证）

<!-- 来源: shadow-125-m4-ssh-config-endpoint-resolution -->
### Rule: zero-regression — 121 行为不变
场景: 无配置明确错误语义不变
  测试:
    过滤: test_ssh_tool_without_config_errors
    层级: 单元
  当 运行 121 的 `test_ssh_tool_without_config_errors` 场景
  那么 原样通过（工具仍报明确配置错误且不静默不可达）

<!-- lint-ack: bdd-rule-grouping — 场景按机制规则（分类/端口/路径/回归）分组 -->
<!-- lint-ack: verification-metadata-suggestion — 解析结果与错误分类由纯函数单元测试计算验证 -->

<!-- 来源: shadow-134-m4-config-init-sample -->
### Rule: init-writes-sample — 空目录生成可解析样例
<!-- lint-ack: verification-metadata-suggestion — 场景绑定真实集成测试（临时目录真实文件 I/O，无替身可标注） -->
场景: 空目录生成样例并输出路径
  测试:
    过滤: test_config_init_writes_sample_to_cwd
    层级: integration
  假设 cwd 无 shadow.toml
  当 执行 shadow config --init
  那么 cwd/shadow.toml 存在且 stdout 含该路径
  并且 退出码为 0

场景: 样例可被 ConfigLoader 解析（round-trip）
  测试:
    过滤: test_config_init_sample_round_trips_through_loader
    层级: 集成
  假设 以 --init 生成样例
  当 ConfigLoader 以空环境加载该目录
  那么 加载无错误且 effort_default 为 "medium"

<!-- 来源: shadow-134-m4-config-init-sample -->
### Rule: init-refuses-overwrite — 已存在即拒绝
场景: 已存在 shadow.toml 时拒绝且字节不变
  测试:
    过滤: test_config_init_refuses_to_overwrite_existing
    层级: 集成
  假设 cwd 已有内容为 "anchor" 的 shadow.toml
  当 执行 shadow config --init
  那么 退出码为 2 且 stderr 含 "already exists"
  并且 文件内容仍为 "anchor"

<!-- 来源: shadow-134-m4-config-init-sample -->
### Rule: frozen-surface-v2 — 冻结表面版本化同步
场景: 冻结快照与活表面在 v2 一致
  测试:
    过滤: test_cli_contract_stable
    层级: 集成
  假设 cli_surface() 与 live_surface() 均同步为 snapshot_version 2
  当 contract_regression 比对
  那么 compatible 为真且 drift 为空

<!-- 来源: shadow-139-m4-cli-config-review-fixes -->
### Rule: rules-files-wired — 配置键兑现
场景: 配置键指向的规则文件被加载
  测试:
    过滤: test_rules_files_config_key_wired
    层级: 单元
  假设 permissions.rules_files = ["custom.rules"] 且该文件含一条 deny 规则
  当 load_rules 以该配置解析
  那么 返回的 RuleFile 含该 deny 条目

场景: 缺省等价于 shadow.rules
  测试:
    过滤: test_rules_files_default_unchanged
    层级: 单元
  假设 配置不含 rules_files 且 cwd 有 shadow.rules
  当 load_rules 解析
  那么 加载该文件（现状行为不变）

<!-- 来源: shadow-139-m4-cli-config-review-fixes -->
### Rule: effort-strict — 类型严格与顺序
<!-- lint-ack: verification-metadata-suggestion — 场景绑定 build_provider 纯函数单测，无外部 I/O 替身可标注 -->
场景: fixture 路径同样校验
  测试:
    过滤: test_resolve_effort_rejects_non_string
    层级: 单元
  假设 effort.default 为 TOML 整数 3
  当 resolve_effort 解析
  那么 返回 Err 且信息含 "effort"

场景: fixture 路径同样校验
  测试:
    过滤: test_fixture_still_validates_effort
    层级: 单元
  假设 effort.default 非法且调用带 fixture 路径
  当 build_provider 构建
  那么 返回 Err（与无 fixture 行为一致）

<!-- 来源: shadow-139-m4-cli-config-review-fixes -->
### Rule: init-symlink-guard — 悬空链接拒绝
场景: 悬空符号链接被拒绝且目标不落盘
  测试:
    过滤: test_config_init_refuses_dangling_symlink
    层级: 集成
  假设 shadow.toml 是指向不存在目标的符号链接
  当 执行 shadow config --init
  那么 退出码 2 且链接目标未被创建

<!-- 来源: shadow-139-m4-cli-config-review-fixes -->
### Rule: accessor-removed — 死访问器删除
场景: 样例 round-trip 改用 get_str 断言默认档
  测试:
    过滤: test_config_init_sample_round_trips_through_loader
    层级: 集成
  假设 `Config::effort_default()` 访问器已删除
  当 round-trip 测试运行
  那么 以 get_str("effort.default") 断言 "medium" 原样通过

<!-- 来源: shadow-145-m4-terminal-hangup-lifecycle -->
### Rule: hangup-exits-idle-tui — 挂断即退

<!-- lint-ack: error-path — 本合约的挂断/收割场景本身即失败路径（终端死亡、组杀），matcher 未识别 -->
场景: PTY master 死亡后空闲 TUI 自行退出（critical）
  标签: critical
  测试:
    过滤: test_pty_hangup_exits_idle_tui
    层级: 集成
  假设 经 `script` 在伪终端中启动真实 `shadow` 二进制并完成启动
  当 仅对 `script` 发 SIGKILL（不触碰 `shadow` 进程本身）
  那么 `shadow` 进程在 15 秒内自行消失（内核 SIGHUP → shutdown watch → 空闲循环退出）

<!-- 来源: shadow-145-m4-terminal-hangup-lifecycle -->
### Rule: group-reap-harness — 进程组收割

场景: harness 收割覆盖孙进程（critical）
  标签: critical
  测试:
    过滤: test_pty_harness_kills_whole_group
    层级: 集成
  当 对 pty_e2e 源做结构检查
  那么 spawn 带 `.process_group(0)` 且 Drop 路径先 `killpg(SIGKILL)` 后 `child.wait()`

场景: 既有 PTY 交互端到端零回归
  测试:
    过滤: test_pty_e2e_session_scripted_keys
    层级: 集成
  假设 131 固有的脚本化按键端到端场景
  当 全量执行
  那么 原样通过（进程组改造不破坏渲染与交互断言）

<!-- 来源: shadow-146-m4-tui-exit-arms-and-input-source-lifecycle -->
### Rule: exit-arm-completeness — 全出口臂收敛单一 shutdown watch

<!-- lint-ack: error-path — 本规则的挂断复现场景本身即失败路径（终端死亡、强杀） -->

场景: 正常退出后无后续输入进程仍自行退出（critical）
  标签: critical
  测试:
    过滤: test_pty_quit_exits_without_stray_input
    层级: 集成
  假设 经 script 在伪终端启动真实 shadow 并确认其进入空闲态
  当 发送一次退出输入并从此不再发送任何字节
<!-- lint-ack: bdd-implementation-detail-step — 「此后零输入」正是正常退出臂漏翻转 watch 缺陷的触发形态，属被测机制本身 -->
  那么 shadow 进程在 10 秒内自行消失且系统无该二进制的残留进程

场景: 既有挂断行为零回归
  测试:
    过滤: test_pty_hangup_exits_idle_tui
    层级: 集成
  假设 145 固有的仅杀 script 复现路径
  当 全量执行
  那么 原样通过（出口改造不破坏挂断即退）

场景: 出口翻转单点形态守卫
  测试:
    过滤: test_exit_arm_flip_single_site_guard
    层级: 单元
  当 对 interactive 生产代码段做结构检查
  那么 正常退出翻转收敛于单一收尾点且各 Exit 返回点汇入它（不存在多点散落翻转的同形改写）

<!-- 来源: shadow-146-m4-tui-exit-arms-and-input-source-lifecycle -->
### Rule: input-source-single-source — 按键就绪以 crossterm 事件源为唯一真源

场景: 空闲时终端 resize 即时重绘（critical）
  标签: critical
  测试:
    过滤: test_pty_resize_redraws_idle_tui
    层级: 集成
  假设 经 script 启动 shadow 并进入空闲渲染态
  当 以 TIOCSWINSZ 改变窗口尺寸且不发送任何按键
  那么 2 秒内出现基于新尺寸的重绘输出字节

场景: 单次写入的批量按键全部送达
  测试:
    过滤: test_pty_burst_keys_all_delivered
    层级: 集成
  假设 shadow 处于空闲输入态
  当 向 pty 一次性写入包含多个按键的字节串
<!-- lint-ack: bdd-implementation-detail-step — 单次写入多事件正是 crossterm 内部队列搁置缺陷的触发形态，属被测机制本身 -->
  那么 全部字符按序出现在命令行（无事件被搁置或丢失）

场景: 生产段无裸 fd 就绪门控（结构守卫）
  测试:
    过滤: test_reader_no_raw_fd_readiness_gate
    层级: 单元
  当 对 interactive 生产代码段做结构检查
  那么 按键读取路径的就绪判定引用 crossterm::event::poll 且不存在 libc::poll 结果前置门 read() 的形态

场景: 挂断探测 fd 与 crossterm tty_fd 同规则
  测试:
    过滤: test_tty_fd_resolution_matches_crossterm_rule
    层级: 单元
  假设 stdin 分别为 tty 与非 tty 两种环境
  当 解析挂断探测目标 fd
  那么 取值规则与 crossterm tty_fd() 一致（isatty(0) 用 0，否则 /dev/tty）

<!-- 来源: shadow-146-m4-tui-exit-arms-and-input-source-lifecycle -->
### Rule: harness-probe-precision — harness 探测限定 spawn 子树且平台门控

场景: 存活探测不命中无关同名路径进程
  测试:
    过滤: test_pty_harness_probe_scoped_to_spawned_tree
    层级: 集成
  假设 系统中存在另一 cmdline 含二进制路径的非目标进程
  当 执行 harness 的存活探测
  那么 判定结果仅由 spawn 子树内进程决定（无关进程不影响 true/false）

场景: unix-only API 平台门控守卫
  测试:
    过滤: test_pty_e2e_platform_gated
    层级: 单元
  当 对 pty_e2e 源做结构检查
  那么 unix-only import 与使用整体处于 cfg(unix) 门控之下（Windows 编译面不受影响）

<!-- 来源: shadow-149-m4-tui-live-event-bus -->
### Rule: live-broadcast — core 边产边发

场景: run_turn 期间事件实时广播（critical）
  标签: critical
  测试:
    过滤: test_run_turn_broadcasts_events_while_running
    层级: 单元
  假设 AgentLoop 装配 ScriptedProvider 其流在发出 2 个 text delta 后挂起
  当 订阅 receiver 后驱动 run_turn 并等待挂起窗口
  那么 挂起窗口内 receiver 已收到 2 个 TextDelta 事件且 run_turn 未返回

场景: 无订阅者时 run_turn 正常完成
  测试:
    过滤: test_run_turn_without_subscriber_completes
    层级: 单元
  当 不订阅任何 receiver 直接驱动 run_turn 至完成
  那么 run_turn 返回完整事件列表且与广播通道存在前的基线形状一致

场景: 广播与 last_events 单源一致
  测试:
    过滤: test_broadcast_stream_equals_last_events
    层级: 单元
  当 驱动 run_turn 至完成并收集全部广播事件
  那么 广播收集的序列与 run_turn 返回列表逐事件相等（seq 顺序一致）

场景: 发射点单源结构守卫
  测试:
    过滤: test_single_emission_site_structural
    层级: 守卫
  假设 shadow-core 生产段源码
  当 扫描 agent 模块中事件压入 Vec 与广播 send 的位置
  那么 两者仅出现在同一 helper 内且生产段无第二处 events.push 形态

<!-- 来源: shadow-149-m4-tui-live-event-bus -->
### Rule: interactive-live-consume — 回合内实时渲染

场景: 回合中 delta 实时上屏（critical）
  标签: critical
  测试:
    过滤: test_turn_events_render_during_turn
    层级: 集成
  假设 交互循环装配了 mock turn 且 mock 事件按节奏到达
  当 回合仍在进行时读取渲染模型
  那么 model 已含进行中事件（TextDelta/ReasoningDelta/ToolCall 均已折叠进
  Model）且 activity.running 仍为 true

场景: 完成臂增量去重不重绘
  测试:
    过滤: test_completion_replay_skips_rendered
    层级: 集成
  当 回合结束后完成臂处理返回事件列表
  那么 已消费于回合内的事件不再次进入 model（游标去重）且终局事件不丢失

场景: 持久化单源不变
  测试:
    过滤: test_persistence_uses_returned_events_exactly
    层级: 集成
  当 回合完成并持久化
  那么 append_batch 收到的列表与 run_turn 返回列表相等（不因实时渲染改变
  持久化输入；155 修订注：调用方仍逐字传入，落盘内容自 store 内的
  consolidate 投影起算——断言为「落盘结果 == 返回列表的投影」；
  155 增量刷盘修订注（2026-08-30）：回合内 live 前缀可先经 append_batch
  增量落盘，完成臂只补 seq>游标 的尾部——两部分合起来仍与返回列表的
  投影等价，单源语义不变，见 spec 155 midturn-flush 规则；
  155 评审修复修订注（2026-08-30）：完成臂经 persist_turn_tail 单一尾部
  谓词落盘且返回推进后的游标——对全落盘列表再次落盘为无操作（幂等））

<!-- 来源: shadow-149-m4-tui-live-event-bus -->
### Rule: bus-liveness — 通道边界行为

场景: 订阅端 lag 后恢复
  测试:
    过滤: test_subscriber_lagged_skips_to_latest
    层级: 单元
  假设 广播容量 256 且订阅端落后超过容量
  当 生产端继续发送
  那么 recv 返回 Lagged 后订阅端从最新位置继续消费不崩溃

场景: 通道关闭即异常终止
  测试:
    过滤: test_channel_closed_ends_turn
    层级: 单元
  当 回合进行中关闭广播通道发送端
  那么 交互循环按既有失败路径呈现该终局而不是永久挂起

<!-- 来源: shadow-149-m4-tui-live-event-bus -->
### Rule: pty-live-streaming — 集成级真流式

场景: PTY 挂起窗口内屏幕已含流式文本（critical）
  标签: critical
  测试:
    过滤: test_pty_screen_shows_delta_during_suspended_turn
    层级: e2e
  假设 PTY harness 经本地 mock SSE 网关驱动（delta 帧已发出、收尾帧被网关
  扣住）
  当 挂起窗口内读取 PTY 屏幕内容
  那么 屏幕包含 delta 文本且回合未收尾（无终局标记）

场景: 无订阅完成回放完备
  测试:
    过滤: test_completion_replay_covers_unconsumed_tail
    层级: 集成
  假设 回合事件部分经实时臂消费、部分仅存在于返回列表
  当 完成臂回放
  那么 游标后的事件全部补齐渲染且游标前的事件不重复应用

<!-- 来源: shadow-152-m4-input-editing-cursor-ime -->
### Rule: edit-cursor — 编辑位置与移动

场景: 光标在串中移动（critical）
  标签: critical
  测试:
    过滤: test_cursor_moves_within_buffer
    层级: 单元
  假设 编辑缓冲为 "abc def" 且光标在串尾
  当 依序 Left 三次与 Home 与 Right 两次
  那么 光标字节偏移为 3（首词之后）且编辑缓冲内容不变

场景: 串中插入与删除
  测试:
    过滤: test_insert_and_delete_at_cursor
    层级: 单元
  假设 编辑缓冲 "ac" 且光标在偏移 1
  当 插入 'b' 后以 Backspace 删除
  那么 缓冲回到 "ac" 且光标仍为 1（Backspace 删的是新插入字符）

场景: 尾部 Backspace 等价旧行为
  测试:
    过滤: test_backspace_at_end_matches_legacy
    层级: 单元
  假设 编辑缓冲 "你好" 且光标在串尾
  当 Backspace
  那么 编辑缓冲余首字符且光标在其串尾（旧尾删语义保持）

场景: 字节偏移恒在字符边界
  测试:
    过滤: test_cursor_stays_on_char_boundary
    层级: 单元
  假设 编辑缓冲含 CJK 与 emoji 混合文本
  当 执行全部编辑操作全集（Left/Right/Home/End/Insert/Backspace/Delete）
  那么 任何断点读取光标偏移都在 char 边界（slice 不 panic）

<!-- 来源: shadow-152-m4-input-editing-cursor-ime -->
### Rule: caret-renders-at-edit-position — 渲染光标随编辑位

场景: 串中光标渲染位置
  测试:
    过滤: test_caret_renders_at_cursor_offset
    层级: 单元
  假设 编辑缓冲为四字中文且编辑光标位于后两字之前
  当 渲染提示区并读取光标单元格
  那么 光标列在后两字首字形左侧（按 wrap rows 投影，非串尾）

场景: 多行 wrap 下光标行位
  测试:
    过滤: test_caret_row_on_wrapped_multiline
    层级: 单元
  假设 编辑缓冲超过一行宽且光标在第二行中部
  当 渲染
  那么 光标位于第二行对应列（132 的行位公式对编辑位成立）

<!-- 来源: shadow-152-m4-input-editing-cursor-ime -->
### Rule: key-ownership — 键位归属

场景: 补全菜单开启时方向键归补全
  测试:
    过滤: test_arrow_keys_owned_by_completion_menu
    层级: 单元
  假设 补全菜单开启
  当 Up/Down 到达
  那么 移动的是菜单高亮项而非编辑光标/历史/滚动（142 优先级对 195 的新箭头语义保持）

场景: 菜单关闭时方向键移动光标
  测试:
    过滤: test_arrows_move_cursor_when_menu_closed
    层级: 单元
  假设 补全菜单关闭
  当 Left/Right 到达
  那么 编辑光标移动（Up/Down 自合约 195 起为光标行移动/历史翻页，不再滚动）

<!-- 来源: shadow-152-m4-input-editing-cursor-ime -->
### Rule: ime-instant-render — IME 整词同帧上屏

场景: 整词提交同帧全显（critical）
  标签: critical
  测试:
    过滤: test_ime_commit_renders_whole_word_same_frame
    层级: 单元
  假设 按键路径以真实延时调度补全（防抖任务存在）且待提交整词为四字中文词
  当 IME 以一次 Paste 提交该整词
  那么 提交后首个渲染帧包含全部四字形且不存在只含部分字形的帧

场景: 按键路径无同步文件扫描
  测试:
    过滤: test_key_path_free_of_sync_completion_scan
    层级: 守卫
  假设 interactive.rs 按键处理路径源码
  当 扫描 Char/Insert/Backspace 处理臂
  那么 不存在 completion::refresh 的同步调用（仅脏标记；守卫钉死禁止回移）

场景: 防抖窗口内连续击键只刷一次
  测试:
    过滤: test_debounce_coalesces_rapid_keys
    层级: 单元
  假设 防抖窗口 120ms
  当 60ms 内连续 5 次按键触发脏标记
  那么 窗口收尾时补全刷新仅执行一次

场景: PTY 中文提交端到端
  测试:
    过滤: test_pty_ime_commit_full_word_visible
    层级: e2e
  假设 PTY harness 注入 bracketed paste 中文整词
  当 读取下一稳定帧
  那么 屏幕提示行含整词全部字形且回车提交路径正常
