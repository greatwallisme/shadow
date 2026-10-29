spec: capability
name: "shadow-tui"
tags: [capability]
satisfies: [REQ-SHADOW-004, REQ-SHADOW-009, REQ-SHADOW-033-TUI, REQ-SHADOW-036-TUI, REQ-SHADOW-038-TUI, REQ-SHADOW-039-TUI, REQ-SHADOW-040-TUI, REQ-SHADOW-041-TUI, REQ-SHADOW-047-TUI]
---

## 意图

TUI 渲染与环境适配的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-010-tui-framework -->
### Rule: tui-render — 渲染

场景: golden 帧渲染（critical）
  标签: critical
  测试:
    过滤: test_golden_frame_render
    层级: 单元
  假设 `ratatui` + `crossterm` 的 `TestBackend` 与固定事件序列
  当 渲染一帧
  那么 内存 buffer 与字符级 golden 快照一致

场景: 冷模型首帧渲染
  测试:
    过滤: test_first_frame_renders_cold_model
    层级: 单元
  假设 冷 `Model` 与固定事件序列
  当 渲染首帧
  那么 首帧含头部带与文本内容
    （[010 修订 2026-10-06 批4c1，第三方复审 tui TU-3] 原「release 二进制启动→首帧 <300ms、
    层级: 集成」以 TestBackend 单帧计时冒充——进程启动计时面归 233 资源门禁/soak 剖面，
    本场景归真为渲染层单元钉）

场景: 工具卡片折叠
  测试:
    过滤: test_tool_card_collapse
    层级: 单元
  假设 一个进行中的 `tool_call`
  当 渲染工具调用区域
  那么 显示折叠卡片且可展开

场景: diff 预览
  测试:
    过滤: test_diff_preview
    层级: 单元
  假设 一个工具结果文本含 unified diff
  当 渲染 diff 预览区
  那么 正确显示增删行

<!-- 来源: shadow-010-tui-framework -->
### Rule: tui-robustness — 鲁棒性

场景: CJK 宽字符
  测试:
    过滤: test_cjk_wide_char_render
    层级: 单元
  假设 渲染内容含中文宽字符
  当 计算列宽并绘制
  那么 列宽不越界且换行正确

场景: 渲染纯投影
  测试:
    过滤: test_render_is_pure_projection
    层级: 单元
  假设 固定事件序列
  当 渲染一帧
  那么 渲染不 panic 且不改 `Model`（纯投影，客户端可随时清理）
  并且 渲染层不触碰终端生命周期（`raw_mode` / 备用屏幕恢复由 011 env 承载）
    （[010 修订 2026-10-06 批4c1，第三方复审 tui TU-3] 原「退出恢复终端、层级: 集成」
    以仅断言渲染纯度的单元测试冒充——真 raw_mode/备用屏恢复面在 011 env 生命周期
    （`test_exit_restores_raw_mode`），本场景归真为渲染层纯度钉）

场景: 渲染异常不崩溃
  测试:
    过滤: test_render_error_no_crash
    层级: 单元
  假设 事件载荷异常
  当 渲染
  那么 渲染层降级且进程不崩溃

<!-- 来源: shadow-010-tui-framework -->
### Rule: tui-card-zone — 卡片锚定

场景: 卡片打开时输入栏与状态栏全程可见（critical）
  标签: critical
  测试:
    过滤: test_card_overlay_leaves_input_footer_and_activity_visible
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 审批框、/mcp 面板、/status 面板、任务面板逐一打开
  当 逐一渲染一帧
  那么 每帧输入编辑器行、上下分隔线、运行状态行与 footer 状态栏行完整可见，
    卡片不遮盖其中任何一行

场景: peek 类四卡泊位化不遮内容时间线（critical，2026-10-14 用户定夺）
  标签: critical
  测试:
    过滤: test_card_overlay_leaves_input_footer_and_activity_visible
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 tasks、/mcp、/status、/vault 四张 peek 卡逐一打开（审批框与全屏
    替换家族不属此列——前者模态交互、后者整帧替换）
  当 逐一渲染一帧
  那么 各卡经 measure_peek_dock 泊入内容区下方专属带、内容窗按带收缩
    不与卡重叠（旧覆盖式浮卡遮挡时间线，用户实测撤销）、
    带区总高不超过内容行数-1（至少一行内容存活）、
    卡底边框行仍恰为运行状态行上一行

场景: 卡片闭合盒底边贴运行状态行上沿
  测试:
    过滤: test_card_pane_bottom_border_above_activity_row
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 /status 面板打开
  当 TestBackend 渲染
  那么 /status 卡片为四边闭合圆角盒、底边框行恰为运行状态行的上一行
    （2026-09-29b 修订：本场景只钉 /status 一张——审批框//mcp/任务三张卡的
    同一几何由 169/183/174 各自的闭合盒场景承载，不再超claim 四卡逐一）

场景: 极矮终端卡片让开 footer 锚在内容带底缘
  测试:
    过滤: test_card_overlay_short_terminal_falls_back_to_screen_bottom
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 终端高度低于 131 输入带存活下限（<8 行）
  当 /status 面板打开并渲染
  那么 卡片底边贴 footer 状态栏上沿、footer 状态栏行完整可见，不发明新的挤压形态

场景: 卡片下限之下整卡自隐（2026-09-29b 评审修订）
  测试:
    过滤: test_card_zone_degenerate_height_renders_no_garbage
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 布局挤压使卡片带区不足两行（闭合盒边框的最小行数）
  当 /status 面板打开并渲染
  那么 卡片整体不渲染（零行带区为干净 no-op、不渲染塌缩的单行边框残迹）、
    帧不 panic 且行数不变形

<!-- 来源: shadow-011-tui-env-adaptation -->
### Rule: mode-routing — 模式路由

场景: 非 TTY 管道降级
  测试:
    过滤: test_non_tty_headless_fallback
    层级: 集成
  假设 stdout 为非终端（管道/CI）
  当 启动 `shadow`
  那么 不渲染 TUI，进入 headless 语义或输出明确提示

场景: TERM=dumb 降级
  测试:
    过滤: test_term_dumb_degrade
    层级: 集成
  假设 `TERM=dumb`
  当 启动
  那么 纯文本降级且不输出 ANSI 转义

场景: 交互输出走 stderr
  测试:
    过滤: test_run_debug_stderr_output
    层级: 集成
  假设 一次非 JSON 模式的会话
  当 捕获 `stderr` 与 stdout
  那么 stdout 不含交互文本且进度输出走 `stderr`

场景: NO_COLOR 禁用颜色
  测试:
    过滤: test_no_color_disables_color
    层级: 集成
  假设 `NO_COLOR` 已设置
  当 渲染
  那么 输出不含颜色转义序列

场景: 颜色协商
  测试:
    过滤: test_color_capability_negotiation
    层级: 集成
  假设 `COLORTERM=truecolor`
  当 协商颜色能力
  那么 使用 truecolor；`TERM=xterm-256color` 时回退到 256 色

<!-- 来源: shadow-011-tui-env-adaptation -->
### Rule: env-robustness — 环境鲁棒性

场景: SSH 断开干净退出（2026-10-04 TU-1 修订：改绑生产汇流路径）
  测试:
    过滤: test_hangup_paths_converge_on_shutdown_watch
    层级: 集成
  假设 会话运行中收到 `SIGHUP`（或 tty 撕裂/读线程死亡）
  当 退出清理
  那么 全部挂断源汇流同一 shutdown watch 且循环即时观察到
    （终端恢复与会话持久化由 050 退出面负责）

场景: tmux 分离重附
  测试:
    过滤: test_tmux_detach_reattach
    层级: 集成
  假设 tmux 内运行且发生分离
  当 收到 `SIGWINCH` 并重附
  那么 重绘正常且不丢失内容

场景: stdin EOF 干净退出（2026-10-04 TU-1 修订：挂断同路）
  测试:
    过滤: test_hangup_paths_converge_on_shutdown_watch
    层级: 集成
  假设 stdin 关闭（管道结束/Ctrl-D 撕裂 tty）
  当 看门狗翻转 shutdown watch
  那么 交互循环即时退出且不留坏状态（同 SIGHUP 汇流面）

场景: 退出恢复 raw mode
  测试:
    过滤: test_exit_restores_raw_mode
    层级: 集成
  假设 强制退出（panic/SIGTERM）
  当 清理
  那么 终端不残留 raw mode 与备用屏幕

场景: Crossterm 后端 ANSI 字节流
  测试:
    过滤: test_crossterm_backend_ansi_stream
    层级: 单元
  假设 真实 crossterm 后端与进程内字节缓冲
  当 渲染一帧并读回字节流
  那么 字节流含 ANSI 转义与关键文本（渲染管线正确）
    （[011 修订 2026-10-06 批4c1，第三方复审 tui TU-3] 原「PTY 端到端渲染、层级: 集成」
    以进程内 backend 字节缓冲冒充——真 PTY+spawn 真实二进制面=
    `test_pty_e2e_session_scripted_keys`（shadow-cli tests/pty_e2e.rs，131 绑定），
    本场景归真为后端字节流单元钉）

<!-- 来源: shadow-050-m1r4-tui-wiring -->
### Rule: interactive-agent-wired — 交互模式具备对话能力

场景: 交互模式可提交 prompt 并收到流式回复（critical）
  标签: critical
  测试:
    过滤: test_interactive_agent_loop_wired
    层级: 集成
  假设 提供脚本化 provider
  当 在交互模式输入 prompt 并提交
  那么 模型收到事件并在 stdout 渲染流式回复（非静态空屏）

<!-- 来源: shadow-050-m1r4-tui-wiring -->
### Rule: env-negotiation-active — 终端协商接线

场景: TermContext/TerminalGuard 被生产调用（critical）
  标签: critical
  测试:
    过滤: test_interactive_uses_term_context
    层级: 集成
  当 检查交互模式装配
  那么 使用 `TermContext` 判定模式并使用 `TerminalGuard` 管理终端状态（非硬编码 raw+alternate）

场景: TERM=dumb 降级 Plain
  测试:
    过滤: test_term_dumb_degrades_to_plain
    层级: 集成
  假设 TERM=dumb
  当 启动交互模式
  那么 不进入 alternate screen 且不使用 TrueColor

<!-- 来源: shadow-050-m1r4-tui-wiring -->
### Rule: terminal-restore-rai — 终端恢复 RAII

场景: panic 后终端恢复（critical）
  标签: critical
  测试:
    过滤: test_terminal_restored_on_panic
    层级: 集成
  假设 渲染闭包 panic
  当 捕获该 panic
  那么 raw mode 被退出且 alternate screen 被离开（TerminalGuard Drop 生效）

场景: Ctrl-C 退出或中断
  测试:
    过滤: test_ctrl_c_quits_or_interrupts
    层级: 集成
  当 按下 Ctrl-C
  那么 当前操作被中断或应用退出，且终端恢复（非静默忽略）

<!-- 来源: shadow-050-m1r4-tui-wiring -->
### Rule: render-fidelity — 渲染保真

场景: 内部空行保留（critical）
  标签: critical
  测试:
    过滤: test_text_buffer_keeps_interior_blank_lines
    层级: 单元
  当 `TextBuffer` push_delta("First\n\nSecond")
  那么 缓冲含空行，渲染为两段隔开

场景: TextDelta 按 index 排序
  测试:
    过滤: test_text_delta_index_ordered
    层级: 单元
  假设 到达顺序为 index 5 后 index 2
  当 apply 到模型
  那么 文本按 index 顺序渲染

场景: scroll 不越过内容下界
  测试:
    过滤: test_scroll_clamped_to_content
    层级: 单元
  当 滚动超过内容行数
  那么 scroll 被 clamp，不渲染空白窗格

场景: 满缓冲淘汰 O(1)
  测试:
    过滤: test_buffer_eviction_not_remove0
    层级: 单元
  当 缓冲达上限后继续追加
  那么 淘汰路径为 O(1)（VecDeque 或等价），不执行 Vec::remove(0)

<!-- 来源: shadow-060-m1r5-tui-wiring -->
### Rule: scroll-bounds-correct — 滚动边界正确

场景: 长单行可滚到底（critical）
  标签: critical
  测试:
    过滤: test_long_wrapped_line_scrollable_to_bottom
    层级: 单元
  假设 单个 3000 字符无换行 delta 在 80 列内容窗
  当 反复下滚
  那么 可达最后换行行（max scroll ≥ wrapped_height - viewport）

场景: 短内容不露出空行
  测试:
    过滤: test_short_content_clamp_no_blank_rows
    层级: 单元
  假设 2 行内容在 17 行内容窗
  当 scroll_by(1)
  那么 scroll 上界为 0（不滚出内容露出空白）

<!-- 来源: shadow-060-m1r5-tui-wiring -->
### Rule: auto-follow-streaming — 流式自动跟随

场景: 未手动滚动时新内容可见（critical）
  标签: critical
  测试:
    过滤: test_streaming_auto_follows_bottom
    层级: 单元
  假设 缓冲已超视口且用户未滚动
  当 追加 TextDelta 并渲染
  那么 视口显示最新追加行（自动跟随到底部）

场景: 用户手动滚动后不强制跟随
  测试:
    过滤: test_manual_scroll_stops_follow
    层级: 单元
  假设 用户已手动上滚
  当 追加 TextDelta 并渲染
  那么 视口保持用户位置（不抢回底部）

<!-- 来源: shadow-060-m1r5-tui-wiring -->
### Rule: line-bounded — 单行长度有界

场景: 无换行长流单行被截断（critical）
  标签: critical
  测试:
    过滤: test_open_line_truncated_not_unbounded
    层级: 单元
  假设 大量文本无换行持续流式
  当 推入 TextBuffer 并渲染
  那么 单行长度受上限约束（无界 String 不累积，渲染帧时延不随内容线性恶化）

<!-- 来源: shadow-060-m1r5-tui-wiring -->
### Rule: tool-cards-bounded — 工具卡片有界

场景: 海量工具调用卡片不无界增长（critical）
  标签: critical
  测试:
    过滤: test_tool_cards_evict_oldest
    层级: 单元
  假设 会话产生超过上限的工具调用
  当 渲染
  那么 tool_cards 不超过上限且旧卡片被淘汰（内存有界）

<!-- 来源: REQ-SHADOW-038-TUI -->
### Rule: task-card-description-head — task 卡头行 description 单行摘要

场景: description 单行头
  测试:
    过滤: test_tool_card_task_description_head
    层级: 单元
  假设 一次携带 description 的 task 调用卡
  当 取折叠行集
  那么 头行为 description 单行摘要且不含 prompt 文本

场景: 旧回放行数 fallback
  测试:
    过滤: test_tool_card_task_head_legacy_line_count
    层级: 单元
  假设 一次无 description 的历史 task 调用卡（prompt 多行）
  当 取折叠行集
  那么 头行为 prompt 行数计数的单行 fallback 且不含 prompt 文本

<!-- 来源: REQ-SHADOW-038-TUI -->
### Rule: task-card-row-agent-label — 委派行 label 仅 agent 名

场景: 委派行仅 agent 名
  测试:
    过滤: test_subagent_row_label_agent_only
    层级: 单元
  假设 一张 task 卡收到 start 记录
  当 取委派行 label
  那么 label 为 agent 名且不含 prompt 摘要文本

场景: 并行扇出无 prompt 墙
  测试:
    过滤: test_task_card_fanout_no_prompt_wall
    层级: 单元
  假设 一张 task 卡收到三个委派的 start/usage/stop 记录
  当 取折叠全行集
  那么 行集中 prompt 原文出现零次且行数有界

<!-- 来源: REQ-SHADOW-038-TUI -->
### Rule: task-card-expand-live-tail — 展开任务卡为实时活动投影尾

场景: 展开实时活动尾
  测试:
    过滤: test_task_card_expand_live_tail
    层级: 单元
  假设 一张 task 卡其委派活动流已有内容
  当 展开取行集
  那么 各委派渲染活动投影尾且行集不含 prompt 参数面

场景: 展开尾有界省略
  测试:
    过滤: test_task_card_expand_tail_cap
    层级: 单元
  假设 某委派活动流超过投影尾上限
  当 展开取行集
  那么 该委派至多渲染上限行并以省略行计量被隐藏行数

场景: 非 task 卡展开不变
  测试:
    过滤: test_tool_card_expand_non_task_unchanged
    层级: 单元
  假设 一张 bash 卡
  当 展开取行集
  那么 仍为参数族与结果族（含既有行帽）

<!-- 来源: shadow-060-m1r5-tui-wiring -->
### Rule: stdin-tty-degraded — 非交互 stdin 降级

