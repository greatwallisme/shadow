spec: capability
name: "shadow-cli"
tags: [capability]
satisfies: [REQ-SHADOW-002-CLI, REQ-SHADOW-003, REQ-SHADOW-005, REQ-SHADOW-030, REQ-SHADOW-040-CLI, REQ-SHADOW-041-CLI, REQ-SHADOW-043-CLI, REQ-SHADOW-047-CLI]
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
    过滤: test_idle_rss_under_60mb
    层级: 集成
  假设 一个稳态会话（空闲与工作稳态同判）
  当 按 /proc 或 ps 口径测量 RSS
  那么 稳态 RSS 不高于 60MB（2026-10-19 由 50MB 上调，旧值作废）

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

场景: TUI /dream 后台 spawn 不冻结输入（critical，2026-10-14 修订）
  标签: critical
  测试:
    过滤: test_dream_shutdown_arm_sets_stop_and_redraws_structural
    层级: 守卫
  当 扫描 interactive 生产区 /dream 路由段与 detached 完成臂
  那么 路由段经 spawn_manual_dream 后台化并立即回 idle 循环（段内无内联
  dream future，输入栏在 pass 运行期间保持可输入）、Esc//quit/hangup 三停
  止面各置协作 stop 标记、完成臂经共享 dream_report_from 映射落
  DreamFinished(report.ok) 且成对持久化 started+finished（复审 finding
  3/8 形态退役：内联 await 冻结与硬编码 ok:false 均不存在）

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

场景: collapse 配置入口装配一致
  测试:
    过滤: test_collapse_settings_ride_every_entry_assembly
    层级: 守卫
  假设 run/interactive/rpc/serve 四入口共用 tuned 装配单源
  当 扫描各入口装配路径
  那么 每面均经 collapse_settings_from_config 解析入束且退役 setter 零残留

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
  <!-- 2026-10-09 修订注（用户实测缺陷A清偿）：session 六旗标脱离 clap global——
  子命令放置经原生 clap usage error 拒绝（rpc 不声明 --resume），顶层放置仍到
  dispatch 拒绝面（"not supported in rpc mode"），两面同证非静默丢弃 -->

场景: serve --no-approve 生效或报错
  测试:
    过滤: test_serve_no_approve_not_silently_dropped
    层级: 集成
  当 运行 `shadow serve --no-approve`
  那么 该模式接线到权限策略或返回明确错误
  <!-- 2026-10-09 修订注（同上）：serve 不声明 --no-approve（权限模型固定
  no_approve=false），子命令放置原生拒绝、顶层放置 dispatch 拒绝面同证 -->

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

场景: 运行中的 turn 内完成的委托在本 turn 的下一个工具边界投递（2026-10-29 修订）
  （实测缺陷：委托完成的唤醒源只在**空闲** select 上挂了 arm，忙时 select 没有
    —— 于是 turn 运行期间结束的子代理没有任何消费者，结果要等一个 turn 边界，
    而实测那个 turn 持续了近一小时：三个子代理在 23:51 / 23:59 / 00:12 结束，
    全部落在 23:23 起的同一个 turn 内，父会话里 0 条 hook="delegation" 注入）
  测试:
    过滤: test_busy_select_arms_the_delegation_completion_wake
    层级: 单元
  测试:
    过滤: test_mid_turn_drain_moves_bodies_into_the_slot
    层级: 单元
  测试:
    过滤: test_mid_turn_delegation_completion_injected_at_tool_boundary
    层级: 端到端
  （验证边界：前两条是单元/结构级；第三条是**真机 pty 端到端**——真实
    `shadow` 二进制经 `assembly::build_agent` → `wire_runtime_capabilities_tuned`
    → `cli_runtime_tuned` 的生产装配启动，父 turn 反复跨越 `ls` 工具边界直到
    委托完成信封到达。判据不是「某个请求含信封」（两个投递面都含，那样在修复
    被禁用时仍绿），而是 `carries_mid_turn_body`：信封位于请求尾、且其前一条
    是 `tool` 结果——只有 mid-turn 注入产生该形状。已做变异验证：守卫改
    `if false` 后该测试变红且失败信息显示 next-turn 形状，还原后变绿。
    早先「端到端无法稳定构造」的记录已被此测试取代，不再是缺口）
  假设 一个 turn 正在运行，其间一个后台委托结束
  当 忙时 select 收到委托完成唤醒
  那么 该委托的提醒正文进入 mid-turn 槽，由 queued-prompt source 在本 turn 的
    下一个工具边界交给模型
  并且 链上限（REWAKE_CHAIN_CAP）在此同样生效：超限时完成项留在队列中
    （无损延后），等操作员下一次提交再排空
  假设 一个 turn 正在运行，其间一个后台委托结束
  当 忙时 select 收到委托完成唤醒
  那么 该委托的提醒正文进入 mid-turn 槽，由 queued-prompt source 在本 turn 的
    下一个工具边界交给模型
  并且 链上限（REWAKE_CHAIN_CAP）在此同样生效：超限时完成项留在队列中
    （无损延后），等操作员下一次提交再排空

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

场景: 广播与 last_events 单源一致（2026-10-21 内存修订：保留列表按块折叠）
  测试:
    过滤: test_broadcast_stream_equals_last_events
    层级: 单元
  当 驱动 run_turn 至完成并收集全部广播事件
  那么 广播逐片段送达（同一流式块的片段共享该块 seq）
  并且 按 seq 将同块片段折叠后与 run_turn 返回列表逐事件相等（seq 顺序一致）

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

<!-- 来源: shadow-158-m4-default-system-prompt-baseline -->
### Rule: baseline-composition — 组合单源与层序

场景: 无任何配置时基线在场（critical）
  标签: critical
  测试:
    过滤: test_compose_baseline_present_without_config
    层级: 单元
  当 以空配置层调用 compose_system_prompt
  那么 输出含身份段与工具纪律段且非空（agent 不再以空系统提示词运行）

场景: 组合层序钉死（critical）
  标签: critical
  测试:
    过滤: test_compose_layer_order_fixed
    层级: 单元
  当 四层样料齐备时组合
  那么 输出顺序为 基线 → 配置指令 → AGENTS.md 层 → 记忆层 → 工作目录尾注

场景: 字节稳定
  测试:
    过滤: test_compose_deterministic_bytes
    层级: 单元
  当 以同批次样料重复组合两次
  那么 两次输出逐字节相等

场景: 动态工具表注入
  测试:
    过滤: test_compose_embeds_registry_tool_names
    层级: 单元
  当 以内建注册表构建 layers 组合
  那么 全部内建工具名出现在 tools 段

场景: 工具清单为名字加一行用法对
  测试:
    过滤: test_compose_tools_listing_paired_with_usage
    层级: 单元
  当 以内建注册表组合并检查 tools 段行形状
  那么 每个工具呈现为 `- {name}: {用法首句}` 行且不存在裸名逗号清单形态
  （用法行来源 ToolDefinition.description 首句、超 120 字符截断加省略号）

场景: 环境尾注双行含冻结日期
  测试:
    过滤: test_compose_env_tail_cwd_and_date_lines
    层级: 单元
  当 组合系统提示词并检查尾注
  那么 尾注含 Current working directory 与 Today's date 两行、日期为
  YYYY-MM-DD 粒度（无时分秒）、同会话重复组合日期行逐字节不变

场景: 尾注日期随会话快照为本地日历日（2026-09-26 新增）
  测试:
    过滤: test_prompt_date_rides_session_snapshot
    层级: 单元
  当 以携带已知日期的 `SessionPromptContext` 快照组合、再以另一日期的快照
  重建组合
  那么 尾注日期行逐字节等于快照携带值（组合器只读快照不重取；快照日期=
  装配时本地日历日，`ContextManager` 的 UTC 时间戳面不动——两日期源分离）

场景: 环境块渲染于内容层与尾注之间
  测试:
    过滤: test_compose_environment_block_between_layers_and_tail
    层级: 单元
  当 以 Some(EnvironmentInfo) 层组合并检查输出结构
  那么 输出含 # Environment 段（cwd/git/platform/OS Version 四行）、
  段位于内容层之后尾注之前、None 时整块缺席、同事实重复组合逐字节相等

场景: 环境收集器事实正确
  测试:
    过滤: test_collect_reports_platform_and_git
    层级: 单元
  当 在 git 工作区内以仓库深层路径收集环境事实
  那么 platform 等于编译期 OS 常量、is_git_repository 为真（向上链找到
  .git）、os_version 有值（测试平台可探测）；worktree 指针文件形态
  同识别（test_worktree_pointer_file_counts_as_repo）；相对路径 cwd
  归一为绝对路径后探测（test_collect_relative_cwd_normalized，空路径段
  按进程 cwd 解析的错位禁绝）

场景: 会话内冻结重建复用快照
  测试:
    过滤: test_environment_frozen_across_prompt_rebuild
    层级: 集成
  当 会话装配完成后 AGENTS.md fingerprint 重建触发重组合
  那么 环境块字节与首装配逐字节相同（重建复用快照不重收集——盘上
  .git 变化不中途翻转块内字段）

场景: git root 探测单源
  测试:
    过滤: test_git_root_probe_single_source_structural
    层级: 守卫
  假设 shadow-skills 与 shadow-instructions 生产段源码
  当 扫描 .git 向上链探测形态
  那么 两 crate 无私有 walk-up 副本（探测统一经 shadow-protocol
  git_repository_root 引用，三副本收敛为一份）

场景: 快照纪律不变量
  测试:
    过滤: test_prefix_layers_snapshot_no_mid_session_reload
    层级: 集成
  假设 会话装配完成后磁盘上的 AGENTS.md/记忆索引/skills 清单被修改
  当 不重建前缀继续驱动后续回合
  那么 已装配会话的组合输出逐字节不变（盘上变化不回灌，下会话生效）

场景: 基线静态编译守卫
  测试:
    过滤: test_baseline_markdown_compiled_in_structural
    层级: 守卫
  假设 shadow-core 生产段源码与其 markdown 资产
  当 扫描基线加载方式
  那么 存在 include_str 形式的 markdown 引用且该文件含九节章节标题——
  顶层六节（# Shadow / ## Harness / ## Available tools / ## Working
  principles / ## Final answer / ## Instruction precedence）与工作原则
  下执行审慎小节（### Executing actions with care），静态断言清单同步
  （新增两节纳入回归保护，运行时拼串形态不存在）

场景: 基线能力句不枚举工具名（2026-09-26 新增）
  测试:
    过滤: test_baseline_capabilities_no_tool_enumeration
    层级: 单元
  当 解析基线 markdown 资产的 Capabilities 节
  那么 不含工具名手写枚举（read, ls, grep 形态清单不存在）、含指下方
  Available tools 清单的指引句、保留 web_fetch 恒可用与 web_search 条件
  在场句（与 {{TOOLS}} 单源零漂移）

场景: 全部提示资产卫生守卫（2026-09-26 新增）
  测试:
    过滤: test_assets_cjk_emoji_free_structural
    层级: 守卫
  假设 prompt/assets/ 下全部 markdown 资产（七份）
  当 逐份扫描 CJK 字符与 emoji 码点
  那么 全部为零（卫生守卫从 minimal 单份扩到全量，人眼面收编为常驻守卫）

场景: CJK 守卫对多行字面量有牙（2026-09-26 新增）
  测试:
    过滤: test_cjk_guard_detects_multiline_literal_violations
    层级: 守卫
  当 合成 `\` 续行多行字符串字面量、CJK 位于第 2 行起的样料过提取器
  那么 该 CJK 被标红（in_string 状态跨行延续，不逐行重置——续行逃逸形态禁绝）

场景: CJK 守卫扫 raw string 体且前缀限于标识符边界（2026-09-26 复审新增）
  测试:
    过滤: test_cjk_guard_scans_raw_string_bodies_and_prefix_boundary
    层级: 守卫
  当 合成 `r#"中文"#` 形态常量与标识符尾字符 `r` 紧邻普通字面量的样料过提取器
  那么 raw string 体内的 CJK 被标红（体即字面量文本，丢弃即盲区），
  `xor"…"` 形态不作 raw 前缀处理、其后普通字面量照常扫描

场景: PromptLayers 无 Default 派生（2026-09-26 新增）
  测试:
    过滤: test_prompt_layers_no_default_derive_structural
    层级: 守卫
  当 扫描 PromptLayers 定义形态
  那么 无 Default 派生（epoch 日期/空 cwd 的静默默认形态禁绝，构造全字段
  显式）

场景: 空层缺省不产生空段
  测试:
    过滤: test_compose_empty_layers_omit_sections
    层级: 单元
  当 任一层样料为空字符串时组合
  那么 对应段落整体缺席且无空标题空行残留

场景: 纯空白层连同标记缺席（2026-09-26 复审新增）
  测试:
    过滤: test_compose_whitespace_only_layer_omitted
    层级: 单元
  当 层样料仅含空白字符（空格/换行/制表）时组合
  那么 该层连同其标记对整体缺席（空缺判定读卫生变换后文本——
  标记包裹的空段形态禁绝）

场景: 层内容卫生变换保真（2026-09-26 修订）
  测试:
    过滤: test_compose_layer_text_hygiene_fidelity
    层级: 单元
  当 层样料含 CRLF 换行、超长行、ASCII 尖括号与不可见字符时组合
  那么 CRLF 与超长行逐字节保真、尖括号中和为全角、不可见字符剥离、
  组合层序不受影响（保真语义=结构保真+变换幂等，非逐字节透传）

场景: 层标记不可伪造与层尾归一（2026-09-26 新增）
  测试:
    过滤: test_compose_layer_markers_cannot_be_forged
    层级: 单元
  当 层样料携带伪造文本 `</project-context>`、`<system-reminder>` 与
  `# Environment` 段形态内容时组合
  那么 各层标记对恰出现一对（内容中的仿冒标记被中和为全角）、harness
  环境段结构不被伪造、闭合标记前无 producer 尾随换行残留空行

场景: 优先级声明在基线内
  测试:
    过滤: test_baseline_contains_instruction_precedence
    层级: 单元
  当 解析基线 markdown 内容
  那么 含 系统 > 用户 > 项目指令文件 > 记忆 的优先级声明句

<!-- 来源: shadow-158-m4-default-system-prompt-baseline -->
### Rule: search-tools-hints — 检测工具环境条目

场景: 检测命中按实际程序名提示（critical）
  标签: critical
  测试:
    过滤: test_compose_search_tools_lists_detected_names
    层级: 单元
  当 环境层 `EnvironmentInfo` 携带探测命中 fd 与 rg 的 `tool_hints` 组合系统提示词
  那么 环境块含 Search tools 条目行、含 fd 替代 find 与 rg 替代 grep（`ToolHint` 行）

场景: 族内别名 canonical 优先
  测试:
    过滤: test_search_tools_alias_canonical_first
    层级: 单元
  当 `detect_tool_hints` 探测 fd 与 fdfind 同在场
  那么 条目只出现 fd 且 fdfind 不进提示词文本

场景: 仅别名命中按别名提示
  测试:
    过滤: test_search_tools_alias_only_detected_name
    层级: 单元
  当 fd 缺席而 fdfind 命中、rg 缺席而 ripgrep 命中
  那么 条目提示 fdfind 替代 find 与 ripgrep 替代 grep

场景: 未检测族不提示
  测试:
    过滤: test_search_tools_undetected_family_omitted
    层级: 单元
  当 仅 fd 命中而 rg 族全缺席
  那么 条目只含 fd 替代 find 且全文无 rg 与 ripgrep 字样

场景: 零检测整行缺席
  测试:
    过滤: test_search_tools_entry_absent_when_none_detected
    层级: 单元
  当 两族全部未命中且环境层 `tool_hints` 为空时组合
  那么 环境块不含 Search tools 条目行且无空行残留

场景: 条目在环境块内
  测试:
    过滤: test_compose_search_tools_entry_inside_environment_block
    层级: 单元
  当 环境层携带检测命中时组合
  那么 Search tools 条目行位于 # Environment 块内 Current working directory
  尾注之前（无第二标题）

场景: 探测子进程平台单源与缺席语义
  测试:
    过滤: test_search_tools_system_probe_platform_binary
    层级: 单元
  假设 测试平台存在系统自带探测命令
  当 生产 `detect_tool_hints` 对平台必然存在的命令与确定不存在的命令名逐一探测
  那么 unix 以 which windows 以 where 承载、存在命令命中且不存在命令按未
  检测到处理（不造假值）

场景: 会话内冻结不重检测
  测试:
    过滤: test_search_tools_frozen_across_prompt_rebuild
    层级: 集成
  当 会话装配完成后 AGENTS.md fingerprint 重建触发重组合
  那么 Search tools 条目行字节与首装配逐字节相同（随环境层冻结快照不重探测）

场景: 基线反向指引修订双原则并存
  测试:
    过滤: test_baseline_shell_search_guidance_reconciled
    层级: 单元
  当 解析基线 markdown 资产
  那么 Available tools 节保留内置工具优先原则且含 shell 搜索遵循环境块
  Search tools 条目的指引、不再含「以 grep 工具替代 rg/find」的单向矛盾句

<!-- 来源: shadow-158-m4-default-system-prompt-baseline -->
### Rule: entry-wiring — 三入口同点装配

场景: run 入口携带基线（critical）
  标签: critical
  测试:
    过滤: test_run_entry_seeds_default_prompt
    层级: 集成
  当 以空配置驱动一次 run 会话装配
  那么 agent 系统提示词含基线身份段

场景: interactive 入口携带基线
  测试:
    过滤: test_interactive_entry_seeds_default_prompt
    层级: 集成
  当 interactive 装配路径以空配置建 loop
  那么 agent 系统提示词含基线身份段

场景: rpc 入口携带基线
  测试:
    过滤: test_rpc_entry_seeds_default_prompt
    层级: 集成
  当 rpc 装配路径以空配置建 loop
  那么 agent 系统提示词含基线身份段

场景: 配置指令叠加于基线之后
  测试:
    过滤: test_config_instructions_appended_after_baseline
    层级: 集成
  当 配置含 project instructions 时装配
  那么 该指令文本出现在基线之后而非替换基线

场景: 不可信项目的配置指令被剥离
  测试:
    过滤: test_untrusted_config_instructions_stripped_in_compose
    层级: 集成
  假设 项目不受信且其层携带指令文本
  当 走装配路径组合系统提示词
  那么 该文本被拒绝进入输出且基线仍在（既有信任门控在新装配路径保持，
  组合结果与不可信层缺席时逐字节相等）

场景: 分隔标记与占位符形状
  测试:
    过滤: test_compose_markers_and_tools_placeholder_shape
    层级: 单元
  当 四层齐备时组合并检查输出结构
  那么  各层标记对成对出现且空层整体缺席、tools 段占位符已被
  工具清单替换、尾注恰为一行工作目录

场景: 首个请求 wire 内基线在场（critical）
  标签: critical
  测试:
    过滤: test_first_request_system_field_starts_with_baseline
    层级: 集成
  当 ScriptedProvider 捕获空配置会话的首个请求体
  那么 system 字段以基线资产全文开头且含替换后的工具清单（端到端证据，
  不止内存断言）

场景: 基线资产与编译副本一致守卫
  测试:
    过滤: test_baseline_asset_matches_compiled_copy_structural
    层级: 守卫
  当 对比 specs/assets 与 crate 内两份基线文件字节
  那么 完全一致（防资产漂移）

场景: 装配时序在播种之前
  测试:
    过滤: test_compose_assembly_before_prompt_seeding
    层级: 集成
  当 三入口装配完成后驱动首个回合
  那么 首个请求的系统提示词即含基线（组合先于播种，143/147 时序不变）

场景: 绕过组合的结构守卫
  测试:
    过滤: test_no_bare_set_system_prompt_assembly_structural
    层级: 守卫
  假设 shadow-cli 与 shadow-core 生产段源码
  当 扫描系统提示词启动装配形态
  那么 set_system_prompt 的生产调用仅来自组合装配路径（裸字符串直设的启动
  形态不存在）

场景: interactive/rpc 入口文件装配时序结构守卫
  测试:
    过滤: test_interactive_entry_seeds_default_prompt
    层级: 守卫
  假设 interactive.rs 与 rpc.rs 生产段源码
  当 扫描 apply_session_limits 与 apply_project_instructions 两调用的字节位置
  那么 limits 先于 prompt 装配（对调即红——窗口重建会丢弃早播的 prompt，
  时序回归不可静默通过）

场景: 首句边界不切缩写与小数与前导点
  测试:
    过滤: test_first_sentence_abbreviation_boundary
    层级: 单元
  当 描述含 e.g./vs./1.5/.NET 与真终结点（末位或空白+大写次词）多形态样料
  那么 缩写/小数/前导点保持完整、真终结点处截断（朴素首 `.` 切被禁绝）
    （2026-10-05 批2修订：首句扫描复杂度 O(n) 约束入约（第三方复审 prompt NF-1）
    ——边界判定在一次 `char_indices()` 遍历内增量维护字节偏移，
    逐终结符 `chars().take(idx)` 前缀求和的 O(n²) 形状退役；
    外部 MCP 超长描述（16MiB 上限）不得拖停装配；正常长度描述输出字节不变）

场景: 首句边界不切序号列表（2026-09-26 新增，同日复审收敛列表模式）
  测试:
    过滤: test_first_sentence_numbered_list_boundary
    层级: 单元
  当 描述为 `1. Fetch the URL. 2. Parse it.` 形态的序号列表样料
  那么 首句不切成 `1.`（描述以「N.」开头进入列表模式，模式内序号句点不作
  句尾判定），非列表模式的数字句点照常终结（`Scales to 10.`、`step 3.`
  照常截断），真终结点照常截断

场景: 空工具清单拒绝组合
  测试:
    过滤: test_compose_rejects_empty_tool_listing
    层级: 单元
  当 以空 names/descriptions 调用 compose_system_prompt
  那么 返回错误点名空清单（tools 段坍缩成空行是错装配非退化态）

场景: 清单剥离裸回车
  测试:
    过滤: test_listing_strips_bare_cr_from_usage
    层级: 单元
  当 描述含 CRLF 行尾
  那么 清单行内不出现裸 \r 且首句形态保持（外部 CRLF 描述不污染提示词）

场景: 外部工具描述单行化与中和（2026-09-26 新增）
  测试:
    过滤: test_listing_external_description_single_line_neutralized
    层级: 单元
  当 描述含换行、伪 `## Instruction precedence` 标题与 `<system-reminder>`
  标签形态文本（MCP server payload 常见注入形态）时渲染清单
  那么 每工具恰一行（换行压成空格）、清单全文无 ASCII 尖括号、伪标题不成活
  （`<`/`>` 已中和为全角）

场景: 空白折叠单源（2026-09-26 复审新增）
  测试:
    过滤: test_collapse_whitespace_single_line
    层级: 单元
  当 清单渲染面折叠外部描述中的换行/回车/制表与连续空白
  那么 每个空白游程压成单空格（单源 `shadow_sanitize::collapse_whitespace`，
  工作区不再新增第五份手写折叠副本）

场景: 工具清单 50 行帽（2026-09-26 新增）
  测试:
    过滤: test_compose_tool_listing_cap_at_fifty_lines
    层级: 单元
  当 注册 51 件工具并组合
  那么 清单恰 50 行并出截断提示行（与 skills/agents 帽同族，前缀不无界膨胀）

场景: 注册表对收集器同序单源
  测试:
    过滤: test_registry_tool_pairs_matches_registry_order
    层级: 单元
  当 经 registry_tool_pairs 收集内建注册表（含 156 追加的 web 表）
  那么 (name, description) 对与注册表插入序逐项一致且描述非空

场景: SDK harness 携带基线
  测试:
    过滤: test_sdk_harness_seeds_default_prompt
    层级: 单元
  当 以 AgentHarness::new 构造会话
  那么 系统提示词含基线身份段与展开的工具清单（SDK 面不再以空系统提示词运行）

场景: SDK harness 基线过窗口重建存活
  测试:
    过滤: test_sdk_harness_prompt_survives_window_rebuild
    层级: 单元
  当 以 AgentHarness::new_with_limits 构造会话
  那么 组合时序在 with_context_window 重建之后（limits 构造同样携带基线，
  143/147 时序在 SDK 面同构）

