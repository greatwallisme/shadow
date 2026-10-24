spec: task
name: "shadow-184-hooks-robustness-observability"
inherits: project
tags: [hooks, robustness, observability, done]
depends:
  - shadow-163-m4-hooks-production-firing
estimate: 1d
---

## 意图

hooks 全事件实机测试揭出 8 项缺陷（fire-and-forget 竞态丢事件、配置合法但永不触发、
手动压缩绕过钩子锚、运行时失败零提示、解析错误被掩盖、prompt 形式语义未实现、
agent 钩子子代理事件不落流、数组语法错误消息不指引）。本合约一次修复全部八项，
使 hooks 通道达到「配置即诚实、失败即可见、触发即确定」的状态。

[184 评审修订 2026-09-05] 首轮交付（57502af）评审 23 findings 全量修订并入本合约：
失败记录的 envelope 纪律、wire v10 附加上下文、退出收割、四入口预检单点、
配置校验次序与单源、审计与降级投影补全。对齐参照：claude-code 参考实现
（UserPromptSubmit 输出 = additionalContext 独立注入，messages.ts:4204；
退出收割 = finalizePendingAsyncHooks 完成者等、飞行者杀，AsyncHookRegistry.ts:289）。

## 已定决策

- F1 stop 竞态：turn 收尾（`TurnCompleted` 发出之后）对 stop face 同步 `await`，
  每钩子自身 `timeout_ms` 是唯一上界；turn 内其余 face 保持 fire-and-forget 不变
  （2026-10-02 合约 229 修订：awaited stop 臂开始消费 verdict 作 continuation 注入；
  `post_tool_use` 面升级 awaited 作 feedback 通道——见该约）
- F2 无生产者事件拒配（2026-10-01 修订：`config_change` 自拒配清单退役——其生产者由合约 228 建立，`hooks_from_config` 对其放行；`session_end` / `user_prompt_expansion` / `pre_compact` 拒配保持。原文：`hooks_from_config` 对 `session_end` / `user_prompt_expansion` /
  `pre_compact` / `config_change` 返回错误（exit 2），消息列出该事件名并给出当前
  可触发事件全集；`shadow.toml.example` 词汇表同步标注这四个名字「暂不支持」。
  [184 评审修订] 可触发事件全集由 shadow-hooks 单源导出，错误文案与两侧测试数组
  同源派生，禁止第 N 份手抄；形状检查（数组形态）先于可达性检查，
  `[[hooks.<不可达事件>]]` 报数组指引而非可达性指引。2026-10-02 合约 229 修订：
  三事件接入真实触发面（`session_end` 转宿主外生产、`user_prompt_expansion`/
  `pre_compact` 入 core 可达面），拒配清单单源派生为空集、可达性检查对全词汇放行）
- F3 手动压缩过锚：`compact_session` 返回的 `Compaction` 事件在 rpc / TUI 两个
  调用方处经 `dispatch_hooks`（post_compact face）派发后再对外返回。
  [184 评审修订] 接线下沉 core 单点：core 提供压缩+过锚一体的入口方法，
  调用方不再各自拼装，「手动压缩必触发 post_compact」成为 core 不变量
- F4 失败可观测：`shadow-protocol` 新增 `EventKind::HookFailed { hook, event, reason }`
  （wire v9，`min_session_version()=9`，入审计投影）；钩子运行时失败（spawn 失败 /
  非零退出 / 信号死亡 / 超时 / agent spawn 失败 / http 失败）产出该事件；
  TUI 收到后插一条 Warn notice；事件随会话 JSONL 落盘。
  [184 评审修订] 四条纪律：
  (a) 失败记录只走后台队列单点——总线 face 由回合边界排水以正规 envelope
  （真实 seq、真实 turn_id、注入时钟）广播，禁止合成 `seq=0` 事件直发总线
  （合成 envelope 会把 TUI live_seq 游标砸 0 触发整回合重放，且造成双通知/双落盘）；
  (b) awaited 面的失败事件携带触发锚事件的 turn_id，与会话内其余事件同组；
  (c) 退出收割：进程退出路径（run / rpc / interactive）对后台钩子注册表执行一次
  收割——已完成的钩子等待其结果入队落盘，仍在飞行的钩子不再等待、abort 并落
  `cancelled` 失败记录（对齐 claude-code finalizePendingAsyncHooks；收割不构成
  回合内同步等待，不违背 013），收割产物随会话 JSONL 落盘；
  (d) shadow-audit 的 `project()` 为 HookFailed 产出含钩子标签、事件与原因的
  完整摘要，禁止空 summary 落审计面