场景: stdin 管道时降级 Plain（critical）
  标签: critical
  测试:
    过滤: test_piped_stdin_mode_not_tui
    层级: 单元
  假设 stdout 为 TTY 但 stdin 为管道
  当 TermContext::detect().mode()
  那么 返回 Plain 或 Headless（不进 Tui/raw mode），不返回错误

<!-- 来源: shadow-060-m1r5-tui-wiring -->
### Rule: diff-classify-order — diff 分类顺序正确

场景: 内容以 ++ 开头的变更行标 Add（critical）
  标签: critical
  测试:
    过滤: test_diff_add_line_starting_plusplus_classified_add
    层级: 单元
  假设 diff 含变更行 `+++important`（+ 标记 + 内容以 ++ 开头）
  当 classify 该行
  那么 分类为 Add（非 Other/文件头），并被 has_change 计数

场景: 真实文件头仍标 Other
  测试:
    过滤: test_diff_file_header_still_other
    层级: 单元
  假设 diff 含 `+++ b/notes.txt`
  当 classify 该行
  那么 分类为文件头（Other）

<!-- 来源: shadow-071-m1r7-tui-efficiency -->
### Rule: render-cache-class — 渲染缓存化且失效完备（类级）

本规则把「渲染热路径（wrapped_height / 展开卡片参数 / 通知行）缓存化，且每个改变内容的入口都触发失效」
作为**一个类**约束：新增内容变更入口未接失效即违反；输出逐字节不变。

场景: 内容变更入口全部触发缓存失效（critical，结构守卫）
  标签: critical
  测试:
    过滤: test_render_cache_invalidated_on_all_mutation_sites
    层级: 单元
  当 扫描 Model 的全部内容变更入口（push_delta / 通知增删 / eviction / resize）
  那么 每个入口都会使 wrapped_height 缓存失效（无遗漏变更入口未接失效）

场景: 内容未变时连续渲染复用缓存（结构约束）
  测试:
    过滤: test_unchanged_render_reuses_cache
    层级: 单元
  当 内容未变的 Model 连续两次渲染（可观察重算调用计数）
  那么 第二次渲染不重算 wrapped_height / 不重序列化展开卡片参数（缓存命中）

<!-- 来源: shadow-071-m1r7-tui-efficiency -->
### Rule: wrapped-height-cached-and-correct — wrapped_height 缓存且正确

场景: 内容变更后缓存失效、高度反映新内容（critical）
  标签: critical
  测试:
    过滤: test_wrapped_height_updates_after_push_delta
    层级: 单元
  假设 一个 Model 已缓冲若干文本并调用过 wrapped_height（已缓存）
  当 push_delta 追加多行后再调用 wrapped_height
  那么 返回值反映追加后的总高度（缓存已失效重算），非陈旧缓存值

场景: resize 后高度重算
  测试:
    过滤: test_wrapped_height_recomputes_on_resize
    层级: 单元
  假设 一个 Model 在窄宽度下已缓存 wrapped_height
  当 content_width 变化（resize）后再调用 wrapped_height
  那么 返回值按新宽度重算（换行行数变化被反映）

<!-- 来源: shadow-071-m1r7-tui-efficiency -->
### Rule: tool-card-args-cached — 展开卡片参数缓存

场景: 展开卡片参数行缓存且不陈旧
  测试:
    过滤: test_tool_card_args_cached_and_not_stale
    层级: 单元
  假设 一张含参数对象的 ToolCard
  当 toggle_tool 展开后连续两次渲染 tool_lines
  那么 两次渲染行一致，且与 `serde_json::to_string_pretty(arguments)` 逐行一致（缓存输出 = 全量序列化输出）

<!-- 来源: shadow-071-m1r7-tui-efficiency -->
### Rule: render-output-equivalent — 渲染输出不回归

场景: 多帧渲染输出与未缓存基线一致（回归）
  测试:
    过滤: test_render_output_equivalent_across_frames
    层级: 单元
  假设 一个含文本、展开卡片与通知的 Model
  当 连续绘制多帧
  那么 每帧渲染输出与未缓存语义基线逐字节一致（无残留、无陈旧内容）

<!-- 来源: shadow-071-m1r7-tui-efficiency -->
### Rule: unknown-card-cache-safety — 未知卡片操作不污染缓存

场景: 对未知 call_id 展开/折叠不污染缓存（错误路径）
  测试:
    过滤: test_toggle_unknown_card_does_not_poison_cache
    层级: 单元
  假设 一个已缓存 wrapped_height 与若干卡片参数的 Model
  当 对不存在的 call_id 调用 toggle_tool
  那么 操作安全无副作用（不 panic、不新增卡片、不篡改既有缓存），后续 wrapped_height 与 tool_lines 输出不变

<!-- 来源: shadow-130-m4-tui-keyboard-protocol -->
### Rule: probe-determines-support — 探测决定是否启用
场景: 支持终端启用增强
  测试:
    过滤: test_keyboard_probe_parses_supported
    层级: 单元
  假设 探测发出 `\x1b[?u` query 后收到支持响应（fixture 字节 `\x1b[?1;2;3$u`，解析为支持）
  当 解析探测结果（`csi_u_response_supported` 纯函数）
  那么 支持性判定为真且 TUI 经 guard 启用 `PushKeyboardEnhancementFlags`
      （启用序列由 `test_terminal_guard_keyboard_enhancement_pop_on_exit` 覆盖）

场景: 超时/不支持回退
  测试:
    过滤: test_keyboard_probe_timeout_degrades
    层级: 单元
  假设 探测超时或响应非支持（空 buffer / 无 `$u` 终止帧）
  当 解析探测结果
  那么 不 Push、事件循环保持标准键事件（零行为差异）

<!-- 来源: shadow-130-m4-tui-keyboard-protocol -->
### Rule: guard-symmetric — 启用与恢复对称
场景: 正常退出 Pop
  测试:
    过滤: test_terminal_guard_keyboard_enhancement_pop_on_exit
    层级: 守卫
  假设 `TerminalGuard::enter(control, alt=true, bp=true, kb_enhance=true)`
  当 restore / Drop 正常退出
  那么 `PopKeyboardEnhancementFlags` 与 `disable_bracketed_paste` / `leave_alternate_screen` /
      `disable_raw_mode` 同序被调用且状态复位（mock 记录序列断言，幂等）

场景: panic 也恢复（不留协议状态）
  测试:
    过滤: test_terminal_guard_keyboard_enhancement_pop_on_panic
    层级: 单元
  当 强制退出（panic unwind）
  那么 Drop 恢复——`PopKeyboardEnhancementFlags` 被调用（仿 lifecycle.rs 既存 panic 测试形状，
      catch_unwind + mock 序列断言）

<!-- 来源: shadow-130-m4-tui-keyboard-protocol -->
### Rule: precise-keys-consumed — 精确键被消费
场景: Ctrl+字母与纯字母区分
  测试:
    过滤: test_interactive_precise_key_dispatch
    层级: 单元
  假设 增强已启用（经 mock/probe）
  当 事件循环收到 Ctrl+C（`KeyEventKind::Press`）vs 纯 'c'（对比 `KeyEventKind::Repeat`）
  那么 Press 中断、Repeat 不重复触发中断/提交（`KeyEventKind` 判定命中；crossterm `KeyEvent`
      构造测试，`test_interactive_precise_key_dispatch`）

<!-- 来源: shadow-130-m4-tui-keyboard-protocol -->
### Rule: non-tty-degradation — 非 TTY 不启用
场景: 管道/CI 不启用
  测试:
    过滤: test_keyboard_probe_applicable_non_tty
    层级: 集成
  当 任一 stdio 非终端（管道/CI，同 011 检测 → probe 不适用）
  那么 无 Push（不进入增强协议路径；headless 语义不渲染 TUI）

<!-- 来源: shadow-131-m4-tui-visual-overhaul -->
### Rule: markdown-rendered — 助手消息 markdown 富文本渲染
场景: 块级语法渲染
  测试:
    过滤: test_markdown_block_heading_bold_code_blockquote
    层级: 单元
  当 解析含标题/粗体/围栏代码块/引用的 md（纯函数 `render_markdown`）
  那么 产出结构正确的 styled lines：标题保留 `#` 且 bold、粗体 bold、行内码 cyan、代码块整体 dim、
      引用绿色前缀（fixture 直接执行，不依赖真实终端）

场景: 行内语法渲染
  测试:
    过滤: test_markdown_inline_code_link_em
    层级: 单元
  当 解析含行内码/链接/斜体的 md
  那么 行内码 cyan、链接 cyan+下划线、斜体 italic（克制 4 语义色 + 修饰）

场景: 有序列表编号递增
  测试:
    过滤: test_markdown_ordered_list_increments_item_numbers
    层级: 单元
  当 解析 `1. / 2. / 3.` 顺序列表（话语料 bug.md 症状：全部序号渲染为 1）
  那么 逐项编号从列表起始号发出并递增（`1. / 2. / 3.`），无序列表保持 `•`

场景: 有序列表起始号与嵌套
  测试:
    过滤: test_markdown_ordered_list_start_number_and_nesting
    层级: 单元
  当 解析起始号非 1 的有序列表与嵌套子弹列表
  那么 起始号被保留（`3. / 4.`）、无序子层为 `•`、子层结束后外层编号恢复递增

场景: 流式表格 holdback
  测试:
    过滤: test_markdown_table_holdback_unclosed_off_screen
    层级: 单元
  假设 表格 block 尚未结束（流式中途截断）
  当 渲染该帧
  那么 表格行不上屏（避免半表）——表格换行后完整上屏（对齐 codex table_holdback）

场景: 代码块内部空行渲染恰一空行
  测试:
    过滤: test_markdown_code_block_blank_line_renders_one_row
    层级: 单元
  假设 围栏代码块内两行代码之间含空行
  当 渲染一帧
  那么 两行代码之间缓冲区中恰有一条全空白物理行（`split_inclusive('\n')` 按终结符关行，
      内部空行不再被当块尾随换行吞掉）

<!-- 来源: shadow-131-m4-tui-visual-overhaul -->
### Rule: activity-indicator — 思考/输出可见与动画可测
场景: 三色级字形
  （2026-09-10 修订：静默工作=全色彩模式含 None 的 ●/◌ 形状闪烁；streaming=●+
    相位键控颜色脉冲；None streaming=静态 `•`）
  测试:
    过滤: test_activity_glyph_truecolor_ansi_static
    层级: 单元
  当 以 TrueColor/Ansi256/None 三种 color_mode 调 `activity_glyph`
  那么 静默工作 blink-on 相返回 `●`、blink-off 相返回 `◌`；streaming 相返回 `●`
    且 None streaming 返回静态 `•`（纯函数断言）

场景: 动画帧序列（不等真实时间）
  测试:
    过滤: test_activity_glyph_frame_sequence_differs
    层级: 单元
  当 连续 tick 0..N
  那么 blink 相位翻转处字形/样式不同、同相位内保持稳定（1Hz 推进非 5Hz 频闪；
    以注入 tick 驱动，非 sleep）

场景: 静默工作全模式可见闪烁（critical）
  （2026-09-10 修订，bug.md 指示器条：工具运行期与卡死可区分——形状交替是
    无色通道下唯一信号）
  标签: critical
  测试:
    过滤: test_activity_glyph_blinks_in_every_color_mode
    层级: 单元
  当 以 None/16/256/TrueColor 四模式分别取 blink-on 与 blink-off 相位字形
  那么 每一模式的形状都在 `●`/`◌` 间交替（运行中恒可见，不依赖颜色能力）

场景: 闪烁节拍 1Hz 无频闪
  测试:
    过滤: test_activity_blink_cadence_holds_within_phase
    层级: 单元
  当 取一个相位内的全部 5 个 tick 与下一相位的全部 5 个 tick
  那么 相位内字形恒定（无频闪）、相位边界精确翻转（500ms 半周期）

场景: 超时可感知
  测试:
    过滤: test_activity_label_elapsed_over_threshold_warns
    层级: 单元
  当 elapsed 越过默认工具期限阈值(30s)
  那么 指示进入告警色（网络中断/卡死可感知的视觉信号）

场景: 时长分级格式
  测试:
    过滤: test_activity_label_tiered_duration_format
    层级: 单元
  当 activity_label 分别格式化 45 / 59 / 60 / 125 / 3600 / 3723 秒
  那么 输出 45s / 59s / 1m 0s / 2m 5s / 1h 0m 0s / 1h 2m 3s
    （<60s 纯秒；<1h 分秒两段；>=1h 时分秒三段；零值段不省略）

场景: 活动指示驻输入栏上方行（2026-09-21 迁移, critical）
  标签: critical
  测试:
    过滤: test_activity_indicator_renders_above_input
    层级: 单元
  假设 回合活动中的模型渲染一帧
  当 读取完整帧行
  那么 活动行恰为输入栏上缘线之上的一行，含闪烁 glyph 与分级时长，
      且 header 行无指示器残留

场景: header 纯品牌行且状态词驻活动行（2026-09-23 修订）
  测试:
    过滤: test_header_drops_model_footer_keeps
    层级: 单元
  假设 已有回合的模型渲染一帧
  当 读取完整帧行
  那么 header 行仅含品牌 `shadow`、无 run/idle 状态词与模型身份段，
      footer 仍携带模型段

场景: idle 帧活动行显 idle（2026-09-23 常驻化）
  测试:
    过滤: test_idle_frame_activity_row_shows_idle
    层级: 单元
  假设 idle 模型渲染一帧
  当 读取完整帧行
  那么 输入栏上缘线之上的常驻活动行显暗色 `idle` 字样，
      且全程无指示器 glyph（闪烁专属运行态）

场景: 极矮终端丢弃活动行
  测试:
    过滤: test_short_terminal_drops_activity_row
    层级: 单元
  假设 回合活动中的模型以高度小于 8 行渲染一帧
  当 读取完整帧行
  那么 无活动行（随输入带同弃，内容区保满行数）

<!-- 来源: shadow-131-m4-tui-visual-overhaul -->
### Rule: key-router — 键位路由为纯 reducer
场景: 翻页键滚动
  测试:
    过滤: test_key_router_page_keys_still_scroll
    层级: 单元
  当 PageUp/PageDown 键入（reducer 输入）
  那么 产生 Scroll(±N) Action（↑/↓ 自合约 195 起归光标/历史导航，滚轮经鼠标捕获滚动）

场景: Ctrl+C 双按退出与中断
  测试:
    过滤: test_key_router_ctrl_c_double_exit
    层级: 单元
  假设 空闲态
  当 首次 ⌃C
  那么 进入 Exiting 状态（footer 显示 press ^C again），再按一次 → Exit
  并且 超时后自动回 Idle（reducer 推进，不 sleep）

场景: 运行中 ⌃C 中断
  测试:
    过滤: test_key_router_ctrl_c_interrupts_running
    层级: 单元
  假设 turn 进行中
  当 ⌃C
  那么 产生 Interrupt Action（取消信号，不退出）

场景: 斜杠命令退出
  测试:
    过滤: test_key_router_slash_quit_exit
    层级: 单元
  当 输入 `/quit` 或 `/exit` 提交（slash 层）
  那么 产生 Exit Action（`/compact` 等其它斜杠不受影响）

场景: 帮助开关
  测试:
    过滤: test_key_router_question_help_toggle
    层级: 单元
  当 键入 `?`
  那么 帮助总览开/关切换（reducer 状态翻转）

场景: 帮助内容完整
  测试:
    过滤: test_render_help_overlay_lists_exit_scroll_slash
    层级: 单元
  当 打开帮助总览（ShortcutOverlay 形态：整行 dim、单列）
  那么 包含完整键位清单：`↑/↓` 历史/光标、`PageUp/PageDown` 翻页、滚轮滚动、
      `Ctrl+Enter`/`Alt+Enter`/`\+Enter` 换行、`Ctrl+A/E/U` 行编辑、`Ctrl+C` 中断运行/双按退出、
      `/quit` `/exit` 退出、`/compact`、`?` 关闭帮助（用户可据此完成全部操作，无隐藏键位）

<!-- 来源: shadow-131-m4-tui-visual-overhaul -->
### Rule: tool-cards — 工具三态与单行摘要
场景: 三态状态符
  测试:
    过滤: test_render_tool_status_ok_err_pending
    层级: 单元
  当 分别注入无 result / ok / !ok 的 ToolCard
  那么 渲染为 `●`(dim) / `✓`(绿) / `✗`(红) 状态符（帧断言）

场景: 单行可读摘要
  测试:
    过滤: test_tool_arg_summary_extraction
    层级: 单元
  当 对各工具参数构造卡
  那么 bash→command 字段、read/grep/glob→path、edit/write→path、ssh→action；
      未知/非法→单行 JSON fallback（纯函数断言）