场景: SDK 覆盖优先与空覆盖拒绝
  测试:
    过滤: test_sdk_harness_override_wins_and_empty_rejected
    层级: 单元
  当 embedder 以非空提示词调用 override_system_prompt 后再以空串调用
  那么 非空覆盖替换基线（唯一覆盖路径经 toolset_changed_rebuild）、
  空串返回操作错误（空系统提示词是 158 禁绝的形态）

场景: SDK 空注册表 panic 错因指对失败面（2026-09-26 新增）
  测试:
    过滤: test_sdk_harness_empty_registry_panic_names_empty_listing
    层级: 单元
  当 以空工具注册表构造 AgentHarness
  那么 构造期 panic 且消息点名空工具清单不可组合（错因文案不再是 marker
  断言文案——指错失败面的 expect 禁绝；签名不动，doc 标注 Panics）

场景: 可信指令代码片段不被全角化（2026-10-05 批3b修订新增）
  测试:
    过滤: test_trusted_sanitize_preserves_code_angle_brackets
    层级: 单元
  当 含 `Vec<String>`、`<div>`、`a < b` 的层文本过组合器咽喉点
  那么 ASCII 尖括号原样保留（仅权威标签族被逃逸）

场景: 权威标签仍被逃逸（2026-10-05 批3b修订新增）
  测试:
    过滤: test_trusted_sanitize_escapes_authoritative_tags
    层级: 单元
  当 层文本含 `<system-reminder>`、`</project-context>` 仿冒形
  那么 权威标签族被 delimiter 逃逸（伪造面禁绝承诺在收窄后保持）

<!-- 来源: shadow-160-m4-memory-recall-wiring -->
### Rule: auto-extract — 回合末自动沉淀
场景: 回合完成自动产出记忆（critical；2026-09-23 修订改钉 CC 真形）
  标签: critical
  测试:
    过滤: test_quiet_turn_end_auto_extracts_memory
    层级: 集成
  当 脚本化驱动一回合含用户纠错内容并以纯文本收场
  那么 抽取代理被派生并在记忆目录产出主题文件且 MEMORY.md 追加索引行

场景: 工具回合完成同样计入节奏（2026-09-23 修订新增，CC 3731.js:157-163 真形）
  测试:
    过滤: test_tool_turn_counts_toward_extraction
    层级: 集成
  当 驱动一个含工具调用的回合正常收场（用户 prose 在场）
  那么 该回合计入节奏并照常派生抽取（安静回合限制退役——重度工具会话
  中途即沉淀，非只在退出 drain）

场景: 无 prose 回合跳过派生（2026-09-23 修订新增，CC prose 门）
  测试:
    过滤: test_no_prose_turn_skips_extraction
    层级: 集成
  当 距上次派生以来没有任何 ≥3 词的用户 prose 时到达派生点
  那么 本次跳过且节奏不前进（CC-exact：门不过不累计）、后续 prose 回合
  恢复正常派生

场景: 非交互面自动臂默认关（2026-09-23 修订新增，用户定夺）
  测试:
    过滤: test_noninteractive_auto_extract_off_by_default
    层级: 集成
  当 run / rpc / serve 面驱动合格回合且 auto_extract_noninteractive 缺省
  那么 回合末提取与 dream 尝试两臂均零派生；配置置 true 后同形回合照常
  派生（交互面不受该键影响）

场景: 周期键生效（critical）
  标签: critical
  测试:
    过滤: test_extract_every_n_turns_respected
    层级: 集成
  当 extract_every_n_turns 设为 3 并连续驱动三个合格回合
  那么 第 1、2 回合后零派生、第 3 回合后恰一次派生

场景: 总开关关闭零派生
  测试:
    过滤: test_auto_extract_disabled_zero_writes
    层级: 集成
  当 auto_extract=false 时驱动多个合格回合
  那么 记忆目录零新增文件零派生记录

场景: 子代理不派生抽取
  测试:
    过滤: test_subagent_turns_do_not_spawn_extraction
    层级: 集成
  当 task 子代理完成其回合
  那么 主会话之外无任何抽取派生发生

场景: 主对话已写记忆则跳过
  测试:
    过滤: test_main_agent_memory_write_skips_extraction
    层级: 单元
  当 写目标命中 store.dir 的回合到达自身派生点
  那么 该回合消费旗标跳过自身派生并清零节奏（CC 游标语义：跳过发生在
  写回合自己的尝试点，不推迟到后续回合）、下一个合格回合照常派生
  并且 两步各自断言（写回合跳过零派生/下一回合派生落盘）

场景: 抽取代理越界写被拒绝
  测试:
    过滤: test_extractor_out_of_dir_write_denied
    层级: 单元
  当 抽取代理请求写项目源码文件
  那么 请求被直接拒绝且诊断留痕、bash 写形请求（输出重定向/越界 rm）
  同样全拒

场景: bash 只读管线放行（2026-09-23 修订新增，CC tool filter 同构）
  测试:
    过滤: test_child_shell_readonly_pipeline_allowed
    层级: 单元
  当 子代理 bash 请求 `ls`、`grep -rn x dir/ | tail -50` 等只读管线
  那么 门判定 Allow（逐段白名单、管道分段校验）

场景: bash 写形与写旗标拒绝（2026-09-23 修订新增）
  测试:
    过滤: test_child_shell_write_shapes_denied
    层级: 单元
  当 子代理 bash 请求输出重定向、`rm` 越界或非 .md 目标、递归删除、
  find -exec/-delete、sort -o、命令替换等形态
  那么 门判定 Deny 且诊断留痕

场景: bash rm 限 store 内 .md 放行（2026-09-23 修订新增，CC isRmCommand 同构）
  测试:
    过滤: test_child_bash_rm_store_md_allowed
    层级: 单元
  当 子代理 bash 请求删除 store 目录内 `.md` 文件（绝对路径、无通配、
  无递归旗标）
  那么 门判定 Allow；PowerShell Remove-Item 合法形态同判（Windows 同源）

场景: bash 白名单参数逃逸拒绝（2026-09-24 评审修订新增）
  测试:
    过滤: test_child_shell_write_shapes_denied
    层级: 单元
  当 子代理 bash 请求携带写/执行参数的白名单命令（`rg --pre`、
  `sort -oFILE`、`sort --output=`、`sort --compress-program=`、
  `find -fls`、`find -fprint0`、`tree -o` 等形态）
  那么 门判定 Deny 且诊断留痕（参数过滤与命令白名单同层）

场景: 会话切换重接记忆面（2026-09-24 评审修订新增）
  测试:
    过滤: test_session_switch_rewire_retargets_sink_and_gate
    层级: 单元
  当 /clear、/compact fork 或 /resume 切换会话后回合末记忆臂触发
  那么 生命周期/横幅事件落新会话文件、旧会话零追加，会话计数门排除
  新会话（切换点 rewire 收口生效）

场景: 抽取子代理继承父沙箱且 store 豁免
  测试:
    过滤: test_extraction_child_inherits_parent_sandbox_with_store_exempt
    层级: 单元
  假设 父会话配置了沙箱边界（拒绝一切路径的记录型桩）
  当 子代理路径经 StoreExemptSandbox 检查 store 内与 store 外各一路径
  那么 store 内路径豁免放行且父门零记录、store 外路径委托父门被拒

场景: drain 返回累积的拒绝诊断
  测试:
    过滤: test_drain_surfaces_accumulated_denials
    层级: 集成
  当 fire-and-forget 抽取的唯一次工具调用为越界写随后进程退出
  那么 drain 返回值逐字携带该条拒绝记录（诊断上浮承诺兑现）

场景: 含空格的 store 路径正常过门
  测试:
    过滤: test_gate_allows_store_path_containing_spaces
    层级: 单元
  当 store 目录路径含空格且门评估 store 内写目标
  那么 split_once 全余串语义下解析目标完整、判定为 Allow

场景: 进行中合并与退出 drain
  测试:
    过滤: test_inflight_coalesce_and_exit_drain
    层级: 集成
  当 抽取未完成时连续两个回合收场随后进程退出
  那么 尾随段被暂存并在退出前 drain 内执行、超时上限生效、零孤儿任务

场景: 提取完成即 settle（2026-09-23 修订新增，R-2）
  测试:
    过滤: test_extraction_run_settles_fork_writes
    层级: 集成
  假设 提取 fork 手写了敌对索引行与坏 frontmatter 主题文件
  当 fork 停止
  那么 索引由存活条目重建（手写行永不信任）、坏文件保留不索引、
  保留诊断进 drain 诊断 trail

场景: 提取 settle 诊断进 drain 面（2026-09-23 修订新增；同日二次修订重钉选择器）
  测试:
    过滤: test_extraction_run_settles_fork_writes
    层级: 集成
  当 drain 返回会话累计诊断
  那么 settle 保留诊断真实进 trail（本场景的选择器自己产生一条 settle
  诊断并断言其到达；门拒绝面的呈现由既有 denial 场景单独钉死）

场景: 提取 settle 不重写主题文件（2026-09-23 二次修订新增，IndexOnly）
  测试:
    过滤: test_extraction_settle_leaves_topic_files_untouched
    层级: 集成
  假设 一主题文件携带未知 frontmatter 键与手写排版
  当 提取 fork 空手停止并执行 settle
  那么 文件逐字节不变（不规范化重写）
  并且 解析成功的主题仍获得重建索引行且无 settle 诊断

场景: 提取 settle 非法名以 stem 收编且不改文件（critical，2026-10-14 新增）
  标签: critical
  测试:
    过滤: test_extraction_settle_indexes_under_stem_without_rewriting
    层级: 单元
  假设 fork 写出安全文件名但 frontmatter name 为含空格自由句
  当 提取 settle 执行
  那么 主题以文件 stem 收编进索引（记忆不索引隐形）、文件字节逐字不动
  （提取面永不重写）、恰好一条诊断指名被拒 name 原值

<!-- 来源: shadow-160-m4-memory-recall-wiring -->
### Rule: config-keys — 配置族与守卫
场景: 提示词资产与编译副本一致守卫
  测试:
    过滤: test_extract_prompt_asset_matches_compiled_structural
    层级: 守卫
  当 对比 specs/assets 与 crate 内两份抽取提示词字节
  那么 完全一致且含四类占位符标记（N/MEMORY_DIR/MANIFEST/INSTRUCTIONS，
  防资产漂移）

<!-- 来源: shadow-160-m4-memory-recall-wiring -->
### Rule: index-recall — 索引常驻与消费
场景: 记忆索引进入系统提示词（critical）
  标签: critical
  测试:
    过滤: test_memory_index_injected_into_system_prompt
    层级: 集成
  假设 预置记忆目录含 MEMORY.md 两行索引与对应两个主题文件
  当 装配会话
  那么 系统提示词记忆层含该两行索引与首行绝对目录路径

场景: 空目录缺省零段落与会话内快照稳定
  测试:
    过滤: test_memory_layer_absent_and_snapshot_stable
    层级: 单元
  当 无记忆目录时装配后修改磁盘索引
  那么 空目录时记忆段整体缺席且已注入会话的组合输出保持逐字节不变

场景: 索引行文件真实可达
  测试:
    过滤: test_index_lines_point_to_readable_files
    层级: 单元
  当 解析预置索引每一行相对路径（以记忆层首行目录为基准）
  那么 全部行命中真实文件（read 消费闭环无死链）

<!-- 来源: shadow-160-m4-memory-recall-wiring -->
### Rule: injection-hygiene — 注入卫生三面（2026-09-23 修订新增，MEM-2/R-3）
场景: 索引层注入清洗
  测试:
    过滤: test_memory_layer_sanitizes_index_injection
    层级: 单元
  假设 索引含伪造闭合标签与不可见字符的敌对行
  当 `memory_layer_with_truncation` 渲染 `<memory>` 层
  那么 ASCII 角度括号全部中性化、不可见字符剔除、hooks 正文原样存活

场景: 提取清单注入清洗
  测试:
    过滤: test_extraction_manifest_sanitized
    层级: 单元
  假设 主题文件 frontmatter 描述含敌对标签形
  当 `manifest` 拼装提取 fork 提示词清单
  那么 敌对形中性化（文件名与 frontmatter 同块过筛）

场景: 召回正文注入清洗
  测试:
    过滤: test_recall_injection_body_sanitized
    层级: 集成
  假设 被选主题文件正文含伪造标签形与不可见字符
  当 召回注入体组装（帽后清洗）
  那么 注入体不含敌对标签形与不可见字符、正文可读部分存活

场景: 召回块头 stem 注入清洗（2026-09-23 二次修订新增）
  测试:
    过滤: test_recall_injection_stem_sanitized
    层级: 集成
  假设 一个文件名含标签形与不可见字符的主题文件（此类名字过 `.md` 扫描
  过滤器；闭合标签因含路径分隔符在文件名中不可构造，开放标签可）
  当 选择器按 raw stem 选中它且注入体组装
  那么 块头 stem、事件 payload 与 surfaced 过滤同用清洗后形态
  （同一渲染形三处一致，不因清洗引入重复注入）、正文可读部分存活
  （自有 reminder 包裹文本不受影响）

<!-- 来源: shadow-160-m4-memory-recall-wiring -->
### Rule: memory-quality — 抽取质量与主代理素养（2026-09-02 修订新增）
场景: 抽取提示词四件套对齐 CC（critical）
  标签: critical
  测试:
    过滤: test_extract_prompt_types_have_four_guidance_parts
    层级: 守卫
  当 解析编译副本提示词的类型学段
  那么 user/feedback/project/reference 四类型各含 description、
  when_to_save、body_structure 指导与正反例，且 explicit-save gate 与
  feedback 双向记录条目在场

场景: 主代理记忆素养段注入
  测试:
    过滤: test_main_agent_memory_literacy_section_injected
    层级: 集成
  当 装配受信项目会话
  那么 系统提示词含记忆素养段（两步保存、explicit-save gate、drift caveat、
  plan/task/memory 分工；2026-10-14 增钉 frontmatter name slug 规则：
  小写 ASCII 字母数字+`-`/`_` 无空格、逐字等于文件名 stem）

场景: 提取提示词指令层去重槽（2026-10-14 新增）
  测试:
    过滤: test_extraction_prompt_instructions_slot_faces
    层级: 单元
  当 装配提取提示词（{{INSTRUCTIONS}} 槽填充会话冻结 <project-context> 层）
  那么 空层渲染显式 none-loaded 行、帽内逐字节原样、超帽按字符界截断带
  截断注记（12KiB 帽，多字节字符不劈裂）——指令文档内容显式进提取
  prompt，fork 据此不再重复提取 AGENTS.md 已覆盖内容

场景: 提取提示词空手契约行（2026-09-23 修订新增，CC 3713.js 同句）
  测试:
    过滤: test_extract_prompt_nothing_to_save_line
    层级: 守卫
  当 扫描编译副本提取提示词
  那么 含「Nothing to save」空手契约句（两副本守卫随迁覆盖）

场景: 提取产物横幅事件（2026-09-23 修订新增，CC memory_saved 同构）
  测试:
    过滤: test_extraction_saved_banner_emitted
    层级: 集成
  假设 sink 已接线且提取 fork 写了主题文件
  当 fork 停止
  那么 sink 收到 MemorySaved 事件（verb=saved、topics 与落盘一致）；
  零产出时零横幅事件

<!-- 来源: shadow-160-m4-memory-recall-wiring -->
### Rule: query-recall — 每回合相关记忆预取（2026-09-02 修订新增）
场景: 多词查询触发预取并注入命中主题
  测试:
    过滤: test_multiword_query_prefetch_injects_relevant_topics
    层级: 集成
  当 用户消息为多词且小模型选择器返回主题文件清单
  那么 被选主题全文经类型化事件注入本回合

场景: 零等待消费
  测试:
    过滤: test_prefetch_never_blocks_turn
    层级: 集成
  当 预取在回合结束前未结算
  那么 回合正常完成且该回合零注入（不阻塞、不等待）

场景: 单词查询零预取
  测试:
    过滤: test_single_word_query_skips_prefetch
    层级: 单元
  当 用户消息为单词（无空白）
  那么 预取不派生

场景: 同会话已注入主题去重与字节预算帽
  测试:
    过滤: test_prefetch_dedup_and_byte_budget
    层级: 单元
  当 同一主题已在本会话注入且累计注入字节超帽
  那么 已注入主题不再重复入选、超帽回合零注入

场景: 选择器空返零注入
  测试:
    过滤: test_selector_empty_return_injects_nothing
    层级: 单元
  当 小模型选择器返回空清单（不确定即不选）
  那么 零注入发生

<!-- 来源: shadow-160-m4-memory-recall-wiring -->
### Rule: index-truncation-warning — 读时截断检测（2026-09-02 修订新增）
场景: 超行帽读时截断并注入 WARNING（critical）
  标签: critical
  测试:
    过滤: test_index_over_line_cap_truncated_with_warning
    层级: 单元
  当 MEMORY.md 超 200 行时装配记忆层
  那么 注入内容仅含前 200 行且尾部 WARNING 行指明被丢弃行数

场景: 超字节帽在换行边界截断
  测试:
    过滤: test_index_over_byte_cap_cut_at_newline
    层级: 单元
  当 MEMORY.md 超 25KiB（长行形态）时装配记忆层
  那么 注入内容在最后一个换行处截断且 WARNING 行指明字节帽触发

<!-- 来源: shadow-160-m4-memory-recall-wiring -->
### Rule: recall-review-fixes — HEAD 684a974 评审修复（2026-09-03 新增）
场景: 单文件 200 行 / 4KiB 截断与分型标注（critical）
  标签: critical
  测试:
    过滤: test_recall_topic_body_truncated_at_4kib_with_note
    层级: 单元
  假设 store 内一个主题文件正文超过 200 行或 4096 字节
  （2026-09-03 二次修订：测试须分别覆盖行帽与字节帽两触发面）
  当 预取选中并组装注入体
  那么 正文先按 200 行截再按 4096 字节在字符边界截（CC
  MAX_MEMORY_LINES/MAX_MEMORY_BYTES 同值同序）且尾部截断标注在场——
  标注按触发帽分型（字节帽 "4096 byte limit" / 仅行帽 "first 200 lines"，
  CC readMemoriesForSurfacing 文案语义）、指明用 read 工具看全文、
  多字节字符不因截断损坏

场景: 会话帽 60KiB 且帽前查（critical）
  标签: critical
  测试:
    过滤: test_recall_session_cap_60kib_checked_before_prefetch
    层级: 单元
  假设 会话累计注入字节已达 60KiB
  当 用户提交多词提示
  那么 预取不派生（帽前查，CC 2485 同位）、零注入、零 selector 调用

场景: 计数源扫活上下文——resume 承接与 compact 重置
  测试:
    过滤: test_recall_surfaced_state_scanned_from_live_context
    层级: 单元
  当 agent 消息列表含 K 条 recall 注入体（resume 重建或本会话产生）且
  其中旧注入已被 compact 移出上下文
  那么 surfaced 集与累计字节恰为当前上下文内注入体的扫描值
  （Mutex 累积态退役——resume 后不重复注入、compact 后计数重置）；
  注入体正文内 `- x` 形态的普通 bullet 零解析为 surfaced stem（只认
  块头 stem 清单区，2026-09-03 二次修订）且含 K 个块头的注入消息
  整消息字节只计一次（非每 stem 累加）

场景: 选择器回贴精确匹配与格式归一化兜底
  测试:
    过滤: test_recall_selector_exact_stem_match
    层级: 单元
  假设 store 内同时存在 auth.md 与 auth-cache.md 且选择器回复仅列 auth-cache
  当 解析回复回贴主题文件
  那么 auth.md 不被误选（子串 contains 退役）；`1. auth-cache.md` /
  `- auth-cache` / 反引号包围 / markdown 链接等常见模型格式形态经归一化
  后同样整行命中合法 stem 而回贴（静默零选择退役，2026-09-03 二次修订）
  并且归一化兜底绝不把未列出的 stem 子串形态解成命中

场景: 选择器子代理继承会话事实与超时分层
  测试:
    过滤: test_recall_selector_inherits_session_cwd_and_boundary
    层级: 单元
  假设 会话 cwd 与进程 cwd 不同且 ChildBoundary 带窗口/超时
  当 派生选择器子代理
  那么 子代理 ToolContext.cwd 为会话 cwd、context_window 与 max_output_tokens
  传入子代理、turn_timeout 经 with_turn_timeout 作子代理回合预算
  （`let _ = boundary` 形态退役）；per-call 工具超时取 recaller per-call
  facts.timeout——卡住的工具调用按 per-call 超时收场而非挂满会话整回合
  墙钟（2026-09-03 二次修订超时分层）

场景: 选择器子代理继承父沙箱（2026-10-05 批3b修订新增）
  测试:
    过滤: test_recall_selector_context_inherits_parent_sandbox
    层级: 单元
  假设 父会话配置了沙箱边界（拒绝一切路径的记录型桩）
  当 选择器子代理路径经 StoreExemptSandbox 检查 store 内与 store 外各一路径
  那么 store 内路径豁免放行、store 外路径委托父门被拒（与抽取子代理同形）

场景: surfaced 扫描不被正文横线伪造（2026-10-05 批3b修订新增）
  测试:
    过滤: test_surfaced_scan_ignores_body_hrule_forge
    层级: 单元
  当 注入体正文含「`- deploy-steps` 紧跟 markdown 横线 `---`」
  那么 该行不进 surfaced 集且真主题 deploy-steps 不被抑制

<!-- 来源: shadow-161-m4-mcp-production-wiring -->
### Rule: config-wiring — 配置与装配

场景: stdio server 配置进注册表（critical）
  标签: critical
  测试:
    过滤: test_mcp_stdio_server_tools_registered
    层级: 集成
  假设 配置一个指向 shadow-mcp-mock 的 stdio server 且 mock 提供 demo 工具
  当 三入口任一完成 registry 组装
  那么 mock 的工具以库内既定命名出现在注册表且 definitions 可枚举

场景: 双形态配置校验
  测试:
    过滤: test_mcp_server_config_two_forms_validated
    层级: 单元
  当 分别构造 command 形 / url 形 / 两类混写形
  那么 前两者解析为对应传输目标，混写形返回分类错误

场景: env 抵达子进程（critical）
  标签: critical
  测试:
    过滤: test_mcp_stdio_env_reaches_child_process
    层级: 集成
  假设 stdio server 声明 env 数组且 mock 以 --echo-env 回显自身环境
  当 装配后通过注册表调用该工具
  那么 工具输出含声明的 NAME=VALUE 对（传播断点=161 评审排除的 P-01 同形态）

场景: 名字冲突跳过留警告
  测试:
    过滤: test_mcp_name_collision_surfaces_warning
    层级: 集成
  当 server 广播与在册工具同名的工具（077 守卫拒替换）
  那么 注册表保持在册工具不动、装配返回一条 protocol 类警告列名被跳过工具

场景: 展示面凭证脱敏
  测试:
    过滤: test_mcp_env_credentials_redacted_in_display
    层级: 单元
  当 env 数组携带 SENSITIVE_KEYS 全词命中的 KEY=VALUE 元素且用户查看生效配置
  那么 展示输出中该元素整体替换为 redaction 标记、非敏感元素原样、
  解析产物（子进程取值）不脱敏、清单外名字（含敏感词但非全词）不过度匹配

场景: 单 server 失败降级
  测试:
    过滤: test_mcp_single_server_failure_degrades
    层级: 集成
  当 配置两个 server 且其一命令不存在
  那么 该 server 启动警告含名称与错误类、另一 server 工具照常注册、
  会话正常建立

场景: 未配置零开销
  测试:
    过滤: test_mcp_absent_config_zero_surface
    层级: 单元
  当 无任何 [mcp.servers] 配置时组装
  那么 零连接零注册且注册表与现状逐字节一致

场景: 形态诊断精确点名
  测试:
    过滤: test_mcp_servers_section_not_a_table_rejects
    层级: 单元
  当 section 为标量 / remote 形段携带 args 或 env 键 / remote 形段携带 command 键
  那么 三者均为分类错误：标量错误点名 section 不虚构 form 键、
  args/env 错误点名 server 与 stdio 形冲突、command 错误点名 command 与 url 两形

<!-- 来源: shadow-161-m4-mcp-production-wiring -->
### Rule: call-path — 调用与安全分级