- F5 解析错误呈现顺序：`shadow run` / `rpc` / `interactive` / `serve` 在构造
  provider 之前先调用 `hooks_from_config`，配置错误先于任何 provider 诊断出现。
  [184 评审修订] (a) 四入口共用同一预检函数（单源），禁止四份复制接线，
  interactive 入口的物理次序与其他三入口一致（预检在 build_provider 之前）；
  (b) 预检基于完整配置加载：`load_config` 失败（含 TOML 解析错误）必须以
  指名文件与行号的配置错误呈现，禁止折叠为 None 后被 provider 的
  「no API key」掩盖——配置加载失败是硬错误，不再以默认配置静默续跑
- F6 prompt 形式附加上下文语义（[184 评审修订] 全文替换原「展开替换」语义；
  参照 claude-code UserPromptSubmit = additionalContext 独立注入）：
  `user_prompt_submit` 上的 prompt 形式钩子，其 stdout（去尾换行、非空时）
  不再替换回合 prompt——作为附加上下文注入在原 prompt 之后：消息存储追加一条
  system-reminder 包裹的上下文消息（172/174 注入通道同型），并产出新事件
  `EventKind::HookContextInjected { hook, event, text }` 随会话 JSONL 落盘
  （wire v10，`min_session_version()=10`，入审计投影，摘要只含钩子标签与
  长度、正文脱敏于审计导出边缘）；resume 重建时该上下文随事件重放，
  提交原文是对话面的唯一真源——活动回合、会话记录与 resume 重放三方一致。
  图片提交（parts 面）与纯文本同语义，无特判、无静默丢弃。
  （[2026-09-25 评审修订 AG-10/D6] stdout 注入前过受信内容清洗单源
  `sanitize_trusted_content`（strip_invisible + 尖括号中和，不打
  `<external-data>` 边界包——hook 输出不必然是 operator 内容：脚本可 `cat`
  任意文件 echo，原全裸面可伪造 `</system-reminder>` 提前闭合；分类见 033
  2026-09-25 修订）。stdout 为空时
  无注入。其余事件配 prompt 形式为启动错误，该限制在单形式与跨层合并
  优先级两条解析路径上同等生效（检查下沉到形式解析单点）
  【REQ-SHADOW-043-LUA 修订 2026-10-24】注入资格从「仅 prompt 形式」扩为
  「prompt 形式或 `lua` 型 hook」。促因：`LuaHookCallable` 早已把字符串返回投影为
  exit 0 + stdout，字节通路完整，只差 core 的这一道资格门，导致宿主侧插件运行时
  （如 planning 类插件）在 prompt 面结构性无法投递回合起始上下文。判定点单源为
  shadow-core `agent/hooks.rs` 的 kind 匹配 `"prompt" | "lua"`；单槽语义**不变**
  （首个非空 stdout 胜，聚合非本次修订内容）。Lua 决策表在注入面投影 exit 2，而
  该面无 block 杠杆，run 归类 `Failed` 故不注入——「想拦」与「想注入」在此事件上
  互斥，作者规约见 `crates/shadow-lua/README.md`。配置侧 `HOOKS_PROMPT_FORM_EVENT`
  约束不随之变化：Lua hook 不经 `[hooks.<event>]`，配置面仍只有 prompt 形式可声明。
- F7 agent 钩子事件回流：`HookSubagentBridge` spawn 后 drain 子代理生命周期事件，
  经 `dispatch_hooks`/事件总线进入会话事件流（与 `task` 工具路径同语义）
- F8 数组语法指引：`[[hooks.x]]` 数组形态的报错消息补「每个事件只允许一个
  `[hooks.<event>]` 段；多个钩子请合并进同一段的单一形态」