<!-- 来源: shadow-131-m4-tui-visual-overhaul -->
### Rule: user-block — 用户消息暗色底块
场景: 通栏底部与前缀
  测试:
    过滤: test_render_user_block_background
    层级: 单元
  当 UserPrompt 事件入 Model 后渲染
  那么 首行 `› ` 前缀 + 行宽 pad 的暗色 bg（TextBackend buffer 断言该行存在 bg 样式、其余内容不受影响）

场景: 空白提示行渲染恰一空行
  测试:
    过滤: test_user_blank_line_renders_one_row
    层级: 单元
  假设 多行提示文本两行之间含空行
  当 渲染一帧
  那么 两行之间缓冲区中恰有一条全空白物理行（空白行无 pad——pad 产生的 whitespace-only
      行会被 wrapped Paragraph 双画，block_rows 估算臂与 push_block_lines 绘制臂同规则镜像）

<!-- 来源: shadow-131-m4-tui-visual-overhaul -->
### Rule: footer-stats — 实时 stats 与最低保真
场景: model 与 ctx% 恒显
  测试:
    过滤: test_render_footer_stats_model_ctx_always_visible
    层级: 单元
  假设 注入 (ctx, cache, tokens, turn, branch) stats（ctx 经 `estimate_tokens_messages` /
      `budget().effective_window`、cache 经 `steady_state_hit_rate`、↑tokens 为诊断 `hit+miss` 和 < W
      、↓ 为 TextDelta 累计、turn 经 `next_turn_id`、branch 由 CLI 注入）
  当 标准宽度渲染
  那么 footer 显示 model·provider 与 ctx%＋cache/↑↓/turn/branch（右段 stats）；
      permission mode 全行恰出现一次（合约 182 左段单源，右段 mode 退役）

场景: 窄屏分段折行
  测试:
    过滤: test_footer_narrow_wraps_all_segments_visible
    层级: 单元
  当 宽度 120→80→60→30 逐个渲染
  那么 丢弃阶梯已退役（合约 212），全部分段贪心折行整段可见、行首行尾零悬挂分隔，**model 与 ctx% 始终可见**；
      每宽不 panic（响应式矩阵）

场景: 极窄只剩必显
  测试:
    过滤: test_render_extreme_narrow_model_ctx_only
    层级: 单元
  当 极窄(<40)渲染
  那么 footer 仅剩 model·ctx% 且输入区前缀压缩、不丢内容、不 panic

场景: 全宽度矩阵不 panic
  测试:
    过滤: test_render_all_widths_no_panic
    层级: 单元
  当 120/80/60/30/极窄各渲染含消息+工具+通知的 Model
  那么 全部不 panic 且每帧含 model 与 ctx%

场景: 宽屏内容区全宽渲染
  测试:
    过滤: test_render_wide_screen_full_width_content
    层级: 单元
  当 在 ≥120 列（如 211 列）终端渲染含 markdown 消息的 Model
  那么 内容行铺满整帧宽度（首列即内容起始列，无居中 inset 留白），折行按整帧宽计，
      model.content_width == 帧宽（滚动界与渲染同一面积）

<!-- 来源: shadow-131-m4-tui-visual-overhaul -->
### Rule: resize-keep — SIGWINCH 重排不丢内容
场景: 跨尺寸滚动保持
  测试:
    过滤: test_render_resize_keeps_scroll_position
    层级: 单元
  假设 长文本手工上滚到 p
  当 宽度 100→50→100 变更
  那么 scroll 在新宽度 wrapped-height 上重建 clamp、follow 姿态保持、可视文本不重置到顶（071 缓存按
      (宽,高)失效复用）

<!-- 来源: shadow-131-m4-tui-visual-overhaul -->
### Rule: input-visible — 输入区可见
场景: prompt 渲染
  测试:
    过滤: test_render_input_prompt_visible
    层级: 单元
  假设 model.prompt = "ls -la"
  当 渲染
  那么 出现 `❯ ls -la` 输入行（挂在 footer 上方；空 prompt 仍显示 `❯ `）

<!-- 来源: shadow-131-m4-tui-visual-overhaul -->
### Rule: ansi-smoke — 真实终端边界
场景: PTY ANSI 输出含颜色
  测试:
    过滤: test_render_pty_ansi_smoke_colors
    层级: 单元
  当 经 CrosstermBackend 渲染含用户块/工具✓/警告通知的帧到字节缓冲
  那么 字节含 ANSI 颜色序列（用户底块 bg、✓ 绿、⚠ 黄）与文本（`test_crossterm_backend_ansi_stream` 形态）

<!-- 来源: shadow-131-m4-tui-visual-overhaul -->
### Rule: golden-visual — 观感全自动化（无人工验收）
场景: 整帧 golden 快照
  测试:
    过滤: test_render_golden_frame_snapshot_scenes
    层级: 单元
  当 以多场景（用户+助手 md+工具三态+通知+stats+输入区）× 多尺寸（120/80/60/30/极窄）渲染
  那么 每帧完整 cell 快照（字符+fg/bg/modifier 矩阵）与 golden 精确一致（非子串断言）

场景: 样式契约逐元素
  测试:
    过滤: test_render_style_contract_elements
    层级: 单元
  当 渲染含全部 UI 元素的帧
  那么 按观感规格逐 cell 断言：用户底块 bg=user_bg、✓ 绿、✗ 红、● 进行 dim、⚠ 黄、ⓘ 青、
      ctx%>70 黄 >90 红、header brand、快捷键 dim、md code cyan/bold/italic/link 修饰
      （样式契约=唯一真源，断言失败即测试失败）

场景: 动画帧序列 golden
  测试:
    过滤: test_render_activity_frame_sequence_golden
    层级: 单元
  当 以注入 tick 0..N 渲染活动指示帧
  那么 帧序列快照呈现推进（TrueColor 亮度波 / ANSI ●↔◦ 交替 / None 静态），与 golden 序列一致
      （观感与节奏自动化断言，不 sleep 真实时间）

场景: PTY 端到端会话（真实子进程）
  测试:
    过滤: test_pty_e2e_session_scripted_keys
    层级: 集成
  当 以伪终端 spawn 真实 `shadow` 子进程并脚本喂键（提交 prompt / ⌃C 双按 / ↑↓ 滚动 / `/quit`）
  那么 抓取的 ANSI 输出断言：用户底块颜色序列、工具✓ 绿卡、状态栏 stats、动画帧推进、双按退出路径
      ——全部在真实 crossterm 后端下出现；断言失败即测试失败（替代人工验收）

场景: 单入口守卫（渲染/键路由无分叉）
  测试:
    过滤: test_render_single_entry_guard
    层级: 守卫
  当 扫描 interactive 与 render 生产源码
  那么 渲染仅经 `Renderer::draw` 单入口、键路由仅经 `key_router` reducer（无内联键分支）、
      渲染/路由区域无 `#[cfg(test)]` 生产分叉——守卫必红即回归（family guard 先例）

场景: 会话级 golden 矩阵（穷举真实路径）
  测试:
    过滤: test_golden_session_scenario_matrix
    层级: 集成
  当 按脚本事件流推进 Model（prompt→流式→工具调用→结果成功/失败/落盘→通知五级→压缩→错误→子代理→
      权限请求→退出确认→帮助→动画 tick 帧→resize→极窄屏）
  那么 每个事件后每一帧均与 golden 逐 cell 相等（字符+fg/bg/modifier）——用户可见画面全集被锁定，
      矩阵外画面=测试缺口

场景: ANSI 回放等价（真实后端 == 测试 golden）
  测试:
    过滤: test_pty_ansi_replay_matches_testbackend_golden
    层级: e2e
  当 同一 Model 场景分别经 TestBackend（golden cell 矩阵）与 CrosstermBackend（ANSI 字节流，
      再由 `vt100` 解析回 cell 矩阵）
  那么 两 cell 矩阵逐 cell 相等（字符+fg/bg/modifier）——真实终端后端所见与测试 golden 数学化一致，
      杜绝「测试通过但实际运行与设计不符」

<!-- 来源: shadow-131-m4-tui-visual-overhaul -->
### Rule: memory-render-faces — 记忆呈现面（2026-09-24 自 180 迁入）
场景: 内容区 Saved/Improved 横幅（2026-09-23 三次修订新增）
  测试:
    过滤: test_memory_saved_banner_rendered
    层级: 单元
  当 TUI 收到 MemorySaved { verb: "saved"|"improved", topics } 事件
  那么 时间线渲染「Saved N memories / Improved N memories — 文件清单」
  通知（CC renderMemorySaved banner 同构）

场景: 状态栏黄色 dreaming... 随起随灭（critical）
  标签: critical
  测试:
    过滤: test_status_bar_yellow_dreaming_starts_and_clears
    层级: 集成
  当 DreamStarted 事件到达 TUI
  那么 状态栏显示黄色 dreaming...；DreamFinished 事件到达即消失
  并且 手动 /dream 与退出臂两面均覆盖（事件驱动，TUI 零自行推断）

场景: 记忆注入渲染为 reminder 样式块
  测试:
    过滤: test_memory_recall_injected_renders_as_notice
    层级: 单元
  当 MemoryRecallInjected 事件到达 TUI
  那么 渲染为 system-reminder 样式时间线块并列出注入主题名

<!-- 来源: shadow-132-m4-tui-input-review-fix -->
### Rule: probe-deadline — 探测窗口纪律（deadline 覆盖全部路径）
场景: 响应首读即达
  测试:
    过滤: test_probe_read_loop_response_found
    层级: 单元
  当 probe_read_loop 的首读即含 CSI-u 帧（`\x1b[?1;1$u`）
  那么 返回 true（不等待 deadline）

场景: 响应分片累积
  测试:
    过滤: test_probe_read_loop_split_frame
    层级: 单元
  当 CSI-u 帧跨多次 read 分批到达（终端分片发送）
  那么 累积后返回 true（帧检测对读边界不敏感）

场景: 持续数据越过期限即止（C1 回归）
  测试:
    过滤: test_probe_read_loop_deadline_while_data_flows
    层级: 单元
  假设 每次 read 都返回无帧的持续数据（启动时粘贴/按住 Enter 的形状）
  当 越过 deadline
  那么 返回 false——数据路径同样受期限约束，循环不无限延伸、不忙碌自旋

场景: WouldBlock 至期限返回假
  测试:
    过滤: test_probe_read_loop_would_block_until_deadline
    层级: 单元
  假设 无响应且 read 持续 WouldBlock（不支持 CSI-u 的终端）
  当 100ms 期限到达
  那么 返回 false（标准键降级路径）

场景: EOF 与读错误立即返回假
  测试:
    过滤: test_probe_read_loop_eof_and_error
    层级: 单元
  当 read 返回 0（EOF）或 io 错误
  那么 立即返回 false（不等 deadline）

<!-- 来源: shadow-132-m4-tui-input-review-fix -->
### Rule: probe-after-raw-mode — 探测后置于 raw mode
场景: 协商后置接线（结构守卫）
  测试:
    过滤: test_probe_negotiation_after_guard_structural
    层级: 守卫
  当 扫描 interactive.rs 生产源码
  那么 `TerminalGuard::enter` 调用位于 `probe_keyboard_enhancement().await` 之前、且
      `guard.enable_keyboard_enhancement()` 位于探针之后、且协商失败分支含 stderr 提示
      `err_out`——顺序回归即红（canonical 模式探针必然盲读，顺序是特性存亡的单一开关；
      stderr 提示即 output-mode 覆盖）

场景: 后置协商对称恢复
  测试:
    过滤: test_terminal_guard_post_enter_keyboard_enhancement
    层级: 守卫
  当 guard 以 enhancement=false 进入后调用 `enable_keyboard_enhancement()`
  那么 keyboard_enhancement_active() 为 true，restore 后为 false，事件序含
      enable_kb/disable_kb（对称弹栈，与 130 Pop 家族一致）

场景: enable 失败降级不退场
  测试:
    过滤: test_terminal_guard_post_enter_enable_failure_degrades
    层级: 守卫
  当 control 的 enable_keyboard_enhancement 返回错误
  那么 方法返回 Err、guard 保持 raw/alt/bracketed 等其余模式、restore 不弹 disable_kb
      （降级=标准键，终端状态不残留）
  并且 CLI 接线以 stderr 提示后继续（err_out 提示存在、不退出——结构守卫场景断言源码形状）

<!-- 来源: shadow-132-m4-tui-input-review-fix -->
### Rule: input-multiline — 输入栏多行自适应
场景: 超宽文本按格断行
  测试:
    过滤: test_wrap_cells_cjk_and_ascii
    层级: 单元
  当 wrap_cells 处理 ASCII/CJK 混合文本（宽度真源 `unicode-width 0.2.0` 与 ratatui 同版）
  那么 每行不超过 max_cells 显示格、CJK 占 2 格且不跨行拆分、单个字形宽于整行跳过显示、
      空串产出单个空行（表驱动断言）

场景: 换行输入多行渲染
  测试:
    过滤: test_render_input_multiline_rows
    层级: 单元
  假设 model.prompt 含 `\n`（IME 粘贴多行形状，`\r\n`/`\r` 归一为换行）
  当 渲染
  那么 渲染结果含多行：首行含 `❯ ` 前缀与首段文本，后续行无前缀（TestBackend 逐行断言
      CJK 投影形状）

场景: 动态高度封顶滚动
  测试:
    过滤: test_render_input_rows_capped_scrolled
    层级: 单元
  当 prompt 行数超过 MAX_INPUT_ROWS=5
  那么 高度封顶 5 行且滚动显示尾部：首行前缀随滚动移出、末行可见、内容区不塌陷

场景: 光标位于末行文本末尾（单源，C4 回归）
  测试:
    过滤: test_caret_position_multiline_last_row
    层级: 单元
  当 caret_position 以多行 wrapped rows 计算
  那么 光标在最后可见行文本末尾（x=末行宽，无前缀列偏移；单行时 x=2+文本宽——公式统一为
      x=末行宽，单行末行即含前缀）

场景: 0 宽输入区无光标不 panic（C3 回归）
  测试:
    过滤: test_caret_position_clamped_and_zero_width
    层级: 单元
  假设 input.width==0 或 input.height==0
  那么 caret_position 返回 None（无 u16 下溢，回退链第一级）
  当 行宽超出 input.width
  那么 x 钳制到 `input.x + input.width - 1`（回退链第二级，逐级覆盖）

场景: 0 宽终端整帧渲染不 panic
  测试:
    过滤: test_render_zero_width_input_no_panic
    层级: 单元
  当 以 TestBackend(0, 10) 渲染含中文 prompt 的 Model
  那么 整帧 draw 正常返回（渲染健壮性：异常降级为 notice 不 panic——shadow-tui CLAUDE.md）

场景: 空 prompt 输入行仍可见
  测试:
    过滤: test_render_input_prompt_visible
    层级: 单元
  当 model.prompt 为空
  那么 prompt 行仍渲染 `❯ `（131 既有契约保持）

<!-- 来源: shadow-132-m4-tui-input-review-fix -->
### Rule: submit-semantics — 提交语义不回归
场景: 粘贴多行完整入 prompt
  测试:
    过滤: test_key_router_paste_inserts_whole_text
    层级: 单元
  当 Event::Paste 携带多行中文文本
  那么 产生 Insert 且文本原样入 prompt（换行保留，Enter 提交全文——132 不改键路由语义）

场景: PTY 端到端粘贴渲染
  测试:
    过滤: test_pty_e2e_bracketed_paste_chinese_input
    层级: 集成
  当 真实 `shadow` 子进程收到 bracketed paste（中文）
  那么 ANSI 输出逐列出现 8 个中文字形（列 3..=17）且光标停在前缀后列 19（
      132 修复后既有断言原样通过，布局不漂移）

<!-- 来源: shadow-140-m4-tui-wrap-parity -->
### Rule: wrap-parity — 估算与渲染同源
场景: 四族块混合语料奇偶一致（critical）
  标签: critical
  测试:
    过滤: test_wrapped_height_matches_rendered_rows_all_blocks
    层级: 单元
  假设 模型含英文散文/CJK/超长 token 的 Reasoning、多行英文散文的 Assistant markdown、
  多行 User 输入与 info/warn Notice
  当 以 TestBackend 高窗渲染一帧（滚动为 0）
  那么 内容区最后非空行位置 == header+sep+wrapped_height-1

场景: 多行用户输入逐行计数
  测试:
    过滤: test_user_multiline_wrapped_height_per_line
    层级: 单元
  假设 User 块含 100 条短行（每行远窄于窗宽）
  当 读取 wrapped_height
  那么 高度恰为 100（旧行为按字符数 ceil 远小于此）

