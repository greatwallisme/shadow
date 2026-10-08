spec: capability
name: "shadow-tui"
tags: [capability]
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
  假设 一个 `edit` 工具结果含 diff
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
