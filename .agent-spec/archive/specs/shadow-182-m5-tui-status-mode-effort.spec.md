spec: task
name: "shadow-182-m5-tui-status-mode-effort"
inherits: project
tags: [m5, user-feedback, cli, tui, permission, effort, done]
depends:
  - shadow-131-m4-tui-visual-overhaul
  - shadow-135-m4-effort-default-wiring
  - shadow-138-m4-anthropic-budget-clamp
  - shadow-169-m4-approval-dialog-reliability
  - shadow-176-m4-tui-render-discipline
estimate: 1d
---

## 意图

<!-- lint-ack: output-mode-coverage — file-output 覆盖已由「mode 切换不落盘」「effort 切换不落盘」两场景承担：断言配置文件字节前后一致 -->
落实 bug.md TUI Improve 五项用户反馈：状态栏左侧提示改为运行时状态显示（permission
mode + reasoning effort 常驻），`? for shortcuts` / `? to close help` 文案移除但 `?`
键保留，shift+tab 二态切换 permission mode（不落盘），新增 `/effort` 命令运行时调整
reasoning effort（不落盘）。机制形态逐字对照 claude code（shift+tab 纯内存 override、
状态栏即时重绘即反馈、`/effort` session-only 默认）与 codex（运行时参数覆盖不写
config、effort label 小写 wire 值）取证定案，禁自造。

## 已定决策

- 状态栏形态：三态常驻直排 `ask · medium`（mode 与 effort 用 ` · ` 分隔，位于最左，
  原提示位），never 用警示色（Color::Red）；各档显示为小写字面 `ask` / `allow` /
  `never` 与 `low` / `medium` / `high` / `max`；effort 未配置（resolve 为 None，
  含显式 medium 折叠为 None 的既有语义）时显示独立档 `default`——三家端点默认
  各不相同（deepseek thinking=high、openai=medium、anthropic=默认预算），
  `default` 是唯一对三家都为真的显示，设定后显示具体档位
- 瞬时提示让位纪律（评审 C9）：exit/running 提示不得挤出 contract-131 硬地板
  （model+ctx 段任何宽度完整可见，尾部 `%` 不裁——contract-154 不变量）。
  提示全文放不下时先塌缩为单字符 `!`（exit）/`!`（running），仍放不下整段让位
- mode 启动真值折叠（评审 C1）：`--no-approve` 在配置 mode=`ask` 时启动即折叠为
  `never` 显示与闸门（policy=Ask + no_approve=true，与配置 never 完全同态——
  lib.rs 文档明文二者等价）；配置 allow 时 allow 策略支配，显示仍为 allow。
  折叠后 shift+tab 从 never→ask 离开（用户显式动作解除 deny，CC 语义），
  旗标不再是独立通道，循环无旗标可丢
- mode 映射单一来源（评审 C2）：启动折叠、shift+tab 循环、显示投影三面全部经
  `approval_policy_for_mode`（cli/lib.rs 单源），循环以 `next.label()` 喂单源，
  `display_mode` 亦走同一映射，禁止第二份/第三份 match 表
- `? for shortcuts`（空闲）与 `? to close help`（帮助打开）全部移除；`?` 键与帮助
  面板功能保留；窄终端塌缩 `?` 一并移除
- shift+tab 循环：ask ⇄ allow 二态往复；never 不进循环——仅当配置文件
  `permissions.mode="never"` 时作为起点，首次按 shift+tab 离开 never 进入 ask
- 切换持久化边界：shift+tab 与 `/effort` 均只改内存运行时状态，不写任何配置文件；
  重启后从配置文件重新加载（CC handleCycleMode 纯内存 setAppState 同型；
  codex UpdateAskForApprovalPolicy 仅内存副本同型）
- mode 运行时语义映射复用单源 `permission_model()`（cli/lib.rs）：`allow` →
  ApprovalPolicy::Never（自动批准）、`never` → Ask + no_approve（全拒）、`ask` →
  Ask；运行时切换 = 在既有 PermissionModel 实例上重设这两个字段，不得第二份映射
- mode 切换反馈：状态栏即时重绘即反馈，无弹层通知（CC 同型）；切换在回合运行中
  不生效入口——shift+tab 仅在输入臂空闲态响应（codex `!is_task_running` 守卫同型）
- `/effort` 形态：`/effort <low|medium|high|max>` 直接设置；`/effort` 无参数显示
  当前档位与合法值；非法档位返回错误并列出合法值；不提供选择器、不提供落盘子命令
- `/effort` 反馈文案：`Set effort level to <x> (session only)`（CC 同型措辞，不落盘
  语义自说明）；注册为 shadow-commands Builtin 变体（编译期穷尽）
- effort 运行时传播：适配器 effort 从构造期字段改为内部可变（与既有 session-latched
  注释语义一致），AgentLoop 提供运行时设置入口；anthropic 适配器在 effort 变更时
  重置配置闩与 warm-up 状态（下一回合按新档位重建缓存——用户已知悉 KV-cache 丢弃，
  bug.md 原文）,openai/deepseek 直接换值；适配器侧并发纪律（评审 C12/C6/C8）：
  anthropic stream_chat 以单次读取的 effort 快照贯穿闩与请求体（mid-request
  set_effort 只影响下一请求，禁止快照与 build_body 两次读取分叉触发 flip 误报）；
  effort_override 锁中毒按 poisoned.into_inner() 恢复（同 PolicyGate 惯例，
  静默 no-op 禁止）；openai build_body effort 单次绑定
- effort 启动单源（评审 C5）：run_tui 不再二次 load_config——runtime effort 由
  build_session 以已校验的 resolve_effort 结果传递；错拼档位启动失败语义不变
- 显示状态注入：Model 新增 mode 与 effort 显示字段，由 CLI 循环注入（同 prompt/stats
  注入纪律，渲染层不决策）

## 边界

### Allowed Changes
- crates/shadow-tui/src/render/**
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/lib.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-commands/src/**
- crates/shadow-core/src/tools/mod.rs
- crates/shadow-execpolicy/src/model.rs
- crates/shadow-provider/src/openai/mod.rs
- crates/shadow-provider/src/deepseek/mod.rs
- crates/shadow-provider/src/anthropic/mod.rs
- crates/shadow-core/src/agent/mod.rs

### Forbidden
- 不写任何配置文件（shift+tab 与 /effort 均纯内存；shadow-config 零改动）
- 不改 serve / rpc / run 三入口的权限装配语义（运行时切换仅 TUI 交互态）
- 不改审批弹窗（gate park / approval dialog）既有键位与流程
- 不提供 /effort 落盘子命令（无 save / persist 类参数）
- 不引入 shift+tab 之外的 mode 切换入口
- 不动 render_policy(WakeKind) 调度表（mode/effort 变更走既有 Input 唤醒即时画帧）

## 排除范围

- TUI 之外的 mode/effort 运行时切换（run/rpc/serve 不提供等价入口）
- effort 选择器 UI（CC 的 EffortPicker 类组件）
- 配置热重载与配置文件回写
- permission mode 变更的会话 JSONL 事件落盘（codex ThreadSettingsApplied 同型机制）

## 完成条件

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