<!-- 来源: shadow-140-m4-tui-wrap-parity -->
### Rule: reasoning-cache — 流式增量成本
场景: 多 delta 流式高度与一次性等效
  测试:
    过滤: test_reasoning_streaming_height_matches_single_shot
    层级: 单元
  假设 模型 A 逐条 apply 三段 reasoning delta（行文本缓存随每次追加 take 后由
  wrapped_height 与渲染共享重建），模型 B 一次性 apply 等价拼接文本
  当 比较两者 wrapped_height
  那么 逐字节相等（缓存 take/重建不产生陈旧或重复计数）

场景: 守卫覆盖 reasoning 变异站点
  测试:
    过滤: test_render_cache_invalidated_on_all_mutation_sites
    层级: 单元
  假设 结构守卫扫描非测试源码的变异站点清单
  当 清单含 `fn apply_reasoning_delta`
  那么 该函数体必须调用 invalidate_wrapped_height（既有守卫语义扩展到新站点）

<!-- 来源: shadow-142-m4-tui-input-completion -->
### Rule: at-file-completion — @ 文件补全
场景: @ token 触发并列出候选（critical）
  标签: critical
  测试:
    过滤: test_at_token_triggers_file_completion
    层级: 单元
  假设 cwd 下存在 README.md 与 src/lib.rs
  当 输入 "@Re"
  那么 候选列表含 README.md 且由其排序首位（2026-10-29 修订：扫描只列当前
    层，根层不再列出 src/lib.rs 这类深层文件，故不再断言二者相对次序）

场景: 打分次序精确名优先于前缀优先于子串
  测试:
    过滤: test_file_candidate_scoring_order
    层级: 单元
  假设 cwd 下存在 "main.rs"、"main.rs.bak"、"my_main_helper.rs"
  当 以 "@main" 取候选
  那么 排序为 main.rs、main.rs.bak、my_main_helper.rs 且至多 20 条

场景: Tab 应用文件候选插入路径与尾随空格
  测试:
    过滤: test_tab_applies_file_candidate_with_trailing_space
    层级: 单元
  当 候选选中 README.md 时按 Tab
  那么 输入文本中的 "@Re" 被 "README.md " 替换

场景: 目录候选补尾斜杠不下钻空格
  测试:
    过滤: test_directory_candidate_appends_slash
    层级: 单元
  当 候选选中目录 src 时按 Tab
  那么 插入文本为 "@src/" 且无尾随空格

场景: 含空格路径自动加引号
  测试:
    过滤: test_space_path_quoted_on_apply
    层级: 单元
  假设 存在文件 "my notes.txt"
  当 应用该候选
  那么 插入文本为带双引号的 "\"my notes.txt\" "

场景: 无匹配得空候选且不 panic
  测试:
    过滤: test_no_match_yields_empty_menu
    层级: 单元
  当 输入 "@zzzz_no_such_file"
  那么 候选列表为空且界面正常渲染

场景: 隐藏与构建目录不入候选
  测试:
    过滤: test_hidden_and_build_dirs_excluded
    层级: 集成
  假设 cwd 下存在 .git/HEAD、target/debug/shadow、node_modules/pkg/index.js
  当 取目录候选
  那么 候选不含 .git、target、node_modules 下的任何路径
  并且 一级目录（如 src/）照常出现，其下的文件不在根层候选内（2026-10-29
    修订：扫描只列当前层，深层靠 @base/ 下钻）

场景: 目录应用后第二个 @ 弹出自己的候选（2026-10-29 修订）
  （操作员报告「无法多次 @，只有一次生效」的现场形状：目录应用刻意不带
    分隔符，下钻靠它；随之而来的 @ 于是落进同一 token，旧实现把整段当成
    一个查询，菜单再也不弹。修订后 token 必须以 @ 开头（边界规则不变），
    token 内最后一个 @ 之前的文本成为下钻前缀并入查询）
  测试:
    过滤: test_second_mention_after_directory_opens_its_own_menu
    层级: 集成
  测试:
    过滤: test_second_at_carries_the_applied_prefix_as_drill
    层级: 单元
  测试:
    过滤: test_mention_closes_once_caret_leaves_the_token
    层级: 集成
  假设 cwd 下存在 crates/shadow-cli/src/completion.rs
  当 输入 "@crates/shadow-cli/src/@comp"
  那么 菜单给出 crates/shadow-cli/src/completion.rs（第二个 @ 独立开菜单）

场景: 句中提及按光标定位且应用只替换该提及（2026-10-29 修订）
  （旧实现两处都不对：触发查询只看「缓冲最后一个空白之后的 token」，因此
    句中提及永远不弹菜单；应用时 truncate_at_token 从最后一个 @ 一直切到
    缓冲末尾，把提及右侧的正文一起删掉。修订后按光标定位 token，应用只替换
    该 token 的字节区间，caret 落在插入文本末尾）
  测试:
    过滤: test_mid_sentence_mention_completes_and_keeps_its_tail
    层级: 集成
  测试:
    过滤: test_at_mention_located_by_caret_not_by_buffer_tail
    层级: 单元
  假设 cwd 下存在 README.md
  当 输入 "see @RE and keep this tail" 且光标停在 "RE" 之后取候选并应用
  那么 缓冲变为 "see README.md  and keep this tail"（尾部正文保留）

场景: 根目录列举覆盖全部顶层条目（2026-10-29 修订）
  （旧扫描是深度优先递归：本仓 crates/ 子树一上来就吃满 100 条上限，导致
    doc/、docs/、knowledge/、specs/、scripts/、tui_crop/ 这些顶层目录在根 @
    下全部搜不到——操作员报告的「@ 对文件夹无效」正是这个形状。修订后扫描
    只列当前层一级条目，深度由 @base/ 下钻逐步推进。代价：根 @ 不再直接列出
    深层文件，须逐层下钻）
  测试:
    过滤: test_root_listing_reaches_every_top_level_directory
    层级: 集成
  假设 cwd 下 aaa/ 子目录本身就超过 100 条，另有 doc/ 与 specs/
  当 取根目录候选
  那么 候选恰为 aaa/、doc/、specs/ 三个一级条目（不漏顶层，也不下钻）

场景: 路径前缀查询按基目录下钻扫描
  测试:
    过滤: test_at_scoped_query_scans_base_directory
    层级: 集成
  假设 cwd 的 src/agent/ 下存在 loop.rs 且仓库根另有 100 个字典序更早的条目
  当 输入 "@src/agent/lo" 取候选
  那么 候选含 src/agent/loop.rs（基目录下钻不受根 cap 截断影响）

场景: 逐层下钻可达深层路径（2026-10-29 修订）
  测试:
    过滤: test_directory_drill_down_still_reaches_deep_paths
    层级: 集成
  假设 cwd 下存在 src/agent/loop.rs
  当 依次以 "@src"、"@src/"、"@src/agent/" 取候选
  那么 三级候选的首项依次为 src/、src/agent/、src/agent/loop.rs

场景: 多字节空白后触发不 panic
  测试:
    过滤: test_at_query_multibyte_boundary_safe
    层级: 单元
  当 对含全角空格后接 @token 的输入取触发查询
  那么 返回 @ 后的查询串且无字符边界 panic

场景: 应用只作用于菜单排序的那个提及（2026-10-29b 修订）
  （菜单在光标移动后仍然打开、仍然抢占 Tab：Left/Right/Home/End、Ctrl+A/E/U
    都不改菜单，于是旧实现按当前光标位置求提及，把为 @b 排出的候选写进了 @a
    ——实测 "@a @b" 变成 "bbb.md  @b"；光标停在不含 @ 的 token 里时更糟，旧
    回退分支把路径直接插进句子里，实测 "@RE extra" 变成 "@RE extraREADME.md "。
    修订后菜单携带它排序时的提及区间，区间不匹配即拒绝应用）
  测试:
    过滤: test_apply_refuses_a_menu_whose_mention_the_caret_left
    层级: 单元
  测试:
    过滤: test_apply_refuses_when_the_caret_sits_in_no_mention
    层级: 单元
  假设 cwd 下存在 bbb.md 与 README.md
  当 输入 "@a @b" 取候选后把光标移到行首再按 Tab
  那么 缓冲保持 "@a @b" 不变（拒绝应用，不覆盖另一个提及）

场景: 扫描上限前先排序且跳过项不占名额（2026-10-29b 修订）
  （旧实现按目录顺序取前 100 条再排序，于是哪些条目存活取决于 readdir 顺序：
    实测 130 个文件时恰好列出 100 个、f000..f029 全部丢失；点文件与 target/
    也是先占满 100 个原始名额再被丢弃。修订后先收集、再剔除跳过项、再排序、
    最后才应用可见上限）
  测试:
    过滤: test_root_listing_is_deterministic_above_the_cap
    层级: 集成
  假设 cwd 下 f0000..f0129.txt 共 130 个文件，另有 50 个点文件
  当 取根目录候选
  那么 恰为字典序最前的 100 个文件，且不含任何点文件

场景: 下钻失败被报告而非静默关菜单（2026-10-29b 修订）
  （下钻是到达根层以下内容的唯一途径，而 read_dir 失败曾与"没有匹配"完全
    同形：菜单消失、无任何提示）
  测试:
    过滤: test_unreadable_drill_root_is_reported_not_silent
    层级: 集成
  假设 cwd 下只有 docs/ 而没有 docss/
  当 输入 "@docss/" 取候选
  那么 无候选，且刷新结果携带指向 docss 的扫描失败

场景: 下钻前缀不得越出项目根（2026-10-29b 修订）
  测试:
    过滤: test_drill_prefix_cannot_escape_the_project_root
    层级: 集成
  假设 cwd 为 proj/，其同级存在 outside/SECRET.txt
  当 输入 "@../outside/" 取候选
  那么 无候选（补全菜单不列举项目之外的目录）

场景: 光标移动使已开菜单重新定位（2026-10-29b 修订）
  （菜单按光标定位提及，因此移动光标的按键正是让菜单失效的那一类。所有改文本
    的 arm 早已置 completion_dirty，光标 arm 却没有——于是为一个 token 排好的
    菜单能越过光标移动活下来，继续占着 Up/Down/Tab/Enter，并在这段"操作员正在
    读它"的停顿里一直渲染）
  测试:
    过滤: test_caret_moves_refresh_the_completion_menu
    层级: 单元
  当 在菜单打开时按 Left/Right/Home/End/Ctrl+P 上/下
  那么 该按键置 completion_dirty，去抖刷新按新光标重新排序（菜单不越界存活）

场景: 非字符边界光标不 panic（2026-10-29b 修订）
  （at_mention_at 是 pub API，调用方可能从显示列/字节偏移推出光标；旧实现只把
    caret 钳到串长，没有钳到字符边界，于是 text[..caret] 在多字节字符内部 panic）
  测试:
    过滤: test_non_boundary_caret_never_panics
    层级: 单元
  假设 缓冲为 "@你好r"
  当 以落在「你」内部的字节偏移 2 调用 at_mention_at
  那么 光标向下对齐到字符边界，返回该提及而不 panic；串内任一字节偏移都安全

场景: 文件名内的 @ 不当下钻前缀（2026-10-29b 修订）
  （只有 @ 前面以 / 结尾时才另开一段；否则 my@notes.txt、icon@2x.png 这类
    名字本身含 @ 的文件会变得无法补全）
  测试:
    过滤: test_at_inside_a_file_name_is_not_a_drill_prefix
    层级: 单元
  当 输入 "@my@n" 与 "@img/@icon@2" 取触发查询
  那么 前者查询为 "my@n"，后者为 "img/icon@2"

<!-- 来源: shadow-142-m4-tui-input-completion -->
### Rule: slash-menu — / 命令与 skill 菜单
场景: 斜杠开头弹出菜单列命令与 skill（critical）
  标签: critical
  测试:
    过滤: test_slash_opens_menu_listing_commands_and_skills
    层级: 单元
  假设 项目 skills 目录存在一个 user_invocable 的 SKILL.md 与一个
    user_invocable 为 false 的 SKILL.md
  当 输入 "/"
  那么 菜单含内置命令名与可调用 skill 名且不含 user_invocable 为 false 的 skill

场景: 子序列模糊命中命令名
  测试:
    过滤: test_fuzzy_subsequence_matches_command_names
    层级: 单元
  当 输入 "/cmp"
  那么 菜单含 compact 且 description 仅作展示列

场景: Enter 应用 slash 命令并触发分发执行
  测试:
    过滤: test_enter_applies_slash_and_dispatches
    层级: 单元
  当 输入 "/status" 后按 Enter
  那么 dispatch_line 收到 "/status" 且其 Output 文本渲染到界面

场景: skill 提交展开为 XML 块
  （2026-09-10 修订：apply 不再展开——只插 `/name ` label，正文绝不进输入框；
    展开移到提交期，按同一份补全源解析，展开体作为用户消息驱动回合）
  测试:
    过滤: test_skill_submission_expands_xml_block
    层级: 单元
  测试:
    过滤: test_skill_apply_inserts_label_only
    层级: 单元
  假设 某 skill 的 SKILL.md 正文为固定文本
  当 应用该 skill 候选（label 入框）后附加参数 "extra" 提交 `/name extra`
  那么 输入框只见过 label、进入 prompt 的文本为 skill 块包裹正文且尾部附
    "extra"，不含 frontmatter，命令行原文绝不作为 prompt 落盘

场景: 展开后光标锚定行尾（2026-09-05 修订：实机测试揭出补全应用经可变字符串
  旁路改写缓冲、光标留在旧缓冲尾，附加参数插进 skill 块中间且输入栏只渲染尾部
  完全不可见；修复=补全应用一律走编辑器整体替换原语，光标同操作内锚定）
  测试:
    过滤: test_skill_apply_inserts_label_only
    层级: 单元
  测试:
    过滤: test_replace_text_anchors_caret_at_new_tail
    层级: 单元
  当 应用 skill 候选插入 label 后继续键入参数
  那么 插入点在行尾（光标等于缓冲长度），参数落在 label 之后而非框内其他位置

场景: Esc 关菜单不改文本
  测试:
    过滤: test_escape_closes_menu_without_text_change
    层级: 单元
  当 菜单打开时按 Esc
  那么 菜单关闭且输入缓冲内容与打开前一致

场景: 未知命令报错可见
  测试:
    过滤: test_unknown_slash_command_reports_error
    层级: 单元
  当 提交 "/no_such_cmd"
  那么 界面出现 UnknownCommand 错误提示且该行未作为 prompt 发送

场景: quit exit compact 既有语义不变
  测试:
    过滤: test_quit_exit_compact_semantics_unchanged
    层级: 单元
  当 分别提交 "/quit"、"/exit"、"/compact"
  那么 前两者退出交互循环、第三者走宿主压缩路径（066）

场景: 宿主直处理命令入补全源（critical）
  标签: critical
  测试:
    过滤: test_completion_sources_include_host_slash_commands
    层级: 单元
  当 以仅含 status/compact 的 dispatcher 注册表装配补全源（2026-08-25 复审修订：
    /quit、/exit 由宿主路由直处理、从不经过 dispatcher，注册表单源装配使
    其对一切模糊前缀不可见；2026-09-10 修订：宿主命令改表驱动 + 别名纪律）
  那么 源内含 /exit、/clear、/mcp 可见条目且各带非空描述、与注册表项去重并存
  并且 /quit、/reset、/new 隐藏别名不入源

场景: 隐藏别名可路由但不进菜单
  测试:
    过滤: test_hidden_slash_aliases_route_but_stay_invisible
    层级: 单元
  当 分别提交 "/quit"、"/reset"、"/new"
  那么 三者照常路由（Quit/Clear/Clear），仅是菜单不广告
  并且 HOST_SLASH_TABLE 满足可见⟺有描述的表卫生断言

场景: 命令描述单源随注册表
  测试:
    过滤: test_command_description_rides_the_menu_entry
    层级: 单元
  测试:
    过滤: test_builtin_entries_carry_descriptions
    层级: 单元
  当 以带描述的 dispatcher 条目装配补全源
  那么 描述进入菜单条目描述列；每个内建都配有非空描述（穷尽 match 编译纪律）

场景: 停手后菜单真实渲染于真机终端
  测试:
    过滤: test_pty_completion_menu_renders_live
    层级: 集成
  当 真机 pty 中键入 "/cl" 后不再有任何按键（2026-08-25 复审修订：
    152 防抖曾无唤醒源致停手后菜单永不出现，单元级过滤测试全数漏检；
    2026-09-10 修订：探针改 /cl→/clear，兼证宿主表条目与描述列渲染，
    /quit 已为隐藏别名不再可探）
  那么 屏幕流中出现含 "/clear" 的菜单行与 "fresh conversation" 描述片段
  并且 不出现 "/quit"