- F9 [184 评审修订] 词汇降级投影单源化：`consolidate_deltas_for_version` 以
  `kind.min_session_version()` 驱动通用降级——任何新词汇事件在低于其最小
  版本的文件头中省略写入（v8/v6 的既有特形转换保留）；禁止「wire 升版但
  降级通道漏配」复发（v9 曾漏 HookFailed，会把 v9 词汇写进 v8 文件致旧
  二进制 Corrupt）。
  [2026-10-05 批2修订] omission 滤波必须覆盖**全部返回路径**（第三方复审
  PR-1）：pre-v6 头（`header_version < 6`）走 pass-2 整块降级分支时同样过
  `min_session_version() <= header_version` 滤波——旧实现滤波只写在 v≥6
  早退分支，v1..=5 文件可被写入 HookFailed(9)/Compaction(7)/LuaRunReport(27)
  等全部新词汇行，旧读者 Corrupt（即 F9 要防的面换了个分支复发）；
  补 `consolidate_deltas_for_version(&[HookFailed], 5)` 产出为空判别测试
- F10 [184 评审修订] 信号死亡分类：钩子进程死于信号（exit code None）一律
  是失败，stdout 上的 continue 公告不豁免退出码事实（决策公告只决定
  blocked/rewrite 语义，不把非零/缺失退出码洗白为成功）；awaited 面与
  失败分类共用同一事实
- F11 [184 评审修订] 诊断 trail 纪律：`hook_failed` trail 行字段次序与事件
  序列化一致（event=生命周期事件、hook=钩子标签）；「label 为空回退事件名」
  的回退逻辑单源，trail 行 / deny 理由 / 失败事件三个观测面共用
- F12 [2026-10-02 评审清偿修订] 诊断与宿主上浮补齐：`announcement_diagnosis_needed_parsed`
  谓词从 `can_block` 单杠杆扩到 `can_feedback`（post_tool_use 的杂音 stdout 与 veto
  面同享「stdout 不是决策公告」诊断）；公告 decision 值不在词表（`blocked`/`block`
  别名/`continue`/`rewrite` 之外）时按退出码分类且出诊断行——静默丢弃退役；
  `fire_host_event` 对 summary 内 `TimedOut` 执行同样上浮 Err（此前仅 `Failed` 浮出，
  per-hook 帽小于 10s 外帽的超时 hook 全部静默）

## 边界

### 允许修改
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/subagent/**
- crates/shadow-core/src/context/**
- crates/shadow-hooks/src/**
- crates/shadow-config/src/lib.rs
- crates/shadow-protocol/src/event.rs
- crates/shadow-protocol/src/lib.rs
- crates/shadow-audit/src/**
- crates/shadow-contract/src/**
- crates/shadow-rollout/src/**
- crates/shadow-tui/src/render/mod.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/serve.rs
- crates/shadow-cli/src/lib.rs
- crates/shadow-cli/tests/**
- shadow.toml.example
- specs/shadow-184-hooks-robustness-observability.spec.md

### 禁止做
- 禁止修改 16 事件词汇表的既有触发语义（session_start 每会话一次、
  pre_tool_use 唯一 decision face 等）
- 禁止给 fire-and-forget face 增加同步等待（只有 F1 的 stop face 与合约 229 的
  post_tool_use face 例外；
  F4 的退出收割发生在回合之外、且对飞行中钩子只 abort 不等待，不构成例外）
- 禁止引入新外部依赖
- 禁止把钩子 stdout 未经边界标记直接送入模型上下文——附加上下文必须经
  system-reminder 包裹的注入通道（172/174 同型）落盘 `HookContextInjected`
  后进入对话；提交原文永远是对话面唯一真源
- [184 评审修订] 禁止向总线发送合成 envelope（seq=0 / 空 turn_id）的任何事件；
  总线订阅者只会收到经 emit 锚分配真实 envelope 的事件

## 排除范围

- session_end / user_prompt_expansion / pre_compact / config_change 的生产者实现
- 钩子输出的 sandbox 化
- remote（serve WS）面对 HookFailed 的专门 UI
- [184 评审修订] serve 入口的退出收割（serve 会话常驻，退出收割仅覆盖
  run / rpc / interactive 三个确定性退出路径）

## 完成条件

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