场景: 不可信 server 输出边界清洗（critical）
  标签: critical
  测试:
    过滤: test_mcp_untrusted_output_sanitized_boundary
    层级: 集成
  假设 trusted=false 的 mock 工具回显指令样式文本
  当 通过注册表调用该工具
  那么 输出经数据边界标注进入 ToolOutput（033 单源）

场景: trusted 输出在编排器边界仍被包裹（2026-09-27 新增）
  测试:
    包: shadow-mcp
    过滤: test_trusted_mcp_output_still_boundary_wrapped
    层级: 集成
  假设 trusted=true 的 MCP 工具返回任意文本
  当 该结果经编排器 external_output 咽喉点
  那么 进入模型上下文的形态仍以数据边界包裹开头（无归因前缀）

场景: connect_timeout 封顶 HTTP 单请求（2026-09-27 新增）
  测试:
    过滤: test_post_json_timeout_follows_connect_timeout
    层级: 集成
  假设 一个对 POST 只收不回的本地 server 且 connect_timeout 配置为亚秒值
  当 该 server 的工具被调用
  那么 请求在 connect_timeout 量级内失败（非 30s 固定上限）
  并且 错误文本含超时描述

场景: 调用走既有审批管线
  测试:
    过滤: test_mcp_tool_call_permission_gated
    层级: 集成
  当 permissions.mode 为 ask 时模型调用 MCP 工具
  那么 该调用进入既有审批门而非旁路直执

场景: 连接超时分类
  测试:
    过滤: test_mcp_connect_timeout_classified
    层级: 单元
  当 连接等待超过 connect_timeout_secs 仍无握手响应
  那么 按超时类降级路径处理、启动警告留诊断且会话照常建立
<!-- lint-ack: external-io-error-strength — 已用本地 TcpListener 桩回放真实边界，非 mock-only -->

<!-- 来源: shadow-161-m4-mcp-production-wiring -->
### Rule: orphan-closure — 暗坑排除守卫

场景: 孤儿复扫归零守卫（critical）
  标签: critical
  测试:
    过滤: test_mcp_register_has_production_caller_structural
    层级: 守卫
  假设 全 workspace 非 tests 文件源码
  当 扫描 register_mcp_tools 与 McpClient 的生产引用
  那么 在 cli/core 生产段存在真实调用点（P-01 排除标准第二条机械化）

场景: 真机端到端
  测试:
    过滤: test_mcp_end_to_end_tool_invocation
    层级: 集成
  当 会话中模型调用已注册的 mock 工具
  那么 mock 收到调用并返回结果、结果进入会话事件流（tools/list 与 call 全链）

<!-- 来源: shadow-164-m4-lua-agents-flags-extension-wiring -->
### Rule: flags-gate — 开关载体复活

场景: flag 关闭时 lua 工具缺席（critical）
  标签: critical
  测试:
    过滤: test_lua_tool_absent_when_flag_off
    层级: 集成
  当 experimental_lua=false 或 lua.enabled=false 时组装注册表
  那么 零 lua 工具注册且解释器零加载

场景: flag 开启全链注册
  测试:
    过滤: test_lua_tool_registered_via_flags_and_config
    层级: 集成
  当 双条件满足且用户目录含合法工具脚本
  那么 脚本工具以声明名出现在注册表并可被调用返回脚本产物

场景: FlagState 生产消费守卫
  测试:
    过滤: test_flag_state_has_production_consumer_structural
    层级: 守卫
  当 扫描 FlagState 外部生产引用
  那么 cli 生产段存在装配消费点（P-06 排除机械化）；
    ZERO_CALLER_ALLOWLIST 不新增 164 豁免条目（三库全有真实生产调用者，
    豁免清单零改动即证明）

<!-- 来源: shadow-164-m4-lua-agents-flags-extension-wiring -->
### Rule: agents-registry — 自定义代理接入

场景: 项目 agent 定义进 TaskTool 可用集（critical）
  标签: critical
  测试:
    过滤: test_project_agent_definition_reaches_task_tool
    层级: 集成
  假设 .shadow/agents/ 含合法定义 md
  当 组装会话并列出 task 可派发的 spec 集
  那么 该定义以声明名在场且描述来自 frontmatter

场景: 非法 lua 脚本被拒绝注册
  测试:
    过滤: test_invalid_lua_script_rejected_at_load
    层级: 单元
  当 用户目录含语法错误的工具脚本
  那么 该脚本被拒绝注册并警告点名文件、合法脚本不受影响

场景: 同名冲突内建优先
  测试:
    过滤: test_builtin_agent_spec_wins_conflict
    层级: 单元
  当 自定义定义与内建 spec 同名
  那么 内建保留、自定义被忽略并启动警告

场景: 非法定义单条降级
  测试:
    过滤: test_invalid_agent_definition_skipped_with_warning
    层级: 集成
  当 目录混含合法与缺字段定义
  那么 合法者照常注册、非法者警告点名文件路径

<!-- 来源: shadow-164-m4-lua-agents-flags-extension-wiring -->
### Rule: agents-visibility — 模型可见面（评审修订）

场景: agents 清单层渲染 spec 集含派发指引（critical）
  标签: critical
  测试:
    过滤: test_agents_listing_layer_lists_specs_with_guidance
    层级: 单元
  当 待展示清单含若干名称与描述条目
  那么 渲染逐行清单+task 派发指引+尖括号中性化；空清单输出空层

场景: 组合提示词携带 available_agents 层
  测试:
    过滤: test_compose_includes_available_agents_layer
    层级: 单元
  当 agents 层非空
  那么 <available_agents> 标记层出现在组合输出；空层整段缺席

场景: 清单读自 runtime 单一真源（critical）
  标签: critical
  测试:
    过滤: test_agent_listing_layer_renders_runtime_specs
    层级: 集成
  当 以带 description 的自定义 spec 装配 loop
  那么 清单层同时含内建与自定义条目及派发指引（=可派发表）

场景: agents 清单截断文案点名 agents（2026-09-26 新增）
  测试:
    过滤: test_agents_listing_truncation_note_names_agents
    层级: 单元
  当 agents 清单超过 50 行帽渲染
  那么 截断提示为 agents 语义文案（skills 字样的借用文案禁绝）

场景: 空描述条目省略分隔符（2026-09-26 新增）
  测试:
    过滤: test_agents_listing_omits_separator_for_empty_description
    层级: 单元
  当 清单条目描述为空串渲染
  那么 该行为裸 `- name` 形态（无尾随 `: ` 分隔符残留），非空条目保持
  `- name: description` 形态

场景: 非法形态 lua 工具名拒绝注册并出诊断（2026-09-26 复审新增）
  测试:
    过滤: test_lua_invalid_tool_name_rejected_with_diagnostic
    层级: 单元
  假设 脚本以违反 `[A-Za-z0-9_-]{1,64}` 的名字调用 `shadow.register_tool`
  （同脚本另一合法名工具照常注册）
  当 目录工具装载执行
  那么 非法名工具不入注册表（wire 工具表与提示词清单不出现该名），
  诊断点名被拒工具与原因；合法名工具照常注册

场景: 不受信项目 agents 定义零加载
  测试:
    过滤: test_untrusted_project_agent_definitions_not_loaded
    层级: 集成
  当 trusted=false 发现 specs
  那么 项目层贡献零 spec；trusted=true 同目录定义照常桥接

场景: 过期旗标覆写具名诊断（目录拒绝的种子不静默）
  测试:
    过滤: test_from_overrides_report_names_refused_seeds
    层级: 单元
  当 目录拒绝的覆写种子（未知名/过期旗标）进入构建
  那么 构建成功且返回具名诊断、该旗标保持默认值

场景: 脚本 hooks/commands 注册具名诊断与 terminal 收集，装载是阻塞工作经阻塞池
  测试:
    过滤: test_lua_hooks_and_commands_registration_surfaced_and_terminal_collected
    层级: 集成
  当 装载声明了 hook 与 command、且装载期产生 terminal 写出的脚本
  那么 register_user_tools 注册被存即弃但诊断点名数量；terminal 文本进
    诊断不进 stdout（装载工作经阻塞池执行，不钉 runtime worker）

<!-- 来源: shadow-164-m4-lua-agents-flags-extension-wiring -->
### Rule: global-lua-entry — 全局 lua 入口（第三轮修订）

场景: 全局脚本以 Global tier 注册且特权模块可达（critical）
  标签: critical
  测试:
    过滤: test_global_lua_script_registers_with_global_tier
    层级: 集成
  假设 HOME 下 .shadow/lua/ 含注册工具的合法脚本、双闸全开
  当 组装注册表（项目目录为空目录）
  那么 全局脚本工具以声明名注册在案且 shadow.process 在场（Global tier
    特权面可达）

场景: 项目脚本覆盖全局同名工具并留痕
  测试:
    过滤: test_project_tool_overrides_global_same_name_with_warning
    层级: 集成
  假设 全局与项目脚本注册同名工具
  当 双闸全开且项目受信组装注册表
  那么 项目版本胜出（描述为项目侧声明）、stderr 警告点名全局被覆盖

场景: 全局层装载不受项目信任门控
  测试:
    过滤: test_global_lua_loads_without_project_trust
    层级: 集成
  假设 全局目录含合法脚本、双闸全开、项目不受信
  当 组装注册表
  那么 全局脚本工具照常注册（信任门只作用于项目层）

场景: 全局层零开销红线与项目层同构
  测试:
    过滤: test_global_lua_gate_off_loads_nothing
    层级: 集成
  当 双闸任一关闭时组装注册表
  那么 全局目录零扫描零注册（与项目层同一零开销红线）

场景: /reload 重扫 Lua 命令表（REQ-SHADOW-043-CLI 2026-10-24 修订）
  测试:
    过滤: test_reload_rescans_lua_commands
    层级: 集成
  假设 项目 `.shadow/lua/probe/init.lua` 注册一条命令，双闸全开
  当 重扫载荷（同一入口 `/reload` 用），随后编辑脚本再重扫一次
  那么 首次重扫得该命令绑定；编辑后重扫得更新后的命令集合（新命令出现）
    ——重扫读的是磁盘现状而非启动快照。修订诱因：此前 `/reload` 重注册的是
    **同一批启动绑定**，watcher 检出 `.shadow/lua` 编辑、白名单也放行了，但
    reload 把它应用到空处（检有、消费者无）

场景: Lua 通道关闭时重扫不复活
  测试:
    过滤: test_reload_rescan_skips_when_lua_channel_disabled
    层级: 集成
  假设 `[lua] enabled = false` 且脚本存在
  当 重扫载荷
  那么 零命令绑定——操作员关掉的通道不得被一次重载复活（同一开关，同一门）

场景: experimental_lua 旗标关闭时重扫不复活
  测试:
    过滤: test_reload_rescan_skips_without_experimental_flag
    层级: 集成
  假设 `[lua] enabled = true` 但 `flags.experimental_lua` 未开
  当 重扫载荷
  那么 零命令绑定（双闸语义在重扫面同样成立）

<!-- 来源: shadow-164-m4-lua-agents-flags-extension-wiring -->
### Rule: closure-guards — 暗坑排除守卫

场景: lua 注册孤儿归零守卫（critical）
  标签: critical
  测试:
    过滤: test_register_lua_tools_has_production_caller_structural
    层级: 守卫
  当 扫描 register_lua_tools 外部生产引用
  那么 cli/core 生产段存在真实调用点

场景: agents 加载孤儿归零守卫
  测试:
    过滤: test_agent_loader_has_production_caller_structural
    层级: 守卫
  当 扫描 AgentLoader::load 外部生产引用
  那么 cli 生产段存在真实调用点（P-04/P-05 排除机械化）

<!-- 来源: shadow-165-m4-audit-production-entry -->
### Rule: serve-auto — 自动落盘入口

场景: serve 回合产生脱敏审计（critical）
  标签: critical
  测试:
    过滤: test_serve_turn_appends_audit_records
    层级: 集成
  当 serve 会话完成一个含工具调用的回合且 audit_enabled=true
  那么 审计文件新增记录、凭证形状字段为 redacted 标记而非原文

场景: 落盘失败不伤会话
  测试:
    过滤: test_audit_write_failure_warns_only
    层级: 集成
  当 审计目标目录被置为不可写后驱动回合
  那么 启动警告一条且回合与 WS 响应完全不受影响

场景: 开关关闭零写入
  测试:
    过滤: test_audit_disabled_zero_files
    层级: 集成
  当 audit_enabled=false 时驱动 serve 回合
  那么 审计目录零新增文件

<!-- 来源: shadow-165-m4-audit-production-entry -->
### Rule: export-cli — 导出命令入口

场景: 导出既有会话（critical）
  标签: critical
  测试:
    过滤: test_audit_export_command_writes_file
    层级: 集成
  当 对一份预置会话执行 audit 导出命令并指定输出路径
  那么 文件生成、头行齐全、敏感形状全部脱敏（与 serve 路径同源投影）
    （2026-10-05 批2修订：导出文件权限与 serve 面对齐——目录 0700、文件 0600
    （第三方复审 AU-3：旧实现 create_dir_all/fs::write 默认 0755/0644，审计导出
    经 umask 落成组可读，与 031 私密语义矛盾），配 mode 断言测试）

场景: 导出文件模式显式校验
  测试:
    过滤: test_audit_export_file_output_shape
    层级: 单元
  当 分别指定 --out 路径与省略该参数执行导出
  那么 前者写指定文件后者落默认目录，两者均产生含头行的完整审计文件

场景: 缺参会话分类报错
  测试:
    过滤: test_audit_export_missing_session_classified
    层级: 单元
  当 导出不存在与会话 id
  那么 返回分类错误并列出可用会话提示，不产生空文件

<!-- 来源: shadow-165-m4-audit-production-entry -->
### Rule: closure-guards-165 — 暗坑排除守卫

场景: 投影消费孤儿归零守卫（critical）
  标签: critical
  测试:
    过滤: test_audit_log_has_production_consumer_structural
    层级: 守卫
  当 扫描 AuditLog/AuditRecord 外部生产引用
  那么 server/cli 生产段存在真实调用点（P-07 排除机械化）

场景: 双入口同源守卫
  测试:
    过滤: test_two_entries_share_single_projection_structural
    层级: 守卫
  当 对比两入口的投影调用形态
  那么 均经 shadow-audit 公开 API 单点，无第二套脱敏实现

<!-- 来源: shadow-165-m4-audit-production-entry -->
### Rule: review-hardening — 评审修复轮守卫（2026-08-29）

场景: 头行归属日志自身
  测试:
    过滤: test_with_header_writes_header_before_first_record
    层级: 单元
  当 with_header 预装头行后追加记录
  那么 头行先于记录落盘、全文件仅一处头行且逐行换行终结

场景: 外部删除后头行自愈
  测试:
    过滤: test_header_re_armed_after_external_removal
    层级: 单元
  当 审计文件在会话中被外部分删后继续追加
  那么 文件被重建且新文件以头行开头（记录不得落入无头文件）

场景: 导出字节面换行终结
  测试:
    过滤: test_export_bytes_newline_terminated
    层级: 单元
  当 export_bytes 组装导出行
  那么 输出以换行终结（与 serve writeln! 字节形状一致）

场景: 结构守卫钉头行单源词汇
  测试:
    过滤: test_audit_log_has_production_consumer_structural
    层级: 守卫
  当 扫描 driver 生产段
  那么 头行来自 AuditLog::with_header 且无 needs_header 逐回合探测

<!-- 来源: shadow-166-m4-orphan-hangup-hardening -->
### Rule: orphan-selfheal — 孤儿自愈

场景: owner 被强杀后 shadow 自愈退出（critical）
  标签: critical
  测试:
    过滤: test_pty_hangup_exits_idle_tui
    层级: 集成
  当 以既有夹具拉起 script+shadow 并确认 shadow 二进制本体已被观测（子树
  精确匹配，script 自身不算数）后才 SIGKILL script
  那么 shadow 在 5s 内退出且后代子树无残留（真实咬合，测试耗时不再为毫秒级）

场景: 扫描器只认真实可执行名
  测试:
    过滤: test_group_scanner_rejects_argv_spoof
    层级: 单元
  当 对 argv[0] 伪装成二进制路径的诱饵样本与真 shadow 样本分别匹配
  那么 仅 comm 为 shadow 的样本命中（argv 伪装与 -qec 内嵌路径一并失明）

场景: 扫描器按后代子树限定
  测试:
    过滤: test_group_scanner_subtree_scope
    层级: 单元
  当 对 ppid 树构造根外实例与 setpgrp 孙进程两类样本
  那么 仅子树内的孙进程命中、根外同名实例不命中（setpgrp 可达+无关实例排除）

场景: 卡死形态不烧核
  测试:
    过滤: test_orphan_owner_kill_no_cpu_burn_structural
    层级: 守卫
  假设 crates/shadow-cli/src/interactive.rs 生产段源码
  当 扫描读取器循环体与看门狗线程体
  那么 存在唯一 fd_link_broken 谓词定义且快路径与看门狗两处调用均在其体内、
  独立看门狗线程含 300ms 扫描与超时强退（P-15 两形态机械化）

<!-- 来源: shadow-166-m4-orphan-hangup-hardening -->
### Rule: teardown-completeness — 组杀完备

场景: ChildGuard 收割 setpgrp 孙进程
  测试:
    过滤: test_childguard_reaps_setpgrp_grandchild
    层级: 集成
  当 拉起 script+shadow 并观测到 shadow 本体后不经手工杀直接 Drop 夹具
  那么 后代子树在 5s 内清空（组杀+逐 pid 补杀，零泄漏）

<!-- 来源: shadow-166-m4-orphan-hangup-hardening -->
### Rule: no-regression — 既有语义保持

场景: 活会话长跑无误伤
  测试:
    过滤: test_pty_live_session_survives_watchdog_window
    层级: 集成
  当 正常会话空闲超过看门狗三个扫描周期
  那么 shadow 本体存活且未产生任何退出路径（nlink==1 零误报；断言对象为
  shadow 进程而非夹具壳）

场景: 优雅挂断旧路径保持
  测试:
    过滤: test_pty_quit_exits_without_stray_input
    层级: 集成
  当 q 正常退出会话
  那么 无进程残留且 stderr 无 panic（145/146 语义不回退）