<!-- 来源: shadow-142-m4-tui-input-completion -->
### Rule: control-plane-boundary — 控制面命令不驱动回合
场景: 宿主命令零回合零上下文（critical）
  （2026-09-10 修订：实机取证揭出 submit 臂拆解后 Handled 落穿 drive_turn，
    /effort max、/mcp、/clear 的原文各自落成 user_prompt 并跑满整个
    provider 回合；修复=outcome 消费分臂，仅 Prompt 路由驱动回合）
  标签: critical
  测试:
    过滤: test_pty_handled_command_never_runs_turn
    层级: 集成
  当 真机 pty 中依次提交 "/effort max" 与 "/mcp"
  那么 两条 host 臂 notice 均渲染、footer 计数停在 turn 0
  并且 无任何 provider 回合被发起（键缺失环境无 turn failed 面）

场景: Handled 臂不与 Turn 合臂（源码守卫）
  测试:
    过滤: test_handled_route_never_reaches_drive_turn
    层级: 单元
  当 扫描事件循环 outcome 消费的非测试源码
  那么 `RouteOutcome::Handled` 与 `RouteOutcome::Turn` 分居两臂
  并且 `drive_turn` 调用嵌于 Turn 臂之内

<!-- 来源: shadow-142-m4-tui-input-completion -->
### Rule: skill-prompt-expansion — skill 提交期展开（prompt 型语义）
场景: 展开解析单源注册表（critical）
  标签: critical
  测试:
    过滤: test_skill_expansion_resolve_rules
    层级: 单元
  当 对 "/name args" 行按补全源做提交期解析
  那么 仅 user_invocable 的 skill 命中（opt-out 与未知名与非斜杠行均不命中），
    命令条目永不走 skill 解析路径

场景: 同名优先级 内建高于 dispatcher 高于 skill
  测试:
    过滤: test_skill_line_override_priority_order
    层级: 单元
  当 某 skill 与 dispatcher 注册名同名（如 status）且提交 "/status"
  那么 dispatcher 胜出不展开；未占用的 skill 名才展开（含参数传递）

场景: 提交期展开端到端于真机（critical）
  标签: critical
  测试:
    过滤: test_pty_skill_submission_expands_at_submit
    层级: 集成
  当 真机 pty 的受信 fixture 项目中手输 "/pty-probe" 回车（键缺失环境）
  那么 编辑期屏幕绝无 skill 正文、一个真实回合被发起（turn failed 面）
  并且 会话 JSONL 的 user_prompt 为 `<skill name="pty-probe">` 展开体，
    命令行原文绝不作为 prompt 落盘

<!-- 来源: shadow-142-m4-tui-input-completion -->
### Rule: menu-responsive-width — 菜单宽度响应式
场景: 宽度随帧宽增长且不越界（critical）
  标签: critical
  测试:
    过滤: test_completion_popup_width_responsive
    层级: 单元
  当 以 20/40/48/60/100/133/200 列帧宽求弹窗宽度
  那么 48 列下限与帧宽 3/5 取大、再以帧宽封顶（60→48、100→60、133→79、
    200→120、窄于 48→帧宽全宽）

场景: 宽终端描述列完整渲染
  测试:
    过滤: test_completion_overlay_wide_terminal_shows_description
    层级: 单元
  当 120 列终端渲染含长描述的菜单条目
  那么 "aliases /reset /new" 完整可见（旧 48 列硬编码会截断）

<!-- 来源: shadow-142-m4-tui-input-completion -->
### Rule: notice-multiline — 通知面多行硬换行
场景: 多行通知按硬换行分行渲染（2026-09-29 修订新增）
  测试:
    过滤: test_notice_multiline_message_renders_one_row_per_line
    层级: 单元
  假设 一条 notice 携带含换行的多行文本（如 /experimental 的旗标表）
  当 渲染该 notice 块
  那么 每个换行段各占独立行、级别前缀每行同置（2026-09-29c 用户定夺：全有或全无）
  并且 高度测量行数与绘制行数一致（同拆同源，滚动边界不漂）

<!-- 来源: shadow-151-m4-timeline-merge-tool-visibility -->
### Rule: single-timeline — 单时间线交织

场景: 工具卡并入时间线（critical）
  标签: critical
  测试:
    过滤: test_tool_cards_render_inside_timeline
    层级: 单元
  假设 Model 应用「文本 delta → 工具调用 → 工具结果 → 文本 delta」事件序列
  当 渲染全屏
  那么 四类内容按事件顺序出现在同一 content 流且不存在独立工具面板区

场景: 时序交织保序
  测试:
    过滤: test_timeline_interleaves_reasoning_and_tools
    层级: 单元
  假设 Model 应用「思考 delta → 工具调用 → 工具结果 → 思考 delta → 文本」
  当 渲染并按行序提取内容标记
  那么 行序为 思考行 → 工具卡行 → 结果行 → 思考行 → 文本行（与事件序一致）

场景: 独立工具面板删除结构守卫
  测试:
    过滤: test_no_separate_tools_pane_structural
    层级: 守卫
  假设 render/mod.rs 生产段源码
  当 扫描 draw() 布局装配
  那么 不存在 tools 独立高度预算与 tool_lines 固定条渲染形态且布局为六区
      （2026-09-21 修订注：131 活动行入列后为九区，守卫计数 8→9）

场景: 既有滚动与自动跟随不回归
  测试:
    过滤: test_timeline_scroll_and_follow_preserved
    层级: 单元
  假设 时间线含超过一屏的混合块（思考/工具/文本）
  当 滚动到底部再上滚
  那么 包含工具卡行的整条时间线可达（140 换行估算含工具卡行，尾部可达）

<!-- 来源: shadow-151-m4-timeline-merge-tool-visibility -->
### Rule: result-tier — 结果按量分级显示

场景: 短输出全显
  测试:
    过滤: test_tool_result_short_shows_all_lines
    层级: 单元
  假设 工具结果为 3 行文本
  当 折叠卡渲染
  那么 3 行全部呈现且无折叠指示

场景: 中等输出首尾折叠
  测试:
    过滤: test_tool_result_mid_folds_head_tail
    层级: 单元
  假设 工具结果为 20 行文本
  当 折叠卡渲染
  那么 呈现首 4 行与尾 4 行且含 `… (+12 行)` 折叠指示

场景: 长输出与 Spilled 摘要
  测试:
    过滤: test_tool_result_long_and_spilled_summary
    层级: 单元
  假设 工具结果分别为 100 行文本与 Spilled 引用
  当 折叠卡渲染
  那么 两者均呈现摘要行 + 溢出/spill 标记，不渲染全量

场景: diff 优先于文本分级
  测试:
    过滤: test_diff_preview_takes_precedence
    层级: 单元
  假设 结果文本含 unified diff
  当 折叠卡渲染
  那么 渲染 diff 预览且不叠加文本分级形态

场景: 多行结果的槽线只标首行、续行悬挂缩进（2026-10-25 现场缺陷修正）
  测试:
    过滤: tier_card_rows_marks_only_the_first_row_with_the_gutter
    层级: 单元
  假设 结果分级行族含 3 行以上非 diff 正文
  当 组装结果卡行
  那么 首行带 `⎿ ` 槽线，其余行以同显示宽度的空格悬挂缩进、不再重复槽线，
  使结果块可辨且正文不被每行的 `|_` 字形遮蔽

场景: 结构化通知行保留自己的槽线
  测试:
    过滤: tier_card_rows_notice_row_keeps_its_own_marker
    层级: 单元
  假设 结果带 cwd-reset 结构化通知且正文为多行
  当 组装结果卡行
  那么 正文走首行槽线 + 续行悬挂缩进，通知行独立带 `⎿ ` 槽线收尾

场景: 空槽线面不产生缩进
  测试:
    过滤: tier_card_rows_empty_gutter_indents_nothing
    层级: 单元
  假设 展开 diff 面以空槽线组装
  当 组装结果卡行
  那么 每行原样输出、无任何缩进

场景: edit 计数行与 Update 头行（2026-09-01 修订）
  测试:
    过滤: test_edit_card_head_and_result_count_row
    层级: 单元
  假设 edit 工具调用其结果文本含 `(+1 -0)` 行差计数
  当 折叠卡渲染
  那么 头行为 `✓ Update(<path>)` 且结果行为 `Added 1 line`，
  原始 `edited ...` 模型文本不出现在操作者面

场景: 结果正文默认前景、调用预览保持暗（2026-10-15 用户批准呈现面）
  测试:
    过滤: test_styled_card_result_rows_default_foreground
    层级: 单元
  假设 工具卡含结果行与参数行
  当 styled 渲染
  那么 结果行内容为终端默认前景（⎿ 槽线保持暗），参数行保持暗色

场景: edit/write 参数侧 diff 预览去公共前后缀（2026-10-15 用户批准呈现面）
  测试:
    过滤: test_edit_preview_trims_common_edges
    层级: 单元
  假设 edit 调用参数 old_string/new_string 共享首尾行（write 为 content 全 +）
  当 合成参数侧预览
  那么 仅变更块渲染为 -旧 +新，共享行不出现在 +/- 中

场景: 无预览回退通用面
  测试:
    过滤: test_edit_preview_none_faces
    层级: 单元
  假设 edit 的 old_string==new_string（或参数缺失 / 非 edit、write 工具）
  当 合成参数侧预览
  那么 返回 None，卡片回落通用面

场景: 折叠卡计数行后随全量 diff（2026-10-15 定夺：不截断）
  测试:
    过滤: test_edit_card_collapsed_rows_count_then_diff
    层级: 单元
  假设 edit 卡有结果与参数侧预览
  当 折叠渲染
  那么 计数行后按序渲染全部 +/- 行（无截断帽），且无 JSON 参数墙

场景: 调用即显（结果未回也渲染预览）
  测试:
    过滤: test_edit_card_pending_shows_diff_immediately
    层级: 单元
  假设 edit 卡处于 pending（ToolResult 未到）
  当 折叠渲染
  那么 头行后即为参数侧 diff 行

场景: 展开态 diff 替换参数墙
  测试:
    过滤: test_edit_card_expanded_replaces_argument_wall
    层级: 单元
  假设 edit 卡展开且含参数侧预览
  当 渲染展开卡
  那么 diff 行替换 JSON 参数墙，计数行作为结果面

场景: 运行中卡头随活动时钟闪烁（2026-09-14 修订，critical）
  测试:
    过滤: test_running_card_marker_blinks_with_activity_clock
    层级: 单元
  假设 回合进行中且时间线含回合活跃 pending 卡（live 标记为真、result 尚
  为 None）
  当 活动时钟跨过 blink 相位边界（tick 0 → ACTIVITY_BLINK_TICKS）
  那么 `running_card_marker` 返回的字形在 `●`/`◌` 间翻转且与
  `activity_glyph` 单源同值；无回合在跑时返回 `None`（卡片保持静态状态符）

场景: 运行中卡头绘制期替换与 wrap 单源不破（2026-09-14 修订）
  测试:
    过滤: test_running_card_head_substitutes_blink_glyph_at_draw_time
    层级: 单元
  假设 回合活跃 pending 卡 head 行纯文本恒以宽度 1 的 `●` 开头
  当 styled 绘制期以运行中 marker 渲染两个相位、随后完成该卡
  那么 head marker 分别呈现 `●`(Cyan)/`◌`(DarkGray) 且与纯文本宽度一致
  （140/177 wrap 单源不破）；完成卡恒显 `✓` 静态状态符

场景: 运行 marker 随活动行 30s 超限升级同色（2026-09-14 评审修复；2026-09-21
      比对对象随 131 迁移改读活动行）
  测试:
    过滤: test_running_card_marker_matches_activity_row_warn_override
    层级: 单元
  假设 回合进行中且活动时钟越过 ACTIVITY_WARN_SECS（30s）
  当 活动行与卡头各自取色
  那么 两者同取告警色（wedged turn 信号显在注视点）；阈值内两者同取
  blink 色——单源同相位含升级臂

场景: 中断遗留 pending 卡不随新回合闪烁（2026-09-14 评审修复）
  测试:
    过滤: test_stale_pending_card_stays_static_after_turn_end
    层级: 单元
  假设 回合被中断（tool_call 永无 ToolResult）后发起新回合
  当 回合结束清扫 live 标记后以运行中 marker 渲染该卡
  那么 卡头保持静态 dim `●` 不参与闪烁；在飞期间该卡头随 blink 时钟取色

场景: 模块指令加载挂 read 卡（2026-09-01 修订）
  测试:
    过滤: test_lazy_load_attaches_to_read_card
    层级: 单元
  假设 时间线含 read 卡随后到达 LazyInstructionInjected 事件
  当 事件折入
  那么 read 卡追加 `⎿ Loaded <path>` 行且无独立 notice；无 read 卡时
  降级为独立 `Loaded module instructions:` notice（事实不丢）

<!-- 来源: shadow-236-tui-running-card-live-elapsed (2026-10-28 现场反馈) -->
### Rule: running-card-legible — 运行中工具卡可读且实时计时

场景: 运行中头行渲染实时已耗时（critical）
  标签: critical
  测试:
    过滤: test_running_card_renders_a_live_elapsed_in_the_finished_duration_slot
    层级: 单元
  假设 回合在飞，工具卡已收到 `tool_call_started` 且 `ToolResult` 未到
  当 循环 tick 以起跑 `ts` 为锚推进实时时钟
  那么 头行尾以完成态同一格式化口径渲染已耗时（`· 0ms` / `· 1.5s`），
      结果到达后由权威 `duration_ms` 在同一槽位原地接续、格式不跳变

场景: 仅运行态持有实时时钟
  测试:
    过滤: test_queued_and_finished_cards_carry_no_live_elapsed
    层级: 单元
  假设 卡分别处于 queued（无起跑记录）与 finished（有结果）两态
  当 tick 推进实时时钟并渲染
  那么 两态均无实时耗时段、且不被 tick 推进；finished 保持权威 `duration_ms`

场景: 归档卡不渲染冻结耗时段
  测试:
    过滤: test_archived_running_card_renders_no_frozen_tail
    层级: 单元
  假设 已起跑卡在回合结束/重放归档时仍无结果（中断或崩溃重放）
  当 归档后渲染并再次推进时钟
  那么 头行无耗时段（不渲冻结数字、不再被推进）；已出结果卡保留自己的时长

场景: tick 刷新仅在格式化结果变化时失效高度缓存
  测试:
    过滤: test_live_clock_refresh_only_invalidates_on_a_changed_tail
    层级: 单元
  假设 运行中卡的实时耗时跨过同一格式化桶（1500ms → 1540ms 同为 `1.5s`）
  当 tick 刷新
  那么 同桶刷新不失效块高度缓存且不请求重绘，跨桶刷新才失效
      （契约 185 缓存纪律 + 契约 176 的 2fps 预算）

场景: 运行中摘要与时长取终端默认前景
  测试:
    过滤: test_running_card_target_tail_reads_default_foreground
    层级: 单元
  假设 卡分别处于 running / finished / queued 三态
  当 styled 绘制头行
  那么 running 的目标摘要与实时时长取终端默认前景（不再是 dim），
      finished 保持绿/红状态色，queued 保持 dim

场景: 活动行 TrueColor 呼吸亮度下限可读
  测试:
    过滤: test_activity_truecolor_breathing_floor_stays_legible
    层级: 单元
  假设 TrueColor 模式下取活动字形 8 个相位的颜色
  当 逐相位取亮度
  那么 最低相位为 180（旧值 110 在半个周期内偏暗），最高相位仍为 236，
      8 相位仍单调推进（呼吸感保留）

场景: 串行批量中先结束的调用时钟立即停住（critical）
  标签: critical
  测试:
    过滤: test_serial_batch_stops_the_finished_calls_clock
    层级: 单元
  假设 同一批量两个串行 bash 调用，第一个 8s 结束并已收到 `tool_call_finished`，
      第二个在其后起跑；整批 `ToolResult` 尚未发出
  当 时钟推进到第二个调用已跑 4s（即第一个若仍在计时会显示 12s）
  那么 第一个卡头显示 `· 8.0s`（其权威时长）且不再增长，
      第二个显示 `· 4.0s`（从自己的起跑锚点算）；第一个已退出运行态

场景: 已结束未出结果的卡绘制为静态且可读
  测试:
    过滤: test_finished_but_unresolved_card_draws_static_and_readable
    层级: 单元
  假设 卡已收到 `tool_call_finished` 但其 `ToolResult` 未到，帧处于 blink 空心相位
  当 styled 绘制卡头
  那么 标记为静态 `●`（不再随帧闪烁），目标摘要与时长保持终端默认前景（不回落 dim）

<!-- 来源: shadow-151-m4-timeline-merge-tool-visibility -->
### Rule: expand-keybinding — Ctrl-O 展开

场景: Ctrl-O 展开最近卡全量
  测试:
    过滤: test_ctrl_o_expands_latest_card
    层级: 集成
  假设 时间线含三张折叠卡
  当 用户以 Ctrl-O 请求展开
  那么 最近一张卡展开为完整参数与完整结果文本

场景: Ctrl-O 再按折叠
  测试:
    过滤: test_ctrl_o_toggles_back
    层级: 集成
  当 已展开状态下用户再次以 Ctrl-O 请求
  那么 该卡折叠回复分级形态

场景: 运行中键位可用
  测试:
    过滤: test_ctrl_o_available_during_turn
    层级: 集成
  假设 回合进行中（149 实时流已接入）
  当 用户以 Ctrl-O 请求展开
  那么 键位生效（中断/退出语义不被抢占，135 键位事件形态）

<!-- 来源: shadow-151-m4-timeline-merge-tool-visibility -->
### Rule: header-dedup — 模型名单点呈现

场景: header 不再显示模型名（critical）
  标签: critical
  测试:
    过滤: test_header_drops_model_footer_keeps
    层级: 单元
  假设 Model 处于一回合后状态（turn 含 deepseek/deepseek-chat）
  当 渲染 header 行与 footer 行
  那么 header 不含模型名与 provider 名且 footer 含 deepseek 模型段

场景: 窄宽降级不回归
  测试:
    过滤: test_narrow_footer_model_floor_preserved
    层级: 单元
  当 以 30 列宽渲染 footer
  那么 模型裸名与 ctx% 仍呈现（131 硬底保持）

<!-- 来源: shadow-154-m4-footer-ctx-percent-precision -->
### Rule: percent-precision — 亚 1% 可见与舍入显示

场景: 真实形状亚 1% 使用率不再为零（critical）
  标签: critical
  测试:
    过滤: test_ctx_percent_sub_one_percent_visible
    层级: 单元
  当 format_ctx_percent(9_536, 967_000) 计算（用户实测会话形状）
  那么 返回 1.0% 而非显示为零

场景: 一位小数区中值
  测试:
    过滤: test_ctx_percent_decimal_band
    层级: 单元
  当 format_ctx_percent(50_000, 967_000) 计算
  那么 返回 5.2%（5.17% 四舍五入一位小数）

场景: 整数区一位小数（2026-09-10 全带 tenths 修订）
  测试:
    过滤: test_ctx_percent_integer_band
    层级: 单元
  当 format_ctx_percent(500_000, 967_000) 计算
  那么 返回 51.7%（51.708% 四舍五入一位小数）

场景: 精确百分之一边界
  测试:
    过滤: test_ctx_percent_exact_one_percent_boundary
    层级: 单元
  当 format_ctx_percent(9_670, 967_000) 计算
  那么 返回 1.0%（恰在一位小数带的上边界仍稳定显示）

场景: 零使用率为真零
  测试:
    过滤: test_ctx_percent_zero_usage_is_zero
    层级: 单元
  当 format_ctx_percent(0, 967_000) 计算
  那么 返回 0%

场景: 正使用率下限保护
  测试:
    过滤: test_ctx_percent_tiny_usage_floor
    层级: 单元
  当 format_ctx_percent(500, 967_000) 计算（0.05%，不足一个千分之一档）
  那么 返回 0.1%（下限封底，正使用率绝不显示为零）

场景: 带边 10.0% 钉死
  测试:
    过滤: test_ctx_percent_band_edge_ten_point_zero
    层级: 单元
  当 format_ctx_percent(9_999, 100_000) 计算（9.999%）
  那么 返回 10.0%（连续 tenths 公式的舍入正确性在原分段带边处钉死）

<!-- 来源: shadow-154-m4-footer-ctx-percent-precision -->
### Rule: percent-edge — 除零/越界与守卫

场景: 零窗口无 panic 且段落不渲染（critical）
  标签: critical
  测试:
    过滤: test_ctx_percent_zero_window_no_panic
    层级: 单元
  当 以 window=0 构造 UiStats 并在 120/60/30 列三宽度渲染
  那么 ctx 段落缺席、返回 None、全程无 panic

场景: 超窗口封顶百分之百
  测试:
    过滤: test_ctx_percent_over_window_caps_at_100
    层级: 单元
  当 format_ctx_percent(1_100_000, 967_000) 计算（压缩前瞬态越窗）
  那么 返回 100.0%（全带 tenths 制式下的封顶形态）

场景: footer 渲染集成真实形状
  测试:
    过滤: test_footer_renders_decimal_ctx_real_shape
    层级: 单元
  假设 UiStats { ctx_used: 9_536, ctx_window: 967_000 } 注入 Model
  当 render_lines 渲染 footer
  那么 footer 含 ctx 1.0% 读数（防公式回归的渲染面断言）

场景: 极窄终端标签降级不裁百分号（critical）
  标签: critical
  测试:
    过滤: test_ctx_percent_sub_one_percent_visible
    层级: 单元
  当 以宽 20 列与 30 列分别渲染 sub-1%、sub-10% 与越窗三档 usage
  那么 窄带标签退化为整数百分比或小于 1% 的下限标记、行尾百分号完整可见
  且无裁剪，亚 1% 正使用率不显示为 0%

场景: 百分比单源结构守卫
  测试:
    过滤: test_no_second_ctx_division_structural
    层级: 守卫
  假设 crates/shadow-tui/src/render/mod.rs 生产段源码
  当 扫描百分比计算形态
  那么 不存在对 ctx_window 的第二处除法形态——checked_div 字面量、裸除法
  `/ model.stats.ctx_window`、乘百截断 `* 100` 组合均在禁用清单内
  （stats_spans 经 format_ctx_percent 取值，色阶经 ceil 千分比比较）

场景: 色阶千分比阈值边界
  测试:
    过滤: test_ctx_color_thresholds_permille
    层级: 单元
  当 分别以 usage 69_900/70_000/70_100/89_900/90_000/90_100 六档构造
  stats 于 window=100_000 下渲染
  那么 无色/无色/warn/warn/warn/error——恰 70.0% 无色、恰 90.0% 落 warn、
  (90.0%,90.1%) 区间即 error 且不受显示舍入影响

<!-- 来源: shadow-167-m4-tui-markdown-table-rendering -->
### Rule: table-rows — 表格行渲染

场景: 单元格同行渲染（critical）
  标签: critical
  测试:
    过滤: test_markdown_table_cells_share_a_row
    层级: 单元
  假设 一个两列两数据行的 markdown 表格源
  当 render_markdown 渲染
  那么 表头行呈现为 `| 名称 | 值 |` 形态（单元格由 ` | ` 连接、整行以 `|` 包
  边）、表头后紧跟 `| --- | --- |` 分隔行、每个数据行整行渲染，且单元格内的
  code/加粗折叠进单元格纯文本

场景: 表头行经 End(TableHead) 渲染
  标签: critical
  测试:
    过滤: test_markdown_table_holdback_unclosed_off_screen
    层级: 单元
  假设 一个完整表格源
  当 render_markdown 渲染
  那么 首行为管道行 `| a | b |`（表头不包 TableRow 也不丢失）、分隔行存在、
  完整表格 `table_open` 为假；截断源（行尾无闭合 `|`）holdback 为真

场景: 部分表格源不 panic（截断失败路径）
  标签: critical
  测试:
    过滤: test_markdown_table_cells_share_a_row
    层级: 单元
  假设 表格源在任意字节位置被截断（流式中途形态，含多字节字符截断点）
  当 render_markdown 渲染每个前缀
  那么 渲染不 panic 且已完成的行保持管道行形态（未完成行不产生输出）

<!-- 来源: shadow-170-m4-footer-cache-stat-label -->
### Rule: hit-rate-label — 命中率标签可读

场景: 宽带呈现命中率（critical）
  标签: critical
  测试:
    过滤: test_status_pane_shows_hit_rate
    层级: 单元
  假设 稳态命中率 99%
  当 宽带 footer 渲染
  那么 呈现 `hit 99%` 且 60 列窄带随统计档一起丢弃

场景: 无命中率数据时不呈现段（空值失败路径）
  测试:
    过滤: test_render_footer_stats_model_ctx_always_visible
    层级: 单元
  假设 稳态窗口尚未形成（cache_hit 为 None）
  当 footer 渲染
  那么 无 `hit` 段输出（不呈现误导性 0%）且 model+ctx 硬底不受影响

<!-- 来源: shadow-177-m4-tui-command-text-rendering -->
### Rule: command-digest — 命令摘要单行化

场景: 多行命令卡头摘要首行加省略
  测试:
    过滤: test_tool_card_head_multiline_command_first_line_with_elision
    层级: 单元
  假设 bash 工具卡携带含 10 个源行的 command
  当 渲染折叠卡头行
  那么 卡头含命令首行与「… (+9 行)」且不含第二行内容

场景: 裁决留痕摘要化（approved）
  测试:
    包: shadow-cli
    过滤: test_approval_verdict_notice_first_line_digest
    层级: 单元
  假设 审批对话框 text 含 10 个源行
  当 y 批准后落裁决 notice
  那么 notice 含「✔ approved: bash」与首行及「… (+9 行)」且不含第二行内容

场景: 裁决留痕摘要化（denied）
  测试:
    过滤: test_denied_notice_first_line_digest
    层级: 单元
  假设 审批对话框 text 含 3 个源行
  当 n 拒绝后落裁决 notice
  那么 notice 含「✘ denied: bash」与首行及「… (+2 行)」

场景: 单行命令原样保留
  测试:
    过滤: test_tool_card_head_single_line_command_untouched
    层级: 单元
  假设 bash 工具卡 command 仅一行
  当 渲染卡头
  那么 摘要为完整命令且无省略标记

场景: 尾随换行不产生幻影省略（失败路径）
  测试:
    过滤: test_command_digest_trailing_newline_no_phantom_elision
    层级: 单元
  假设 command 为「ls\n」（尾随换行）
  当 生成摘要
  那么 摘要为「ls」且无省略标记

场景: 空命令不 panic（失败路径）
  测试:
    过滤: test_command_digest_empty_command
    层级: 单元
  假设 command 为空串
  当 生成摘要并渲染卡头
  那么 摘要为空串且渲染不 panic

<!-- 来源: shadow-177-m4-tui-command-text-rendering -->
### Rule: expanded-cap — 展开卡行数帽

场景: 展开卡命令行帽头尾保留
  测试:
    过滤: test_tool_card_expanded_command_rows_cap_head_tail
    层级: 单元
  假设 bash 工具卡展开且 command 含 60 个源行
  当 渲染展开卡
  那么 命令行族为头 10 行 + 省略行「… (+40 行)」+ 尾 10 行且逐行独立（无单行拼接）

场景: 展开卡结果行帽 200
  测试:
    过滤: test_tool_card_expanded_result_rows_cap_200
    层级: 单元
  假设 工具卡展开且结果 full_text 含 500 行
  当 渲染展开卡
  那么 结果行族为头 100 行 + 省略行 + 尾 100 行

场景: 展开卡短结果全文渲染
  测试:
    过滤: test_tool_card_expanded_short_result_whole
    层级: 单元
  假设 工具卡展开且结果 full_text 含 30 行
  当 渲染展开卡
  那么 30 行全部逐行渲染且无省略行