场景: headless 零开销守卫
  测试:
    过滤: test_no_watchdog_outside_tui_structural
    层级: 守卫
  当 read_dir 枚举 src/*.rs 全集并排除 interactive.rs 逐一扫描
  那么 无看门狗符号残留且任何文件不可读即断言失败（清单漂移与静默缺省封死）

<!-- 来源: shadow-169-m4-approval-dialog-reliability -->
### Rule: park-driven-dialog — park 即弹决策即关

场景: park 即弹（critical）
  标签: critical
  测试:
    过滤: test_park_signals_and_front_carries_dialog_data
    层级: 单元
  假设 ask 工具在回合内于 gate park
  当 park 临界区执行
  那么 通知通道收到队列变更信号，且队列首项携带 (kind, tool, text) 与
    approve 三参数一致（2026-10-23 队列修订：信号只报「队列变了」不载荷；
    渲染源改为队列首项——载荷随信号走则多个 ask 排队时会画出与实际裁决
    对象不同的那个）
  并且 弹窗在下一帧渲染（不依赖 PermissionRequest 事件到达）

场景: 决策即关（critical）
  标签: critical
  测试:
    过滤: test_decision_closes_dialog_same_frame
    层级: 单元
  假设 弹窗开（slot 挂起）
  当 y/n/a/Enter/Esc 决策送达
  那么 oneshot 收到决策且 model.approval 同帧为 None
  并且 不等待 PermissionGranted 事件

场景: 一次按键必须生效（critical）
  标签: critical
  测试:
    过滤: test_first_keypress_decides_immediately
    层级: 单元
  假设 审批视图开
  当 首次裁决键（y 或 n/Esc/Enter）按下
  那么 该键立即裁决并关闭视图
  并且 第二次按键落回普通路由（无吞键窗口）

场景: 无弹窗即无裁决路由
  测试:
    过滤: test_no_dialog_no_decision_routing
    层级: 单元
  假设 弹窗未开（slot 空）
  当 y/n/Esc 到达
  那么 approval_decision 返回 None 且键走普通路由（y/n 成为 prompt 编辑字符）

场景: 跨 ask 无残留
  测试:
    过滤: test_second_ask_gets_fresh_dialog
    层级: 单元
  假设 ask1 已决策关闭
  当 ask2 park
  那么 弹窗以 ask2 数据重开且无 ask1 决策残留（无预决策队列）

场景: subagent 的 ask 可见（critical）
  标签: critical
  测试:
    过滤: test_shared_gate_park_emits_signal
    层级: 单元
  假设 task 子代理内的 bash 判 Ask 且子 loop event bus 无人订阅
  当 其 park 到共享 DialogApprovalGate
  那么 Opened 通知照发（弹窗出现，不依赖子 loop 事件）

场景: resume 不复活死弹窗（失败路径）
  测试:
    过滤: test_resume_replay_does_not_open_dialog
    层级: 单元
  假设 旧会话尾部有 PermissionRequest 事件
  当 resume 重放
  那么 model.approval 不被事件设置（仅留痕 notice 折叠）

场景: 迟到通知被 reset 清理（失败路径）
  测试:
    过滤: test_reset_drains_stale_signals
    层级: 单元
  假设 park 通知已入队但回合先死
  当 新回合提交（reset）
  那么 通知通道被 drain 且弹窗不开

<!-- 来源: shadow-169-m4-approval-dialog-reliability -->
### Rule: approval-view-replace — 底部模式替换与模式互斥

场景: 审批视图替换输入区（critical）
  标签: critical
  测试:
    过滤: test_approval_view_replaces_input_mode_exclusive
    层级: 单元
  假设 审批视图开
  那么 prompt 编辑器挂起（文本冻结）且视图含命令（自动换行；超卡片内高时
    保头+溢出标记，2026-09-29b）与三选项列表
  当 决策后
  那么 编辑器恢复且 prompt 文本与挂起前逐字节一致

场景: 审批卡片闭合盒锚定运行状态行上方（2026-09-29 修订）
  测试:
    过滤: test_approval_pane_closed_box_above_activity_row
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 审批视图开
  当 TestBackend 渲染
  那么 审批卡片为四边闭合圆角盒、底边框行恰为运行状态行的上一行、
    footer 状态栏全程可见（挂起的编辑器带仅剩上下分隔线为预期形态）

场景: 长命令截断时决策块恒可见（2026-09-29b 评审修订）
  测试:
    过滤: test_approval_long_command_truncates_with_marker_options_visible
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 换行行数超过卡片内高的长命令触发审批视图
  当 TestBackend 渲染
  那么 选项列表与键位行完整可见、命令保留头部、
    被截行数以显式溢出标记行呈现（不可见的行绝不静默持有按键）

场景: 普通字符不进审批
  测试:
    过滤: test_plain_chars_ignored_while_approval_open
    层级: 单元
  假设 审批视图开
  当 普通字符键（非 y/a/n/Enter/Esc/方向键/Ctrl-C）连发
  那么 字符不落入 prompt 编辑器、不触发裁决、视图状态不变

场景: 方向键与 Enter 确认
  测试:
    过滤: test_arrow_selection_and_enter_confirm
    层级: 单元
  假设 审批视图开且默认高亮第一项
  当 ↓ 两次后 Enter
  那么 高亮移到第三项且 Enter 裁决该项（n 拒绝）
  并且 169 评审修复（2026-08-30 用户实测 finding）：高亮行唯一真源 =
  Model.approval_selected（渲染源本身），两处决策点（空闲 + mid-turn）的
  Navigate/Confirm 臂直接读写该字段，循环不得持有独立的 selection 副本
  （副本会让内部行移动而窗格标记纹丝不动——用户实测 ↓↑ 无反应、Enter
  裁决不可见行被识别为拒绝）；结构守卫
  test_approval_highlight_lives_on_the_render_source 钉死无副本形态；
  弹窗打开（Opened 通知臂）重置行号为 0（Yes）

场景: 会话放行 a 键
  测试:
    过滤: test_session_allow_wires_policy_gate_approve
    层级: 单元
  假设 弹窗开且命令为 X
  当 a 按下
  那么 PolicyGate::approve(X) 被调用（allowlist 收录 X）且同前缀命令再评估为 Allow
  并且 留痕行含 approved (session)

场景: 决策留痕
  测试:
    过滤: test_decision_notice_inserted_immediately
    层级: 单元
  假设 弹窗开
  当 y 决策
  那么 时间线立即出现 approved notice（含 tool 与命令文本）
  并且 notice 不等待 PermissionGranted 事件

场景: Ctrl-C 只取消此请求（critical）
  标签: critical
  测试:
    过滤: test_ctrl_c_cancels_request_not_turn
    层级: 单元
  假设 审批视图开
  当 Ctrl-C 按下
  那么 挂起者收 Deny、视图关闭、cancel flag 不置位（回合不被打断）

<!-- 来源: shadow-169-m4-approval-dialog-reliability -->
### Rule: gate-cleanup — 门收口与兜底

场景: cancel 结算与弹窗清理
  测试:
    过滤: test_cancel_settles_and_closes_without_pre_decision
    层级: 单元
  假设 弹窗开且回合被外部取消
  当 cancel_all_deny 执行
  那么 挂起者收 Deny、弹窗关、无预决策注入

场景: 未 park 的 ask 由 cancel flag 结算（失败路径）
  测试:
    过滤: test_cancel_flag_settles_unparked_ask
    层级: 单元
  假设 cancel 后存在已发事件未 park 的 ask
  当 该 ask park
  那么 approve_or_cancelled 轮询在 1 秒内结算 Deny

场景: 回合完成时的 ask 边界收口（失败路径，2026-10-23 队列修订）
  测试:
    过滤: test_turn_completion_settles_the_ask_boundary
    层级: 守卫
  假设 极端时序下弹窗在回合完成时仍开，或空闲态有后台子代理挂着 ask
  当 run future 完成（回合边界）
  那么 死掉的 ask 被剔除（approval_gate.reset 的 prune）且弹窗按队列首项重绘
    （sync_approval_dialog）
  并且 活着的后台 ask 跨回合存活——回合归属不是判死依据，活性才是
    （旧语义「无条件 model.approval = None」被本修订废止：它会把仍在等你的
    后台子代理静默藏起来，随后在下次输入时判 Deny）

<!-- 来源: shadow-169-m4-approval-dialog-reliability -->
### Rule: approval-ask-queue — ask 队列（2026-10-23 队列修订）

单个 ask 时行为与 169 原地一致；本 Rule 只钉「不止一个 ask」的形状。

场景: 并发子代理的两个 ask 都排队且依序可答（critical）
  标签: critical
  测试:
    过滤: test_two_live_asks_queue_and_promote
    层级: 单元
  假设 两个并发 task 子代理（task 声明 is_concurrency_safe，编排层并行
    跑它们）各自 park 到同一个共享 DialogApprovalGate
  当 两次 park 先后完成
  那么 队列深度为 2、首项是第一个 ask、两个 await 都仍未完成（旧单槽语义
    会用第二个 park 顶掉并 Deny 第一个，静默拒掉一次无人看见的委派）
  当 裁决首项
  那么 它拿到该裁决，第二项自动提升为首项，深度降为 1

场景: 键盘裁决后弹窗同帧提升下一个（critical）
  标签: critical
  测试:
    过滤: test_key_decision_promotes_the_next_ask_into_the_pane
    层级: 单元
  假设 队列有两项且弹窗显示首项
  当 按 y 裁决
  那么 首项收到 Allow、弹窗在同一步改为第二项、行高亮复位到 Yes、深度降为 1
  当 再裁决第二项
  那么 队列空、弹窗关闭、深度归 0

场景: 空闲态的后台 ask 必须弹窗（critical）
  标签: critical
  测试:
    过滤: test_idle_approval_wake_renders_the_front
    层级: 单元
  假设 后台（detached）子代理在无回合运行时 park —— D2 缺陷的原始场景
  当 空闲循环收到队列变更唤醒
  那么 弹窗渲染队列首项（工具/命令/深度），操作者可在空闲帧直接裁决
  并且 裁决能到达子代理
  说明 修复前该臂只做 model.approval = None，子代理静默挂到下次输入被判 Deny

场景: 空闲态空队列关闭弹窗
  测试:
    过滤: test_idle_approval_wake_closes_on_an_empty_queue
    层级: 单元
  假设 弹窗残留但队列无活项
  当 空闲唤醒
  那么 弹窗关闭、深度归 0（弹窗由队列派生，不独立保存）

场景: 回合边界不清活 ask（critical）
  标签: critical
  测试:
    过滤: test_reset_keeps_a_live_detached_ask
    层级: 单元
  假设 后台子代理的 ask 仍活着，父回合先结束
  当 新回合开始（reset）
  那么 活 ask 仍在队列、仍在弹窗、其 await 未被 Deny
  并且 reset 只剔除 receiver 已 drop 的死项

场景: 死 ask 不挡后来者
  测试:
    过滤: test_dead_asker_does_not_block_the_queue
    层级: 单元
  假设 某个 park 的 receiver 被 drop（子代理被取消）
  当 新的 ask park
  那么 死项被剔除、新 ask 进入队列并正常等待，深度只计活项

场景: 队列深度进入弹窗标题
  测试:
    过滤: test_pending_count_counts_only_live_askers
    层级: 单元
  假设 队列有 1 死项 + 2 活项
  当 读取深度
  那么 深度为 2（死项不计），弹窗标题在深度 >1 时显示 `1/N`

<!-- 来源: shadow-171-m4-skills-model-visibility -->
### Rule: listing-inject — 清单注入与形态

场景: 技能清单进入系统提示词（critical）
  标签: critical
  测试:
    过滤: test_skills_listing_injected_into_system_prompt
    层级: 集成
  假设 项目树含两个技能（特征 description 各异）且项目受信
  当 装配会话
  那么 系统提示词 skills 层含 `<available_skills>` 包裹的两行
  `- {name}: {description} (load: {源路径})` 且层序在记忆层之后尾注之前

场景: 消费指引随清单在场
  测试:
    过滤: test_skills_consumption_guidance_present
    层级: 单元
  当 清单非空时组合
  那么 read 工具读取指引与相对路径解析指引两行紧随清单

场景: 空清单整体缺席
  测试:
    过滤: test_empty_skills_layer_omitted
    层级: 单元
  当 无技能目录或技能全部 disable-model-invocation
  那么 `<available_skills>` 标记与指引整体缺席且无空段残留

场景: disable-model-invocation 过滤
  测试:
    过滤: test_disable_model_invocation_excluded
    层级: 单元
  假设 两技能其一 frontmatter 声明 disable-model-invocation: true
  当 装配会话
  那么 清单仅含另一技能且被禁用者名字不出现在系统提示词

<!-- 来源: shadow-171-m4-skills-model-visibility -->
### Rule: cap-and-snapshot — 帽与快照

场景: 超帽截断带尾注
  测试:
    过滤: test_skill_listing_truncated_at_cap
    层级: 单元
  假设 55 个可注入技能
  当 装配会话
  那么 清单恰 50 行并尾注 `[skills listing truncated]`（5 个被截）

场景: 会话中快照稳定
  测试:
    过滤: test_skills_snapshot_stable_within_session
    层级: 集成
  假设 会话装配完成后磁盘新增一个技能目录
  当 继续驱动后续回合
  那么 系统提示词 skills 层逐字节不变（新技能下会话才可见）

场景: 清单帽为命名常量
  测试:
    过滤: test_skill_listing_cap_is_named_constant_structural
    层级: 守卫
  假设 shadow-core 生产段源码
  当 扫描清单帽数值来源
  那么 行数帽经命名常量单点定义、无生产字面量散布

<!-- 来源: shadow-171-m4-skills-model-visibility -->
### Rule: wiring — 装配与旁路守卫

场景: 三入口同点装配
  测试:
    过滤: test_skills_layer_wired_three_entries
    层级: 集成
  当 run/interactive/rpc 三入口分别以含技能的项目装配
  那么 三处系统提示词 skills 层内容逐字节相等（同一装配助手单点发现），
  并且 interactive.rs 与 rpc.rs 生产段含 apply_memory_instructions 调用、
  装配体经 global_skills_dir 平台解析器取全局目录（结构臂钉入口不可旁路）

场景: 注入旁路结构守卫
  测试:
    过滤: test_skills_only_via_compose_layer_structural
    层级: 守卫
  假设 shadow-cli 与 shadow-core 生产段源码文本
  当 扫描技能清单进入系统提示词的通道
  那么 仅存在 compose skills 层参数一条通道

场景: 不可信项目树零注入全局层照常
  测试:
    过滤: test_untrusted_project_zero_skills_injected
    层级: 集成
  假设 项目树含技能但信任门未放行，全局目录含另一技能
  当 装配会话
  那么 项目树技能零进入系统提示词（零读取零注入），全局层技能照常
  注入（159 语义族：全局层=操作者自有域豁免项目信任门控）

场景: None 全局目录项目技能照常
  测试:
    过滤: test_none_global_dir_still_loads_project_skills
    层级: 集成
  假设 可信项目树含技能且全局目录解析为 None（无家目录可判定）
  当 装配会话
  那么 项目树技能照常进入清单（None=无全局目录，不吞项目层；
  159 without_global 同构）

场景: None 全局目录跳过全局 tier 恰好一次收集（评审修订 2026-09-01）
  测试:
    过滤: test_none_global_dir_skips_global_tier
    层级: 单元
  假设 受信项目树含一个技能且 loader 以 None 全局目录构造
  当 discover 执行
  那么 该技能恰好被收集一次（绝不经 CWD 相对替身把项目 tier 二次收集
  为全局 tier——旧 `unwrap_or_default`/`"."` 回退的冒充形态）

场景: None 全局目录且未受信零收集（评审修订 2026-09-01）
  测试:
    过滤: test_none_global_dir_untrusted_collects_nothing
    层级: 单元
  假设 未受信项目树含一个技能且 loader 以 None 全局目录构造
  当 discover 执行
  那么 零技能零错误（项目 tier 被信任门挡住、全局 tier 被 None 跳过）

场景: 清单文本尖括号中性化
  测试:
    过滤: test_skill_listing_angle_brackets_neutralized
    层级: 单元
  假设 某 SKILL.md description 含 `</available_skills>` 字样
  当 渲染清单层
  那么 渲染输出不含 ASCII 尖括号、层边界不可被清单文本伪造
  （全角 ＜＞ 替身保留可读性）

场景: 技能解析错误降级不致命
  测试:
    过滤: test_corrupt_skill_skipped_with_warning
    层级: 单元
  假设 项目树含一个 frontmatter 非法的 SKILL.md 与一个合法技能
  当 装配会话
  那么 清单仅含合法技能、装配不失败、损坏项以警告诊断返回且警告
  文本点名损坏文件（corrupt 不中断整体装配也不静默）

<!-- 来源: shadow-175-m4-live-bus-lagged-visibility -->
### Rule: lagged-visible — Lagged 不静默

场景: Lagged 记 notice（critical）
  标签: critical
  测试:
    过滤: test_lagged_records_notice
    层级: 单元
  假设 broadcast 接收端已 Lagged(n)
  当 mid-turn 消费臂收到 Err(RecvError::Lagged(n))
  那么 时间线出现含 n 的 lag notice
  并且 循环继续消费（不退出不 panic）

场景: 游标重同步无重复重放（critical）
  标签: critical
  测试:
    过滤: test_lagged_resyncs_cursor_no_duplicate_replay
    层级: 单元
  假设 Lagged 发生后 live_seq 停在旧值且后续事件已实收
  当 回合完成走 completion 臂 tail replay
  那么 重放集合与已消费集合无交集（无 TextDelta 重复渲染）
  并且 重放起点为最后实收事件的 seq

场景: 正常路径不受影响
  测试:
    过滤: test_normal_recv_path_unchanged
    层级: 单元
  假设 无 Lagged 的常规回合
  当 消费与 completion 重放照常运行
  那么 行为与修复前一致（无多余 notice、重放完整）

<!-- 来源: shadow-176-m4-tui-render-discipline -->
### Rule: render-scheduling — 唤醒类别决定重绘时机

场景: 唤醒类别映射表（critical）
  标签: critical
  测试:
    过滤: test_render_policy_wake_kind_table
    层级: 单元
  假设 RenderPolicy 纯函数与全部唤醒类别（含 175 的 Lagged 分支归属 TurnEvent 类）
  当 表驱动逐类别求值
  那么 Ticker→DrawIfDirty、TurnEvent→MarkDirty、Input/ApprovalNotify/RunDone/Transient→DrawNow

场景: 流式突发只标脏
  测试:
    过滤: test_streaming_burst_marks_dirty_without_immediate_draw
    层级: 单元
  假设 mid-turn 循环处于流式突发
  当 单次唤醒排空一批 delta
  那么 该唤醒不产生 terminal.draw（仅置脏）且脏标记为真

场景: ticker 脏时才画（critical）
  标签: critical
  测试:
    过滤: test_tick_draws_only_when_dirty
    层级: 单元
  假设 连续两个 tick 到达
  当 第一个 tick 时脏、第二个 tick 时无新事件
  那么 仅第一个 tick 重绘

场景: 挂起期间零重绘
  测试:
    过滤: test_no_redraw_while_ask_parked_idle
    层级: 单元
  假设 ask 挂起（回合停、无流式事件、无键入）且弹窗已呈现
  当 多个 tick 连续到达
  那么 零次 terminal.draw

场景: 键入即时回显不退化（critical）
  标签: critical
  测试:
    过滤: test_keypress_draws_immediately
    层级: 单元
  假设 mid-turn 循环运行中
  当 键入事件到达
  那么 该唤醒立即重绘（不经 tick 等待）

场景: 审批通知即时呈现
  测试:
    过滤: test_approval_notify_draws_immediately
    层级: 单元
  假设 mid-turn 循环运行中
  当 169 的 Opened/Closed 通知到达
  那么 该唤醒立即重绘（弹窗开/关当帧可见）

<!-- 来源: shadow-176-m4-tui-render-discipline -->
### Rule: batch-drain — 批量排空与输入不饿死

场景: 批量排空单次唤醒（critical）
  标签: critical
  测试:
    过滤: test_batch_drain_applies_pending_events_single_wake
    层级: 单元
  假设 turn_rx 积压 200 个事件
  当 该臂唤醒一次
  那么 至多 DRAIN_BOUND(64) 个事件被 apply 且控制权回到 select（可被键入臂抢占）

场景: 超长排空不饿死键入
  测试:
    过滤: test_drain_bound_keeps_input_arm_responsive
    层级: 单元
  假设 流式事件持续到达且期间用户键入
  当 排空循环执行
  那么 每批至多 DRAIN_BOUND 个后让出、键入在下一唤醒被服务（无跨批独占）

场景: 排空与持久化解耦（2026-10-21 镜像水位修订）
  测试:
    过滤: test_normal_recv_path_unchanged
    层级: 守卫
  假设 回合循环 live bus 臂源码
  当 扫描该臂
  那么 每事件仍推进 live_seq 并 apply、该臂不触碰 flusher（落盘源为生产侧镜像）

<!-- 来源: shadow-176-m4-tui-render-discipline -->
### Rule: ctx-snapshot — ctx 占用中途时效（用户 findings 转入）

场景: 消息增长发布快照
  测试:
    过滤: test_message_growth_publishes_snapshot
    层级: 单元
  假设 一个 AgentLoop 快照句柄已被外部克隆
  当 回合内 assistant 消息落盘（或 compaction/注入等任一存储变更点）后
  那么 句柄可免借用读到新的 used/window（estimate_tokens_messages 现值），
       且 mid-turn 持有 &mut agent 期间该读取不产生借用冲突

场景: 中途 tick 刷新 stats
  测试:
    过滤: test_midturn_tick_refreshes_ctx_stats
    层级: 单元
  假设 mid-turn 循环持有快照句柄且快照 used 已增长
  当 ticker 唤醒
  那么 model.stats.ctx_used/window 从快照更新（估算值与 refresh_stats 同源）
       且本次唤醒产生一次 draw（stats 变化即脏）

场景: 快照估算与 refresh_stats 同源
  测试:
    过滤: test_snapshot_matches_refresh_stats_estimate
    层级: 单元
  假设 任一时刻
  当 对比快照 used 与 estimate_tokens_messages(agent.messages())（回合外读）
  那么 两者相等（快照不引入第二套估算）

场景: usage 记录发布命中率快照（2026-09-10 修订）
  测试:
    过滤: test_usage_record_publishes_hit_rate
    层级: 单元
  假设 一个 AgentLoop 命中率快照句柄已被外部克隆且尚无稳态数据
  当 回合产出 provider usage 帧并经 cache_diagnostics.record 记账后
  那么 句柄免借用读到 tenths-of-a-percent 稳态率（与
       steady_state_hit_rate 同源舍入），无稳态数据时读 None

场景: ticker 中途刷新命中率（2026-09-10 修订）
  测试:
    过滤: test_ticker_midturn_refreshes_hit_rate
    层级: 单元
  假设 mid-turn 循环持有命中率快照句柄且回合已发布新的稳态率
  当 ticker 唤醒
  那么 model.stats.cache_hit 从句柄更新（tenths 单位，与
       refresh_stats 同源）且 stats 变化使本帧置脏

<!-- 来源: shadow-176-m4-tui-render-discipline -->
### Rule: burst-rate — 突发期间重绘频率受控

场景: 突发期间重绘不超 tick 频率（critical）
  标签: critical
  测试:
    过滤: test_burst_renders_at_most_tick_rate
    层级: 集成
  假设 单回合灌入 ≥1000 个流式 delta 且计时窗口 ≥1s
  当 mid-turn 循环消费全程
  那么 重绘次数 ≤ 11（tick 频率 10/s + 完成即绘 1 次）
  并且 全部内容最终可见（无丢帧类缺失）

场景: 首帧呈现延迟边界
  测试:
    过滤: test_first_delta_visible_within_one_tick
    层级: 集成
  假设 流式首事件在 t0 到达
  当 调度运行
  那么 首帧重绘不晚于 t0+100ms（一个 tick 内）

<!-- 来源: shadow-176-m4-tui-render-discipline -->
### Rule: failure-paths — 调度异常路径

场景: 排空中通道关闭（失败路径）
  测试:
    过滤: test_drain_survives_channel_close
    层级: 单元
  假设 批量排空进行中 turn_rx 所有 sender 已 drop
  当 try_recv 返回 Closed
  那么 排空立即结束（不 panic 不死循环）且已收事件全部 apply

场景: 排空遇 Lagged 让位于 175 处理（失败路径）
  测试:
    过滤: test_drain_defers_lagged_to_175_semantics
    层级: 单元
  假设 排空中 try_recv 返回 Lagged(n)
  当 该批排空结束
  那么 本合约调度层不吞 n（notice 与游标语义移交 175 场景断言）且循环继续

场景: 绘制失败不破坏循环（失败路径）
  测试:
    过滤: test_draw_error_keeps_loop_alive
    层级: 单元
  假设 terminal.draw 返回 Err
  当 调度执行 DrawNow
  那么 错误按既有 `?` 语义传播退出（不 panic）且脏标记清位（下轮不重复补画）

<!-- 来源: shadow-180-m5-memory-quality-overhaul -->
### Rule: dream-reflect — LLM 反思 dream
场景: settle 非法名以文件 stem 兜底收编（critical，2026-10-14 修订）
  标签: critical
  测试:
    过滤: test_dream_settle_refused_file_kept_and_diagnosed
    层级: 单元
  假设 store 含一合法主题与一非法 frontmatter 名文件（文件 stem 本身安全）
  当 settle 执行
  那么 合法文件逐字节不变、该文件保留在磁盘、恰好一条诊断同时指名文件与
  被拒 name 原值、dream 面规范化把文件 frontmatter 修复为 stem、索引以
  stem 收编该主题（非法名不进索引）、零越界路径——非法 frontmatter 名
  不再使记忆索引隐形

场景: settle stem 不可用仍拒收（critical，2026-10-14 新增）
  标签: critical
  测试:
    过滤: test_settle_unusable_stem_still_refused
    层级: 单元
  假设 一主题文件 stem 本身不安全（含空格），frontmatter 名安全但不等于 stem
  当 settle 执行
  那么 文件保留在磁盘、恰好一条诊断指名被拒 name 与 stem 不可用原因、
  索引重建不含它（无诚实索引目标即不索引；删除权交还用户）

场景: settle 解析失败文件保留+诊断（2026-09-23 修订新增，MEM-3/4）
  测试:
    过滤: test_dream_settle_unparsable_file_kept_and_diagnosed
    层级: 单元
  假设 一主题文件 description 折行使文件不可被自家解析器解析
  当 settle 执行
  那么 文件保留在磁盘、获得一条 unparsable 诊断、索引重建不含它
  （不合法与该删除从此分离：删除权交还用户）

场景: settle 诊断报告尾单源渲染（2026-09-23 修订新增，MEM-5）
  测试:
    过滤: test_dream_outcome_diagnostics_suffix_renders
    层级: 单元
  当 `DreamOutcome::diagnostics_suffix` 渲染
  那么 裁剪计数与每条拒绝各占一行、干净 settle 渲染空串
  （interactive 与 run 退出臂同面追加同一文本）

场景: 反思摘要过注入卫生（2026-09-23 二次修订新增，MEM-2 操作员面）
  测试:
    过滤: test_dream_summary_sanitized
    层级: 集成
  假设 反思 LLM 回报含标签形与不可见字符的收口摘要
  当 `run_dream` 在唯一捕获点装配 `DreamOutcome.summary`
  那么 摘要经与 settle 诊断标签同款的清洗（角度括号中性化、不可见剔除）
  并且 纯文本内容原样存活（timeline/stderr/session 三面继承干净形）

场景: dream 反思 prompt 两副本一致
  测试:
    过滤: test_dream_prompt_asset_matches_compiled_structural
    层级: 守卫
  当 对比 specs/assets/shadow-180-dream-prompt.md 与编译副本字节
  那么 完全一致且含四阶段标题、索引帽引用、Reconcile 段（防资产漂移）

场景: dream 子代理执行面受限（工具表字节镜像下的门控）
  测试:
    过滤: test_dream_agent_registry_bash_readonly_surface
    层级: 单元
  当 构造 dream 子代理注册表并评估 bash 请求
  那么 read/grep/glob/bash 在表、write/edit 经门限 store.dir、只读管线
  与 store 内 .md 的 rm 放行、越界写与写形 bash 被拒并留诊断
  （2026-09-23 二次修订：bash 入表，原 excludes_bash 守卫随工具面改钉；
  2026-10-16 修订：工具表改父表字节镜像不裁剪，受限面全在执行层门控）

<!-- 来源: shadow-180-m5-memory-quality-overhaul -->
### Rule: turn-end-dream — 回合末尝试臂（2026-09-23 二次修订新增）
场景: 回合末臂默认开且门通过即触发（critical）
  标签: critical
  测试:
    过滤: test_turn_end_dream_default_enabled_and_fires
    层级: 集成
  当 主会话回合完成且时长门/会话数门/节流门全部通过（auto_dream_on_turn_end
  缺省=true）
  那么 回合末 spawn dream 反思、DreamStarted{trigger:"turn_end"} 事件在流、
  回合返回路径零阻塞

场景: 时长门——距上次整并不足 dream_min_hours 零触发
  测试:
    过滤: test_turn_end_dream_respects_min_hours
    层级: 单元
  假设 整并戳 .consolidation-stamp 存在且 mtime 距今小于 dream_min_hours
  当 回合完成到达尝试点
  那么 零 dream 零事件；戳不存在（从未整并）时门放行；pass 完成后戳
  在而锁已释放（回归钉：锚不随 RAII drop 消失）

场景: 会话数门——新会话不足 dream_min_sessions 零触发
  测试:
    过滤: test_turn_end_dream_respects_min_sessions
    层级: 单元
  假设 sessions 目录 mtime 晚于锁 mtime 的顶层会话文件数（剔除当前会话）
  小于 dream_min_sessions
  当 回合完成到达尝试点
  那么 零 dream 零事件；计数不含 subagents 日志与 .facts.json 旁录

场景: 扫描节流门——窗口内零重复尝试
  测试:
    过滤: test_turn_end_dream_scan_throttle
    层级: 单元
  当 dream_scan_throttle_secs 窗口内连续两个回合到达尝试点
  那么 仅第一次真正扫描会话清单、第二次零尝试（时长门复用同一次读锁面）

场景: 锁忙静默跳过
  测试:
    过滤: test_turn_end_dream_skip_under_lock
    层级: 单元
  当 回合末尝试时 consolidate-lock 被占用
  那么 静默 skip（零 DreamStarted/DreamFinished 事件、零存储损伤、
  零孤儿任务）、后续门计时不受损

场景: drain 终止后生命周期对完整（2026-09-24 评审修订新增）
  测试:
    过滤: test_drain_close_out_pairs_an_abandoned_started
    层级: 单元
  当 退出 drain 的 dream 段时限到而 pass 仍在飞
  那么 任务被终止且经 sink 补写 DreamFinished{ok:false}（abandoned 定性）
  收尾——会话文件零悬挂 DreamStarted（resume 投影不卡 dreaming）

场景: 在飞 dream 槽位不被覆盖（2026-09-24 评审修订新增）
  测试:
    过滤: test_dream_arm_in_flight_slot_not_overwritten
    层级: 单元
  当 上一 dream 仍在跑而回合末再次通过全部门
  那么 新尝试静默跳过（probe 可见）、在飞任务保持被 drain 跟踪
  （与 extract 臂 is_finished 守卫同纪律）

场景: 失败/被弃 attempt 不动整并锚（2026-09-24 评审修订新增）
  测试:
    过滤: test_consolidation_stamp_untouched_on_abandon
    层级: 单元
  当 外层兜底 Elapsed（pass 被丢弃、settle 未跑）或 pass 返回 Err
  那么 整并戳 mtime 不变——下次尝试不被本次失败推迟 dream_min_hours

场景: 事件时序拆分——Started 先于 pass 落流（2026-09-23 三次修订新增）
  测试:
    过滤: test_turn_end_dream_started_precedes_finish
    层级: 集成
  当 回合末臂触发一次真实 dream（sink 捕获事件序）
  那么 DreamStarted 在 DreamFinished 之前到达（真实时序，非结束同批）、
  DreamFinished 携带类型化报告文本

场景: stale 提醒下回合头注入（2026-09-23 三次修订新增，缓存纪律）
  测试:
    过滤: test_stale_notice_injected_at_next_turn_head
    层级: 集成
  假设 回合末 dream 写了主题文件（stale 文本已 park）
  当 下一回合开始
  那么 回合头注入 system-reminder 包裹的 user 尾消息（目录更新/Files
  changed/已加载副本过期三段式）且 MemoryStaleReminder 事件随该回合流
  落盘——注入只发生在回合头尾追加、前缀字节不动（KV-cache 命中不受损）

场景: 门链 2C 探针（2026-09-23 三次修订新增，用户定夺带依据）
  测试:
    过滤: test_dream_arm_gate_probes_emit_debug_traces
    层级: 集成
  当 捕获 debug trace 并驱动各门出口（off/节流/时长/会话数/fire）
  那么 每个出口都有一条 category=memory 的 trace 且文本携带判定依据
  （如 `hours gate blocks (age …s < …s)`）——`--debug` 面可见、TUI 零噪声

<!-- 来源: shadow-180-m5-memory-quality-overhaul -->
### Rule: dream-review-fixes — HEAD 684a974 评审修复（2026-09-03 新增）
场景: settle 统计真实（critical）
  标签: critical
  测试:
    过滤: test_dream_settle_added_updated_reflect_pre_pass_snapshot
    层级: 单元
  假设 反思 pass 前基线快照含 1 个主题文件、反思后落盘 3 个（2 新 1 更新）
  当 settle 执行
  那么 topics_added=2、topics_updated=1（自摄快照恒真形态退役）

场景: 反思 prompt 指令面与工具面一致（2026-09-23 二次修订改钉）
  测试:
    过滤: test_dream_prompt_shell_surface_matches_child_structural
    层级: 守卫
  当 扫描 prompt 资产与编译副本
  那么 转录检索为可执行管道模板形（`grep -rn ... | tail`，CC 同构）且含
  工具约束句（只读 + rm 限记忆目录）；不含输出重定向、越界 rm、写旗标、
  状态变更指令形态（原「零管道」守卫随 bash 入表退役，两副本守卫同步）

场景: 记忆层装配单次读取同源
  测试:
    过滤: test_memory_layer_single_read_with_truncation
    层级: 单元
  当 装配记忆层
  那么 注入内容与截断警告出自同一次 read_index + truncate（双读 TOCTOU
  退役），两次查询间索引变化不产生警告与内容不一致

<!-- 来源: shadow-180-m5-memory-quality-overhaul -->
### Rule: dream-shutdown-fixes — 37f1737 轮复审修复（2026-09-03 二次修订新增）
场景: stop 标记协作收口——settle 与锁释放
  测试:
    过滤: test_dream_stop_marker_settles_and_releases_lock
    层级: 单元
  假设 反思回合期间 stop 标记被置位（Ctrl-C / hangup）
  当 反思循环下一子回合检查协作截止
  那么 停止子回合、跑 settle 收口、锁随 RAII guard 释放（零残留）、
  以 TimedOut 成因返回且 ok 反映 settle 真值（硬编码 false 退役）

场景: 记忆层头与子代理提示词路径过注入卫生（2026-10-05 批3b修订新增）
  测试:
    过滤: test_memory_prompt_dir_paths_sanitized
    层级: 单元
  当 store 目录路径含 `<`/`>` 与不可见字符时装配记忆层与抽取/dream 提示词
  那么 三处产物均不含裸 `<`/`>`（路径经同一卫生单源，标签形序列不可注入）

<!-- 来源: shadow-182-m5-tui-status-mode-effort -->
### Rule: shadow-182-m5-tui-status-mode-effort — 无归组场景收编（M3 全量搬定夺）


场景: 状态栏常驻显示 mode 与 effort
  测试:
    包: shadow-tui
    过滤: test_footer_renders_mode_and_effort_segments
    层级: 单元
  假设 Model 的 mode 为 ask、effort 为 medium
  当 渲染 footer 行
  那么 行首两段为 "ask" 与 "medium" 且以 " · " 分隔
  并且 行内不出现 "shortcuts"

场景: never 档警示色渲染
  测试:
    包: shadow-tui
    过滤: test_footer_never_mode_color_preserved
    层级: 单元
  假设 Model 的 mode 为 never
  当 渲染 footer 行
  那么 "never" 段的样式为警示色（Color::Red；ratatui 0.29 无 DarkRed 变体，ANSI 31 即暗红）

场景: 帮助打开时不再显示 to close help
  测试:
    包: shadow-tui
    过滤: test_footer_help_open_has_no_hint_text
    层级: 单元
  假设 Model.help 为 true 且 mode 为 allow、effort 为 high
  当 渲染 footer 行
  那么 行首两段为 "allow" 与 "high"
  并且 行内不出现 "close help"
  并且 行内不出现 "shortcuts"

场景: 窄终端不塌缩出孤立问号
  测试:
    包: shadow-tui
    过滤: test_footer_narrow_no_bare_question_hint
    层级: 单元
  假设 终端宽度小于窄断点且 mode 为 ask
  当 渲染 footer 行
  那么 行首段为 "ask"
  并且 行内不存在内容恰为 "?" 的提示段

场景: shift+tab 在 ask 与 allow 间往复
  测试:
    包: shadow-cli
    过滤: test_shift_tab_cycles_ask_allow
    层级: 单元
  假设 运行时 mode 为 ask
  当 输入臂收到 shift+tab 键
  那么 运行时 mode 变为 allow
  当 再次收到 shift+tab 键
  那么 运行时 mode 变回 ask

场景: never 起点首次 shift+tab 进入 ask
  测试:
    包: shadow-cli
    过滤: test_shift_tab_leaves_never_to_ask
    层级: 单元
  假设 配置文件 permissions.mode="never" 且运行时 mode 为 never
  当 输入臂收到 shift+tab 键
  那么 运行时 mode 变为 ask

场景: allow 态下未知命令自动批准
  测试:
    包: shadow-cli
    过滤: test_host_command_with_args_gets_notice_not_unknown_command
    层级: 单元
  假设 运行时 mode 已由 ask 切到 allow
  当 权限闸门评估一条无规则覆盖的安全未知命令
  那么 判定为 Allow 而非 Ask

场景: never 态下未知命令直接拒绝
  测试:
    包: shadow-commands
    过滤: test_unknown_command_rejected
    层级: 单元
  假设 运行时 mode 为 never
  当 权限闸门评估一条无规则覆盖的安全未知命令
  那么 判定为 Deny

场景: 回合运行中 shift+tab 不切换
  测试:
    包: shadow-cli
    过滤: test_shift_tab_ignored_while_turn_running
    层级: 单元
  假设 活动状态为 running
  当 输入臂收到 shift+tab 键
  那么 运行时 mode 保持不变

场景: mode 切换不落盘
  测试:
    包: shadow-cli
    过滤: test_mode_cycle_never_writes_config
    层级: 单元
  假设 项目配置文件存在于临时目录
  当 运行时 mode 经 shift+tab 切换两次
  那么 配置文件字节内容与切换前一致
  并且 新会话读到的 mode 与配置文件一致

场景: /effort 带参数直接设置
  测试:
    包: shadow-cli
    过滤: test_effort_command_sets_level
    层级: 单元
  假设 运行时 effort 为 medium
  当 提交 "/effort high"
  那么 运行时 effort 变为 high
  并且 通知文本以 "Set effort level to high" 开头

场景: /effort 无参数显示当前档位
  测试:
    包: shadow-cli
    过滤: test_effort_command_no_arg_shows_current
    层级: 单元
  假设 运行时 effort 为 medium
  当 提交 "/effort"
  那么 通知文本包含 "medium" 与 "low / medium / high / max"

场景: /effort 非法档位列出合法值
  测试:
    包: shadow-cli
    过滤: test_effort_command_invalid_arg_lists_valid
    层级: 单元
  当 提交 "/effort turbo"
  那么 返回错误通知
  并且 文本包含 "low / medium / high / max"

场景: effort 切换不落盘
  测试:
    包: shadow-cli
    过滤: test_effort_command_never_writes_config
    层级: 单元
  假设 项目配置文件存在于临时目录且 effort.default="low"
  当 运行时 effort 经 /effort max 切换
  那么 配置文件字节内容与切换前一致

场景: effort 运行时切换对后续请求生效（openai 适配器）
  测试:
    包: shadow-provider
    过滤: test_openai_runtime_effort_override_reaches_wire
    层级: 单元
  假设 适配器以 medium 构造
  当 运行时设置 effort 为 high 后发起请求
  那么 wire 体 reasoning_effort 为 "high"

场景: anthropic effort 切换重置配置闩后新档位生效
  测试:
    包: shadow-provider
    过滤: test_anthropic_runtime_effort_resets_latch
    层级: 单元
  假设 适配器以 medium 构造且已完成一次 warm-up（闩已落 medium）
  当 运行时设置 effort 为 low 后发起请求
  那么 请求成功而非 InvalidRequest
  并且 wire 体 thinking budget 对应 low 档

场景: 显示状态由循环注入而非渲染层决策
  测试:
    包: shadow-tui
    过滤: test_footer_mode_effort_read_from_model_fields
    层级: 单元
  假设 Model 字段 mode=allow、effort=max
  当 渲染 footer 行
  那么 行首两段为 "allow" 与 "max"
  并且 渲染函数输入仅依赖 Model 字段（无全局读取）

场景: /effort 注册进命令表与补全
  测试:
    包: shadow-cli
    过滤: test_effort_registered_in_dispatcher_and_completion
    层级: 单元
  当 查询命令分发器注册名与补全候选
  那么 两处均含 "effort"

场景: /remember 语义不受命令扩展影响
  测试:
    包: shadow-cli
    过滤: test_remember_command_writes_and_next_session_injects
    层级: 单元
  当 对 Builtin 全变体做穷尽 match 编译检查
  那么 新变体加入后既有四命令行为回归不变

场景: no-approve 启动折叠为 never 显示与闸门
  测试:
    包: shadow-cli
    过滤: test_no_approve_folds_to_never_display_and_gate
    层级: 单元
  假设 配置 mode 为 ask 且命令行携带 --no-approve
  当 启动装配运行时 mode 与闸门
  那么 状态栏显示 never
  并且 未知命令评估为 Deny
  当 按 shift+tab 一次
  那么 运行时 mode 变为 ask（用户显式动作解除 deny）

场景: 配置 allow 时 no-approve 不改变显示档
  测试:
    包: shadow-cli
    过滤: test_no_approve_keeps_allow_display
    层级: 单元
  假设 配置 mode 为 allow 且命令行携带 --no-approve
  当 启动装配运行时 mode
  那么 状态栏显示 allow
  并且 未知命令评估为 Allow

场景: no-approve 旗标经两圈循环不复活审批
  测试:
    包: shadow-cli
    过滤: test_no_approve_survives_two_cycles
    层级: 单元
  假设 no-approve 折叠后的 never 起点
  当 shift+tab 切换两次（never→ask→allow）
  当 闸门评估未知命令
  那么 判定为 Allow（allow 策略支配，非 ask 弹窗）
  当 再按 shift+tab 回到 ask
  那么 未知命令评估为 Ask（用户显式离开 deny 后的语义）

场景: effort 未配置时状态栏显示 default 档
  测试:
    包: shadow-cli
    过滤: test_effort_unset_displays_default
    层级: 单元
  假设 配置未设置 effort.default
  当 装配运行时 effort 并渲染 footer
  那么 effort 段显示 "default"

场景: effort 未配置时 /effort 无参回显 default
  测试:
    包: shadow-cli
    过滤: test_effort_no_arg_reports_default
    层级: 单元
  假设 运行时 effort 为 default 档
  当 提交 "/effort"
  那么 通知文本包含 "default"

场景: 瞬时提示不挤出硬地板（窄终端 running）
  测试:
    包: shadow-tui
    过滤: test_footer_hint_full_text_at_narrow
    层级: 单元
  假设 终端宽度 39、活动 running、stats 地板 "deepseek ctx 100%"
  当 渲染 footer 行
  那么 行内完整包含 "ctx 100%"（尾部 % 不裁）
  并且 running 提示塌缩或让位而非占据硬地板

场景: 瞬时提示让位后硬地板仍在（窄终端 exit）
  测试:
    包: shadow-tui
    过滤: test_footer_exit_hint_full_at_narrow
    层级: 单元
  假设 终端宽度 30、exit_pending、stats 地板 "deepseek ctx 100%"
  当 渲染 footer 行
  那么 行内完整包含 "ctx 100%"
  并且 exit 提示塌缩为单字符或整段让位

场景: anthropic 请求体与闩同快照
  测试:
    包: shadow-provider
    过滤: test_anthropic_body_matches_latched_effort_snapshot
    层级: 单元
  假设 适配器已按 effort=None 落闩
  当 stream_chat 构建 body 期间运行时 set_effort(Low)
  那么 该请求 body 的 thinking budget 仍为闩定档（None 档）
  并且 下一请求按新档落闩与 body（无 flip InvalidRequest）

<!-- 来源: shadow-183-tui-mcp-completion -->
### Rule: shadow-183-tui-mcp-completion — 无归组场景收编（M3 全量搬定夺）


场景: 补全菜单不含 MCP 条目（2026-09-14 修订反转 v1）
  测试:
    过滤: test_completion_sources_exclude_mcp_servers
    层级: 单元
  假设 wiring 报告含 server "docs-rs"（stdio 8 工具）
  当 组装补全来源并以查询 "d" 与 "mcp" 过滤菜单
  那么 菜单不含任何 "/mcp:" 前缀条目（`build_sources` 已不收 MCP 报告参数）

场景: 仅精确 /mcp 路由为 host 臂（2026-09-14 修订：参数形退役）
  测试:
    过滤: test_route_prompt_mcp_prefix
    层级: 单元
  当 classify_submit 输入 "/mcp"
  那么 返回 `SubmitRoute::Mcp`（无参数单元变体）
  当 classify_submit 输入 "/mcp docs-rs"、"/mcp:docs-rs"、"/mcpdocs"
  那么 均返回 `SubmitRoute::Command`（词边界保护：带参数形不再劫持）

场景: 无 server 时面板渲染空态
  测试:
    过滤: test_mcp_overview_when_no_servers
    层级: 单元
  假设 wiring 报告为空
  当 事件循环处理 `SubmitRoute::Mcp`
  那么 模态面板打开且空态渲染 "no MCP servers connected"（不落盘、不调模型）

场景: 面板快照字段完整（2026-09-14 修订：工具摘要含描述）
  测试:
    过滤: test_mcp_panel_lists_transport_trust_tools
    层级: 单元
  假设 wiring 报告含 stdio untrusted server "docs-rs" 工具 [a, b] 且各携描述
  当 `mcp_panel_from` 构建面板快照
  那么 快照含 name "docs-rs"、transport "stdio"、trusted false、
    工具按注册顺序且每个摘要都携 name 与 description

场景: 077 冲突跳过的工具不出现在面板
  测试:
    过滤: test_mcp_panel_excludes_skipped_tools
    层级: 单元
  假设 server "x" 广告 [read, y]，"read" 被冲突守卫跳过
  当 构建面板快照
  那么 快照工具清单只含 "y"

场景: wire 报告为空但配置声明了 server 时面板渲染失败行
  测试:
    过滤: test_mcp_panel_reports_failed_server
    层级: 单元
  假设 配置声明 server "boom" 且其握手失败（报告空、warning 在先）
  当 事件循环处理 `SubmitRoute::Mcp`
  那么 面板 failed 行含 "boom"（声明的 server 不静默消失）

场景: /mcp 连接中计数随快照
  测试:
    过滤: test_mcp_panel_shows_connecting_before_landing
    层级: 单元
  假设 首帧解耦下 2 个握手在途（报告未落）
  当 构建面板
  那么 快照 connecting=2；已落 1 报告 + 1 在途时两者并存

场景: 面板导航与展开行模型（critical）
  （展平行模型 rows() 单源驱动导航与渲染；2026-09-14 修订：工具单元渲染名字+描述两行）
  标签: critical
  测试:
    过滤: test_mcp_panel_navigation_and_expansion
    层级: 单元
  假设 面板含 2 server（前者 2 工具、后者 1 工具）
  当 Enter 展开、Up/Down 移动、再 Enter 换展开
  那么展开后工具单元随 server 行插入（每单元名字行+描述行）、光标行至行末回绕、
    工具行上 Enter 不改展开、换展开另一 server 时光标钉回所操作行

场景: 无工具 server 的展开即收起
  测试:
    过滤: test_mcp_panel_toolless_server_toggle_is_noop
    层级: 单元
  假设 面板含 0 工具 server
  当 在其行上按 Enter
  那么 展开态保持 None、行数不变（Enter 不读作死键）

场景: 面板键位词汇复用不发明
  测试:
    过滤: test_mcp_panel_key_vocabulary
    层级: 单元
  当 以 Up/Down/Enter/Tab/Esc/Ctrl-C/普通字符/Release 分别分类
  那么前五者映射 Up/Down/Toggle/Toggle/Close、Ctrl-C=Close（模态不困死）、
    普通字符与 Release 非 panel 键

场景: 面板渲染 server 行/工具行/描述行/提示行
  测试:
    过滤: test_mcp_panel_renders_servers_tools_and_failures
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 面板含 2 server（其一展开，工具携描述）
  <!-- lint-ack: verification-metadata-suggestion — 场景即 TestBackend 单元渲染面（层级/替身已声明），MCP 连接状态为面板数据注入而非场景内真实外部 I/O -->
  当 TestBackend 渲染
  那么含 server 名与 "stdio · trusted · 2 tool(s)" 行、展开工具名行与缩进描述行、
    "esc close" 提示行与 "MCP servers" 标题；面板关闭后均不再渲染

场景: 工具描述独立行渲染（2026-09-14 修订新增）
  测试:
    过滤: test_mcp_panel_renders_tool_description_lines
    层级: 单元
    替身: TestBackend 渲染缓冲
  假设 面板展开含工具 "a"（描述 "does A"）的 server
  当 TestBackend 渲染
  那么 工具名行渲染 "a"、其后独立一行渲染缩进的 "does A"（描述行 dim、不占导航位）

场景: 面板滚动跟随光标（2026-09-14 评审修订：描述行使展开可超屏高）
  测试:
    过滤: test_mcp_panel_follows_cursor_past_pane_height
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 12 行终端展开 8 工具（各携描述行，渲染 18 行超 pane 内高）
  当 光标钉在末位工具（导航行 8）后 TestBackend 渲染
  那么 光标工具的名字行与描述行均可见、领先行（server 行与首工具行）滚出窗口、
    pane 定高钳到卡片带区（2026-09-29 修订：运行状态行上方，010 纪律；
    `draw_floating_card`（2026-09-29b 更名自 draw_bottom_pane）以光标渲染行窗计算
    滚动偏移、导航行模型 `rows()` 不变）

场景: 面板闭合盒锚定运行状态行上方（2026-09-29 修订）
  测试:
    过滤: test_mcp_panel_closed_box_above_activity_row
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 /mcp 面板打开
  当 TestBackend 渲染
  那么 面板为四边闭合圆角盒、底边框行恰为运行状态行的上一行、
    输入编辑器（挂起）与 footer 状态栏完整可见

场景: 宿主命令带参数形得到不收参数提示（2026-09-14 评审修订）
  测试:
    过滤: test_host_command_with_args_gets_notice_not_unknown_command
    层级: 单元
  假设 dispatcher 不承载 host 专属命令名（`host_args_notice` 纯函数单源判定）
  当 以空格形 "/mcp docs-rs"（token "mcp"）查询宿主参数提示
  那么 提示为 "`/mcp` takes no arguments — submit `/mcp` alone"（不落 dispatcher 的
    "unknown command `/mcp`" 误述）、隐藏别名 "/quit x" 同样提示、
    冒号形 "/mcp:docs-rs" 与词边界外 "/mcpdocs" 仍走 dispatcher 未知命令、
    dispatcher 承载的 "/compact x" 不受影响

场景: 面板空态与连接中态渲染
  测试:
    过滤: test_mcp_panel_empty_state
    层级: 单元
  假设 面板零 server（或 connecting=2）
  当 TestBackend 渲染
  那么 渲染 "no MCP servers connected"（或 "connecting to 2 MCP server(s)..."）

场景: 真机面板开合与模态吞键（critical）
  标签: critical
  测试:
    过滤: test_pty_mcp_panel_opens_navigates_and_closes
    层级: 集成
  当 真机 pty 中提交 "/mcp"、面板开时键入 "x"、Esc 后提交 "/exit"
  那么面板开（空态与提示行渲染）、"x" 不进输入行（模态吞键）、
    Esc 归还键盘后 /exit 真实退出

场景: rpc 面暴露 mcp servers（2026-09-14 修订：工具摘要形状）
  测试:
    过滤: test_rpc_mcp_servers_increment
    层级: 单元
  假设 wiring 报告含 docs-rs（stdio untrusted，工具携描述）
  当 rpc 返回 `mcp.servers` 增量
  那么 JSON 含 name "docs-rs"、transport "stdio"、trusted false、
    tools 为 [{name, description}] 形状且描述非空

场景: 帮助文本提及 mcp
  测试:
    过滤: test_help_lists_mcp
    层级: 单元
  当 渲染 host 帮助/提示文案
  那么 含 "/mcp" 条目及其一句话说明（不再提及参数形）
---
<!-- lint-ack: decision-coverage — completion_entry/panel/overview 三个退役方法无存续行为可钉（「补全菜单不含 MCP 条目」「工具描述独立行渲染」等场景反向约束其移除后果），单源性由代码归属（shadow-mcp）保证，无可行行为级验证 -->

<!-- 来源: shadow-184-hooks-robustness-observability -->
### Rule: shadow-184-hooks-robustness-observability — 无归组场景收编（M3 全量搬定夺）


<!-- lint-ack: decision-coverage — F8 的报错消息行为由 test_array_syntax_error_names_single_section_rule 验证，backtick 启发词未连接属误报 -->
<!-- lint-ack: precedence-fallback-coverage — 「配置错误先于 provider 错误」的顺序行为由 test_config_error_precedes_provider_error 直接验证 -->

场景: stop 钩子在回合完成前被等待
  测试:
    过滤: test_stop_hook_awaited_before_turn_returns
    层级: 单元
  假设 配置 stop 钩子写文件
  当 一次回合完成
  那么 钩子文件在该回合返回前已存在

场景: 无生产者事件配置被拒绝（229 修订后为空集虚位）
  测试:
    过滤: test_unreachable_hook_event_rejected
    层级: 单元
  当 配置 hooks.session_end
  那么 不再拒绝（session_end 自 229 起有宿主生产者），不可达集单源派生为空，
    拒绝面仍由单一来源驱动以待未来之需

场景: 全部 21 个合法事件配置仍被接受
  测试:
    过滤: test_reachable_hook_events_still_accepted
    层级: 单元
  当 逐个配置 21 个词汇事件
  那么 全部解析成功

场景: 数组形态优先于可达性检查
  测试:
    过滤: test_array_shape_check_precedes_unreachable_check
    层级: 单元
  当 配置 [[hooks.session_end]] 数组形态
  那么 错误消息是数组指引而非可达性指引

场景: 手动压缩触发 post_compact
  测试:
    过滤: test_manual_compact_fires_post_compact_hook
    层级: 单元
  假设 配置 post_compact 钩子写文件
  当 调用 compact_session
  那么 钩子文件存在

场景: 钩子非零退出产出 HookFailed 事件
  测试:
    过滤: test_hook_failure_emits_hook_failed_event
    层级: 单元
  假设 user_prompt_submit 钩子为 exit 7
  当 回合运行
  那么 事件流出现 HookFailed 且 reason 含 "7"

场景: 钩子超时产出 HookFailed 事件
  测试:
    过滤: test_hook_timeout_emits_hook_failed_event
    层级: 单元（替身: 真 shell 进程）
  假设 pre_tool_use 钩子为 sleep 30 且 timeout_ms=100
  当 工具调用
  那么 事件流出现 HookFailed 且 reason 含 "timed out"

场景: HookFailed 落盘需要 wire v9
  测试:
    过滤: test_hook_failed_min_session_version
    层级: 单元
  当 构造 HookFailed 事件
  那么 min_session_version 为 9 且 is_audit_event 为真

场景: TUI 收到 HookFailed 插入警告通知
  测试:
    过滤: test_tui_hook_failed_notice
    层级: 单元
  当 TUI 应用 HookFailed 事件
  那么 notice 级别为 warn 且文本含钩子标签

场景: 后台失败只经边界排水单点对外
  测试:
    过滤: test_background_hook_failure_single_bus_face
    层级: 单元
  假设 post_tool_use 钩子失败
  当 回合运行至边界排水
  那么 总线上该失败只出现一次且携带真实 seq 与非空 turn_id

场景: awaited 面失败事件携带触发锚 turn_id
  测试:
    过滤: test_hook_failed_carries_trigger_turn_id
    层级: 单元
  假设 pre_tool_use 钩子退出 7
  当 回合运行
  那么 HookFailed 事件的 turn_id 与同回合其余事件一致

场景: /status 面板展示成功钩子的执行留痕
  测试:
    过滤: test_status_panel_carries_the_hook_execution_section
    层级: 守卫
  假设 会话里已有钩子执行（无论成功失败）
  当 打开 `/status` 面板
  那么 面板含钩子执行段，逐行渲染 core 的执行留痕（归属/事件/状态/耗时），
    且该段读取 `hook_diagnostics()` 而非另采一份

场景: 空留痕与有留痕两态都可读
  测试:
    过滤: test_hook_status_section_reports_the_trail
    层级: 单元
  假设 传入手工构造的留痕列表
  当 渲染钩子执行段
  那么 空列表明确写出「本会话无执行」，非空列表带条数且每行原文照录（成功钩子的
    耗时与退出码只在此面可见——持久化事件词汇只承载失败）

场景: 钩子执行段有界，不得挤掉缓存与资源段
  测试:
    过滤: test_hook_status_section_bounds_the_panel_so_cache_stays_visible
    层级: 守卫
  假设 留痕条目数超过面板预算（如 20 条对 5 行）
  当 渲染钩子执行段
  那么 只渲染最近的 N 条、被省略的条数写明，且最旧的条目被丢弃（面板溢出窗口是
    尾部锚定的，无界追加会把缓存命中率与资源段挤出卡顶）

场景: /status 面板展示当前激活的 skill
  测试:
    过滤: test_status_panel_carries_the_skill_activation_section
    层级: 守卫
  假设 会话已激活若干 skill
  当 打开 `/status` 面板
  那么 面板含 skill 段，读取 core 的激活记录（`skill_activation_summary()`）而非另采一份

场景: skill 段同时给出已激活与可用两侧
  测试:
    过滤: test_skill_status_section_shows_active_and_available
    层级: 单元
  假设 三种快照：无 skills 面 / 已发现但未激活 / 已激活若干
  当 渲染 skill 段
  那么 无面时写明未发现；未激活时写明「尚未激活」而非留空（空行会被读成面板坏了）；
    已激活时逐个具名

场景: skill 段有界，不得挤掉缓存段
  测试:
    过滤: test_skill_status_section_is_bounded
    层级: 守卫
  假设 已激活 skill 数超过面板预算
  当 渲染 skill 段
  那么 只具名最近 N 条并写明溢出条数（面板溢出窗口尾部锚定，无界追加会挤掉卡顶的
    缓存行）

场景: 配置钩子的 name 成为操作者标签
  测试:
    过滤: test_config_hook_name_becomes_the_operator_label
    层级: 集成
  假设 `[hooks.post_tool_use] name = "lint"`（另一组不写 name）
  当 组装 hook spec 并经归属投影
  Then 有名字时 spec.label 即该名字、投影原样渲染；无名字时 label 仍是
    `hooks.<event>`、投影渲染为 `config`（既有审计断言与重放会话依赖该形态）

场景: 钩子归属显示插件名而非机器路径
  测试:
    过滤: test_hook_attribution_names_the_plugin_not_the_machine
    层级: 单元
  假设 钩子标签分别为配置路径（`hooks.<event>`）、Lua 模块名、历史绝对路径三种形态
  当 经单源投影生成操作者可见归属
  那么 配置钩子显示 `config`、Lua 显示模块名（含可选 `#hook`）、历史路径显示其模块
    目录名——任何形态都不把绝对路径印到操作者面前

场景: 配置错误先于 provider 错误出现
  测试:
    过滤: test_config_error_precedes_provider_error
    层级: 单元
  假设 配置含未知钩子事件且未配置 api_key
  当 shadow run --json 启动
  那么 错误消息是钩子配置错误而非 no API key

场景: interactive 入口预检先于 provider 构造
  测试:
    过滤: test_interactive_precheck_precedes_provider
    层级: 集成
  假设 配置含不可达钩子事件且未配置 api_key
  当 interactive 入口装配
  那么 报告钩子配置错误而非 no API key

场景: 坏 TOML 报解析错误而非 no API key
  测试:
    过滤: test_broken_toml_surfaces_parse_error
    层级: 集成
  假设 本地层 shadow.toml 含语法错误
  当 shadow run --json 启动
  那么 错误消息指名配置文件解析错误

场景: 附加上下文注入且原文不变
  测试:
    过滤: test_prompt_form_injects_context_after_prompt
    层级: 单元
  假设 user_prompt_submit 配 prompt 形式输出固定文本
  当 提交任意用户消息
  那么 进入回合的 prompt 保持提交原文且其后紧跟钩子上下文消息

场景: hook stdout 注入前受信清洗（2026-09-25 修订）
  测试:
    过滤: test_hook_stdout_sanitized_before_injection
    层级: 单元
  假设 user_prompt_submit 钩子 stdout 含伪造 `</system-reminder>` 与不可见字符
  当 附加上下文注入构造
  那么 包裹体内不可见字符被剥离、伪造闭合标签被中和为不可闭合拼写，且包裹
    结构本身完整（不叠加数据边界标记，分类见 033 2026-09-25 修订）

场景: 附加上下文落盘 wire v10 且 resume 重放
  测试:
    过滤: test_hook_context_injected_persisted_and_replayed
    层级: 单元
  当 构造 HookContextInjected 事件
  那么 min_session_version 为 10 且 is_audit_event 为真且 resume 重放含该上下文

场景: 图片提交路径同语义注入
  测试:
    过滤: test_prompt_form_with_images_injects_context
    层级: 单元（替身: 内存消息存储）
  假设 带图提交且 user_prompt_submit 配 prompt 形式输出固定文本
  当 回合运行
  那么 图片消息保持原样且其后紧跟钩子上下文消息

场景: lua hook 在注入面同样注入（REQ-SHADOW-043-LUA 2026-10-24 修订）
  测试:
    过滤: test_lua_hook_injects_context_on_prompt_face
    层级: 单元
  假设 user_prompt_submit 装一条 `lua` 型 hook，其调用投影 exit 0 且 stdout 为固定文本
  当 提交任意用户消息
  那么 进入回合的 prompt 保持提交原文，其后紧跟包裹该文本的钩子上下文消息，且
    `HookContextInjected` 事件的 hook 字段为该 Lua 脚本标签

场景: lua hook 决策表在注入面不注入（REQ-SHADOW-043-LUA 2026-10-24 修订）
  测试:
    过滤: test_lua_hook_decision_table_does_not_inject_on_prompt_face
    层级: 单元
  假设 user_prompt_submit 装的 `lua` 型 hook 投递 `{"decision":"block","reason":…}`
    （投影 exit 2，而注入面无 block 杠杆）
  当 提交任意用户消息
  那么 run 归类为失败、零 `HookContextInjected` 事件，且消息存储只有提交原文一条

场景: prompt 形式挂到其他事件被拒绝
  测试:
    过滤: test_hook_prompt_form_restricted_to_user_prompt_submit
    层级: 单元
  当 配置 pre_tool_use 的 prompt 形式
  那么 启动失败且错误消息含 "user_prompt_submit"

场景: prompt 形式限制在跨层合并优先级路径同样生效
  测试:
    过滤: test_prompt_form_restricted_in_multi_form_merge
    层级: 单元（替身: 合成双层 toml）
  当 两层分别配置 pre_tool_use 的 prompt 与 http 形式使合并后 prompt 优先
  那么 启动失败且错误消息含 "user_prompt_submit"

场景: agent 钩子的子代理事件进入会话事件流
  测试:
    过滤: test_agent_hook_subagent_events_drained
    层级: 单元
  假设 post_tool_use 配 agent 形式
  当 工具完成且钩子 spawn 子代理
  那么 事件流出现 SubagentStart

场景: 退出收割已完成与飞行中后台钩子
  测试:
    过滤: test_exit_reaps_background_hook_failures
    层级: 单元（替身: 真 shell 进程）
  假设 一个后台钩子已失败完成、另一个仍在飞行
  当 进程退出路径执行收割
  那么 前者落 hook_failed、后者落 cancelled 记录

场景: 审计投影产出完整 HookFailed 摘要
  测试:
    过滤: test_audit_projects_hook_failed_summary
    层级: 集成
  当 审计投影一条 HookFailed 事件
  那么 摘要含钩子标签、事件名与原因

场景: 信号死亡不因 continue 公告洗白
  测试:
    过滤: test_signal_death_with_continue_announcement_is_failure
    层级: 单元
  假设 钩子输出 continue 公告后死于信号
  当 钩子执行分类
  那么 状态为 Failed 且产出 HookFailed

场景: 数组语法错误消息含指引
  测试:
    过滤: test_array_syntax_error_names_single_section_rule
    层级: 单元
  当 配置 [[hooks.pre_tool_use]] 数组形态
  那么 错误消息含 "one hooks.<event> section" 指引（每个事件只允许一个段）

场景: 16 事件守卫测试同步新 unreachable 集
  测试:
    过滤: test_hook_event_unreachable_set_matches_rejection
    层级: 单元
  当 跑词表守卫测试
  那么 12 个可触发事件逐一有 dispatch face、4 个不可达事件逐一被拒配，
       两集不相交且并集等于全 16 事件

场景: feedback 面杂音 stdout 出公告诊断
  测试:
    过滤: test_post_tool_use_unparseable_stdout_diagnosed
    层级: 单元
  假设 post_tool_use hook 的 stdout 前置人类可读文本、决策 JSON 不可解析
  当 诊断谓词评估
  那么 诊断告警触发（can_feedback 面与 veto 面同享「stdout 不是决策公告」族，
    tracing 面与既有杂音 stdout 诊断同族）

场景: 词表外 decision 值出诊断
  测试:
    过滤: test_unknown_decision_value_diagnosed
    层级: 单元
  假设 veto 面 hook 输出 `{"decision":"deny"}`（词表外）
  当 interpret 按退出码分类为 Ran
  那么 诊断告警触发（tracing 面，静默丢弃退役；shadow 拼法/CC 别名不触发、
    零杠杆面不触发）

场景: 宿主 fire 上浮 TimedOut
  测试:
    过滤: test_host_event_surfaces_timed_out_hook
    层级: 单元
  假设 session_end hook 配 3s per-hook 帽且脚本 sleep 更久
  当 `fire_host_event` fire
  那么 返回 Err 携超时语义（trail 全记、调用方出警告行）

<!-- 来源: shadow-195-tui-input-multiline-editing -->
### Rule: shadow-195-tui-input-multiline-editing — 无归组场景收编（M3 全量搬定夺）


场景: Ctrl+Enter 插入新行
  测试:
    过滤: test_key_router_ctrl_enter_inserts_newline
    层级: 单元
  假设 输入为 "第一行" 且光标在末尾
  当 按 Ctrl+Enter（Enter+CONTROL 修饰）
  那么 缓冲变为 "第一行\n" 且产出 Newline 动作、光标在新行行首

场景: Alt+Enter 插入新行
  测试:
    过滤: test_key_router_alt_enter_inserts_newline
    层级: 单元
  假设 输入非空
  当 按 Alt+Enter（Enter+ALT 修饰）
  那么 产出 Newline 动作且缓冲插入换行

场景: 反斜杠兜底换行
  测试:
    过滤: test_enter_after_backslash_eats_backslash_inserts_newline
    层级: 单元
  假设 输入为 "第一行\\" 且光标在末尾
  当 按 Enter（无修饰）
  那么 反斜杠被移除、缓冲变为 "第一行\n" 且不产生 Submit

场景: 多行文本照常提交
  测试:
    过滤: test_key_router_enter_submits_multiline
    层级: 单元
  假设 输入为 "a\nb" 且无尾随反斜杠
  当 按 Enter
  那么 产出 Submit("a\nb")

场景: Ctrl+A 与 Ctrl+E 跳当前行行首行尾
  测试:
    过滤: test_line_edit_ctrl_a_ctrl_e_move_caret
    层级: 单元
  假设 输入为 "ab\ncd" 且光标在第二行 b 与 c 之间
  当 按 Ctrl+A
  那么 光标到第二行行首（字节偏移 3）
  当 再按 Ctrl+E
  那么 光标到缓冲末尾

场景: Ctrl+U 从光标删到当前行行首
  测试:
    过滤: test_line_edit_ctrl_u_kills_to_line_start
    层级: 单元
  假设 输入为 "ab\ncd" 且光标在第二行 d 之后
  当 按 Ctrl+U
  那么 第二行内容被删除、第一行 "ab" 与换行保留

场景: 行首按 Ctrl+U 为 no-op
  测试:
    过滤: test_line_edit_ctrl_u_noop_at_line_start
    层级: 单元
  假设 光标在任一硬行行首
  当 按 Ctrl+U
  那么 缓冲与光标不变

场景: 多行光标上下移动
  测试:
    过滤: test_line_edit_caret_up_down_between_lines
    层级: 单元
  假设 输入为 "ab\ncdef" 且光标在第二行 e 之后
  当 按 Up
  那么 光标到第一行（列夹紧到第一行行宽内）
  当 再按 Down
  那么 光标回到第二行

场景: 顶行按 Up 产出历史动作
  测试:
    过滤: test_key_router_top_line_up_yields_history_previous
    层级: 单元
  假设 光标在第一硬行
  当 按 Up
  那么 产出 HistoryPrevious 且缓冲不变

场景: 底行按 Down 产出历史动作
  测试:
    过滤: test_key_router_bottom_line_down_yields_history_next
    层级: 单元
  假设 光标在最后硬行
  当 按 Down
  那么 产出 HistoryNext 且缓冲不变

场景: 补全菜单开着时箭头仍归菜单
  测试:
    过滤: test_arrow_keys_owned_by_completion_menu
    层级: 单元
  假设 补全菜单处于打开状态
  当 按 Up / Down
  那么 产出菜单导航动作且不产出 CaretUp/CaretDown/HistoryPrevious/HistoryNext

场景: 滚轮滚动时间线
  测试:
    过滤: test_wheel_scroll_scrolls_timeline
    层级: 单元
  假设 会话时间线可滚动
  当 到达 ScrollUp 鼠标事件
  那么 时间线上滚一行且输入栏与历史导航态不变

场景: mouse capture 启停对称恢复
  测试:
    过滤: test_terminal_guard_restores_mouse_capture
    层级: 守卫
  假设 TerminalGuard 进入
  当 guard drop 或显式 restore
  那么 EnableMouseCapture 与 DisableMouseCapture 恰好各执行一次且先于 raw mode 退出序中的既有恢复面

场景: PageUp/PageDown 保持滚动
  测试:
    过滤: test_key_router_page_keys_still_scroll
    层级: 单元
  假设 任意输入态
  当 按 PageUp / PageDown
  那么 产出 Scroll(-5) / Scroll(5)

场景: Ctrl+J 别名换行
  测试:
    过滤: test_key_router_ctrl_j_inserts_newline
    层级: 单元
  假设 任意输入态
  当 按 Ctrl+J（legacy 终端的 Ctrl+Enter 退化形态）
  那么 产出 Newline 动作且纯 j 仍产出 Char(j)

场景: 松键事件不产生动作
  测试:
    过滤: test_key_router_release_event_inert
    层级: 单元
  假设 kitty 协议终端报告 Release 半事件
  当 到达 Enter 或字符键的 Release
  那么 产出 None（不提交、不插入）而 Repeat 仍产出编辑动作
  <!-- lint-ack: verification-metadata-suggestion — 绑定测试为纯 reducer 内存断言（单元），无真实外部 I/O；「终端报告」字样触发启发式误报（004/021/027 同例） -->

<!-- 来源: shadow-196-tui-prompt-history -->
### Rule: shadow-196-tui-prompt-history — 无归组场景收编（M3 全量搬定夺）


场景: 提交落盘历史条目
  测试:
    过滤: test_submit_appends_history_entry
    层级: 单元
  假设 项目 .shadow 目录可写
  当 提交 prompt "修复登录页"
  那么 history.jsonl 追加一行且 display 为 "修复登录页"、session 为当前会话 id

场景: slash 命令原文入史
  测试:
    过滤: test_slash_line_recorded_verbatim
    层级: 单元
  当 提交 "/init 补测试"
  那么 落盘 display 为 "/init 补测试"（skill 展开前的原文）

场景: bang 命令原文入史
  测试:
    过滤: test_bang_line_recorded_verbatim
    层级: 单元
  当 提交 "!cargo test -p shadow-core"
  那么 落盘 display 为该 bang 原文

场景: 超过 100 条修剪最旧
  测试:
    过滤: test_history_trimmed_to_100
    层级: 单元
  假设 history.jsonl 已有 100 条
  当 再提交一条
  那么 文件恰为 100 条且最旧一条被移除、最新一条在尾部

场景: 满员并发提交不丢条（2026-09-28 RO-4 修订新增；仅 unix——非 unix 无
  flock，该保证不存在，与 crate 单源 `FlockGuard` 的记档先例一致）
  测试:
    过滤: test_concurrent_full_history_appends_never_lose_entries
    层级: 单元
  假设 history.jsonl 已满 100 条且两个句柄并发提交
  当 双方完成写入
  那么 全部提交均在史、无一条被重写窗口吞掉

场景: 帽下与帽上混合并发提交不丢条（2026-09-28 bff91a2 复审 F-1 修订新增；
  仅 unix——锁降级面同上记档）
  测试:
    过滤: test_concurrent_mixed_history_appends_no_loss
    层级: 单元
  假设 history.jsonl 有 99 条且两个句柄并发提交（一方跨帽触发重写）
  当 双方完成写入
  那么 全部后继提交均在史（trim 只吃最旧的 seed——丢条窗回归必有缺席）

场景: Up 回填最近一条
  测试:
    过滤: test_up_recalls_most_recent_prompt
    层级: 单元
  假设 历史含条目且当前输入为空
  当 按 Up（空输入在唯一硬行，产出 HistoryPrevious）
  那么 输入缓冲回填为最近一条且光标在文本末尾

场景: 历史召回不打开补全菜单（2026-09-29 修订新增）
  测试:
    过滤: test_pty_up_recall_does_not_open_completion_menu
    层级: 集成
  假设 history.jsonl 最新条目为 `/` 开头命令、更早有一条普通文本（预置夹具）
  当 真机 pty 中按 Up 两次
  那么 第一次回填命令文本且补全菜单不出现（无 (n/total) 计数行）
  并且 第二次越过命令条目回填更早文本（导航不被菜单劫持）

场景: 编辑后召回不重开补全菜单（2026-09-29c 修订新增）
  测试:
    过滤: test_pty_recall_after_edit_does_not_reopen_completion_menu
    层级: 集成
  假设 history.jsonl 最新条目为 / 开头命令、召回前 120ms 防抖窗内恰有一次真实编辑（预置夹具）
  当 真机 pty 中键入 / 后立即按 Up、越过防抖窗后再按 Up
  那么 补全菜单全程不出现（无 (n/total) 计数行）
  并且 第二次 Up 越过命令条目回填更早文本（导航不被防抖唤醒重开的菜单劫持）

场景: 首按 Up 保存非空草稿
  测试:
    过滤: test_first_up_preserves_nonempty_draft
    层级: 单元
  假设 当前输入为 "草稿内容"
  当 按 Up
  那么 草稿被保存且输入回填为最近历史条目

场景: Down 越过最新条目恢复草稿
  测试:
    过滤: test_down_returns_to_preserved_draft
    层级: 单元
  假设 已从草稿翻入历史
  当 连按 Down 到索引 0 以下
  那么 输入恢复为保存的草稿

场景: 手动清空复位历史导航
  测试:
    过滤: test_history_nav_sync_input_resets_on_clear
    层级: 单元
  假设 已翻入历史且草稿已保存
  当 输入被手动清空（Backspace / Ctrl+U 后缓冲为空）
  那么 索引复位为草稿位（Up 重新从最新开始）且草稿丢弃（Down 不再恢复旧草稿）

场景: 空输入进入的历史无草稿位
  测试:
    过滤: test_down_past_newest_restores_empty_input
    层级: 单元
  假设 空输入起翻且未保存草稿
  当 连按 Down 越过最新条目
  那么 输入恢复为空且缓冲为空串

场景: 当前会话条目优先
  测试:
    过滤: test_current_session_entries_first
    层级: 单元
  假设 历史含本会话条目 A 与更早的其他会话条目 B
  当 首按 Up
  那么 回填 A（本会话条目先于更早的他会话条目）

场景: 损坏行跳过
  测试:
    过滤: test_history_reader_skips_corrupt_line
    层级: 单元
  假设 history.jsonl 中间夹一行非法 JSON
  当 读取历史列表
  那么 非法行被跳过、其余条目按序可用且读取不报错

场景: 文件缺失导航 no-op
  测试:
    过滤: test_history_missing_file_noop
    层级: 单元
  假设 .shadow/history.jsonl 不存在
  当 按 Up / Down
  那么 输入缓冲不变且无 panic

场景: 回填文本可编辑再提交
  测试:
    过滤: test_recalled_prompt_edits_and_resubmits
    层级: 单元
  假设 已回填一条历史
  当 编辑其文本后按 Enter
  那么 提交的是编辑后文本且新条目按原文落盘

场景: 连续相同提交不去重
  测试:
    过滤: test_consecutive_duplicate_submits_both_recorded
    层级: 单元
  当 连续两次提交同一文本
  那么 history.jsonl 出现两条该文本条目

场景: 回合尾收束臂使注入行可召回
  测试:
    过滤: test_injected_line_recallable_after_turn
    层级: 集成
  假设 回合中排队行已在工具边界注入并入史
  当 回合完成收束后按 Up
  那么 输入栏召回该注入行

场景: 回合中 Up 召回历史（2026-10-15 用户报告修复）
  测试:
    过滤: test_mid_turn_up_recalls_history
    层级: 集成
  假设 一回合正在运行（挂起网关保持运行态）且 history.jsonl 已有种子条目
  当 连按 Up
  那么 输入栏按最新优先逐条回填历史条目（本会话条目先行），
  不再映射为时间线滚动（PageUp/PageDown 与滚轮保持滚动，195）

场景: harness 唤起体不入输入历史（2026-10-22 用户报告修复）
  测试:
    过滤: test_harness_rewake_body_never_enters_prompt_history
    层级: 集成
  假设 项目本地层挂一个 blocking asyncrewake 的 stop 钩子
  当 操作者提交一回合且钩子完成以 system-reminder 包络体唤起新回合
  那么 唤起体作为回合送达模型（请求体含包络）且 history.jsonl 只含操作者原文
  并且 Up 输入栏不召回任何 <system-reminder> 文本

<!-- 来源: shadow-205-minimal-startup-profile -->
### Rule: shadow-205-minimal-startup-profile — 无归组场景收编（M3 全量搬定夺）


场景: --minimal 旗标折叠为 Minimal 剖面
  测试:
    过滤: test_minimal_flag_folds_to_startup_profile
    层级: 单元
  假设 `Cli` 解析到 --minimal 旗标
  当 dispatch 折叠启动剖面
  那么 产出 StartupProfile::Minimal 且共享装配函数收到 Minimal

场景: SHADOW_MINIMAL 环境变量等价
  测试:
    过滤: test_shadow_minimal_env_folds_to_startup_profile
    层级: 单元
  假设 进程环境含 SHADOW_MINIMAL=1 且命令行无 --minimal
  当 dispatch 折叠启动剖面
  那么 产出 StartupProfile::Minimal

场景: 旗标与环境变量 OR 语义
  测试:
    过滤: test_minimal_flag_and_env_are_or_semantics
    层级: 单元
  假设 四组启动形态分别仅旗标、仅环境变量、两者皆有、两者皆无
  当 dispatch 逐组折叠
  那么 前三组产出 Minimal 且最后一组产出 Full

场景: prompt 文本中的 --minimal 字样不触发
  测试:
    过滤: test_minimal_literal_in_prompt_does_not_trigger
    层级: 单元
  假设 run 子命令 prompt 文本含 "--minimal" 字样且命令行无该旗标、环境无该变量
  当 dispatch 折叠启动剖面
  那么 产出 StartupProfile::Full

场景: 会话头标记落盘
  测试:
    过滤: test_minimal_session_header_records_profile
    层级: 单元
  假设 以 Minimal 剖面（startup_profile="minimal"）新建会话
  当 会话 JSONL meta 落盘
  那么 startup_profile 字段值为 "minimal"

场景: 旧版本会话 resume 读回 Full 不破
  测试:
    过滤: test_resume_legacy_session_without_profile_field_is_full
    层级: 单元
  假设 一份缺 startup_profile 字段的旧版本会话 JSONL
  当 resume 还原
  那么 剖面为 Full 且会话可继续回放

场景: resume 按会话头标记还原
  测试:
    过滤: test_resume_profile_follows_session_header_not_flag
    层级: 单元
  假设 一份 startup_profile 为 "full" 的会话且本次启动携带 --minimal
  当 resume 还原
  那么 剖面为 Full 且进程零错误退出码零警告

场景: resume 种子落在组装装载去重集之后
  测试:
    过滤: test_resume_seed_lands_after_assembly_arms_lazy_dedup
    层级: 单元
  假设 受信项目会话含 LazyInstructionInjected 事件
  当 组装（apply_memory_instructions 装载 lazy 去重集）先于 resolve_session 种子
  那么 lazy_injected_count 为 1（种子进入已装载去重集，wire 前缀不因重复注入漂移）

场景: 分类启动失败零会话文件残留
  测试:
    过滤: test_run_classified_startup_failure_leaves_no_session_file
    层级: 集成
  假设 全局层配置含 memory.extract_every_n_turns = 0 的误配
  当 shadow run 以 fixture 启动
  那么 exit 2 且 .shadow/sessions 无任何会话文件（装配校验先于会话解析落盘，`store.create` 在校验通过后执行）

场景: fork-at-zero 继承剖面
  测试:
    过滤: test_fork_at_zero_inherits_profile
    层级: 单元
  假设 Minimal 剖面（startup_profile="minimal"）会话内执行 /clear
  当 新会话文件创建
  那么 新会话头 startup_profile 仍为 "minimal"

场景: fork 头解析单源坏词响报
  测试:
    过滤: test_fork_refuses_corrupt_parent_profile_loudly
    层级: 单元
  假设 父会话头 startup_profile 词 serde 不可分类
  当 fork 继承剖面
  那么 响报 Corrupt 且不静默落 Full（resume 同文件同拒，fork 与 resume 走同一严格头解析器；缺键旧头按 serde default 读 Full）

场景: bash 子进程环境剥除 SHADOW_MINIMAL
  测试:
    过滤: test_bash_child_env_strips_shadow_minimal
    层级: 单元
  假设 Minimal 会话进程环境含 SHADOW_MINIMAL=1
  当 bash 工具构造子进程 env
  那么 子进程 env 不含 SHADOW_MINIMAL 且其余继承项不变

场景: interactive 模式作用面以 Minimal 剖面装配
  测试:
    过滤: test_minimal_interactive_assembles_with_profile
    层级: 集成
  假设 shadow --minimal 以 startup_profile="minimal" 剖面启动 interactive TUI
  当 会话装配完成
  那么 共享装配函数收到 Minimal 且会话头 startup_profile 为 "minimal"

场景: run 以 Minimal 剖面装配
  测试:
    过滤: test_minimal_run_assembles_with_profile
    层级: 集成
  假设 shadow run --minimal "任务" 以 startup_profile="minimal" 剖面启动
  当 headless 会话装配完成
  那么 共享工厂收到 Minimal 且会话头 startup_profile 为 "minimal"

场景: rpc 以 Minimal 剖面折叠
  测试:
    过滤: test_minimal_rpc_folds_with_zero_persistence
    层级: 单元
  假设 shadow rpc --minimal 以 startup_profile="minimal" 剖面启动
  当 dispatch 折叠启动剖面
  那么 Minimal 折叠到达 rpc 调用且 rpc 不持久化任何会话文件（193 既有不变量；2026-09-17 实现期修订二：rpc 无会话文件故无头面，亦无空置穿层参数；2026-10-25 补齐：组装层消费已由本规则后续三场景落地，不再是悬空承诺）

场景: Minimal 下 headless 扩展装配全关
  测试:
    过滤: test_minimal_headless_wiring_closes_every_extension_face
    层级: 单元
  假设 Minimal 剖面且配置声明了 MCP 服务器、[lsp.servers] 与可加载的 Lua 脚本
  当 共享扩展装配阶段（wire_headless，run / rpc / serve 共用）执行完成
  那么 最终工具表恰为核心六件（bash/read/edit/write/glob/grep），web_search/web_fetch/lsp/Lua 脚本工具零注册，MCP 零尝试、LSP 管理器零构造

场景: Full 下 headless 扩展装配全留
  测试:
    过滤: test_full_headless_wiring_keeps_every_extension_face
    层级: 单元
  假设 同一配置夹具以 Full 剖面装配
  当 共享扩展装配阶段执行完成
  那么 web_search、web_fetch、lsp 与 Lua 脚本工具均注册，MCP 接线确有尝试且 LSP 管理器存在（上一条的证伪对偶：门控若对两面同时关闭会在此变红）

场景: 扩展门控只读剖面
  测试:
    过滤: test_minimal_skips_lsp_faces
    层级: 守卫
  假设 crates/shadow-cli/src/assembly/extensions.rs 生产段源码
  当 检查 extension_gates_open 的实现
  那么 该谓词体恰为 !faces.profile.is_minimal()，且不存在任何按入口分叉的门控枚举（MinimalGate 已删除——它正是 rpc 面漂出 207 两代的机制）

场景: 非会话子命令拒绝 --minimal
  测试:
    过滤: test_minimal_flag_rejected_on_non_session_modes
    层级: 集成
  假设 shadow doctor --minimal 启动
  当 dispatch 校验全局旗标
  那么 exit 2 且诊断点名 --minimal 与 doctor 模式（--debug 拒绝先例；config/doctor/reload/audit/mcp 同清单，serve 清单不含 --minimal 照常接受）

场景: serve 以 Minimal 剖面装配
  测试:
    过滤: test_serve_assembles_with_minimal_profile
    层级: 集成
  假设 shadow serve 以 Minimal 剖面（startup_profile="minimal"）启动
  当 驱动装配完成
  那么 assemble_driver 收到 Minimal 且该实例派生的会话头 startup_profile 为 "minimal"
  并且 `debug` 旗标在 serve 下仍被拒绝的既有先例不变

场景: TUI 状态栏显示极简标记
  测试:
    过滤: test_minimal_tui_status_bar_shows_marker
    层级: 单元
  假设 Minimal 剖面 interactive 会话启动
  当 状态栏渲染完成
  那么 minimal 标记紧邻 permission mode 段显示且 Full 剖面同位置零标记

场景: 状态栏 minimal 标记让位阶梯已退役（212 接管）
  测试:
    过滤: test_footer_minimal_marker_always_visible
    层级: 单元
  假设 30 列终端与满窗 ctx 的 Minimal 会话（contract-131 最宽紧凑地板 17 列之下由 212
    原子换行接管）
  当 状态栏渲染完成
  那么 minimal 标记恒显不让位（整段换行、model+ctx 保持完整）
    （[205 修订 2026-09-25 复审] 原场景「先于硬地板让位」钉的是合约 212 已退役的
    205 让位阶梯，其选择器 `test_minimal_marker_yields_to_hard_floor_at_narrow_width`
    从未落地全仓零匹配——归真为 212 的反行为钉定测试；重引入让位即违 212）

场景: 会话中 resume 切换重注入剖面标记
  测试:
    过滤: test_resume_switch_repoints_profile_marker
    层级: 单元
  假设 Full 启动的 TUI 中切换到 minimal 头会话
  当 resume_into_session 完成种子
  那么 model.startup_profile 重指向目标会话头剖面（标记与会话实况一致）

场景: WebUI 会话界面显示极简标记
  测试:
    过滤: test_minimal_webui_shows_marker
    层级: 集成
  假设 shadow serve --minimal 且客户端打开 WebUI 会话
  当 会话界面渲染完成
  那么 会话头显示 minimal 标记且 Full 剖面 serve 同位置零标记

场景: Full 剖面装配输出逐字节不变
  测试:
    过滤: test_full_profile_assembly_is_byte_identical
    层级: 单元
  假设 同一项目夹具以 Full 剖面装配
  当 对比系统提示词组合输出、工具清单、hooks 注册三面与现状基线快照
  那么 三面均逐字节相同
  <!-- lint-ack: verification-metadata-suggestion — 纯内存装配函数 golden 对比，替身不适用 -->
<!-- lint-ack: bdd-rule-grouping — 平铺场景结构与 202-204 既有合约一致，剖面行为无需 Rule 提升面 -->

<!-- 来源: shadow-207-minimal-discovery-gates -->
### Rule: shadow-207-minimal-discovery-gates — 无归组场景收编（M3 全量搬定夺）


场景: Minimal 指令发现短路
  测试:
    过滤: test_minimal_short_circuits_instruction_discovery
    层级: 单元
  假设 Minimal 剖面且项目夹具含 .shadow 指令文件与 AGENTS.md
  当 `shadow-cli/src/run.rs` 装配层的会话装配完成
  那么 discover_project_context 返回空层且 InstructionLoader 零构造

场景: Minimal 记忆全链禁用
  测试:
    过滤: test_minimal_disables_memory_pipeline
    层级: 单元
  假设 Minimal 剖面且 .shadow/memory 存在已有记忆文件
  当 会话运行多回合后收集事件流
  那么 memory resolver 返回禁用语义、MemoryRecallInjected 与 DreamStarted/DreamFinished 零产出、记忆文件零改动

场景: Minimal skills 层空且补全菜单技能区空
  测试:
    过滤: test_minimal_empty_skills_layer_completion_empty
    层级: 单元
  假设 Minimal 剖面且项目含 .shadow/skills 技能
  当 会话装配完成并展开补全菜单
  那么 `skills_layer_with_diagnostics` 层文本为空、SkillLoader 零调用且补全菜单技能区零条目

场景: Minimal 命令面按剖面过滤被禁功能域
  测试:
    过滤: test_minimal_command_surface_filtered
    层级: 单元
  假设 Minimal 剖面会话展开补全菜单
  当 列出全部斜杠条目
  那么 不含 /dream、/remember、/mcp 且命令面按剖面过滤经 HOST_SLASH_TABLE 与 Builtin 注册面的 StartupProfile 单点过滤生效
  并且 含保留集 /status /help /compact /effort /rewind /clear /resume /exit

场景: Minimal 硬敲被禁命令报未知命令
  测试:
    过滤: test_minimal_disabled_commands_dispatch_unknown
    层级: 单元
  假设 Minimal 会话分别提交 /dream、/remember、/mcp
  当 dispatch 逐条执行
  那么 三条均报与未注册命令一致的未知命令错误、记忆零读写、零 MCP 进程

场景: Full 命令面全量不变
  测试:
    过滤: test_full_profile_command_surface_intact
    层级: 单元
  假设 Full 剖面会话展开补全菜单并提交 /dream /remember /mcp
  当 对比命令条目集与命令执行路径
  那么 与现状基线快照逐字节相同且三条命令照常可达

场景: 会话内 resume 不改命令面裁决
  测试:
    过滤: test_resume_swap_keeps_command_face_on_boot_profile
    层级: 单元
  假设 命令面剖面与状态栏 marker 刻意相左（双向）
  当 提交 /remember
  那么 Minimal 面报未知命令、Full 面跑真实臂（None recaller 报禁用文本），两向均不出现成功形假回执

场景: Minimal agents 目录跳过且子代理不可派生
  测试:
    过滤: test_minimal_skips_agent_dirs_no_subagent
    层级: 单元
  假设 Minimal 剖面且项目含 .shadow/agents 自定义代理
  当 会话装配完成且模型发起 task 工具调用
  那么 `AgentLoader` 目录源零加载、task 零注册且派生请求报未知工具错误

场景: Minimal hooks 零注册
  测试:
    过滤: test_minimal_hooks_disabled_all
    层级: 单元
  假设 Minimal 剖面且 shadow.toml 配置了 hooks
  当 hooks_from_config 组装完成
  那么 disable_all(true) 生效且任一 HookEvent 派发零执行

场景: Minimal MCP 零装配
  测试:
    过滤: test_minimal_skips_mcp_wiring
    层级: 单元
  假设 Minimal 剖面且 shadow.toml 配置了 [mcp.servers]
  当 会话装配完成
  那么 start_mcp_background_wiring 零调用、MCP 进程零 spawn、工具清单无 MCP 工具且无提示词重组合

场景: Minimal LSP 零装配
  测试:
    过滤: test_minimal_skips_lsp_faces
    层级: 单元
  假设 Minimal 剖面且 shadow.toml 配置了 [lsp.servers]
  当 会话装配完成
  那么 attach_lsp_faces 零调用、LSP server 进程零 spawn 且 LspDiagnosticsInjected 零产出

场景: Minimal Lua 视同关闭
  测试:
    过滤: test_minimal_treats_experimental_lua_off
    层级: 单元
  假设 Minimal 剖面且 experimental_lua flag 为开
  当 工具注册表装配完成
  那么 无 Lua 工具注册

场景: Minimal 凭据 env 链存活（keyring 已退役）
  测试:
    过滤: test_minimal_skips_keyring_env_chain_works
    层级: 单元
  假设 Minimal 剖面且 provider 凭据经环境变量提供
  当 会话装配并发起一轮 provider 请求
  那么 请求按 env 凭据正常发出（keyring 来源已退役，无槽位可读取）

场景: Minimal 缺凭据时启动期显式报错
  测试:
    过滤: test_minimal_missing_credentials_error_explicit
    层级: 单元
  假设 Minimal 剖面且环境变量与配置键均无凭据
  当 会话装配请求 provider 凭据
  那么 报凭据缺失显式错误（启动期，措辞不含 keyring）且 Full 剖面保持延迟到请求时

场景: Minimal 后台预取不启动
  测试:
    过滤: test_minimal_skips_background_prefetch
    层级: 单元
  假设 Minimal 剖面会话启动
  当 启动期后台任务清点完成
  那么 title 生成与配置热重载 watcher 两任务零启动

场景: Minimal 下 /compact 照常工作
  测试:
    过滤: test_minimal_compact_works
    层级: 单元
  假设 Minimal 会话已有可压缩历史
  当 执行 /compact
  那么 压缩完成且 summary 按现有 027 语义落盘；auto-compact 与 partial-compact（198-201）走同一保留路径

场景: 压缩后重组沿用 Minimal 剖面
  测试:
    过滤: test_post_compact_reassembly_keeps_minimal
    层级: 单元
  假设 Minimal 会话完成一次压缩
  当 压缩后重组系统提示词
  那么 重组输出仍为 baseline-minimal + CWD/Date 形态且发现器零调用

场景: Minimal 与 untrusted Full 的发现差异面
  测试:
    过滤: test_minimal_trusted_equals_untrusted_layers
    层级: 单元
  假设 同一 trusted 项目夹具分别以 Minimal 与 untrusted Full 装配
  当 对比两者发现层文本
  那么 Minimal trusted 与 untrusted Full 的发现层均为空文本
  <!-- lint-ack: verification-metadata-suggestion — 双夹具内存装配对比，替身不适用 -->

场景: Full 剖面四装配路径行为不变
  测试:
    过滤: test_full_profile_four_assembly_paths_intact
    层级: 单元
  假设 同一项目夹具以 Full 剖面装配且配置了 hooks/mcp/lsp/memory
  当 装配完成
  那么 hooks 注册、MCP 连接、LSP 装配、记忆装配四路径与现状基线快照逐字节相同
<!-- lint-ack: bdd-rule-grouping — 平铺场景结构与 202-204 既有合约一致，闸门面行为无需 Rule 提升面 -->

<!-- 来源: shadow-223-tui-queued-input -->
### Rule: shadow-223-tui-queued-input — 无归组场景收编（M3 全量搬定夺）


场景: 回合中键入缓冲进输入栏（critical）
  标签: critical
  测试:
    过滤: test_mid_turn_typing_buffers_into_prompt
    层级: 集成
  假设 一回合正在运行（挂起网关保持运行态）
  当 键入整段文本 "fix the bug"
  那么 输入栏显示 "fix the bug"
  并且 回合仍处运行态

场景: 运行中 Enter 入队且不中断（critical）
  标签: critical
  测试:
    过滤: test_mid_turn_enter_enqueues_without_interrupt
    层级: 集成
  假设 一回合正在运行
  当 键入 "check the tests" 并按 Enter
  那么 输入栏清空且排队预览显示 1 条
  并且 回合仍处运行态且无中断标记

场景: 排队预览渲染于输入栏下方带区
  测试:
    过滤: test_queue_preview_renders_below_input
    层级: 单元
  假设 运行中已入队 2 条
  当 渲染一帧
  那么 输入栏与 footer 状态栏之间的带区显示排队计数与最新条文本
  并且 输入栏与 footer 状态栏逐行可见无遮盖

场景: 回合结束队首自动发出（critical）
  标签: critical
  测试:
    过滤: test_queued_prompt_autosubmits_after_turn
    层级: 集成
  假设 运行中已入队 "summarize results"
  当 运行回合完成
  那么 下一回合以 "summarize results" 作为用户消息启动
  并且 排队预览归零

场景: 多条排队 FIFO 逐条发出
  测试:
    过滤: test_multiple_queued_prompts_drain_fifo
    层级: 集成
  假设 运行中依次入队 "first task" 与 "second task"
  当 回合完成且两行相继排水
  那么 先以 "first task" 开启回合后以 "second task" 开启回合

场景: 排队命令行按命令路由排水
  测试:
    过滤: test_queued_command_line_routes_as_command
    层级: 集成
  假设 运行中已入队 "/status"
  当 运行回合完成
  那么 排水行按斜杠命令路由执行状态面板而非作为 prompt 发给模型

场景: Esc 中断时队列回填输入栏（critical）
  标签: critical
  测试:
    过滤: test_interrupt_restores_queue_into_prompt
    层级: 集成
  假设 运行中已入队 "alpha" 与 "beta"
  当 按 Esc 中断回合
  那么 回合终止且输入栏为 "alpha\nbeta" 且光标位于文本尾
  并且 排队预览消失

场景: idle-only 命令拒绝入队
  测试:
    过滤: test_busy_refusal_command_rejected_from_queue
    层级: 集成
  假设 一回合正在运行
  当 键入 "/resume" 并按 Enter
  那么 显示 "resume waits for the current turn to finish" 提示
  并且 "/resume" 保留在输入栏且队列计数不变

场景: 运行中空行 Enter 不入队
  测试:
    过滤: test_mid_turn_blank_enter_ignored
    层级: 集成
  假设 一回合正在运行
  当 输入栏为空时按 Enter
  那么 队列计数不变且输入栏保持空

场景: 运行中键入不打开补全菜单
  测试:
    过滤: test_mid_turn_typing_does_not_open_completion_menu
    层级: 集成
  假设 一回合正在运行
  当 键入文本 "/sta"
  那么 补全菜单不出现且文本照常缓冲进输入栏

场景: 无队列时中断行为不变（197 回归）
  测试:
    过滤: test_interrupt_without_queue_unchanged
    层级: 集成
  假设 一回合正在运行且队列为空
  当 按 Esc
  那么 回合中断且输入栏内容保持不变

场景: 排水命令行后队列继续排空（critical）
  标签: critical
  测试:
    过滤: test_command_drain_keeps_draining_queue
    层级: 集成
  假设 运行中已依次入队 "/status" 与 "follow up"
  当 运行回合完成且 "/status" 按命令路由执行
  那么 "follow up" 无需用户操作即作为下一回合发出
  并且 排队预览归零回归 idle

场景: 回合失败队列回填不排水且保留草稿
  测试:
    过滤: test_queue_restore_keeps_draft
    层级: 单元
  假设 队列已有排队行且编辑栏存在未提交草稿
  当 失败/中断回填触发
  那么 队列清空且编辑栏为「队列行在前、草稿在后」的换行拼接
  并且 光标位于文本尾

场景: 补全菜单不随回合结束自开
  测试:
    过滤: test_mid_turn_typing_does_not_open_completion_menu
    层级: 集成
  假设 idle 键入开启回合（补全脏标记已武装）且回合中键入斜杠前缀草稿
  当 回合完成回到 idle 并越过补全去抖窗
  那么 补全菜单不出现且 Up/Down 保持历史走查语义

场景: 预览截断按显示宽度
  测试:
    过滤: test_queue_preview_truncates_by_display_width
    层级: 单元
  假设 排队最新条为超宽 CJK 文本
  当 渲染一帧
  那么 预览行显示宽度不超过终端列数且计数前缀与截断标记可见

场景: 短屏排队预览让位
  测试:
    过滤: test_queue_preview_yields_on_eight_row_terminal
    层级: 单元
  假设 终端恰 8 行且已入队 1 条
  当 渲染一帧
  那么 预览行不渲染且 footer 状态行与输入栏逐行完好

<!-- 来源: shadow-233-resource-profile -->
### Rule: proc-sampling — /proc 采样器

场景: 采样行解析全字段
  测试:
    过滤: test_sampler_parses_proc_sample_fields
    层级: 集成
  假设 注入字段齐全的 /proc 样本文本
  当 采样器解析该文本
  那么 rss_kb、utime、stime、rchar、wchar、read_bytes、write_bytes、threads、fds
    全部解析为记录值
  并且 解析值与样本常量逐字段相等

场景: 畸形与缺字段容错
  测试:
    过滤: test_sampler_tolerates_malformed_proc
    层级: 集成
  假设 注入缺行或含非数字段的 /proc 文本
  当 采样器解析该文本
  那么 缺失字段产出 None 且不 panic
  并且 可解析字段仍返回记录值

场景: CPU 单核百分比换算
  测试:
    过滤: test_cpu_percent_from_tick_delta
    层级: 集成
  假设 两次采样 tick 差为 "100"、CLK_TCK 为 "100"、间隔 "2" 秒
  当 换算 CPU 百分比
  那么 结果为 "50.0"

场景: 平台门分支
  测试:
    过滤: test_platform_gate_linux_or_unsupported
    层级: 集成
  假设 构建目标为任意平台
  当 调用采样入口
  那么 linux 上返回采样值
  并且 其余平台返回 Unsupported 且编译通过

<!-- 来源: shadow-233-resource-profile -->
### Rule: gates-summary — 稳态门禁与 summary

场景: 稳态窗取静默末段
  测试:
    过滤: test_summary_steady_window_uses_idle_tail
    层级: 集成
  假设 采样序列含 turn 相位高峰与 idle 相位平稳段
  当 计算 summary
  那么 稳态统计只取静默窗末 "60" 秒采样集
  并且 turn 相位峰值不出现在稳态统计

场景: 稳态 RSS 超门判 FAIL
  测试:
    过滤: test_gate_rss_fails_over_budget
    层级: 集成
  假设 稳态 RSS 为 "70000" KB
  当 门禁判定
  那么 结果为 FAIL 且门行标明 "61440" KB 预算（2026-10-19 随硬上限 50MB→60MB 同步上调）

场景: 稳态 RSS 达标判 PASS
  测试:
    过滤: test_gate_rss_passes_within_budget
    层级: 集成
  假设 稳态 RSS 为 "40000" KB
  当 门禁判定
  那么 结果为 PASS

场景: 稳态 CPU 超门判 FAIL
  测试:
    过滤: test_gate_cpu_fails_over_four_percent
    层级: 集成
  假设 稳态 CPU 为 "7.5" %
  当 门禁判定
  那么 结果为 FAIL 且门行标明 "4" % 预算

场景: 静默写盘超门判 FAIL
  测试:
    过滤: test_gate_steady_write_fails_over_budget
    层级: 集成
  假设 静默窗写盘速率为 "256" KB/min
  当 门禁判定
  那么 结果为 FAIL 且门行标明 "128" KB/min 预算

场景: 峰值只上报不设门
  测试:
    过滤: test_summary_reports_peaks_without_gating
    层级: 集成
  假设 采样序列含 RSS 峰值超过稳态预算
  当 输出 summary
  那么 峰值出现在报告行
  并且 判定结果不因峰值翻转

场景: 增长斜率报告
  测试:
    过滤: test_summary_reports_growth_slope
    层级: 集成
  假设 首静默窗稳态 "40000" KB、末静默窗稳态 "46000" KB
  当 输出 summary
  那么 报告含两窗差值 "6000" KB 的增长行

<!-- 来源: shadow-233-resource-profile -->
### Rule: mock-provider — mock 供给面

场景: 文本回合应答
  测试:
    过滤: test_mock_serves_text_turn
    替身: axum 进程内 mock（无外部服务）
    层级: 集成
  假设 mock server 已绑定回环临时端口
  当 openai 兼容客户端连续提交 "20" 次 `/chat/completions` 子请求（无 task 工具声明）
  那么 前 "19" 次响应各含 bash 大输出工具调用
  并且 第 "20" 次响应含脚本化助手文本且 HTTP "200"

场景: 工具调用脚本轮换
  测试:
    过滤: test_mock_rotates_tool_call_script
    替身: axum 进程内 mock（无外部服务）
    层级: 集成
  假设 脚本序列为 task、bash 大输出、bash 大输出、task、文本收尾
  当 连续提交 "5" 次父请求（携 task 工具声明）与 "1" 次子请求（无 tools 声明）
  那么 第 "1" 次与第 "4" 次响应含 task 工具调用
  并且 第 "2" 次与第 "3" 次响应含 bash 大输出调用
  并且 父第 "5" 次与子请求均纯文本收尾

场景: 畸形请求拒绝
  测试:
    过滤: test_mock_rejects_malformed_request
    层级: 集成
  假设 mock server 在跑
  当 提交缺失 messages 字段的请求体
  那么 响应状态码为 "400"

场景: 回环临时端口绑定
  测试:
    过滤: test_mock_binds_ephemeral_loopback
    层级: 集成
  当 启动 mock server
  那么 监听地址为 127.0.0.1 且端口为 "0" 系统分配
  并且 实际绑定地址暴露给驱动面

<!-- 来源: shadow-233-resource-profile -->
### Rule: soak-drivers — 双驱动面

场景: 进程内面缩尺冒烟
  测试:
    过滤: test_inprocess_face_smoke_drives_turns
    层级: 集成
  假设 mock server 与临时工作目录就绪
  当 进程内面驱动 "3" 回合并逐回合采样
  那么 每回合产出 turn_completed 且采样序列非空
  并且 结束后 Model 弃置无 panic

场景: 子进程面缩尺冒烟
  测试:
    过滤: test_child_face_smoke_spawns_and_samples
    层级: 集成
  假设 mock server、临时 SHADOW_HOME 与项目 shadow.toml 就绪
  当 子进程以 rpc 模式孵化并驱动 "3" 回合
  那么 /proc 净采样序列非空且子进程回合完成
  并且 孵化参数含 "--no-approve"

场景: 全栈面缩尺冒烟
  测试:
    过滤: test_interactive_face_smoke_spawns_and_samples
    替身: script pty + axum 进程内 mock（无外部服务）
    层级: 集成
  假设 mock server 与临时项目目录就绪且目录含 agent 定义
  当 真二进制以 interactive TUI 经 pty 孵化并排队喂入 "2" 回合提示
  那么 pty 输出被持续排水且采样序列非空
  并且 退出臂收尸后无残留进程

场景: 相位标签翻转
  测试:
    过滤: test_phase_tags_follow_turn_boundaries
    层级: 集成
  假设 驱动面依次经历回合与静默段
  当 读取采样序列
  那么 回合期间相位为 turn、静默期间为 idle
  并且 边界对齐回合完成点

场景: 长跑本体带 ignore 且常规用例非 ignore
  测试:
    过滤: test_structural_soak_entry_ignored
    层级: 集成
  假设 测试目标源文件在 `tests/profile/` 下
  当 结构守卫扫描属性行
  那么 长跑入口函数携带 #[ignore]
  并且 正常用例函数不带 #[ignore]

场景: 测量协议环境覆盖
  测试:
    过滤: test_soak_env_overrides_scale_workload
    替身: 进程内环境变量注入（无外部服务）
    层级: 集成
  假设 环境含 `SHADOW_SOAK_TURNS` 为 "5"、`SHADOW_SOAK_IDLE_SECONDS` 为 "2"
  当 驱动面在 `timeout 900` 壳层预算内装载测量协议配置
  那么 回合数按 "5" 缩放
  并且 静默时长按 "2" 秒缩放

场景: 采样 JSONL 回读
  测试:
    过滤: test_samples_jsonl_roundtrip
    层级: 集成
  假设 一次缩尺采样已落盘 samples.jsonl
  当 回读该文件重算 summary
  那么 回读 summary 与内存 summary 逐字段一致

场景: 预算超限中止
  测试:
    过滤: test_soak_budget_timeout_marks_partial
    层级: 集成
  假设 时间预算设为极小值
  当 长跑触达预算上限
  那么 驱动中止且报告标 partial
  并且 不再孵化后续回合

场景: 子进程收尸足迹归零
  测试:
    过滤: test_child_face_reaps_process_on_exit
    层级: 集成
  假设 子进程面缩尺冒烟已结束
  当 驱动面执行收尸臂
  那么 子进程已退出且无同名残留进程

场景: 门禁 FAIL 非零退出
  测试:
    过滤: test_soak_fails_when_gate_fails
    层级: 集成
  假设 注入超预算的合成采样序列
  当 报告器出 summary
  那么 报告器返回失败且逐门 FAIL 行在场

<!-- 来源: shadow-233-resource-profile -->
### Rule: doc-truth — 指标归真

场景: PRD 内存指标修订为 60MB
  测试:
    过滤: test_prd_memory_metric_line_60mb
    层级: 集成
  假设 硬上限为 "60MB"（2026-10-19 定夺，旧 "50MB" 与更早的 "80MB" 均作废）
  并且 仓库工作树就绪
  当 结构守卫扫描 doc/prd.md 与 doc/hld.md
  那么 REQ-SHADOW-005 的 statement 与 acceptance 携 "60MB"
  并且 两份文档不再有 "50MB" / "80MB" 旧指标残行（本 capability 保留对退役值的援引，不计残行）

场景: 全局分配器钉定在场
  测试:
    过滤: test_structural_global_allocator_pinned
    层级: 集成
  假设 仓库工作树就绪
  当 结构守卫扫描 crates/shadow-cli/src/main.rs
  那么 入口携带 #[global_allocator] 且分配器为 mimalloc `MiMalloc`

<!-- 来源: REQ-SHADOW-040-CLI -->
### Rule: vault-cli-face — vault 管理命令组与 run 注入

场景: set 后 get 只出元数据
  测试:
    过滤: test_vault_cli_get_prints_metadata_only
    层级: 单元
    包: shadow-cli
  假设 项目库 set 条目值 "s3cret-value"
  当 执行 vault get <name>
  Then 输出含存在/scope/名称/长度元数据且值字节零出现（输出：元数据行可读、明文零泄漏）

场景: run 注入子进程且 shadow 零打印
  测试:
    过滤: test_vault_run_injects_env_without_echo
    层级: 单元
    包: shadow-cli
  假设 库含条目 k 且执行 `vault run --env k -- <打印环境变量的探针命令>`
  当 子进程运行
  Then 子进程读到注入值且 shadow 自身输出不含值（输出：仅子进程侧可见）

场景: run 未知名分类失败
  测试:
    过滤: test_vault_run_unknown_name_fails
    层级: 单元
    包: shadow-cli
  假设 库无条目 missing
  当 执行 `vault run --env missing -- true`
  Then 非零退出且错误含引用名、探针命令未启动（输出：错误行点名 missing）

场景: --global 选用户库
  测试:
    过滤: test_vault_cli_global_scope_selection
    层级: 单元
    包: shadow-cli
  假设 分别对默认库与 --global 库 set 同名不同值条目
  当 list 全量
  Then 两 scope 条目分列且互不串库（输出：scope 列正确）

场景: 冻结契约收录 vault 面
  测试:
    过滤: test_cli_contract_includes_vault_command
    层级: 单元
    包: shadow-cli
  假设 contract 回归对账
  当 比较冻结快照与 live 面
  Then vault 顶层命令在册且嵌套面不进快照（输出：零 drift）

场景: serve token 引用装配解析
  测试:
    过滤: test_serve_token_vault_reference_resolved_at_assembly
    层级: 单元
    包: shadow-cli
  假设 serve token 配置为 vault 引用且注入解析器含该条目
  当 组装 serve 状态
  Then TokenAuth 持解析值；缺条目时启动被含引用名错误拒绝（输出：装配面两态可观测）

场景: 启动有库提示可跳过
  测试:
    过滤: test_vault_startup_prompt_skippable
    层级: 单元
    包: shadow-cli
  假设 存在用户级 vault 库且启动输入选择跳过
  当 装配会话
  Then 会话以锁定态继续且零条目数据出现、装配零阻塞（输出：跳过路径可观测）

场景: 非交互自动化写入与读取
  测试:
    过滤: test_vault_cli_noninteractive_automation_roundtrip
    层级: 集成
    包: shadow-cli
  假设 非 tty 环境设 SHADOW_VAULT_PASSPHRASE 且条目值经管道进入 stdin
  当 执行 vault set 后 vault get，再以缺 env 前提重复 get
  Then set/get 均成功且 get 仅出元数据、值字节零出现；缺 env 臂得点名 env 通道的分类错误而非 ioctl 原文（输出：元数据行与错误行可区分）

场景: 项目库 gitignore 守卫写入
  测试:
    过滤: test_vault_set_project_gitignore_guard
    层级: 单元
    包: shadow-cli
  假设 项目 .gitignore 已有其他行时执行项目库 set
  当 落盘成功
  Then .gitignore 增补 vault 路径行且既有行保留、重复 set 幂等单行、user 库零触碰、无 .gitignore 新建即含该行（输出：文件行可断言）

场景: 启动检测未 ignore 项目库告警
  测试:
    过滤: test_vault_startup_unignored_project_vault_warns
    层级: 单元
    包: shadow-cli
  假设 项目库文件存在于 git 工作树且 .gitignore 无覆盖行
  当 启动装配检测
  Then 出点名 .gitignore 的告警；精确行/目录行/glob 行与 .shadow 嵌套 ignore 任一覆盖即静默，非 git 工作树与库缺失亦静默（输出：告警与静默两态可区分）

<!-- 来源: REQ-SHADOW-041-CLI（asyncrewake v2 唤起投递面） -->
### Rule: asyncrewake-wakeup — 装配映射、退出收割与条件唤起

场景: 装配映射第三态（critical）
  标签: critical
  测试:
    过滤: test_asyncrewake_mode_assembly_mapping
    层级: 单元
  假设 配置 hook 条目 mode 为 asyncrewake
  当 装配 hook 规格
  Then 运行时执行态为 AsyncRewake

场景: run 退出收割落事件不唤起
  测试:
    过滤: test_run_exit_harvest_persists_rewake_events
    层级: 集成
  假设 run 会话派发 asyncrewake 钩子且后台完成于退出前
  当 退出收割批执行
  Then 全部通告落 HookRewake 事件且无任何唤起行为

场景: 空闲 blocking 通告自动开新回合
  测试:
    过滤: test_idle_rewake_blocking_opens_new_turn
    层级: 集成
  假设 interactive 会话空闲且收到 blocking 通告
  当 排水臂处理
  Then 以 system-reminder 包络体为输入走用户提交同路径开新回合

场景: 忙碌 blocking 通告回合边界注入
  测试:
    过滤: test_busy_rewake_injects_reminder_at_tool_boundary
    层级: 集成
  假设 interactive 会话回合进行中收到 blocking 通告
  当 回合到达下一工具边界
  Then system-reminder 包络体经排队注入面进入当前回合

场景: 连续帽第 4 跳降级
  测试:
    过滤: test_rewake_chain_cap_degrades_fourth_hop
    层级: 集成
  假设 连续 3 次纯由 rewake 链式唤起的回合后第 4 条 blocking 通告到达
  当 排水臂处理
  Then 仅落事件与诊断行点名、不开新回合

场景: 用户输入重置连续帽
  测试:
    过滤: test_user_input_resets_rewake_chain_cap
    层级: 集成
  假设 连续计数非零
  当 用户提交输入
  Then 计数归零且后续 blocking 通告恢复正常唤起

场景: delegation 完成与钩子共享唤起连续帽
  测试:
    过滤: test_delegation_wake_cap_defers_until_reset
    层级: 单元
    包: shadow-cli
  假设 连续唤起计数已达帽且 runner 完成队列非空
  当 空闲唤起排水臂处理
  Then 不取队列、不开新回合、出点名延后数量的告警（每唤起一次一条）；计数复位后恢复取投，空队列永远静默

场景: 用户提交补投超帽延后的 delegation 完成（结构守卫）
  测试:
    过滤: test_delegation_completions_share_rewake_chain_cap
    层级: 单元
    包: shadow-cli
  假设 链帽拒过的完成仍在 runner 持久队列
  当 用户提交真实输入（连续帽归零处）
  Then 提交臂即取队列并将完成体排在用户回合后投递；源码钉死：空闲臂帽门先于取队列且录取批次全数计数

场景: run 回合失败点名搁浅 delegation
  测试:
    过滤: test_stranded_delegation_warning
    层级: 单元
    包: shadow-cli
  假设 run 回合失败且存在未投递完成或仍在运行的后台子代理
  当 走 fail_turn 早退路径（跳过完成排水循环）
  Then 失败报告前先出点名两类数量的 stderr 告警；零搁浅静默（输出：告警行与静默两态可区分）

场景: resume 重放为尾 user message
  测试:
    过滤: test_hook_rewake_resume_replays_tail_user_message
    层级: 单元
  假设 会话事件含 HookRewake 事件
  当 reconstruct_messages 重建
  Then 事件重放为尾 user message 且不劈开 tool 调用相邻对

<!-- 来源: REQ-SHADOW-043-CLI（命令装配、宿主扩展臂与 reload 换表面） -->
### Rule: custom-command-assembly — 自定义命令装配与宿主臂

场景: 全局命令目录推导
  测试:
    过滤: test_global_commands_dir_derivation
    层级: 单元
  假设 宿主推导全局目录
  当 读推导结果
  Then 路径与既有全局 skills/lua 目录同族（输出：目录路径）

场景: 自定义命令撞内建受保护
  测试:
    过滤: test_custom_commands_builtin_conflict_protected
    层级: 单元
  假设 命令文件名与内建命令同名
  当 装配注册
  Then 内建保留、自定义不覆盖且警告点名冲突（输出：警告行文本）

场景: project 覆盖 global 并警告
  测试:
    过滤: test_project_commands_override_global_with_warning
    层级: 单元
  假设 global 与 project 各有一同名命令文件
  当 装配注册
  Then project 正文胜出且警告点名覆盖（输出：胜出正文与警告行）

场景: Lua 命令最后注册可覆盖并警告
  测试:
    过滤: test_lua_commands_register_after_markdown
    层级: 单元
  假设 markdown 与 Lua 脚本注册同名命令
  当 装配注册
  Then Lua 载荷胜出且警告点名覆盖（输出：胜出来源与警告行）

场景: 宿主扩展臂驱动回合（critical）
  标签: critical
  测试:
    过滤: test_custom_command_expansion_drives_turn
    层级: 集成
  假设 会话注册一个自定义命令且用户提交该命令行带参数
  当 宿主路由
  Then 展开文本驱动回合且与 skill 行扩展同一条提交路径（输出：回合输入文本）

场景: Lua hook 桥入注册表
  测试:
    过滤: test_lua_hooks_bridged_into_registry
    层级: 集成
  假设 脚本注册一个合法事件名的 hook
  当 装配桥接
  Then hook 注册表含该 hook 且事件映射正确（输出：注册表计数与事件）

场景: 未知事件名响亮警告不入表
  测试:
    过滤: test_lua_hook_unknown_event_warns_loudly
    层级: 单元
  假设 脚本注册一个不存在的事件名
  当 装配桥接
  Then 警告点名脚本与事件名且注册表不含该 hook（输出：警告行文本）

场景: reload 重扫换装命令表
  测试:
    过滤: test_reload_rescans_custom_commands
    层级: 集成
  假设 会话运行中命令目录新增一个文件且删除另一个
  当 执行 /reload
  Then 会话命令表反映新命令集且报告行点名命令类变更（输出：命令表与报告行）

<!-- 来源: REQ-SHADOW-047-CLI -->
### Rule: diag-logging — 日志落地

场景: 日志文件创建与级别纪律（critical）
  标签: critical
  测试:
    过滤: test_log_file_created_with_shadow_log
    层级: 集成
  假设 SHADOW_LOG=debug
  当 运行子命令
  那么 日志目录出现滚动文件且含 debug 行；未设置时仅 warn 及以上

场景: interactive 不占屏
  测试:
    过滤: test_interactive_logs_stay_off_terminal
    层级: 单元
  假设 interactive 模式日志装配
  当 初始化 subscriber
  那么 终端 sink 为空且文件 sink 就位

<!-- 来源: REQ-SHADOW-047-CLI -->
### Rule: diag-faces — stats 与 doctor 面

场景: stats 渲染摘要（critical）
  标签: critical
  测试:
    过滤: test_stats_renders_summary
    层级: 集成
  假设 存在 metrics JSONL 文件
  当 执行 shadow stats
  那么 输出 RSS/CPU 摘要与告警计数

场景: stats 空态
  测试:
    过滤: test_stats_empty_state
    层级: 集成
  假设 无任何 metrics 文件
  当 执行 shadow stats
  那么 输出可读空态且退出码 0

场景: doctor 列出 incidents
  测试:
    过滤: test_doctor_lists_incidents
    层级: 集成
  假设 incidents 目录有历史 bundle
  当 执行 shadow doctor
  那么 输出含最近 incidents 列表节

<!-- 来源: REQ-SHADOW-047-CLI -->
### Rule: diag-signal — SIGUSR2 手动转储

场景: SIGUSR2 触发 incident（critical）
  标签: critical
  测试:
    过滤: test_sigusr2_triggers_incident_unix
    层级: 集成
  假设 Unix 上运行中的 shadow 进程
  当 发送 SIGUSR2
  那么 incidents 目录出现 manual 原因 bundle

<!-- 来源: REQ-SHADOW-047-CLI -->
### Rule: diag-profiling-gate — pprof 构建特性闸

场景: 默认不链入
  测试:
    过滤: test_profiling_feature_default_off
    层级: 单元
  假设 默认特性构建
  当 检查 cfg
  那么 profiling feature 关闭且 pprof 不在依赖图

<!-- 来源: shadow-cli-b18-key-owner -->
### Rule: key-owner — 键盘归属由 Model 面板状态派生

场景: 单一面板独占键盘（critical）
  标签: critical
  测试:
    过滤: test_key_owner_precedence_follows_the_panel_ladder
    层级: 单元
  假设 Model 的模态面板字段如契约 199/193/213/192/183/040/190/153 所示
  当 依次询问各面板打开时的按键归属
  那么 方向叠层优先于其下的 pivot，任一模态优先于补全菜单，退出确认挂起时菜单让位

场景: 决定与执行为两个阶段
  测试:
    过滤: test_key_owner_decides_before_taking_any_mutable_face
    层级: 守卫
  假设 interactive 键盘层源码
  当 扫描归属判定函数的签名与函数体
  那么 签名只借 &Model 不含 &mut，函数体不写任何 model 字段

场景: 提交路径不因归属分层而改变
  测试:
    过滤: test_handled_route_never_reaches_drive_turn
    层级: 守卫
  假设 interactive 键盘层源码
  当 扫描各路由分支
  那么 Handled 与 Turn 不得同处一个分支，drive_turn 只嵌在 Turn 分支内

<!-- 来源: opt-cli Phase 11 -->
### Rule: interactive-layer-scan — 交互层的结构守卫扫描整个层

场景: 层枚举覆盖入口与全部子模块（critical）
  标签: critical
  测试:
    过滤: guard_interactive_layer_scan_covers_its_submodules
    层级: 守卫
  假设 interactive 面的源码分布在 `interactive.rs` 与 `interactive/**/*.rs`
  当 结构守卫枚举该层的文件
  那么 枚举结果包含入口文件与全部子模块（>1，且能读到只在子模块里定义的符号）；
  搬走一个函数不会让任何守卫退化成"在缩小后的源码上通过"——
  枚举是**发现**而非手写清单，新增子模块自动进入射程

<!-- 来源: 2026-10-29 施工（活跃 spec 静默丢场景的实测代价） -->
### Rule: spec-section-headers — 续行不得被读成顶层章节

`agent-spec` 的 `match_section_header` 不要求行首有 `#`：整行只要以某个章节关键词
（意图 / 约束 / 决策 / 边界 / 验收标准 / 完成条件 / 排除范围 / 问题 / 待澄清，或对应
英文）**开头**，它就被当成新的顶层章节，于是「完成条件」被提前截断，其后全部场景从
解析结果里消失且不报错。
2026-10-29 实测：`shadow-lua` 因一行续行以「决策」开头，解析出的场景从 172 掉到
144——新加的 6 条 dangerous-caution 场景从未被 parse/lint/verify，而
`agent-spec lifecycle` 仍对看得见的 144 条报全过。守卫必须机械可判：不改措辞就红。

场景: 活跃能力 spec 的续行不以章节关键词开头（critical）
  标签: critical
  测试:
    过滤: guard_spec_continuation_lines_never_start_a_section
    层级: 守卫
  假设 `specs/capabilities/*.spec.md` 全部活跃能力 spec
  当 逐行检查非 `#` 开头的行
  那么 没有任何一行以章节关键词开头；命中即失败并报出文件:行号与命中的关键词。
    该守卫遍历目录而非手写清单（新增 spec 自动进入射程），并断言确实走过了
    ≥25 份 spec，否则"一个都没扫到"也会通过

场景: 守卫有效性由正反例双向证明
  测试:
    过滤: guard_spec_continuation_detection_bites
    层级: 单元
  假设 一组构造样本：以关键词开头的行（含缩进与英文形态）与安全行
  当 运行同一判定
  那么 前者全部被判命中、后者全部放行——一个"匹配不到任何东西"或"匹配一切"的
    判定与干净语料在结果上无法区分，故必须双向钉住