场景: diff 结果不受文本帽约束
  测试:
    过滤: test_tool_card_expanded_diff_rows_not_capped
    层级: 单元
  假设 工具卡展开且结果含 250 行 unified diff
  当 渲染展开卡
  那么 diff 行族全部渲染且无「… (+」省略行

<!-- 来源: shadow-177-m4-tui-command-text-rendering -->
### Rule: bash-exec-cap — 直跑块命令行族

场景: 直跑块多行命令逐行加帽
  测试:
    过滤: test_bash_exec_multiline_command_rows_capped
    层级: 单元
  假设 `!` 直跑块 command 含 40 个源行
  当 渲染该块
  那么 命令行族为「$ 首行」+ 续行头尾保留（帽 20）且逐行独立

场景: 直跑块单行命令形态不变
  测试:
    过滤: test_bash_exec_single_line_command_unchanged
    层级: 单元
  假设 `!` 直跑块 command 仅一行
  当 渲染该块
  那么 首行为「$ command」且无续行与省略

<!-- 来源: shadow-177-m4-tui-command-text-rendering -->
### Rule: estimator-parity — 估算与渲染同源

场景: 卡片行估算与渲染行数一致（critical）
  标签: critical
  测试:
    过滤: test_estimator_matches_rendered_card_rows
    层级: 单元
  假设 时间线含折叠与展开的多行命令 bash 卡（含 CJK 宽字符行）
  当 wrapped_height 估算与 TestBackend 实际渲染逐块对比
  那么 估算行数与渲染行数一致（无平行实现分歧）

场景: 展开卡命令行无粘行（critical）
  标签: critical
  测试:
    过滤: test_expanded_command_rows_rendered_line_per_source_line
    层级: 单元
  假设 bash 工具卡展开且 command 含 3 个源行
  当 TestBackend 渲染
  那么 每个源行占独立渲染行（heredoc 行结构可见，非通栏文本墙）

<!-- 来源: shadow-185-m5-tui-viewport-rendering -->
### Rule: block-height-cache — 逐块行数缓存与失效
场景: 缓存命中时求和零重算
  测试:
    过滤: test_block_height_cache_hit_no_rewrap
    层级: 单元
  假设 一个含 user/assistant/reasoning/tool/notice/bash_exec 各至少一块的 Model 已在某宽度下完成一次高度求值
  当 再次以同宽度求 `wrapped_height` 且无任何块 mutation
  那么 两次求值之间零次 wrap 计算（用与 071 同型的探针：`TimelineBlock` 行数缓存的 debug 句柄断言命中）

场景: 流式尾块增长只失效尾块
  测试:
    过滤: test_streaming_growth_invalidates_tail_block_only
    层级: 单元
  假设 200 块历史 + 尾部 assistant 块流式中（多次 text_delta flush）
  当 新增 delta 触发 flush_text
  那么 历史块（非尾部）的行数缓存全部保持命中
  并且 全局 wrapped_height 仅因尾块行数变化而变化

场景: mutation 站点清单完备（结构守卫）
  测试:
    过滤: test_block_cache_invalidated_on_all_mutation_sites
    层级: 单元
    替身: 无（表驱动断言直接驱动真实 Model）
  假设 渲染层存在既有的 mutation 失效站点清单（071 全局失效的同源清单）
  当 任何改变块内容的路径执行
  那么 对应块的行数缓存被失效（表驱动：tool result 落地/卡片展开/通知附加/
  bash exec 追加/reasoning 追加/assistant 流式追加，逐站点断言）

场景: 宽度变化使全部块缓存失效（失败路径）
  测试:
    过滤: test_resize_invalidates_block_cache
    层级: 单元
    替身: 无（直接驱动 Model 断言缓存状态）
  假设 某 Model 的全部块在宽度 100 下缓存了行数
  当 宽度变为 80（resize）
  那么 每个块的行数缓存失效并按新宽度重算
  并且 重算后的高度与一个全新的、从未缓存过的 Model 在宽度 80 下
    全量求值的结果相等（逐块行数逐一相等，非仅总和不小于）

<!-- 来源: shadow-185-m5-tui-viewport-rendering -->
### Rule: viewport-slice — 视口切片构建
场景: 视口切片只构建相交块
  测试:
    过滤: test_viewport_slice_builds_only_visible_blocks
    层级: 单元
  假设 200 块历史、视口高度 40 行、follow 钉底
  当 渲染一帧
  那么 构建的行总数不超过视口行数与一个跨界块的行数之和
  并且 视口上方块零行构建（探针计数断言）

场景: 渲染输出与全量构建逐字节一致
  测试:
    过滤: test_viewport_slice_matches_full_build_bytes
    层级: 单元
    替身: ratatui TestBackend golden 对照
  假设 同一 Model（多块、多类型、含展开卡片与 CJK wrap）在同宽度下
  当 分别用视口切片路径与旧式全量构建 + scroll 路径渲染
  那么 两者视口内输出行逐字节相同（golden 对照）

场景: measure 与 render 单帧单次构建
  测试:
    过滤: test_measure_uses_block_cache_not_full_build
    层级: 单元
  假设 任意 Model
  当 一帧渲染完成
  那么 measured_content_height 的求值只读块级缓存求和
  并且 全帧行构建调用次数为 1（结构守卫：measured_content_height 不再调用 content_lines）

<!-- 来源: shadow-185-m5-tui-viewport-rendering -->
### Rule: streaming-cpu-bound — 长会话流式 CPU 上界
场景: 长会话流式 CPU 显著下降（集成，pty_e2e）
  测试:
    过滤: test_long_session_streaming_cpu_bounded
    层级: 集成
    替身: mock SSE 网关（burst_gateway 同型）
  假设 200 块历史的会话在 mock 网关以 ~300 deltas/s 流式
  当 采样一段流式窗口的 /proc/<pid>/stat utime+stime 时钟节拍
    （字段序按 proc(5)：消费 state/ppid 后第 9/10 个字段为 utime/stime；
    度量必须是 CPU 节拍，不得混入缺页计数）
  那么 单核占用低于基线数字的一半（基线与修复后数字写入测试注释：
  修复前 ~9.5%（12s 窗口），修复后目标 <5%）
  并且 阈值按构建 profile 分档（release 基线标定；dev 构建放宽档位或
    标注 release-only，避免 dev 假失败）
  并且 网关帧序为发送序（head → deltas → tail → usage → finish，
    finish 最后到达作为被断言的不变量，防 Vec::pop 倒放回归）
  并且 测试使用的临时项目目录随测试结束清理（RAII guard，
    不以裸 PID 键残留会话数据）

<!-- 来源: shadow-212-tui-footer-narrow-multiline -->
### Rule: shadow-212-tui-footer-narrow-multiline — 无归组场景收编（M3 全量搬定夺）


场景: 宽屏单行逐字节不变
  测试:
    过滤: test_footer_wide_single_line_unchanged
    层级: 单元
  假设 120 列终端与满配状态（mode/effort/hint/model/ctx/turn/hit/tokens/branch 全有）
  当 footer 渲染完成
  那么 footer 恰 1 行且内容与现单行格式逐字节一致（含 3 空格 face gap 与 · 分隔）

场景: 窄屏折行后全分段可见
  测试:
    过滤: test_footer_narrow_wraps_all_segments_visible
    层级: 单元
  假设 30 列终端与满配状态
  当 footer 渲染完成
  那么 mode、effort、hint、model·provider、ctx、turn、hit、tokens、branch 每段都出现在 footer 区域拼接文本中且 footer 多于 1 行

场景: 折行不切碎分段
  测试:
    过滤: test_footer_wrap_keeps_segments_atomic
    层级: 单元
  假设 30 列终端与满配状态
  当 footer 折行完成
  那么 每个分段完整出现在恰好一行内（无分段跨行断裂）

场景: 行首行尾无分隔符
  测试:
    过滤: test_footer_wrap_no_dangling_separator
    层级: 单元
  假设 15 列与 30 列终端
  当 footer 折行完成
  那么 每行 trim 后不以 "·" 开头也不以 "·" 结尾

场景: 折行行宽不超终端宽
  测试:
    过滤: test_footer_lines_never_exceed_width
    层级: 单元
  假设 15/30/45/80/120 列采样终端
  当 footer 折行完成
  那么 每行显示宽度不大于终端宽

场景: 折行保持分段顺序
  测试:
    过滤: test_footer_wrap_preserves_segment_order
    层级: 单元
  假设 30 列终端与满配状态
  当 对比 120 列单行的分段顺序
  那么 各分段首次出现顺序与单行序一致

场景: 25 列以下 mode 不再消失
  测试:
    过滤: test_footer_mode_visible_below_old_floor
    层级: 单元
  假设 20 列终端与 ask 模式
  当 footer 渲染完成
  那么 mode 段可见（旧 MODE_FLOOR_WIDTH 25 之下仍显示）

场景: 40 列以下全格式不再降档
  测试:
    过滤: test_footer_full_format_below_narrow_breakpoint
    层级: 单元
  假设 30 列终端且有 turn 事件
  当 footer 渲染完成
  那么 provider 后缀在 model 段内且 ctx 为一位小数形态（旧 NARROW_BREAKPOINT 40 之下不降档）

场景: 80 列以下统计段不再消失
  测试:
    过滤: test_footer_stats_visible_below_standard_breakpoint
    层级: 单元
  假设 60 列终端与满配状态
  当 footer 渲染完成
  那么 turn、hit、tokens 三段可见（旧 STANDARD_BREAKPOINT 80 之下仍显示）

场景: hint 全文不再降级
  测试:
    过滤: test_footer_hint_full_text_at_narrow
    层级: 单元
  假设 30 列终端且回合运行中
  当 footer 渲染完成
  那么 "esc to interrupt" 全文可见且无 "!" 单字降级形态

场景: minimal 标记常驻不再让位
  测试:
    过滤: test_footer_minimal_marker_always_visible
    层级: 单元
  假设 20 列终端与 Minimal 剖面
  当 footer 渲染完成
  那么 minimal 标记可见（旧定价让位语义废除）

场景: footer 增行时 content 面相应收缩
  测试:
    过滤: test_footer_extra_rows_shrink_content_pane
    层级: 单元
  假设 同一满配模型分别在 120 列与 30 列渲染
  当 draw 完成
  那么 两帧 content 面高度差等于两帧 footer 行数差

场景: 极矮终端低位行裁剪不 panic
  测试:
    过滤: test_footer_extreme_short_frame_no_panic
    层级: 单元
  假设 20 列 × 5 行终端（退化面）
  当 draw 完成
  那么 渲染不 panic 且无残留警告

场景: 空分段不产生空行
  测试:
    过滤: test_footer_no_empty_rows_when_segments_absent
    层级: 单元
  假设 idle 默认状态（无 hint、无 dreaming、无 branch）
  当 30 列 footer 折行完成
  那么 footer 行数等于实际折行数且无空白行

场景: never 模式警示色跨折行保持
  测试:
    过滤: test_footer_never_mode_color_preserved
    层级: 单元
  假设 30 列终端与 never 模式
  当 footer 折行完成
  那么 mode 段 span 保持警示红色且其他段颜色映射不变

场景: dreaming 段参与折行
  测试:
    过滤: test_footer_dreaming_segment_wraps
    层级: 单元
  假设 30 列终端且 dreaming 活跃与满配状态
  当 footer 折行完成
  那么 "dreaming..." 段完整可见且颜色为黄色
<!-- lint-ack: error-path — 折行正确性场景（原子性/无悬挂分隔/行宽上限/空分段/退化面）即本合约的异常路径主体，2 个 happy path 对 14 个边界场景已失衡于异常侧 -->
<!-- lint-ack: decision-coverage — 贪心折行/降档废除/布局动态高度/退化面/禁字符级折行五条决策的可观测场景实际存在（原子=test_footer_wrap_keeps_segments_atomic、降档=mode/full_format/stats/hint/minimal 五条 below-floor 场景、布局=test_footer_extra_rows_shrink_content_pane、退化=test_footer_extreme_short_frame_no_panic、单源=折行正确性硬规则场景组），匹配器只扫决策首行 backtick 与场景步骤文本，这五条决策头为中文陈述句无反引号锚词故未命中 -->

<!-- 来源: shadow-213-tui-subagent-live-view -->
### Rule: shadow-213-tui-subagent-live-view — 无归组场景收编（M3 全量搬定夺）


<!-- lint-ack: bdd-rule-grouping — 平铺结构与 212 等 TUI 家族合约一致，单一行为面无需 capability 提升 -->

场景: Ctrl-R 打开视图显示缓冲全量（critical）
  标签: critical
  测试:
    过滤: test_subagent_view_opens_with_buffered_events
    层级: 单元
  假设 最新 task 卡的子代理已缓冲文本、tool_call、tool_result 三类事件
  当 按下 Ctrl-R
  那么 视图打开且三类事件行全部可见、视图标题含 agent 名

场景: 异 format id 头读为不存在（2026-09-22 评审修订，critical）
  标签: critical
  测试:
    过滤: test_read_run_log_rejects_foreign_format_id
    层级: 单元
  假设 头行携带全部必填字段但 format 为 shadow-session
  当 read_run_log 读取
  那么 返回 None（异家族头不是子代理运行日志，format id 由读侧强制）

场景: 视图打开时新事件实时到达并自动跟随
  测试:
    过滤: test_subagent_view_live_arrival_follows_bottom
    层级: 单元
  假设 视图已打开且滚动位置在底部
  当 该子代理新事件到达
  那么 视图行数增长且自动滚动至最新行

场景: 无 task 卡时 Ctrl-R 为无操作
  测试:
    过滤: test_subagent_view_no_task_card_inert
    层级: 单元
  假设 时间线无任何 task 卡
  当 按下 Ctrl-R
  那么 视图不打开且时间线与提示词区渲染逐字节不变、不 panic

场景: task 卡无子代理行时 Ctrl-R 为无操作
  测试:
    过滤: test_subagent_view_card_without_rows_inert
    层级: 单元
  假设 最新 task 卡存在但其 subagent_rows 为空
  当 按下 Ctrl-R
  那么 视图不打开且不 panic

场景: Esc 关闭视图并恢复编辑器
  测试:
    过滤: test_subagent_view_esc_closes_and_restores_editor
    层级: 单元
  假设 视图已打开且提示词含文本
  当 按下 Esc
  那么 视图关闭、编辑器恢复绘制且提示词文本逐字节不变

场景: 视图打开时字符键不落入提示词缓冲
  测试:
    过滤: test_subagent_view_modal_focus_exclusive
    层级: 单元
  假设 视图已打开且提示词缓冲为空
  当 视图打开期间到达一个可打印字符键
  那么 提示词缓冲保持为空且视图状态不变

场景: Tab 在多子代理行间切换
  测试:
    过滤: test_subagent_view_tab_switches_rows
    层级: 单元
  假设 最新 task 卡有 2 个子代理行且各自缓冲非空
  当 在视图中按下 Tab
  那么 视图切换为另一子代理的事件流且标题随之变化

场景: 日志源装载补全 lag 丢失的工作内容
  测试:
    过滤: test_subagent_view_hydrates_from_run_log
    层级: 单元
  假设 进程内缓冲因消费端 lag 仅剩 1 条
  当 打开视图并从 211 运行日志装载
  那么 事件流完整重建且空日志不清空既有缓冲

场景: 并行扇出多卡子代理全部可达
  测试:
    过滤: test_subagent_view_flattens_all_task_cards
    层级: 单元
  假设 两张 task 卡各有 1 个子代理行
  当 Ctrl-R 打开视图
  那么 行数为 2 且选中最新行、Tab 可达另一卡的行

场景: 运行中关闭键绝不漏到中断分支
  测试:
    过滤: test_subagent_view_close_key_never_reaches_router_interrupt
    层级: 单元
  假设 回合运行中且视图已打开
  当 按下 Esc
  那么 键分类为关闭视图而非中断（运行中中断会取消全部子代理）

场景: 手动上滚暂停自动跟随
  测试:
    过滤: test_subagent_view_scroll_up_pauses_follow
    层级: 单元
  假设 视图已打开且用户向上滚动离开底部
  当 该子代理新事件到达
  那么 滚动位置保持不变（不强制拉底）

场景: 回到底部恢复自动跟随
  测试:
    过滤: test_subagent_view_bottom_resumes_follow
    层级: 单元
  假设 跟随已因上滚暂停
  当 滚动回到底部后新事件到达
  那么 自动滚动至最新行恢复

场景: 缓冲超限丢弃最旧
  测试:
    过滤: test_subagent_view_buffer_bounded
    层级: 单元
  假设 单子代理缓冲上限为 4096 事件
  当 灌入 5000 个事件后打开视图
  那么 视图仅呈现最近 4096 个事件且渲染不 panic

场景: Error 事件红字可见
  测试:
    过滤: test_subagent_view_error_event_rendered_red
    层级: 单元
  假设 缓冲含一条 Error 事件
  当 视图渲染
  那么 该事件行可见且前景色为红色

场景: 工具结果错误行可见
  测试:
    过滤: test_subagent_view_tool_result_error_visible
    层级: 单元
  假设 缓冲含一条 is_error 的 tool_result
  当 视图渲染
  那么 该行带错误标记且区别于 ok 行

场景: 关闭重开缓冲保留
  测试:
    过滤: test_subagent_view_reopen_keeps_buffer
    层级: 单元
  假设 视图曾显示 10 条事件后关闭
  当 再次 Ctrl-R 打开
  那么 10 条事件行全部仍在

场景: 无缓冲行打开视图显示空态
  测试:
    过滤: test_subagent_view_empty_buffer_degraded_face
    层级: 单元
  假设 子代理行存在但本进程内无其缓冲（resume 后旧行）
  当 Ctrl-R 打开该行视图
  那么 显示空态提示行且不 panic、不读文件

场景: 视图开合不改变主时间线
  测试:
    过滤: test_subagent_view_timeline_unchanged
    层级: 单元
  假设 固定事件流已渲染主时间线
  当 打开再关闭视图
  那么 主时间线拼接文本与开视图前逐字节一致

场景: 审批弹窗盖在实时视图之上
  测试:
    过滤: test_approval_dialog_paints_over_the_live_view
    层级: 单元
  假设 视图打开中、子代理触发父 gate 权限询问
  当 询问弹窗与视图同帧堆叠渲染
  那么 弹窗与选项文本可见（视图沉底），与键分发序（dialog 先）一致

场景: 日志装载合并不吞未持久化尾部
  测试:
    过滤: test_hydrate_merge_keeps_the_unpersisted_tail
    层级: 单元
  假设 缓冲含已落地闭合 run 与尚未持久化的开放文本尾部
  当 用运行日志装载该子代理流
  那么 日志块去重落地、开放尾部保留且无任何行双写

场景: 长行折行渲染且跟随抵达真实底部
  测试:
    过滤: test_long_lines_wrap_and_follow_reaches_the_true_bottom
    层级: 单元
  假设 视图含超宽文本行、跟随模式开启
  当 视图渲染
  那么 长行按时间线同一 WordWrapper 折行、折行尾部在跟随态可见

场景: 合并文本块字节有界
  测试:
    过滤: test_merged_text_block_is_byte_bounded
    层级: 单元
  假设 纯文本流持续灌入单块合并
  当 单块达到 64 KiB 合并上限
  那么 合并断开新起一块，任何块都不超上限

场景: 视图键分发单源消费
  测试:
    过滤: test_dispatch_subagent_view_key_consumes_exclusively
    层级: 单元
  假设 同一分发帮助函数被 idle/bang/turn 三个循环共享
  当 视图开/合两态下分发各类按键
  那么 开态全消费（分类键驱动、其余吞掉）、合态零消费模型不动
<!-- lint-ack: error-path — 无操作面（3/4）、模态焦点（6）、暂停跟随（8）、缓冲有界（10）、错误面（11/12）、空态退化（14）、主时间线不变（15）、堆叠/装载/折行/合并/resync/单源（16-21）即本合约异常路径主体，对 2 个 happy path 已失衡于异常侧 -->

场景: 子代理流缓冲按字节有界并保留最新尾部（2026-10-21 内存修订）
  测试:
    过滤: test_stream_buffer_is_byte_bounded_and_keeps_the_newest_text
    层级: 单元
  假设 单个子代理流入 2000 段各 8 KiB 推理
  当 逐段写入流缓冲
  那么 缓冲字节不超过单流上限、字节计数与块内容一致、最新片段保留

场景: 超大单片段按字符边界保留尾部
  测试:
    过滤: test_single_oversized_fragment_keeps_its_tail_on_a_char_boundary
    层级: 单元
  假设 单个多字节字符片段超过单流上限
  当 写入流缓冲
  那么 缓冲不超过上限且只含完整字符

场景: 全部子代理流共享全局字节预算
  测试:
    过滤: test_subagent_streams_total_bytes_bounded
    层级: 单元
  假设 32 个子代理各流入 1 MiB 推理
  当 逐个写入
  那么 全部流字节总和不超过全局预算，且正在写入的流不被逐出

场景: 委派调用已出结果时运行行冻结为已中断（2026-10-21 现场修订）
  测试:
    过滤: test_interrupted_task_freezes_running_rows
    层级: 单元
  假设 task 卡上一行运行中子代理、随后该 task 调用以 interrupted by user 出结果且无 stop 记录
  当 渲染该行并相隔一秒再次渲染
  那么 行状态为已中断、两次渲染文本完全相同且含 interrupted after

场景: 后台委派的派发确认不冻结运行行（复审修订 2026-10-22）
  测试:
    过滤: test_background_task_ack_keeps_rows_running
    层级: 单元
  假设 background 为 true 的 task 调用以派发确认出结果、子代理仍在运行
  当 task 结果落地，随后子代理 stop 到达
  那么 结果落地后行仍为运行中，stop 到达后行为已完成

场景: 运行中的后台委派固定在输入栏上方的条带（2026-10-22 用户定案）
  测试:
    过滤: test_background_band_pinned_above_input
    层级: 单元
  假设 两个后台子代理运行中且其后又流入数十行时间线输出
  当 渲染一帧
  那么 条带标题含运行数，两行子代理紧随其后，条带下方紧接活动行，时间线被让出空间而非被覆盖
  并且 子代理全部结束后条带消失

场景: 后台条带行数封顶并折叠余量
  测试:
    过滤: test_background_band_caps_rows
    层级: 单元
  假设 运行中的后台子代理多于条带行数上限
  当 构造条带行
  那么 仅列出上限行数并附一行 +N more

场景: 前台 task 的行不进入后台条带
  测试:
    过滤: test_foreground_task_rows_stay_off_background_band
    层级: 单元
  假设 非 background 的 task 卡带一行运行中子代理
  当 构造条带行
  那么 条带为空

场景: 后台条带由运行时轮询驱动、不依赖子代理事件（2026-10-22 根因修订）
  测试:
    过滤: test_band_renders_from_the_runner_poll_alone
    层级: 单元
  假设 一张 background 为 true 的 task 卡只有派发确认、没有任何 subagent_start 记录（生产真实形态：活通道按工具段重建，确认返回与段结束之间的记录全部丢弃）
  当 按运行时仍在运行集合轮询同步一次
  那么 条带标题含运行数并列出该子代理行

场景: 轮询同步幂等且不覆盖事件带来的实时数据
  测试:
    过滤: test_runner_poll_is_idempotent_and_preserves_event_data
    层级: 单元
  假设 同一子代理连续两次出现在仍在运行集合中，其间有一条 tool_call 事件落到该行
  当 再同步一次
  那么 行数为 1（不重复建行），且第二次同步报告无变化

场景: 子代理退出运行集合后离开条带并不再假装运行
  测试:
    过滤: test_retired_delegation_leaves_the_band
    层级: 单元
  假设 后台行由轮询建立、且该子代理的 stop 记录从未到达
  当 运行时仍在运行集合变空并同步
  那么 行折叠为未知结局、条带消失（不再以 Running 无限计时）

场景: 轮询同步不触碰前台 task 的行
  测试:
    过滤: test_runner_poll_leaves_foreground_cards_alone
    层级: 单元
  假设 前台 task 卡带一行运行中子代理，运行时仍在运行集合为空
  当 同步
  那么 该行仍为运行中、同步报告无变化

<!-- 来源: shadow-214-tui-narrow-table-adaptive -->
### Rule: shadow-214-tui-narrow-table-adaptive — 无归组场景收编（M3 全量搬定夺）


场景: 宽屏表格网格逐字节不变
  标签: critical
  测试:
    过滤: test_markdown_table_wide_width_byte_identical
    层级: 单元
  假设 表格固有显示宽不大于可用宽
  当 以可用宽 200 调用 render_markdown_with 渲染与 render_markdown 相同的表格源
  那么 两者输出行与既有 draw_table 网格逐字节相同

场景: 既有网格几何测试原样通过
  测试:
    过滤: test_markdown_table_renders_as_ruled_grid
    层级: 单元
  假设 合约 167 既有网格单测不改断言
  当 跑 cargo test -p shadow-tui test_markdown_table_renders_as_ruled_grid
  那么 测试通过

场景: 窄屏每条物理行都是完整边框行
  测试:
    过滤: test_markdown_table_narrow_rows_all_bordered
    层级: 单元
  假设 固有显示宽约 60 的三列表格源
  当 以可用宽 40 渲染
  那么 每条输出行显示宽不大于 40
  并且 每条数据物理行以 │ 开始以 │ 结束

场景: 跨物理行边框列对齐
  测试:
    过滤: test_markdown_table_narrow_borders_align
    层级: 单元
  假设 单元格折行为多段的三列表格
  当 以可用宽 40 渲染
  那么 同一逻辑行的各物理行内部边框列显示位置一致
  并且 顶规则 ┬ 连接列落在数据行内部边框列上

场景: 折行后单元格内容零丢失
  测试:
    过滤: test_markdown_table_narrow_cell_content_preserved
    层级: 单元
  假设 单元格含中文长句与英文长词
  当 以可用宽 30 渲染
  那么 折行后内容零丢失，各格折行段去空白拼接与源单元格文本一致

场景: 行高取最大折行数且空缺补白
  测试:
    过滤: test_markdown_table_narrow_row_height_max_fills_blanks
    层级: 单元
  假设 同一逻辑行中一格折 3 段另一格折 1 段
  当 以可用宽 30 渲染
  那么 该逻辑行占 3 条物理行
  并且 短格的第 2、3 物理行为等宽空白

场景: 收缩赤字按列宽比例分摊
  测试:
    过滤: test_markdown_table_shrink_proportional
    层级: 单元
  假设 两列最大内容显示宽为 40 与 6 的表格源
  当 以可用宽 30 渲染触发列收缩
  那么 第一列收缩量大于第二列收缩量
  并且 两列内容区显示宽均不小于 1

场景: 每列收缩下限 1 显示格
  测试:
    过滤: test_markdown_table_shrink_floor_one_cell
    层级: 单元
  假设 四列表格与可用宽 20
  当 渲染触发列收缩
  那么 每列内容区显示宽至少 1
  并且 每条输出行显示宽不大于 20

场景: CJK 按显示宽测量与断行
  测试:
    过滤: test_markdown_table_shrink_cjk_display_width
    层级: 单元
  假设 全中文单元格表格
  当 以可用宽 16 渲染触发 CJK 折行
  那么 折行边界不劈开双宽字符
  并且 每条输出行显示宽不大于 16

场景: 英文在词边界折行
  测试:
    过滤: test_markdown_table_cell_wrap_word_boundary
    层级: 单元
  假设 单元格含多个空格分隔的英文单词且列收缩触发折行
  当 渲染
  那么 完整单词不被拆分到两个折行段
  并且 折行段去空白拼接等于源文本

场景: 超长词按显示宽硬断
  测试:
    过滤: test_markdown_table_cell_wrap_long_word_hard_break
    层级: 单元
  假设 单元格为无空格的 40 显示格长串且列收缩至 8
  当 渲染
  那么 该格折为 5 段
  并且 每段显示宽不大于 8

场景: 渲染缓存按宽度键控
  测试:
    过滤: test_markdown_assistant_rendered_cache_width_keyed
    层级: 单元
  假设 含表格的 Assistant 块渲染缓存已按宽 100 建立缓存
  当 视口宽度变为 40 后再渲染
  那么 表格行按宽 40 重排
  并且 无任何行显示宽大于 40

场景: 窄屏测高与实绘逐行一致
  测试:
    过滤: test_markdown_block_rows_matches_draw_rows_narrow
    层级: 单元
  假设 含表格的 Assistant 块
  当 以宽 40 分别取 block_rows 测高与 TestBackend 实绘时间线物理行数
  那么 两者相等

场景: 流式截断表格仍被扣留
  测试:
    过滤: test_markdown_table_holdback_unclosed_off_screen
    层级: 单元
  假设 表格源以未闭合行结尾
  当 渲染
  那么 table_open 为真且半表不出屏

场景: 流式期间窄屏表格闭合即成形
  测试:
    过滤: test_markdown_table_streaming_narrow_reflow
    层级: 单元
  假设 视口宽 40 且表格源逐增量到达
  当 表格闭合前
  那么 表格行被 holdback 不出屏
  当 表格闭合后
  那么 网格一次成形且每条行显示宽不大于 40

场景: 参差行缺失列补空白格
  测试:
    过滤: test_markdown_table_ragged_row_blank_cells
    层级: 单元
  假设 两列表格中某数据行仅有一格
  当 渲染
  那么 该行第二列位渲染为等宽空白格
  并且 该行显示宽与规则行一致

场景: 极限窄屏保持每列 1 格底线
  测试:
    过滤: test_markdown_table_floor_grid_beyond_limit
    层级: 单元
  假设 六列表格与可用宽 16（小于 3 乘列数）
  当 渲染触发底线
  那么 每列内容区显示宽为 1
  并且 网格边框行完整成画

场景: 空行集表格不产出网格行
  测试:
    过滤: test_markdown_table_empty_rows_no_output
    层级: 单元
  假设 空表格（行集为空）
  当 渲染
  那么 渲染失败不发生，输出为空行集
  并且 不产出任何网格边框行

场景: 零宽与组合字符异常单元格不失败
  测试:
    过滤: test_markdown_table_zero_width_no_panic
    层级: 单元
  假设 单元格含零宽字符与组合字符
  当 渲染并触发列收缩
  那么 显示宽按 unicode_width 语义计量
  并且 渲染不失败不 panic

<!-- lint-ack: bdd-rule-grouping — 17 场景按约束面平面铺开（宽屏/窄屏/分配/缓存/流式/退化），Rule 分组不增益，沿 213 先例 -->

<!-- 来源: REQ-SHADOW-036-TUI -->
### Rule: bash-cwd-reset-notice-row — bash 结果卡 cwd 重置提示行

场景: 长输出折叠层可见
  测试:
    过滤: test_tool_card_cwd_reset_notice_row_summary_tier
    层级: 单元
  假设 一条携带 cwd_reset notice 的 40 行 bash 输出结果
  当 结果卡折叠态取行集
  那么 提示行在行集可见且恰一次（仅摘要层不吞提示）

场景: Spilled 层可见
  测试:
    过滤: test_tool_card_cwd_reset_notice_row_spilled
    层级: 单元
  假设 一条溢出落盘且携带 notice 的结果
  当 结果卡折叠态取行集
  那么 溢出摘要行之外提示行可见

场景: 无 notice 不渲染
  测试:
    过滤: test_tool_card_no_notice_row_without_notice
    层级: 单元
  假设 一条无 notice 的 bash 结果
  当 结果卡取行集
  那么 行集不含 cwd 重置提示行

<!-- 来源: REQ-SHADOW-039-TUI -->
### Rule: report-findings-card — code-review findings 卡呈现面

场景: 头行与 display name
  测试:
    过滤: test_report_findings_head_summary_and_display_name
    层级: 单元
  假设 一次 level=high 两条 findings 的调用与一次参数畸形调用
  当 取头行摘要与 display name
  Then 头行为 `high · 2 findings`，畸形退化为 `(findings report)`，display name 为 `Code review`

场景: 折叠逐条行
  测试:
    过滤: test_report_findings_collapsed_face
    层级: 单元
  假设 一张折叠卡含 verdict 与无 verdict 两 findings
  当 取折叠行集
  Then 头行为标签形态且两行各含 `[C]`/`[·]` 标记、file:line 锚与紧凑标签

场景: 折叠上限省略
  测试:
    过滤: test_report_findings_collapsed_cap_elision
    层级: 单元
  假设 一张折叠卡含 10 条 findings
  当 取折叠行集
  Then 恰渲染折叠上限条且尾行以省略行计量其余 2 条（输出：省略行含计数）

场景: 展开组行与 outcome 替换
  测试:
    过滤: test_report_findings_expanded_face_and_outcome_markers
    层级: 单元
  假设 一张展开卡含 PLAUSIBLE+category 与 outcome=fixed 两 findings
  当 取展开行集
  Then 各 finding 渲染 marker/锚/摘要行、Failure 行与（有则）verdict/category 元行，且 outcome 替换 verdict 标记

场景: 行族与估计器同源
  测试:
    过滤: test_report_findings_row_count_matches_family
    层级: 单元
  假设 折叠与展开两态各一张卡
  当 估计器取数与行族长度对账
  Then 两态均恰差一头行（输出：计数一致）

<!-- 来源: REQ-SHADOW-040-TUI -->
### Rule: vault-tui-face — vault 只读卡与遮蔽解锁

场景: /vault 只读卡两态
  测试:
    过滤: test_vault_command_readonly_card_states
    层级: 单元
    包: shadow-tui
  假设 已解锁库含 2 条目与锁定态两种前提
  当 提交 /vault
  Then 解锁态列条目（scope/名称），锁定态仅出锁定提示，两态均无值（输出：卡面行可断言）

场景: 遮蔽回显与历史零入
  测试:
    过滤: test_masked_passphrase_input_echo_and_history
    层级: 单元
    包: shadow-tui
  假设 会话弹出解锁提示并逐键输入口令
  当 检查渲染帧与输入历史
  Then 每字符仅以 `*` 出现且历史与回滚缓冲零口令字节（输出：帧断言仅见星号）

场景: 解锁失败不出数据且可重试
  测试:
    过滤: test_vault_unlock_failure_retryable
    层级: 单元
    包: shadow-cli
  假设 以错误口令提交解锁
  当 解锁判定返回
  Then 出失败提示、零条目数据出现、提示可再次输入（输出：失败行与重提态）

场景: lock 后回到锁定态
  测试:
    过滤: test_vault_tui_lock_clears_session_key
    层级: 单元
    包: shadow-cli
  假设 已解锁会话执行 /vault lock
  当 再次查看与触发解析
  Then 锁定态呈现且解析走解锁提示（输出：锁定态两处可观测）

<!-- 来源: REQ-SHADOW-041-TUI（asyncrewake v2 活动行面） -->
### Rule: hook-rewake-activity-line — 完成活动行

场景: 活动行渲染与 blocking 高亮（critical）
  标签: critical
  测试:
    过滤: test_tui_hook_rewake_activity_line
    层级: 单元
  假设 事件流先后到达 blocking 与非 blocking 两条 HookRewake 事件
  当 渲染活动行
  Then 两行均含 hook 名与 outcome、blocking 行带唤起标注且几何不遮输入栏

<!-- 来源: REQ-SHADOW-047-TUI -->
### Rule: resource-readout — 资源读数

场景: footer 资源读数渲染（critical）
  标签: critical
  测试:
    过滤: test_footer_resource_readout
    层级: 单元
  假设 UiStats 注入 rss_bytes 与 cpu_milli_pct
  当 渲染 footer
  那么 出现 RSS/CPU 段

场景: 默认关闭不重排
  测试:
    过滤: test_footer_resource_gate_off_by_default
    层级: 单元
  假设 tui_footer 为默认值且采样数据已就绪
  当 渲染 footer
  那么 无资源段且版面与 047 前逐字节一致

场景: 数据缺失降级
  测试:
    过滤: test_footer_resource_absent_degrades
    层级: 单元
  假设 UiStats 资源字段为 None
  当 渲染 footer
  那么 无资源段且布局不破

场景: /status 面板资源段
  测试:
    过滤: test_status_panel_resource_section
    层级: 单元
  假设 资源摘要文本注入状态面板
  当 渲染
  那么 面板含 RSS/CPU/loop lag/告警行

场景: 资源告警每类一行原地刷新（2026-10-21 用户定案：告警不入会话 JSONL、默认显示一行原地刷新）
  测试:
    过滤: test_resource_alert_rows_refresh_in_place_per_kind
    层级: 单元
  假设 同一 memory_growth 连续触发 20 次、随后触发一次 cpu_sustained
  当 逐次写入时间线
  那么 时间线恰两行告警（每类一行）
  并且 memory_growth 行携带最新 RSS 与 CPU 读数，cpu_sustained 行携带其 CPU 读数

<!-- 来源: shadow-tui-b19-render-cache -->
### Rule: derived-state-one-field — 渲染派生状态收进单个缓存字段

场景: 任务快照失效只有一处（critical）
  标签: critical
  测试:
    过滤: test_render_cache_is_the_single_invalidation_point
    层级: 守卫
  假设 render/mod.rs 生产段源码
  当 扫描 Model 字段表与任务快照折叠点
  那么 七个派生字段不得平铺在 Model 上、递增语句只在 tasks_changed 体内、
    Model 只持有一个 cache 字段

场景: 未绘制时的面板尺寸保持原值
  测试:
    过滤: test_render_cache_default_preserves_pre_split_dimensions
    层级: 守卫
  假设 未经渲染的 Model
  当 读取 Model::default() 与 Model::new() 的面板尺寸
  那么 两者均为 80x24（派生 Default 会清零，使内容按 1 列换行）

场景: 尺寸变化的失效只在变化时发生
  测试:
    过滤: test_resize_invalidates_only_on_change
    层级: 单元
  假设 缓存里已有换行高度与实测高度
  当 以相同尺寸调用 resize、再以变宽、再以变高调用
  那么 相同尺寸保留缓存，任一分量变化都丢弃两份缓存
