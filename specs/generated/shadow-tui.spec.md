spec: capability
name: "shadow-tui"
tags: [capability]
satisfies: [REQ-SHADOW-004, REQ-SHADOW-009, REQ-SHADOW-033-TUI, REQ-SHADOW-036-TUI, REQ-SHADOW-038-TUI, REQ-SHADOW-039-TUI, REQ-SHADOW-040-TUI, REQ-SHADOW-041-TUI, REQ-SHADOW-047-TUI, REQ-SHADOW-049-PILL, REQ-SHADOW-049-STATUS, REQ-SHADOW-054-TUI, REQ-SHADOW-055-TUI]
---

## 意图

终端 UI：把 `shadow-protocol` 的事件流投影成屏幕状态（合约 010/011/131/132/137/141/152/169/174/
183/189/190/193/195/199/204/212/214/219/223/234）。

两个关注点严格分离，这是这个 crate 唯一的架构红线：

- **`render/` 只把事件变成屏幕状态。** 它不读文件、不做权限判断、不决定注入什么。所有业务决策在
  core；这里出现一个「要不要注入」的判断，就是在两个地方各养一份。
- **`env/` 只与终端打交道。** 原始模式、备用屏、鼠标捕获、信号处理、键盘事件。它的义务是
  **无论怎么退出都把终端还原**（回滚、幂等、鼠标捕获恰好禁用一次）。

投影面有三条硬性质：

1. **测量等于绘制。** 每个块的测量行数必须与实际绘制行数一致——否则滚动边界与内容会错开，而错开
   的表现是「滚到底就停住」或「内容被切掉」，两者都很难从现象反推。所以每条模型内容变更路径都必须
   调用环绕高度失效（有结构守卫）。
2. **每块之间恰一空行**（2026-10-31 操作者定案）。这一个空行必须同时进入渲染、测量与滚动三处。
3. **宽度是终端格不是字符数。** CJK 每字符两格、emoji 呈现形态（`⚠` + VS16）两格、控制字符一格。
   按字符计或按字节计都会在真实终端里错位；按 unicode-width 计会漏掉 emoji 呈现形态。

必须钉死的一点：思考内容永不并入可见正文（它是自己的面）；排队卡片在时钟运行时仍是**静态**标记
（不能用动画暗示进度）；操作者停止与真实失败在 wire 上是同一形状（`ok: false`），视图必须区分它们；
`LspDiagnostics` 之类的诊断只渲染 `error_kind` 分类，错误原文与 terminal 文本不作为时间线内容。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-tui/**：：；`render/mod.rs`（帧组装、时间线、工具卡、面板、页脚、输入带、浮层）；`render/markdown.rs`、`render/diff.rs`、`render/question.rs`（提问对话框）、；`complete.rs`（补全菜单：评分、触发、环绕）；`env/mod.rs`、`env/keyboard.rs`、`env/lifecycle.rs`、`env/signal.rs`（终端与信号面）；`error.rs`、`lib.rs`

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁在 `render/` 里做业务决策或读文件（只把事件投影成屏幕状态；决策在 core）
- 禁让测量与绘制不一致（每块测量行数必须等于实际绘制行数，否则滚动边界错开）
- 禁在任何模型内容变更路径上漏掉环绕高度失效（有结构守卫钉每条路径）
- 禁让相邻块之间不是恰一空行（渲染、测量、滚动三处必须同时生效）
- 禁按字符数或字节数计算宽度（CJK 两格、emoji 呈现形态两格、控制字符一格）
- 禁让思考内容并入可见正文（它是独立的弱化块，用 `✻ ` 头 + 两空格续行）
- 禁让排队卡片在时钟运行时用动画暗示进度（必须是静态空心标记；起跑才靠 `tool_call_started` 翻转）
- 禁把操作者停止渲染成失败（wire 上同为 `ok: false`，视图必须给「按请求停止」）
- 禁让终端在任一退出路径上没被还原（回滚、幂等、鼠标捕获恰好一次）
- 禁在渲染异常时 panic（必须降级为 notice）
- 禁把 `LspDiagnostics` 的错误原文或 lua 报告的 terminal 文本当时间线内容（只渲染分类与成本形状）
- 禁让 footer 自行读全局状态或即时时钟（它是注入 Model 字段的纯投影；实时时钟由 loop 在闪烁翻转点 注入）
- 禁让模态面板困住操作者（关闭词汇必须包含 Esc；窄终端也要保留关闭提示）
- 禁让子代理视图的页脚随内容滚动（固定页脚，否则向上翻就看不到停止键）
- 禁让流映射与流缓冲无界
- 禁在本 crate 实现 `/cd`、`/reload`、`/vault` 的业务语义（路由与状态在 CLI / core，这里只渲染）

## 完成条件

### Rule: tui-render — 渲染

场景: golden 帧渲染 等 4 项见证
  标签: critical
  测试:
    过滤: test_golden_frame_render
    过滤: test_first_frame_renders_cold_model
    过滤: test_tool_card_collapse
    过滤: test_diff_preview
    层级: 单元
  假设 golden 帧渲染：`ratatui` + `crossterm` 的 `TestBackend` 与固定事件序列；冷模型首帧渲染：冷 `Model` 与固定事件序列；工具卡片折叠：一个进行中的 `tool_call`；diff 预览：一个工具结果文本含 unified diff
  当 golden 帧渲染：渲染一帧；冷模型首帧渲染：渲染首帧；工具卡片折叠：渲染工具调用区域；diff 预览：渲染 diff 预览区
  那么 以下各条同时成立：
    - golden 帧渲染：内存 buffer 与字符级 golden 快照一致
    - 冷模型首帧渲染：首帧含头部带与文本内容 （[010 修订 2026-10-06 批4c1，第三方复审 tui TU-3] 原「release 二进制启动→首帧 <300ms、 层级: 集成」以 TestBackend 单帧计时冒充——进程启动计时面归 233 资源门禁/soak 剖面， 本场景归真为渲染层单元钉）
    - 工具卡片折叠：显示折叠卡片且可展开
    - diff 预览：正确显示增删行

### Rule: tui-robustness — 鲁棒性

场景: CJK 宽字符 等 3 项见证
  测试:
    过滤: test_cjk_wide_char_render
    过滤: test_render_is_pure_projection
    过滤: test_render_error_no_crash
    层级: 单元
  假设 CJK 宽字符：渲染内容含中文宽字符；渲染纯投影：固定事件序列；渲染异常不崩溃：事件载荷异常
  当 CJK 宽字符：计算列宽并绘制；渲染纯投影：渲染一帧；渲染异常不崩溃：渲染
  那么 以下各条同时成立：
    - CJK 宽字符：列宽不越界且换行正确
    - 渲染纯投影：渲染不 panic 且不改 `Model`（纯投影，客户端可随时清理）；渲染层不触碰终端生命周期（`raw_mode` / 备用屏幕恢复由 011 env 承载） （[010 修订 2026-10-06 批4c1，第三方复审 tui TU-3] 原「退出恢复终端、层级: 集成」 以仅断言渲染纯度的单元测试冒充——真 raw_mode/备用屏恢复面在 011 env 生命周期 （`test_exit_restores_raw_mode`），本场景归真为渲染层纯度钉）
    - 渲染异常不崩溃：渲染层降级且进程不崩溃

### Rule: tui-card-zone — 卡片锚定

场景: 卡片打开时输入栏与状态栏全程可见 等 5 项见证
  标签: critical
  测试:
    过滤: test_card_overlay_leaves_input_footer_and_activity_visible
    过滤: test_card_pane_bottom_border_above_activity_row
    过滤: test_card_overlay_short_terminal_falls_back_to_screen_bottom
    过滤: test_card_zone_degenerate_height_renders_no_garbage
    层级: 单元
  假设 卡片打开时输入栏与状态栏全程可见：审批框、/mcp 面板、/status 面板、任务面板逐一打开；peek 类四卡泊位化不遮内容时间线：tasks、/mcp、/status、/vault 四张 peek 卡逐一打开（审批框与全屏 替换家族不属此列——前者模态交互、后者整帧替换）；卡片闭合盒底边贴运行状态行上沿：/status 面板打开；极矮终端卡片让开 footer 锚在内容带底缘：终端高度低于 131 输入带存活下限（<8 行）；卡片下限之下整卡自隐：布局挤压使卡片带区不足两行（闭合盒边框的最小行数）
  当 卡片打开时输入栏与状态栏全程可见：逐一渲染一帧；peek 类四卡泊位化不遮内容时间线：逐一渲染一帧；卡片闭合盒底边贴运行状态行上沿：TestBackend 渲染；极矮终端卡片让开 footer 锚在内容带底缘：/status 面板打开并渲染；卡片下限之下整卡自隐：/status 面板打开并渲染
  那么 以下各条同时成立：
    - 卡片打开时输入栏与状态栏全程可见：每帧输入编辑器行、上下分隔线、运行状态行与 footer 状态栏行完整可见， 卡片不遮盖其中任何一行
    - peek 类四卡泊位化不遮内容时间线：各卡经 measure_peek_dock 泊入内容区下方专属带、内容窗按带收缩 不与卡重叠（旧覆盖式浮卡遮挡时间线，用户实测撤销）、 带区总高不超过内容行数-1（至少一行内容存活）、 卡底边框行仍恰为运行状态行上一行
    - 卡片闭合盒底边贴运行状态行上沿：/status 卡片为四边闭合圆角盒、底边框行恰为运行状态行的上一行 （2026-09-29b 修订：本场景只钉 /status 一张——审批框//mcp/任务三张卡的 同一几何由 169/183/174 各自的闭合盒场景承载，不再超claim 四卡逐一）
    - 极矮终端卡片让开 footer 锚在内容带底缘：卡片底边贴 footer 状态栏上沿、footer 状态栏行完整可见，不发明新的挤压形态
    - 卡片下限之下整卡自隐：卡片整体不渲染（零行带区为干净 no-op、不渲染塌缩的单行边框残迹）、 帧不 panic 且行数不变形

### Rule: mode-routing — 模式路由

场景: 非 TTY 管道降级 等 4 项见证
  测试:
    过滤: test_non_tty_headless_fallback
    过滤: test_term_dumb_degrade
    过滤: test_no_color_disables_color
    过滤: test_color_capability_negotiation
    层级: 集成
  假设 非 TTY 管道降级：stdout 为非终端（管道/CI）；TERM=dumb 降级：`TERM=dumb`；NO_COLOR 禁用颜色：`NO_COLOR` 已设置；颜色协商：`COLORTERM=truecolor`
  当 非 TTY 管道降级：启动 `shadow`；TERM=dumb 降级：启动；NO_COLOR 禁用颜色：渲染；颜色协商：协商颜色能力
  那么 以下各条同时成立：
    - 非 TTY 管道降级：不渲染 TUI，进入 headless 语义或输出明确提示
    - TERM=dumb 降级：纯文本降级且不输出 ANSI 转义
    - NO_COLOR 禁用颜色：输出不含颜色转义序列
    - 颜色协商：使用 truecolor；`TERM=xterm-256color` 时回退到 256 色

### Rule: env-robustness — 环境鲁棒性

场景: SSH 断开干净退出 等 5 项见证
  测试:
    过滤: test_hangup_paths_converge_on_shutdown_watch
    过滤: test_tmux_detach_reattach
    过滤: test_exit_restores_raw_mode
    过滤: test_crossterm_backend_ansi_stream
    层级: 集成
  假设 SSH 断开干净退出：会话运行中收到 `SIGHUP`（或 tty 撕裂/读线程死亡）；tmux 分离重附：tmux 内运行且发生分离；stdin EOF 干净退出：stdin 关闭（管道结束/Ctrl-D 撕裂 tty）；退出恢复 raw mode：强制退出（panic/SIGTERM）；Crossterm 后端 ANSI 字节流：真实 crossterm 后端与进程内字节缓冲
  当 SSH 断开干净退出：退出清理；tmux 分离重附：收到 `SIGWINCH` 并重附；stdin EOF 干净退出：看门狗翻转 shutdown watch；退出恢复 raw mode：清理；Crossterm 后端 ANSI 字节流：渲染一帧并读回字节流
  那么 以下各条同时成立：
    - SSH 断开干净退出：全部挂断源汇流同一 shutdown watch 且循环即时观察到 （终端恢复与会话持久化由 050 退出面负责）
    - tmux 分离重附：重绘正常且不丢失内容
    - stdin EOF 干净退出：交互循环即时退出且不留坏状态（同 SIGHUP 汇流面）
    - 退出恢复 raw mode：终端不残留 raw mode 与备用屏幕
    - Crossterm 后端 ANSI 字节流：字节流含 ANSI 转义与关键文本（渲染管线正确） （[011 修订 2026-10-06 批4c1，第三方复审 tui TU-3] 原「PTY 端到端渲染、层级: 集成」 以进程内 backend 字节缓冲冒充——真 PTY+spawn 真实二进制面= `test_pty_e2e_session_scripted_keys`（shadow-cli tests/pty_e2e.rs，131 绑定）， 本场景归真为后端字节流单元钉）

### Rule: env-negotiation-active — 终端协商接线

场景: TERM=dumb 降级 Plain
  测试:
    过滤: test_term_dumb_degrades_to_plain
    层级: 集成
  假设 TERM=dumb
  当 启动交互模式
  那么 不进入 alternate screen 且不使用 TrueColor

### Rule: terminal-restore-rai — 终端恢复 RAII

场景: panic 后终端恢复（critical）
  标签: critical
  测试:
    过滤: test_terminal_restored_on_panic
    层级: 集成
  假设 渲染闭包 panic
  当 捕获该 panic
  那么 raw mode 被退出且 alternate screen 被离开（TerminalGuard Drop 生效）

### Rule: render-fidelity — 渲染保真

场景: 内部空行保留 等 4 项见证
  标签: critical
  测试:
    过滤: test_text_buffer_keeps_interior_blank_lines
    过滤: test_text_delta_index_ordered
    过滤: test_scroll_clamped_to_content
    过滤: test_buffer_eviction_not_remove0
    层级: 单元
  假设 TextDelta 按 index 排序：到达顺序为 index 5 后 index 2
  当 内部空行保留：`TextBuffer` push_delta("First\n\nSecond")；TextDelta 按 index 排序：apply 到模型；scroll 不越过内容下界：滚动超过内容行数；满缓冲淘汰 O(1)：缓冲达上限后继续追加
  那么 以下各条同时成立：
    - 内部空行保留：缓冲含空行，渲染为两段隔开
    - TextDelta 按 index 排序：文本按 index 顺序渲染
    - scroll 不越过内容下界：scroll 被 clamp，不渲染空白窗格
    - 满缓冲淘汰 O(1)：淘汰路径为 O(1)（VecDeque 或等价），不执行 Vec::remove(0)

### Rule: scroll-bounds-correct — 滚动边界正确

场景: 长单行可滚到底 等 2 项见证
  标签: critical
  测试:
    过滤: test_long_wrapped_line_scrollable_to_bottom
    过滤: test_short_content_clamp_no_blank_rows
    层级: 单元
  假设 长单行可滚到底：单个 3000 字符无换行 delta 在 80 列内容窗；短内容不露出空行：2 行内容在 17 行内容窗
  当 长单行可滚到底：反复下滚；短内容不露出空行：scroll_by(1)
  那么 以下各条同时成立：
    - 长单行可滚到底：可达最后换行行（max scroll ≥ wrapped_height - viewport）
    - 短内容不露出空行：scroll 上界为 0（不滚出内容露出空白）

### Rule: auto-follow-streaming — 流式自动跟随

场景: 未手动滚动时新内容可见 等 2 项见证
  标签: critical
  测试:
    过滤: test_streaming_auto_follows_bottom
    过滤: test_manual_scroll_stops_follow
    层级: 单元
  假设 未手动滚动时新内容可见：缓冲已超视口且用户未滚动；用户手动滚动后不强制跟随：用户已手动上滚
  当 未手动滚动时新内容可见：追加 TextDelta 并渲染；用户手动滚动后不强制跟随：追加 TextDelta 并渲染
  那么 以下各条同时成立：
    - 未手动滚动时新内容可见：视口显示最新追加行（自动跟随到底部）
    - 用户手动滚动后不强制跟随：视口保持用户位置（不抢回底部）

### Rule: scroll-navigation — 输出区滚动步长与跳最新（REQ-SHADOW-055-TUI）

场景: 滚轮步长是导出常量
  标签: critical
  测试:
    过滤: test_wheel_scroll_step_is_three_rows
    层级: 单元
  假设 渲染层导出的滚轮步长常量
  当 读取该常量的值
  那么 它等于 3，且 CLI 键路由引用的就是这个符号（源码守卫：router 不出现 `Scroll(-3)` 字面量）

场景: 翻页步长随视口折半
  标签: critical
  测试:
    过滤: test_page_scroll_step_halves_viewport
    层级: 单元
  假设 内容窗 40 行 / 5 行 / 1 行 / 尚未测量
  当 取翻页步长
  那么 依次是 20 / 2 / 1（下限 1，永不为 0）；未测量时退化为非零保守值

场景: 跳最新恢复自动跟随
  标签: critical
  测试:
    过滤: test_scroll_to_bottom_restores_follow
    层级: 单元
  假设 已手动上滚、follow 为假的长内容（缓冲已超视口）
  当 跳最新
  那么 follow 为真、偏移等于内容上界；随后追加流式内容，视图仍在底部

场景: 无内容时跳最新无害
  测试:
    过滤: test_scroll_to_bottom_empty_timeline_noop
    层级: 单元
  假设 空时间线
  当 跳最新
  那么 偏移为 0、follow 为真、不越界

### Rule: line-bounded — 单行长度有界

场景: 无换行长流单行被截断（critical）
  标签: critical
  测试:
    过滤: test_open_line_truncated_not_unbounded
    层级: 单元
  假设 大量文本无换行持续流式
  当 推入 TextBuffer 并渲染
  那么 单行长度受上限约束（无界 String 不累积，渲染帧时延不随内容线性恶化）

### Rule: tool-cards-bounded — 工具卡片有界

场景: 海量工具调用卡片不无界增长（critical）
  标签: critical
  测试:
    过滤: test_tool_cards_evict_oldest
    层级: 单元
  假设 会话产生超过上限的工具调用
  当 渲染
  那么 tool_cards 不超过上限且旧卡片被淘汰（内存有界）

### Rule: task-card-description-head — task 卡头行 description 单行摘要

场景: description 单行头 等 2 项见证
  测试:
    过滤: test_tool_card_task_description_head
    过滤: test_tool_card_task_head_legacy_line_count
    层级: 单元
  假设 description 单行头：一次携带 description 的 task 调用卡；旧回放行数 fallback：一次无 description 的历史 task 调用卡（prompt 多行）
  当 description 单行头：取折叠行集；旧回放行数 fallback：取折叠行集
  那么 以下各条同时成立：
    - description 单行头：头行为 description 单行摘要且不含 prompt 文本
    - 旧回放行数 fallback：头行为 prompt 行数计数的单行 fallback 且不含 prompt 文本

场景: description 头按显示宽度钳制（CJK）
  测试:
    过滤: test_tool_card_task_head_clamps_to_display_cells
    层级: 单元
  假设 一次 task 调用携带超长 description（宽度超过摘要帽）
  当 取折叠头行
  那么 description 摘要按显示格数钳制（79 字形 + 省略号 = 159 格，钳在 Task(...) 包裹内），不再以 2 格/字渲染出 160 格文本墙

### Rule: task-card-row-agent-label — 委派行 label 仅 agent 名

场景: 委派行仅 agent 名 等 2 项见证
  测试:
    过滤: test_subagent_row_label_agent_only
    过滤: test_task_card_fanout_no_prompt_wall
    层级: 单元
  假设 委派行仅 agent 名：一张 task 卡收到 start 记录；并行扇出无 prompt 墙：一张 task 卡收到三个委派的 start/usage/stop 记录
  当 委派行仅 agent 名：取委派行 label；并行扇出无 prompt 墙：取折叠全行集
  那么 以下各条同时成立：
    - 委派行仅 agent 名：label 为 agent 名且不含 prompt 摘要文本
    - 并行扇出无 prompt 墙：行集中 prompt 原文出现零次且行数有界

### Rule: task-card-expand-live-tail — 展开任务卡为实时活动投影尾

场景: 展开实时活动尾 等 3 项见证
  测试:
    过滤: test_task_card_expand_live_tail
    过滤: test_task_card_expand_tail_cap
    过滤: test_tool_card_expand_non_task_unchanged
    层级: 单元
  假设 展开实时活动尾：一张 task 卡其委派活动流已有内容；展开尾有界省略：某委派活动流超过投影尾上限；非 task 卡展开不变：一张 bash 卡
  当 展开实时活动尾：展开取行集；展开尾有界省略：展开取行集；非 task 卡展开不变：展开取行集
  那么 以下各条同时成立：
    - 展开实时活动尾：各委派渲染活动投影尾且行集不含 prompt 参数面
    - 展开尾有界省略：该委派至多渲染上限行并以省略行计量被隐藏行数
    - 非 task 卡展开不变：仍为参数族与结果族（含既有行帽）

### Rule: stdin-tty-degraded — 非交互 stdin 降级

场景: stdin 管道时降级 Plain（critical）
  标签: critical
  测试:
    过滤: test_piped_stdin_mode_not_tui
    层级: 单元
  假设 stdout 为 TTY 但 stdin 为管道
  当 TermContext::detect().mode()
  那么 返回 Plain 或 Headless（不进 Tui/raw mode），不返回错误

### Rule: diff-classify-order — diff 分类顺序正确

场景: 内容以 ++ 开头的变更行标 Add 等 2 项见证
  标签: critical
  测试:
    过滤: test_diff_add_line_starting_plusplus_classified_add
    过滤: test_diff_file_header_still_other
    层级: 单元
  假设 内容以 ++ 开头的变更行标 Add：diff 含变更行 `+++important`（+ 标记 + 内容以 ++ 开头）；真实文件头仍标 Other：diff 含 `+++ b/notes.txt`
  当 内容以 ++ 开头的变更行标 Add：classify 该行；真实文件头仍标 Other：classify 该行
  那么 以下各条同时成立：
    - 内容以 ++ 开头的变更行标 Add：分类为 Add（非 Other/文件头），并被 has_change 计数
    - 真实文件头仍标 Other：分类为文件头（Other）

### Rule: render-cache-class — 渲染缓存化且失效完备（类级）

场景: 内容变更入口全部触发缓存失效 等 2 项见证
  标签: critical
  测试:
    过滤: test_render_cache_invalidated_on_all_mutation_sites
    过滤: test_unchanged_render_reuses_cache
    层级: 单元
  假设 Model 全部内容变更入口的源码；一个内容未变的 Model
  当 内容变更入口全部触发缓存失效：扫描 Model 的全部内容变更入口（push_delta / 通知增删 / eviction / resize）；内容未变时连续渲染复用缓存：内容未变的 Model 连续两次渲染（可观察重算调用计数）
  那么 以下各条同时成立：
    - 内容变更入口全部触发缓存失效：每个入口都会使 wrapped_height 缓存失效（无遗漏变更入口未接失效）
    - 内容未变时连续渲染复用缓存：第二次渲染不重算 wrapped_height / 不重序列化展开卡片参数（缓存命中）

### Rule: wrapped-height-cached-and-correct — wrapped_height 缓存且正确

场景: 内容变更后缓存失效、高度反映新内容 等 2 项见证
  标签: critical
  测试:
    过滤: test_wrapped_height_updates_after_push_delta
    过滤: test_wrapped_height_recomputes_on_resize
    层级: 单元
  假设 内容变更后缓存失效、高度反映新内容：一个 Model 已缓冲若干文本并调用过 wrapped_height（已缓存）；resize 后高度重算：一个 Model 在窄宽度下已缓存 wrapped_height
  当 内容变更后缓存失效、高度反映新内容：push_delta 追加多行后再调用 wrapped_height；resize 后高度重算：content_width 变化（resize）后再调用 wrapped_height
  那么 以下各条同时成立：
    - 内容变更后缓存失效、高度反映新内容：返回值反映追加后的总高度（缓存已失效重算），非陈旧缓存值
    - resize 后高度重算：返回值按新宽度重算（换行行数变化被反映）

### Rule: tool-card-args-cached — 展开卡片参数缓存

场景: 展开卡片参数行缓存且不陈旧
  测试:
    过滤: test_tool_card_args_cached_and_not_stale
    层级: 单元
  假设 一张含参数对象的 ToolCard
  当 toggle_tool 展开后连续两次渲染 tool_lines
  那么 两次渲染行一致，且与 `serde_json::to_string_pretty(arguments)` 逐行一致（缓存输出 = 全量序列化输出）

### Rule: render-output-equivalent — 渲染输出不回归

场景: 多帧渲染输出与未缓存基线一致（回归）
  测试:
    过滤: test_render_output_equivalent_across_frames
    层级: 单元
  假设 一个含文本、展开卡片与通知的 Model
  当 连续绘制多帧
  那么 每帧渲染输出与未缓存语义基线逐字节一致（无残留、无陈旧内容）

### Rule: unknown-card-cache-safety — 未知卡片操作不污染缓存

场景: 对未知 call_id 展开/折叠不污染缓存（错误路径）
  测试:
    过滤: test_toggle_unknown_card_does_not_poison_cache
    层级: 单元
  假设 一个已缓存 wrapped_height 与若干卡片参数的 Model
  当 对不存在的 call_id 调用 toggle_tool
  那么 操作安全无副作用（不 panic、不新增卡片、不篡改既有缓存），后续 wrapped_height 与 tool_lines 输出不变

### Rule: probe-determines-support — 探测决定是否启用

场景: 支持终端启用增强 等 2 项见证
  测试:
    过滤: test_keyboard_probe_parses_supported
    过滤: test_keyboard_probe_timeout_degrades
    层级: 单元
  假设 支持终端启用增强：探测发出 `\x1b[?u` query 后收到支持响应（fixture 字节 `\x1b[?1;2;3$u`，解析为支持）；超时/不支持回退：探测超时或响应非支持（空 buffer / 无 `$u` 终止帧）
  当 支持终端启用增强：解析探测结果（`csi_u_response_supported` 纯函数）；超时/不支持回退：解析探测结果
  那么 以下各条同时成立：
    - 支持终端启用增强：支持性判定为真且 TUI 经 guard 启用 `PushKeyboardEnhancementFlags` （启用序列由 `test_terminal_guard_keyboard_enhancement_pop_on_exit` 覆盖）
    - 超时/不支持回退：不 Push、事件循环保持标准键事件（零行为差异）

### Rule: guard-symmetric — 启用与恢复对称

场景: 正常退出 Pop 等 2 项见证
  测试:
    过滤: test_terminal_guard_keyboard_enhancement_pop_on_exit
    过滤: test_terminal_guard_keyboard_enhancement_pop_on_panic
    层级: 守卫
  假设 正常退出 Pop：`TerminalGuard::enter(control, alt=true, bp=true, kb_enhance=true)`
  当 正常退出 Pop：restore / Drop 正常退出；panic 也恢复：强制退出（panic unwind）
  那么 以下各条同时成立：
    - 正常退出 Pop：`PopKeyboardEnhancementFlags` 与 `disable_bracketed_paste` / `leave_alternate_screen` / `disable_raw_mode` 同序被调用且状态复位（mock 记录序列断言，幂等）
    - panic 也恢复：Drop 恢复——`PopKeyboardEnhancementFlags` 被调用（仿 lifecycle.rs 既存 panic 测试形状， catch_unwind + mock 序列断言）

### Rule: non-tty-degradation — 非 TTY 不启用

场景: 管道/CI 不启用
  测试:
    过滤: test_keyboard_probe_applicable_non_tty
    层级: 集成
  当 任一 stdio 非终端（管道/CI，同 011 检测 → probe 不适用）
  那么 无 Push（不进入增强协议路径；headless 语义不渲染 TUI）

### Rule: markdown-rendered — 助手消息 markdown 富文本渲染

场景: 块级语法渲染 等 6 项见证
  测试:
    过滤: test_markdown_block_heading_bold_code_blockquote
    过滤: test_markdown_inline_code_link_em
    过滤: test_markdown_ordered_list_increments_item_numbers
    过滤: test_markdown_ordered_list_start_number_and_nesting
    过滤: test_markdown_table_holdback_unclosed_off_screen
    过滤: test_markdown_code_block_blank_line_renders_one_row
    层级: 单元
  假设 流式表格 holdback：表格 block 尚未结束（流式中途截断）；代码块内部空行渲染恰一空行：围栏代码块内两行代码之间含空行
  当 块级语法渲染：解析含标题/粗体/围栏代码块/引用的 md（纯函数 `render_markdown`）；行内语法渲染：解析含行内码/链接/斜体的 md；有序列表编号递增：解析 `1. / 2. / 3.` 顺序列表（话语料 bug.md 症状：全部序号渲染为 1）；有序列表起始号与嵌套：解析起始号非 1 的有序列表与嵌套子弹列表；流式表格 holdback：渲染该帧；代码块内部空行渲染恰一空行：渲染一帧
  那么 以下各条同时成立：
    - 块级语法渲染：产出结构正确的 styled lines：标题保留 `#` 且 bold、粗体 bold、行内码 cyan、代码块整体 dim、 引用绿色前缀（fixture 直接执行，不依赖真实终端）
    - 行内语法渲染：行内码 cyan、链接 cyan+下划线、斜体 italic（克制 4 语义色 + 修饰）
    - 有序列表编号递增：逐项编号从列表起始号发出并递增（`1. / 2. / 3.`），无序列表保持 `•`
    - 有序列表起始号与嵌套：起始号被保留（`3. / 4.`）、无序子层为 `•`、子层结束后外层编号恢复递增
    - 流式表格 holdback：表格行不上屏（避免半表）——表格换行后完整上屏（对齐 codex table_holdback）
    - 代码块内部空行渲染恰一空行：两行代码之间缓冲区中恰有一条全空白物理行（`split_inclusive('\n')` 按终结符关行， 内部空行不再被当块尾随换行吞掉）

### Rule: activity-indicator — 思考/输出可见与动画可测

场景: 三色级字形 等 6 项见证
  标签: critical
  测试:
    过滤: test_activity_glyph_truecolor_ansi_static
    过滤: test_activity_glyph_frame_sequence_differs
    过滤: test_activity_glyph_blinks_in_every_color_mode
    过滤: test_activity_blink_cadence_holds_within_phase
    过滤: test_activity_label_elapsed_over_threshold_warns
    过滤: test_activity_label_tiered_duration_format
    层级: 单元
  假设 注入 tick 驱动的活动指示器与三种 color_mode；elapsed 越过默认 30s 工具期限的一态
  当 三色级字形：以 TrueColor/Ansi256/None 三种 color_mode 调 `activity_glyph`；动画帧序列：连续 tick 0..N；静默工作全模式可见闪烁：以 None/16/256/TrueColor 四模式分别取 blink-on 与 blink-off 相位字形；闪烁节拍 1Hz 无频闪：取一个相位内的全部 5 个 tick 与下一相位的全部 5 个 tick；超时可感知：elapsed 越过默认工具期限阈值(30s)；时长分级格式：activity_label 分别格式化 45 / 59 / 60 / 125 / 3600 / 3723 秒
  那么 以下各条同时成立：
    - 三色级字形：静默工作 blink-on 相返回 `●`、blink-off 相返回 `◌`；streaming 相返回 `●` 且 None streaming 返回静态 `•`（纯函数断言）
    - 动画帧序列：blink 相位翻转处字形/样式不同、同相位内保持稳定（1Hz 推进非 5Hz 频闪； 以注入 tick 驱动，非 sleep）
    - 静默工作全模式可见闪烁：每一模式的形状都在 `●`/`◌` 间交替（运行中恒可见，不依赖颜色能力）
    - 闪烁节拍 1Hz 无频闪：相位内字形恒定（无频闪）、相位边界精确翻转（500ms 半周期）
    - 超时可感知：指示进入告警色（网络中断/卡死可感知的视觉信号）
    - 时长分级格式：输出 45s / 59s / 1m 0s / 2m 5s / 1h 0m 0s / 1h 2m 3s （<60s 纯秒；<1h 分秒两段；>=1h 时分秒三段；零值段不省略）

场景: 活动指示驻输入栏上方行 等 4 项见证
  标签: critical
  测试:
    过滤: test_activity_indicator_renders_above_input
    过滤: test_header_drops_model_footer_keeps
    过滤: test_idle_frame_activity_row_shows_idle
    过滤: test_short_terminal_drops_activity_row
    层级: 单元
  假设 活动指示驻输入栏上方行：回合活动中的模型渲染一帧；header 纯品牌行且状态词驻活动行：已有回合的模型渲染一帧；idle 帧活动行显 idle：idle 模型渲染一帧；极矮终端丢弃活动行：回合活动中的模型以高度小于 8 行渲染一帧
  当 活动指示驻输入栏上方行：读取完整帧行；header 纯品牌行且状态词驻活动行：读取完整帧行；idle 帧活动行显 idle：读取完整帧行；极矮终端丢弃活动行：读取完整帧行
  那么 以下各条同时成立：
    - 活动指示驻输入栏上方行：活动行恰为输入栏上缘线之上的一行，含闪烁 glyph 与分级时长， 且 header 行无指示器残留
    - header 纯品牌行且状态词驻活动行：header 行仅含品牌 `shadow`、无 run/idle 状态词与模型身份段， footer 仍携带模型段
    - idle 帧活动行显 idle：输入栏上缘线之上的常驻活动行显暗色 `idle` 字样， 且全程无指示器 glyph（闪烁专属运行态）
    - 极矮终端丢弃活动行：无活动行（随输入带同弃，内容区保满行数）

### Rule: key-router — 键位路由为纯 reducer

场景: 帮助内容完整
  测试:
    过滤: test_render_help_overlay_lists_exit_scroll_slash
    层级: 单元
  当 打开帮助总览（ShortcutOverlay 形态：整行 dim、单列）
  那么 包含完整键位清单：`↑/↓` 历史/光标、`PageUp/PageDown` 翻页、滚轮滚动、 `Ctrl+Enter`/`Alt+Enter`/`\+Enter` 换行、`Ctrl+A/E/U` 行编辑、`Ctrl+C` 中断运行/双按退出、 `/quit` `/exit` 退出、`/compact`、`?` 关闭帮助（用户可据此完成全部操作，无隐藏键位）

### Rule: tool-cards — 工具三态与单行摘要

场景: 三态状态符 等 2 项见证
  测试:
    过滤: test_render_tool_status_ok_err_pending
    过滤: test_tool_arg_summary_extraction
    层级: 单元
  假设 三态 ToolCard（无 result / ok / !ok）；各工具的参数形态（含未知与非法）
  当 三态状态符：分别注入无 result / ok / !ok 的 ToolCard；单行可读摘要：对各工具参数构造卡
  那么 以下各条同时成立：
    - 三态状态符：渲染为 `●`(dim) / `✓`(绿) / `✗`(红) 状态符（帧断言）
    - 单行可读摘要：bash→command 字段、read/grep/glob→path、edit/write→path、ssh→action； 未知/非法→单行 JSON fallback（纯函数断言）

场景: 单行摘要按显示宽度钳制（CJK）
  测试:
    过滤: test_tool_result_summary_clamps_by_display_cells
    层级: 单元
  假设 一次工具调用的正文首行由宽字符构成，宽度超过摘要帽
  当 取折叠摘要行
  那么 摘要按显示格数钳制且以省略号收尾（含省略号 ≤80 格），不再以字符数口径渲染出双倍宽的文本墙

场景: 折叠卡声明截断（truncated 徽标）
  测试:
    过滤: test_tool_result_summary_marks_truncation_badge
    层级: 单元
  假设 一次工具调用的正文尾部携带 64 KiB 截断标记（33+ 行档只渲染 summary 行——
    标记所在尾行永远不会被渲染）
  当 取折叠摘要行
  那么 摘要显式追加 "(truncated)" 徽标（与 `!` bash-exec 行同款），操作者看到的是
    「输出被截断」而非「输出莫名变短」；干净正文不渲染徽标

### Rule: user-block — 用户消息暗色底块

场景: 通栏底部与前缀 等 2 项见证
  测试:
    过滤: test_render_user_block_background
    过滤: test_user_blank_line_renders_one_row
    层级: 单元
  假设 空白提示行渲染恰一空行：多行提示文本两行之间含空行
  当 通栏底部与前缀：UserPrompt 事件入 Model 后渲染；空白提示行渲染恰一空行：渲染一帧
  那么 以下各条同时成立：
    - 通栏底部与前缀：首行 `› ` 前缀 + 行宽 pad 的暗色 bg（TextBackend buffer 断言该行存在 bg 样式、其余内容不受影响）
    - 空白提示行渲染恰一空行：两行之间缓冲区中恰有一条全空白物理行（空白行无 pad——pad 产生的 whitespace-only 行会被 wrapped Paragraph 双画，block_rows 估算臂与 push_block_lines 绘制臂同规则镜像）

### Rule: footer-stats — 实时 stats 与最低保真

场景: model 与 ctx% 恒显 等 5 项见证
  测试:
    过滤: test_render_footer_stats_model_ctx_always_visible
    过滤: test_footer_narrow_wraps_all_segments_visible
    过滤: test_render_extreme_narrow_model_ctx_only
    过滤: test_render_all_widths_no_panic
    过滤: test_render_wide_screen_full_width_content
    层级: 单元
  假设 model 与 ctx% 恒显：注入 (ctx, cache, tokens, turn, branch) stats（ctx 经 `estimate_tokens_messages` / `budget().effective_window`、cache 经 `steady_state_hit_rate`、↑tokens 为诊断 `hit+miss` 和 < W 、↓ 为 TextDelta 累计、turn 经 `next_turn_id`、branch 由 CLI 注入）
  当 model 与 ctx% 恒显：标准宽度渲染；窄屏分段折行：宽度 120→80→60→30 逐个渲染；极窄只剩必显：极窄(<40)渲染；全宽度矩阵不 panic：120/80/60/30/极窄各渲染含消息+工具+通知的 Model；宽屏内容区全宽渲染：在 ≥120 列（如 211 列）终端渲染含 markdown 消息的 Model
  那么 以下各条同时成立：
    - model 与 ctx% 恒显：footer 显示 model·provider 与 ctx%＋cache/↑↓/turn/branch（右段 stats）； permission mode 全行恰出现一次（合约 182 左段单源，右段 mode 退役）
    - 窄屏分段折行：丢弃阶梯已退役（合约 212），全部分段贪心折行整段可见、行首行尾零悬挂分隔，**model 与 ctx% 始终可见**； 每宽不 panic（响应式矩阵）
    - 极窄只剩必显：footer 仅剩 model·ctx% 且输入区前缀压缩、不丢内容、不 panic
    - 全宽度矩阵不 panic：全部不 panic 且每帧含 model 与 ctx%
    - 宽屏内容区全宽渲染：内容行铺满整帧宽度（首列即内容起始列，无居中 inset 留白），折行按整帧宽计， model.content_width == 帧宽（滚动界与渲染同一面积）

场景: 页脚 lag 段常显丢帧计数
  测试:
    过滤: test_footer_renders_lag_segment_when_dropping
    层级: 单元
  假设 一次零丢帧的会话与一次累计丢 7 条事件的会话（coalesced lag notice 是瞬态——
    时间线预算会像其他块一样把它逐出）
  当 渲染页脚
  那么 丢帧计数 >0 时页脚常显 `lag:N` 黄色段（计数不随 notice 被逐出而消失）；零丢帧
    会话不渲染任何 lag 段（页脚零噪音）

### Rule: resize-keep — SIGWINCH 重排不丢内容

场景: 跨尺寸滚动保持
  测试:
    过滤: test_render_resize_keeps_scroll_position
    层级: 单元
  假设 长文本手工上滚到 p
  当 宽度 100→50→100 变更
  那么 scroll 在新宽度 wrapped-height 上重建 clamp、follow 姿态保持、可视文本不重置到顶（071 缓存按 (宽,高)失效复用）

### Rule: input-visible — 输入区可见

场景: prompt 渲染
  测试:
    过滤: test_render_input_prompt_visible
    层级: 单元
  假设 model.prompt = "ls -la"
  当 渲染
  那么 出现 `❯ ls -la` 输入行（挂在 footer 上方；空 prompt 仍显示 `❯ `）——空 prompt 时该行仍渲染 `❯ `（131 既有契约保持）

### Rule: ansi-smoke — 真实终端边界

场景: PTY ANSI 输出含颜色
  测试:
    过滤: test_render_pty_ansi_smoke_colors
    层级: 单元
  当 经 CrosstermBackend 渲染含用户块/工具✓/警告通知的帧到字节缓冲
  那么 字节含 ANSI 颜色序列（用户底块 bg、✓ 绿、⚠ 黄）与文本（`test_crossterm_backend_ansi_stream` 形态）

### Rule: golden-visual — 观感全自动化（无人工验收）

场景: 整帧 golden 快照 等 5 项见证
  测试:
    过滤: test_render_golden_frame_snapshot_scenes
    过滤: test_render_style_contract_elements
    过滤: test_render_activity_frame_sequence_golden
    过滤: test_golden_session_scenario_matrix
    过滤: test_pty_ansi_replay_matches_testbackend_golden
    层级: 单元
  假设 多场景 × 多尺寸的 Model 与固定事件序列；注入 tick 的动画帧；同一 Model 经 TestBackend 与 CrosstermBackend 双后端
  当 整帧 golden 快照：以多场景（用户+助手 md+工具三态+通知+stats+输入区）× 多尺寸（120/80/60/30/极窄）渲染；样式契约逐元素：渲染含全部 UI 元素的帧；动画帧序列 golden：以注入 tick 0..N 渲染活动指示帧；会话级 golden 矩阵：按脚本事件流推进 Model（prompt→流式→工具调用→结果成功/失败/落盘→通知五级→压缩→错误→子代理→ 权限请求→退出确认→帮助→动画 tick 帧→resize→极窄屏）；ANSI 回放等价：同一 Model 场景分别经 TestBackend（golden cell 矩阵）与 CrosstermBackend（ANSI 字节流， 再由 `vt100` 解析回 cell 矩阵）
  那么 以下各条同时成立：
    - 整帧 golden 快照：每帧完整 cell 快照（字符+fg/bg/modifier 矩阵）与 golden 精确一致（非子串断言）
    - 样式契约逐元素：按观感规格逐 cell 断言：用户底块 bg=user_bg、✓ 绿、✗ 红、● 进行 dim、⚠ 黄、ⓘ 青、 ctx%>70 黄 >90 红、header brand、快捷键 dim、md code cyan/bold/italic/link 修饰 （样式契约=唯一真源，断言失败即测试失败）
    - 动画帧序列 golden：帧序列快照呈现推进（TrueColor 亮度波 / ANSI ●↔◦ 交替 / None 静态），与 golden 序列一致 （观感与节奏自动化断言，不 sleep 真实时间）
    - 会话级 golden 矩阵：每个事件后每一帧均与 golden 逐 cell 相等（字符+fg/bg/modifier）——用户可见画面全集被锁定， 矩阵外画面=测试缺口
    - ANSI 回放等价：两 cell 矩阵逐 cell 相等（字符+fg/bg/modifier）——真实终端后端所见与测试 golden 数学化一致， 杜绝「测试通过但实际运行与设计不符」

### Rule: memory-render-faces — 记忆呈现面（2026-09-24 自 180 迁入）

场景: 内容区 Saved/Improved 横幅 等 3 项见证
  标签: critical
  测试:
    过滤: test_memory_saved_banner_rendered
    过滤: test_status_bar_yellow_dreaming_starts_and_clears
    过滤: test_memory_recall_injected_renders_as_notice
    层级: 单元
  假设 三类记忆事件到达 TUI：MemorySaved（saved / improved）、DreamStarted 与 DreamFinished、MemoryRecallInjected
  当 内容区 Saved/Improved 横幅：TUI 收到 MemorySaved { verb: "saved"|"improved", topics } 事件；状态栏黄色 dreaming... 随起随灭：DreamStarted 事件到达 TUI；记忆注入渲染为 reminder 样式块：MemoryRecallInjected 事件到达 TUI
  那么 以下各条同时成立：
    - 内容区 Saved/Improved 横幅：时间线渲染「Saved N memories / Improved N memories — 文件清单」 通知（CC renderMemorySaved banner 同构）
    - 状态栏黄色 dreaming... 随起随灭：状态栏显示黄色 dreaming...；DreamFinished 事件到达即消失；手动 /dream 与退出臂两面均覆盖（事件驱动，TUI 零自行推断）
    - 记忆注入渲染为 reminder 样式块：渲染为 system-reminder 样式时间线块并列出注入主题名

### Rule: probe-deadline — 探测窗口纪律（deadline 覆盖全部路径）

场景: 响应首读即达 等 5 项见证
  测试:
    过滤: test_probe_read_loop_response_found
    过滤: test_probe_read_loop_split_frame
    过滤: test_probe_read_loop_deadline_while_data_flows
    过滤: test_probe_read_loop_would_block_until_deadline
    过滤: test_probe_read_loop_eof_and_error
    层级: 单元
  假设 持续数据越过期限即止：每次 read 都返回无帧的持续数据（启动时粘贴/按住 Enter 的形状）；WouldBlock 至期限返回假：无响应且 read 持续 WouldBlock（不支持 CSI-u 的终端）
  当 响应首读即达：probe_read_loop 的首读即含 CSI-u 帧（`\x1b[?1;1$u`）；响应分片累积：CSI-u 帧跨多次 read 分批到达（终端分片发送）；持续数据越过期限即止：越过 deadline；WouldBlock 至期限返回假：100ms 期限到达；EOF 与读错误立即返回假：read 返回 0（EOF）或 io 错误
  那么 以下各条同时成立：
    - 响应首读即达：返回 true（不等待 deadline）
    - 响应分片累积：累积后返回 true（帧检测对读边界不敏感）
    - 持续数据越过期限即止：返回 false——数据路径同样受期限约束，循环不无限延伸、不忙碌自旋
    - WouldBlock 至期限返回假：返回 false（标准键降级路径）
    - EOF 与读错误立即返回假：立即返回 false（不等 deadline）

### Rule: probe-after-raw-mode — 探测后置于 raw mode

场景: 后置协商对称恢复 等 2 项见证
  测试:
    过滤: test_terminal_guard_post_enter_keyboard_enhancement
    过滤: test_terminal_guard_post_enter_enable_failure_degrades
    层级: 守卫
  假设 已以 `enhancement=false` 进入的 guard；control 的 enable_keyboard_enhancement 返回错误
  当 后置协商对称恢复：guard 以 enhancement=false 进入后调用 `enable_keyboard_enhancement()`；enable 失败降级不退场：control 的 enable_keyboard_enhancement 返回错误
  那么 以下各条同时成立：
    - 后置协商对称恢复：keyboard_enhancement_active() 为 true，restore 后为 false，事件序含 enable_kb/disable_kb（对称弹栈，与 130 Pop 家族一致）
    - enable 失败降级不退场：方法返回 Err、guard 保持 raw/alt/bracketed 等其余模式、restore 不弹 disable_kb （降级=标准键，终端状态不残留）；CLI 接线以 stderr 提示后继续（err_out 提示存在、不退出——结构守卫场景断言源码形状）

### Rule: input-multiline — 输入栏多行自适应

场景: 超宽文本按格断行 等 6 项见证
  测试:
    过滤: test_wrap_cells_cjk_and_ascii
    过滤: test_render_input_multiline_rows
    过滤: test_render_input_rows_capped_scrolled
    过滤: test_caret_position_multiline_last_row
    过滤: test_caret_position_clamped_and_zero_width
    过滤: test_render_zero_width_input_no_panic
    层级: 单元
  假设 换行输入多行渲染：model.prompt 含 `\n`（IME 粘贴多行形状，`\r\n`/`\r` 归一为换行）；0 宽输入区无光标不 panic：input.width==0 或 input.height==0
  当 超宽文本按格断行：wrap_cells 处理 ASCII/CJK 混合文本（宽度真源 `unicode-width 0.2.0` 与 ratatui 同版）；换行输入多行渲染：渲染；动态高度封顶滚动：prompt 行数超过 MAX_INPUT_ROWS=5；光标位于末行文本末尾：caret_position 以多行 wrapped rows 计算；0 宽输入区无光标不 panic：行宽超出 input.width；0 宽终端整帧渲染不 panic：以 TestBackend(0, 10) 渲染含中文 prompt 的 Model
  那么 以下各条同时成立：
    - 超宽文本按格断行：每行不超过 max_cells 显示格、CJK 占 2 格且不跨行拆分、单个字形宽于整行跳过显示、 空串产出单个空行（表驱动断言）
    - 换行输入多行渲染：渲染结果含多行：首行含 `❯ ` 前缀与首段文本，后续行无前缀（TestBackend 逐行断言 CJK 投影形状）
    - 动态高度封顶滚动：高度封顶 5 行且滚动显示尾部：首行前缀随滚动移出、末行可见、内容区不塌陷
    - 光标位于末行文本末尾：光标在最后可见行文本末尾（x=末行宽，无前缀列偏移；单行时 x=2+文本宽——公式统一为 x=末行宽，单行末行即含前缀）
    - 0 宽输入区无光标不 panic：caret_position 返回 None（无 u16 下溢，回退链第一级）；x 钳制到 `input.x + input.width - 1`（回退链第二级，逐级覆盖）
    - 0 宽终端整帧渲染不 panic：整帧 draw 正常返回（渲染健壮性：异常降级为 notice 不 panic——shadow-tui CLAUDE.md）
### Rule: wrap-parity — 估算与渲染同源

场景: 四族块混合语料奇偶一致 等 2 项见证
  标签: critical
  测试:
    过滤: test_wrapped_height_matches_rendered_rows_all_blocks
    过滤: test_user_multiline_wrapped_height_per_line
    层级: 单元
  假设 四族块混合语料奇偶一致：模型含英文散文/CJK/超长 token 的 Reasoning、多行英文散文的 Assistant markdown、 多行 User 输入与 info/warn Notice；多行用户输入逐行计数：User 块含 100 条短行（每行远窄于窗宽）
  当 四族块混合语料奇偶一致：以 TestBackend 高窗渲染一帧（滚动为 0）；多行用户输入逐行计数：读取 wrapped_height
  那么 以下各条同时成立：
    - 四族块混合语料奇偶一致：内容区最后非空行位置 == header+sep+wrapped_height-1
    - 多行用户输入逐行计数：高度恰为 100（旧行为按字符数 ceil 远小于此）

### Rule: reasoning-cache — 流式增量成本

场景: 多 delta 流式高度与一次性等效 等 2 项见证
  测试:
    过滤: test_reasoning_streaming_height_matches_single_shot
    层级: 单元
  假设 多 delta 流式高度与一次性等效：模型 A 逐条 apply 三段 reasoning delta（行文本缓存随每次追加 take 后由 wrapped_height 与渲染共享重建），模型 B 一次性 apply 等价拼接文本；守卫覆盖 reasoning 变异站点：结构守卫扫描非测试源码的变异站点清单
  当 多 delta 流式高度与一次性等效：比较两者 wrapped_height；守卫覆盖 reasoning 变异站点：清单含 `fn apply_reasoning_delta`
  那么 以下各条同时成立：
    - 多 delta 流式高度与一次性等效：逐字节相等（缓存 take/重建不产生陈旧或重复计数）
    - 守卫覆盖 reasoning 变异站点：该函数体必须调用 invalidate_wrapped_height（既有守卫语义扩展到新站点）

### Rule: at-file-completion — @ 文件补全

场景: 多字节空白后触发不 panic 等 3 项见证
  测试:
    过滤: test_at_query_multibyte_boundary_safe
    过滤: test_non_boundary_caret_never_panics
    过滤: test_at_inside_a_file_name_is_not_a_drill_prefix
    层级: 单元
  假设 非字符边界光标不 panic：缓冲为 "@你好r"
  当 多字节空白后触发不 panic：对含全角空格后接 @token 的输入取触发查询；非字符边界光标不 panic：以落在「你」内部的字节偏移 2 调用 at_mention_at；文件名内的 @ 不当下钻前缀：输入 "@my@n" 与 "@img/@icon@2" 取触发查询
  那么 以下各条同时成立：
    - 多字节空白后触发不 panic：返回 @ 后的查询串且无字符边界 panic
    - 非字符边界光标不 panic：光标向下对齐到字符边界，返回该提及而不 panic；串内任一字节偏移都安全
    - 文件名内的 @ 不当下钻前缀：前者查询为 "my@n"，后者为 "img/icon@2"

### Rule: menu-responsive-width — 菜单宽度响应式

场景: 宽度随帧宽增长且不越界 等 2 项见证
  标签: critical
  测试:
    过滤: test_completion_popup_width_responsive
    过滤: test_completion_overlay_wide_terminal_shows_description
    层级: 单元
  假设 七个帧宽取值（20/40/48/60/100/133/200 列）；120 列终端含长描述的菜单条目
  当 宽度随帧宽增长且不越界：以 20/40/48/60/100/133/200 列帧宽求弹窗宽度；宽终端描述列完整渲染：120 列终端渲染含长描述的菜单条目
  那么 以下各条同时成立：
    - 宽度随帧宽增长且不越界：48 列下限与帧宽 3/5 取大、再以帧宽封顶（60→48、100→60、133→79、 200→120、窄于 48→帧宽全宽）
    - 宽终端描述列完整渲染："aliases /reset /new" 完整可见（旧 48 列硬编码会截断）

### Rule: notice-multiline — 通知面多行硬换行

场景: 多行通知按硬换行分行渲染（2026-09-29 修订新增）
  测试:
    过滤: test_notice_multiline_message_renders_one_row_per_line
    层级: 单元
  假设 一条 notice 携带含换行的多行文本（如 /experimental 的旗标表）
  当 渲染该 notice 块
  那么 每个换行段各占独立行、级别前缀每行同置（2026-09-29c 用户定夺：全有或全无）
  并且 高度测量行数与绘制行数一致（同拆同源，滚动边界不漂）

### Rule: single-timeline — 单时间线交织

场景: 工具卡并入时间线 等 4 项见证
  标签: critical
  测试:
    过滤: test_tool_cards_render_inside_timeline
    过滤: test_timeline_interleaves_reasoning_and_tools
    过滤: test_no_separate_tools_pane_structural
    过滤: test_timeline_scroll_and_follow_preserved
    层级: 单元
  假设 工具卡并入时间线：Model 应用「文本 delta → 工具调用 → 工具结果 → 文本 delta」事件序列；时序交织保序：Model 应用「思考 delta → 工具调用 → 工具结果 → 思考 delta → 文本」；独立工具面板删除结构守卫：render/mod.rs 生产段源码；既有滚动与自动跟随不回归：时间线含超过一屏的混合块（思考/工具/文本）
  当 工具卡并入时间线：渲染全屏；时序交织保序：渲染并按行序提取内容标记；独立工具面板删除结构守卫：扫描 draw() 布局装配；既有滚动与自动跟随不回归：滚动到底部再上滚
  那么 以下各条同时成立：
    - 工具卡并入时间线：四类内容按事件顺序出现在同一 content 流且不存在独立工具面板区
    - 时序交织保序：行序为 思考行 → 工具卡行 → 结果行 → 思考行 → 文本行（与事件序一致）
    - 独立工具面板删除结构守卫：不存在 tools 独立高度预算与 tool_lines 固定条渲染形态且布局为六区 （2026-09-21 修订注：131 活动行入列后为九区，守卫计数 8→9）
    - 既有滚动与自动跟随不回归：包含工具卡行的整条时间线可达（140 换行估算含工具卡行，尾部可达）

### Rule: result-tier — 结果按量分级显示

场景: 短输出全显 等 6 项见证
  测试:
    过滤: test_tool_result_short_shows_all_lines
    过滤: test_tool_result_mid_folds_head_tail
    过滤: test_tool_result_long_and_spilled_summary
    过滤: test_diff_preview_takes_precedence
    过滤: tier_card_rows_marks_only_the_first_row_with_the_gutter
    过滤: tier_card_rows_notice_row_keeps_its_own_marker
    层级: 单元
  假设 短输出全显：工具结果为 3 行文本；中等输出首尾折叠：工具结果为 20 行文本；长输出与 Spilled 摘要：工具结果分别为 100 行文本与 Spilled 引用；diff 优先于文本分级：结果文本含 unified diff；多行结果的槽线只标首行、续行悬挂缩进：结果分级行族含 3 行以上非 diff 正文；结构化通知行保留自己的槽线：结果带 cwd-reset 结构化通知且正文为多行
  当 短输出全显：折叠卡渲染；中等输出首尾折叠：折叠卡渲染；长输出与 Spilled 摘要：折叠卡渲染；diff 优先于文本分级：折叠卡渲染；多行结果的槽线只标首行、续行悬挂缩进：组装结果卡行；结构化通知行保留自己的槽线：组装结果卡行
  那么 以下各条同时成立：
    - 短输出全显：3 行全部呈现且无折叠指示
    - 中等输出首尾折叠：呈现首 4 行与尾 4 行且含 `… (+12 行)` 折叠指示
    - 长输出与 Spilled 摘要：两者均呈现摘要行 + 溢出/spill 标记，不渲染全量
    - diff 优先于文本分级：渲染 diff 预览且不叠加文本分级形态
    - 多行结果的槽线只标首行、续行悬挂缩进：首行带 `⎿ ` 槽线，其余行以同显示宽度的空格悬挂缩进、不再重复槽线， 使结果块可辨且正文不被每行的 `|_` 字形遮蔽
    - 结构化通知行保留自己的槽线：正文走首行槽线 + 续行悬挂缩进，通知行独立带 `⎿ ` 槽线收尾

场景: 空槽线面不产生缩进 等 6 项见证
  测试:
    过滤: tier_card_rows_empty_gutter_indents_nothing
    过滤: test_edit_card_head_and_result_count_row
    过滤: test_styled_card_result_rows_default_foreground
    过滤: test_edit_preview_trims_common_edges
    过滤: test_edit_preview_none_faces
    过滤: test_edit_card_collapsed_rows_count_then_diff
    层级: 单元
  假设 空槽线面不产生缩进：展开 diff 面以空槽线组装；edit 计数行与 Update 头行：edit 工具调用其结果文本含 `(+1 -0)` 行差计数；结果正文默认前景、调用预览保持暗：工具卡含结果行与参数行；edit/write 参数侧 diff 预览去公共前后缀：edit 调用参数 old_string/new_string 共享首尾行（write 为 content 全 +）；无预览回退通用面：edit 的 old_string==new_string（或参数缺失 / 非 edit、write 工具）；折叠卡计数行后随全量 diff：edit 卡有结果与参数侧预览
  当 空槽线面不产生缩进：组装结果卡行；edit 计数行与 Update 头行：折叠卡渲染；结果正文默认前景、调用预览保持暗：styled 渲染；edit/write 参数侧 diff 预览去公共前后缀：合成参数侧预览；无预览回退通用面：合成参数侧预览；折叠卡计数行后随全量 diff：折叠渲染
  那么 以下各条同时成立：
    - 空槽线面不产生缩进：每行原样输出、无任何缩进
    - edit 计数行与 Update 头行：头行为 `✓ Update(<path>)` 且结果行为 `Added 1 line`， 原始 `edited ...` 模型文本不出现在操作者面
    - 结果正文默认前景、调用预览保持暗：结果行内容为终端默认前景（⎿ 槽线保持暗），参数行保持暗色
    - edit/write 参数侧 diff 预览去公共前后缀：仅变更块渲染为 -旧 +新，共享行不出现在 +/- 中
    - 无预览回退通用面：返回 None，卡片回落通用面
    - 折叠卡计数行后随全量 diff：计数行后按序渲染全部 +/- 行（无截断帽），且无 JSON 参数墙

场景: 调用即显 等 6 项见证
  测试:
    过滤: test_edit_card_pending_shows_diff_immediately
    过滤: test_edit_card_expanded_replaces_argument_wall
    过滤: test_running_card_marker_blinks_with_activity_clock
    过滤: test_running_card_head_substitutes_blink_glyph_at_draw_time
    过滤: test_running_card_marker_matches_activity_row_warn_override
    过滤: test_stale_pending_card_stays_static_after_turn_end
    层级: 单元
  假设 调用即显：edit 卡处于 pending（ToolResult 未到）；展开态 diff 替换参数墙：edit 卡展开且含参数侧预览；运行中卡头随活动时钟闪烁：回合进行中且时间线含回合活跃 pending 卡（live 标记为真、result 尚 为 None）；运行中卡头绘制期替换与 wrap 单源不破：回合活跃 pending 卡 head 行纯文本恒以宽度 1 的 `●` 开头；运行 marker 随活动行 30s 超限升级同色：回合进行中且活动时钟越过 ACTIVITY_WARN_SECS（30s）；中断遗留 pending 卡不随新回合闪烁：回合被中断（tool_call 永无 ToolResult）后发起新回合
  当 调用即显：折叠渲染；展开态 diff 替换参数墙：渲染展开卡；运行中卡头随活动时钟闪烁：活动时钟跨过 blink 相位边界（tick 0 → ACTIVITY_BLINK_TICKS）；运行中卡头绘制期替换与 wrap 单源不破：styled 绘制期以运行中 marker 渲染两个相位、随后完成该卡；运行 marker 随活动行 30s 超限升级同色：活动行与卡头各自取色；中断遗留 pending 卡不随新回合闪烁：回合结束清扫 live 标记后以运行中 marker 渲染该卡
  那么 以下各条同时成立：
    - 调用即显：头行后即为参数侧 diff 行
    - 展开态 diff 替换参数墙：diff 行替换 JSON 参数墙，计数行作为结果面
    - 运行中卡头随活动时钟闪烁：`running_card_marker` 返回的字形在 `●`/`◌` 间翻转且与 `activity_glyph` 单源同值；无回合在跑时返回 `None`（卡片保持静态状态符）
    - 运行中卡头绘制期替换与 wrap 单源不破：head marker 分别呈现 `●`(Cyan)/`◌`(DarkGray) 且与纯文本宽度一致 （140/177 wrap 单源不破）；完成卡恒显 `✓` 静态状态符
    - 运行 marker 随活动行 30s 超限升级同色：两者同取告警色（wedged turn 信号显在注视点）；阈值内两者同取 blink 色——单源同相位含升级臂
    - 中断遗留 pending 卡不随新回合闪烁：卡头保持静态 dim `●` 不参与闪烁；在飞期间该卡头随 blink 时钟取色

场景: 模块指令加载挂 read 卡（2026-09-01 修订）
  测试:
    过滤: test_lazy_load_attaches_to_read_card
    层级: 单元
  假设 时间线含 read 卡随后到达 LazyInstructionInjected 事件
  当 事件折入
  那么 read 卡追加 `⎿ Loaded <path>` 行且无独立 notice；无 read 卡时 降级为独立 `Loaded module instructions:` notice（事实不丢）

### Rule: running-card-legible — 运行中工具卡可读且实时计时

场景: 运行中头行渲染实时已耗时 等 8 项见证
  标签: critical
  测试:
    过滤: test_running_card_renders_a_live_elapsed_in_the_finished_duration_slot
    过滤: test_queued_and_finished_cards_carry_no_live_elapsed
    过滤: test_archived_running_card_renders_no_frozen_tail
    过滤: test_live_clock_refresh_only_invalidates_on_a_changed_tail
    过滤: test_started_fold_regrows_the_bound_for_a_long_head
    过滤: test_archive_fold_shrinks_the_bound_back_to_the_queued_row_count
    过滤: test_running_card_target_tail_reads_default_foreground
    过滤: test_activity_truecolor_breathing_floor_stays_legible
    层级: 单元
  假设 运行中头行渲染实时已耗时：回合在飞，工具卡已收到 `tool_call_started` 且 `ToolResult` 未到；仅运行态持有实时时钟：卡分别处于 queued（无起跑记录）与 finished（有结果）两态；归档卡不渲染冻结耗时段：已起跑卡在回合结束/重放归档时仍无结果（中断或崩溃重放）；tick 刷新仅在格式化结果变化时失效高度缓存：运行中卡的实时耗时跨过同一格式化桶（1500ms → 1540ms 同为 `1.5s`）；起跑折叠使超长命令头多占一行：一条命令的头在 queued 态（无耗时段）刚好占一行、加上实时耗时段后换行进第二行；归档折叠把界收回到 queued 的行数：同上那条命令的卡已起跑后被归档；运行中摘要与时长取终端默认前景：卡分别处于 running / finished / queued 三态；活动行 TrueColor 呼吸亮度下限可读：TrueColor 模式下取活动字形 8 个相位的颜色
  当 运行中头行渲染实时已耗时：循环 tick 以起跑 `ts` 为锚推进实时时钟；仅运行态持有实时时钟：tick 推进实时时钟并渲染；归档卡不渲染冻结耗时段：归档后渲染并再次推进时钟；tick 刷新仅在格式化结果变化时失效高度缓存：tick 刷新；起跑折叠使超长命令头多占一行：先按 queued 态在该宽度量一次高度，再折叠 `tool_call_started` 并绘制整帧；归档折叠把界收回到 queued 的行数：量 queued 与 running 两态后归档再量；运行中摘要与时长取终端默认前景：styled 绘制头行；活动行 TrueColor 呼吸亮度下限可读：逐相位取亮度
  那么 以下各条同时成立：
    - 运行中头行渲染实时已耗时：头行尾以完成态同一格式化口径渲染已耗时（`· 0ms` / `· 1.5s`）， 结果到达后由权威 `duration_ms` 在同一槽位原地接续、格式不跳变
    - 仅运行态持有实时时钟：两态均无实时耗时段、且不被 tick 推进；finished 保持权威 `duration_ms`
    - 归档卡不渲染冻结耗时段：头行无耗时段（不渲冻结数字、不再被推进）；已出结果卡保留自己的时长
    - tick 刷新仅在格式化结果变化时失效高度缓存：同桶刷新不失效块高度缓存且不请求重绘，跨桶刷新才失效 （契约 185 缓存纪律 + 契约 176 的 2fps 预算）
    - 起跑折叠使超长命令头多占一行：`apply_tool_call_started` 同时失效该块的块高度缓存与全局高度备忘， 量出的界恰为 queued 界 +1，且整帧绘出换行后的第二行（带 `· 0ms` 的那行）—— 修复前界停在 queued 值， Paragraph 把这一行裁掉，运行期间既看不到换行也看不到实时耗时，只有结果落地（走 result 折叠的失效）才一次冒出来
    - 归档折叠把界收回到 queued 的行数：`clear_live_tool_cards` 同样失效两级缓存，头行不再有耗时段， 界回到 queued 值而不是留下多算的一行（否则时间线末尾留一行空白）
    - 运行中摘要与时长取终端默认前景：running 的目标摘要与实时时长取终端默认前景（不再是 dim）， finished 保持绿/红状态色，queued 保持 dim
    - 活动行 TrueColor 呼吸亮度下限可读：最低相位为 180（旧值 110 在半个周期内偏暗），最高相位仍为 236， 8 相位仍单调推进（呼吸感保留）

场景: 串行批量中先结束的调用时钟立即停住 等 2 项见证
  标签: critical
  测试:
    过滤: test_serial_batch_stops_the_finished_calls_clock
    过滤: test_finished_but_unresolved_card_draws_static_and_readable
    层级: 单元
  假设 串行批量中先结束的调用时钟立即停住：同一批量两个串行 bash 调用，第一个 8s 结束并已收到 `tool_call_finished`， 第二个在其后起跑；整批 `ToolResult` 尚未发出；已结束未出结果的卡绘制为静态且可读：卡已收到 `tool_call_finished` 但其 `ToolResult` 未到，帧处于 blink 空心相位
  当 串行批量中先结束的调用时钟立即停住：时钟推进到第二个调用已跑 4s（即第一个若仍在计时会显示 12s）；已结束未出结果的卡绘制为静态且可读：styled 绘制卡头
  那么 以下各条同时成立：
    - 串行批量中先结束的调用时钟立即停住：第一个卡头显示 `· 8.0s`（其权威时长）且不再增长， 第二个显示 `· 4.0s`（从自己的起跑锚点算）；第一个已退出运行态
    - 已结束未出结果的卡绘制为静态且可读：标记为静态 `●`（不再随帧闪烁），目标摘要与时长保持终端默认前景（不回落 dim）

### Rule: expand-keybinding — Ctrl-O 展开

场景: Ctrl-O 展开最近卡全量 等 3 项见证
  测试:
    过滤: test_ctrl_o_expands_latest_card
    过滤: test_ctrl_o_toggles_back
    过滤: test_ctrl_o_available_during_turn
    层级: 集成
  假设 Ctrl-O 展开最近卡全量：时间线含三张折叠卡；运行中键位可用：回合进行中（149 实时流已接入）
  当 Ctrl-O 展开最近卡全量：用户以 Ctrl-O 请求展开；Ctrl-O 再按折叠：已展开状态下用户再次以 Ctrl-O 请求；运行中键位可用：用户以 Ctrl-O 请求展开
  那么 以下各条同时成立：
    - Ctrl-O 展开最近卡全量：最近一张卡展开为完整参数与完整结果文本
    - Ctrl-O 再按折叠：该卡折叠回复分级形态
    - 运行中键位可用：键位生效（中断/退出语义不被抢占，135 键位事件形态）

### Rule: header-dedup — 模型名单点呈现

场景: header 不再显示模型名 等 2 项见证
  标签: critical
  测试:
    过滤: test_narrow_footer_model_floor_preserved
    层级: 单元
  假设 header 不再显示模型名：Model 处于一回合后状态（turn 含 deepseek/deepseek-chat）
  当 header 不再显示模型名：渲染 header 行与 footer 行；窄宽降级不回归：以 30 列宽渲染 footer
  那么 以下各条同时成立：
    - header 不再显示模型名：header 不含模型名与 provider 名且 footer 含 deepseek 模型段
    - 窄宽降级不回归：模型裸名与 ctx% 仍呈现（131 硬底保持）

### Rule: percent-precision — 亚 1% 可见与舍入显示

场景: 真实形状亚 1% 使用率不再为零 等 6 项见证
  标签: critical
  测试:
    过滤: test_ctx_percent_sub_one_percent_visible
    过滤: test_ctx_percent_decimal_band
    过滤: test_ctx_percent_integer_band
    过滤: test_ctx_percent_exact_one_percent_boundary
    过滤: test_ctx_percent_zero_usage_is_zero
    过滤: test_ctx_percent_tiny_usage_floor
    层级: 单元
  假设 六组 usage / window 取值：9536/967000、50000/967000、500000/967000、9670/967000、0/967000、500/967000
  当 真实形状亚 1% 使用率不再为零：format_ctx_percent(9_536, 967_000) 计算（用户实测会话形状）；一位小数区中值：format_ctx_percent(50_000, 967_000) 计算；整数区一位小数：format_ctx_percent(500_000, 967_000) 计算；精确百分之一边界：format_ctx_percent(9_670, 967_000) 计算；零使用率为真零：format_ctx_percent(0, 967_000) 计算；正使用率下限保护：format_ctx_percent(500, 967_000) 计算（0.05%，不足一个千分之一档）
  那么 以下各条同时成立：
    - 真实形状亚 1% 使用率不再为零：返回 1.0% 而非显示为零
    - 一位小数区中值：返回 5.2%（5.17% 四舍五入一位小数）
    - 整数区一位小数：返回 51.7%（51.708% 四舍五入一位小数）
    - 精确百分之一边界：返回 1.0%（恰在一位小数带的上边界仍稳定显示）
    - 零使用率为真零：返回 0%
    - 正使用率下限保护：返回 0.1%（下限封底，正使用率绝不显示为零）

场景: 带边 10.0% 钉死
  测试:
    过滤: test_ctx_percent_band_edge_ten_point_zero
    层级: 单元
  当 format_ctx_percent(9_999, 100_000) 计算（9.999%）
  那么 返回 10.0%（连续 tenths 公式的舍入正确性在原分段带边处钉死）

### Rule: percent-edge — 除零/越界与守卫

场景: 零窗口无 panic 且段落不渲染 等 6 项见证
  标签: critical
  测试:
    过滤: test_ctx_percent_zero_window_no_panic
    过滤: test_ctx_percent_over_window_caps_at_100
    过滤: test_footer_renders_decimal_ctx_real_shape
    过滤: test_no_second_ctx_division_structural
    过滤: test_ctx_color_thresholds_permille
    层级: 单元
  假设 footer 渲染集成真实形状：UiStats { ctx_used: 9_536, ctx_window: 967_000 } 注入 Model；百分比单源结构守卫：crates/shadow-tui/src/render/mod.rs 生产段源码
  当 零窗口无 panic 且段落不渲染：以 window=0 构造 UiStats 并在 120/60/30 列三宽度渲染；超窗口封顶百分之百：format_ctx_percent(1_100_000, 967_000) 计算（压缩前瞬态越窗）；footer 渲染集成真实形状：render_lines 渲染 footer；极窄终端标签降级不裁百分号：以宽 20 列与 30 列分别渲染 sub-1%、sub-10% 与越窗三档 usage；百分比单源结构守卫：扫描百分比计算形态；色阶千分比阈值边界：分别以 usage 69_900/70_000/70_100/89_900/90_000/90_100 六档构造 stats 于 window=100_000 下渲染
  那么 以下各条同时成立：
    - 零窗口无 panic 且段落不渲染：ctx 段落缺席、返回 None、全程无 panic
    - 超窗口封顶百分之百：返回 100.0%（全带 tenths 制式下的封顶形态）
    - footer 渲染集成真实形状：footer 含 ctx 1.0% 读数（防公式回归的渲染面断言）
    - 极窄终端标签降级不裁百分号：窄带标签退化为整数百分比或小于 1% 的下限标记、行尾百分号完整可见 且无裁剪，亚 1% 正使用率不显示为 0%
    - 百分比单源结构守卫：不存在对 ctx_window 的第二处除法形态——checked_div 字面量、裸除法 `/ model.stats.ctx_window`、乘百截断 `* 100` 组合均在禁用清单内 （stats_spans 经 format_ctx_percent 取值，色阶经 ceil 千分比比较）
    - 色阶千分比阈值边界：无色/无色/warn/warn/warn/error——恰 70.0% 无色、恰 90.0% 落 warn、 (90.0%,90.1%) 区间即 error 且不受显示舍入影响

### Rule: compaction-due-marker — 触发点可见

场景: 到达触发点后 ctx 段带 due 标记
  标签: critical
  测试:
    过滤: test_footer_marks_compaction_due_at_the_trigger
    层级: 单元
  假设 会话窗口 983_616（effective）、压缩门槛 970_616，usage 分别取 960_000（门槛下）、970_616（恰达门槛）、
    983_616（显示 100.0%，实为已越门槛 13_000）以及未知门槛（阈值 0）
  当 渲染 footer 状态栏
  那么 以下各条同时成立：
    - 门槛之下只显示百分比，不出现任何压缩字样
    - 恰达门槛起显示 `ctx 98.7% · compaction due`，因为压缩在下一个 provider 请求之前就会执行
    - 显示 100.0% 时同样带 due 标记——百分比分母是 effective window，看不到触发点，
      因此 100.0% 绝不能被读成「已到窗口却无事发生」（裸 100.0% 正是这次事故的误导来源）
    - 阈值为 0（未知：夹具或未携带门槛的会话）时不显示标记，保持既有帧逐字节不变

### Rule: table-rows — 表格行渲染

场景: 单元格同行渲染 等 3 项见证
  标签: critical
  测试:
    过滤: test_markdown_table_cells_share_a_row
    层级: 单元
  假设 单元格同行渲染：一个两列两数据行的 markdown 表格源；表头行经 End(TableHead) 渲染：一个完整表格源；部分表格源不 panic：表格源在任意字节位置被截断（流式中途形态，含多字节字符截断点）
  当 单元格同行渲染：render_markdown 渲染；表头行经 End(TableHead) 渲染：render_markdown 渲染；部分表格源不 panic：render_markdown 渲染每个前缀
  那么 以下各条同时成立：
    - 单元格同行渲染：表头行呈现为 `| 名称 | 值 |` 形态（单元格由 ` | ` 连接、整行以 `|` 包 边）、表头后紧跟 `| --- | --- |` 分隔行、每个数据行整行渲染，且单元格内的 code/加粗折叠进单元格纯文本
    - 表头行经 End(TableHead) 渲染：首行为管道行 `| a | b |`（表头不包 TableRow 也不丢失）、分隔行存在、 完整表格 `table_open` 为假；截断源（行尾无闭合 `|`）holdback 为真
    - 部分表格源不 panic：渲染不 panic 且已完成的行保持管道行形态（未完成行不产生输出）

### Rule: hit-rate-label — 命中率标签可读

场景: 宽带呈现命中率 等 2 项见证
  标签: critical
  测试:
    过滤: test_status_pane_shows_hit_rate
    层级: 单元
  假设 宽带呈现命中率：稳态命中率 99%；无命中率数据时不呈现段：稳态窗口尚未形成（cache_hit 为 None）
  当 宽带呈现命中率：宽带 footer 渲染；无命中率数据时不呈现段：footer 渲染
  那么 以下各条同时成立：
    - 宽带呈现命中率：呈现 `hit 99%` 且 60 列窄带随统计档一起丢弃
    - 无命中率数据时不呈现段：无 `hit` 段输出（不呈现误导性 0%）且 model+ctx 硬底不受影响

### Rule: command-digest — 命令摘要单行化

场景: 多行命令卡头摘要首行加省略 等 5 项见证
  测试:
    过滤: test_tool_card_head_multiline_command_first_line_with_elision
    过滤: test_denied_notice_first_line_digest
    过滤: test_tool_card_head_single_line_command_untouched
    过滤: test_command_digest_trailing_newline_no_phantom_elision
    过滤: test_command_digest_empty_command
    层级: 单元
  假设 多行命令卡头摘要首行加省略：bash 工具卡携带含 10 个源行的 command；裁决留痕摘要化：审批对话框 text 含 3 个源行；单行命令原样保留：bash 工具卡 command 仅一行；尾随换行不产生幻影省略：command 为「ls\n」（尾随换行）；空命令不 panic：command 为空串
  当 多行命令卡头摘要首行加省略：渲染折叠卡头行；裁决留痕摘要化：n 拒绝后落裁决 notice；单行命令原样保留：渲染卡头；尾随换行不产生幻影省略：生成摘要；空命令不 panic：生成摘要并渲染卡头
  那么 以下各条同时成立：
    - 多行命令卡头摘要首行加省略：卡头含命令首行与「… (+9 行)」且不含第二行内容
    - 裁决留痕摘要化：notice 含「✘ denied: bash」与首行及「… (+2 行)」
    - 单行命令原样保留：摘要为完整命令且无省略标记
    - 尾随换行不产生幻影省略：摘要为「ls」且无省略标记
    - 空命令不 panic：摘要为空串且渲染不 panic

### Rule: expanded-cap — 展开卡行数帽

场景: 展开卡命令行帽头尾保留 等 4 项见证
  测试:
    过滤: test_tool_card_expanded_command_rows_cap_head_tail
    过滤: test_tool_card_expanded_result_rows_cap_200
    过滤: test_tool_card_expanded_short_result_whole
    过滤: test_tool_card_expanded_diff_rows_not_capped
    层级: 单元
  假设 展开卡命令行帽头尾保留：bash 工具卡展开且 command 含 60 个源行；展开卡结果行帽 200：工具卡展开且结果 full_text 含 500 行；展开卡短结果全文渲染：工具卡展开且结果 full_text 含 30 行；diff 结果不受文本帽约束：工具卡展开且结果含 250 行 unified diff
  当 展开卡命令行帽头尾保留：渲染展开卡；展开卡结果行帽 200：渲染展开卡；展开卡短结果全文渲染：渲染展开卡；diff 结果不受文本帽约束：渲染展开卡
  那么 以下各条同时成立：
    - 展开卡命令行帽头尾保留：命令行族为头 10 行 + 省略行「… (+40 行)」+ 尾 10 行且逐行独立（无单行拼接）
    - 展开卡结果行帽 200：结果行族为头 100 行 + 省略行 + 尾 100 行
    - 展开卡短结果全文渲染：30 行全部逐行渲染且无省略行
    - diff 结果不受文本帽约束：diff 行族全部渲染且无「… (+」省略行

### Rule: bash-exec-cap — 直跑块命令行族

场景: 直跑块多行命令逐行加帽 等 2 项见证
  测试:
    过滤: test_bash_exec_multiline_command_rows_capped
    过滤: test_bash_exec_single_line_command_unchanged
    层级: 单元
  假设 直跑块多行命令逐行加帽：`!` 直跑块 command 含 40 个源行；直跑块单行命令形态不变：`!` 直跑块 command 仅一行
  当 直跑块多行命令逐行加帽：渲染该块；直跑块单行命令形态不变：渲染该块
  那么 以下各条同时成立：
    - 直跑块多行命令逐行加帽：命令行族为「$ 首行」+ 续行头尾保留（帽 20）且逐行独立
    - 直跑块单行命令形态不变：首行为「$ command」且无续行与省略

### Rule: estimator-parity — 估算与渲染同源

场景: 卡片行估算与渲染行数一致 等 2 项见证
  标签: critical
  测试:
    过滤: test_estimator_matches_rendered_card_rows
    过滤: test_expanded_command_rows_rendered_line_per_source_line
    层级: 单元
  假设 卡片行估算与渲染行数一致：时间线含折叠与展开的多行命令 bash 卡（含 CJK 宽字符行）；展开卡命令行无粘行：bash 工具卡展开且 command 含 3 个源行
  当 卡片行估算与渲染行数一致：wrapped_height 估算与 TestBackend 实际渲染逐块对比；展开卡命令行无粘行：TestBackend 渲染
  那么 以下各条同时成立：
    - 卡片行估算与渲染行数一致：估算行数与渲染行数一致（无平行实现分歧）
    - 展开卡命令行无粘行：每个源行占独立渲染行（heredoc 行结构可见，非通栏文本墙）

### Rule: block-height-cache — 逐块行数缓存与失效

场景: 缓存命中时求和零重算 等 4 项见证
  测试:
    过滤: test_block_height_cache_hit_no_rewrap
    过滤: test_streaming_growth_invalidates_tail_block_only
    过滤: test_block_cache_invalidated_on_all_mutation_sites
    过滤: test_resize_invalidates_block_cache
    层级: 单元
  假设 缓存命中时求和零重算：一个含 user/assistant/reasoning/tool/notice/bash_exec 各至少一块的 Model 已在某宽度下完成一次高度求值；流式尾块增长只失效尾块：200 块历史 + 尾部 assistant 块流式中（多次 text_delta flush）；mutation 站点清单完备：渲染层存在既有的 mutation 失效站点清单（071 全局失效的同源清单）；宽度变化使全部块缓存失效：某 Model 的全部块在宽度 100 下缓存了行数
  当 缓存命中时求和零重算：再次以同宽度求 `wrapped_height` 且无任何块 mutation；流式尾块增长只失效尾块：新增 delta 触发 flush_text；mutation 站点清单完备：任何改变块内容的路径执行；宽度变化使全部块缓存失效：宽度变为 80（resize）
  那么 以下各条同时成立：
    - 缓存命中时求和零重算：两次求值之间零次 wrap 计算（用与 071 同型的探针：`TimelineBlock` 行数缓存的 debug 句柄断言命中）
    - 流式尾块增长只失效尾块：历史块（非尾部）的行数缓存全部保持命中；全局 wrapped_height 仅因尾块行数变化而变化
    - mutation 站点清单完备：对应块的行数缓存被失效（表驱动：tool result 落地/卡片展开/通知附加/ bash exec 追加/reasoning 追加/assistant 流式追加，逐站点断言）
    - 宽度变化使全部块缓存失效：每个块的行数缓存失效并按新宽度重算；重算后的高度与一个全新的、从未缓存过的 Model 在宽度 80 下 全量求值的结果相等（逐块行数逐一相等，非仅总和不小于）

### Rule: viewport-slice — 视口切片构建

场景: 视口切片只构建相交块 等 3 项见证
  测试:
    过滤: test_viewport_slice_builds_only_visible_blocks
    过滤: test_viewport_slice_matches_full_build_bytes
    过滤: test_measure_uses_block_cache_not_full_build
    层级: 单元
  假设 视口切片只构建相交块：200 块历史、视口高度 40 行、follow 钉底；渲染输出与全量构建逐字节一致：同一 Model（多块、多类型、含展开卡片与 CJK wrap）在同宽度下；measure 与 render 单帧单次构建：任意 Model
  当 视口切片只构建相交块：渲染一帧；渲染输出与全量构建逐字节一致：分别用视口切片路径与旧式全量构建 + scroll 路径渲染；measure 与 render 单帧单次构建：一帧渲染完成
  那么 以下各条同时成立：
    - 视口切片只构建相交块：构建的行总数不超过视口行数与一个跨界块的行数之和；视口上方块零行构建（探针计数断言）
    - 渲染输出与全量构建逐字节一致：两者视口内输出行逐字节相同（golden 对照）
    - measure 与 render 单帧单次构建：measured_content_height 的求值只读块级缓存求和；全帧行构建调用次数为 1（结构守卫：measured_content_height 不再调用 content_lines）

### Rule: footer-narrow-multiline — 窄终端 footer 多行（contract 212 收编）

场景: 宽屏单行逐字节不变 等 6 项见证
  测试:
    过滤: test_footer_wide_single_line_unchanged
    过滤: test_footer_wrap_keeps_segments_atomic
    过滤: test_footer_wrap_no_dangling_separator
    过滤: test_footer_lines_never_exceed_width
    过滤: test_footer_wrap_preserves_segment_order
    层级: 单元
  假设 宽屏单行逐字节不变：120 列终端与满配状态（mode/effort/hint/model/ctx/turn/hit/tokens/branch 全有）；窄屏折行后全分段可见：30 列终端与满配状态；折行不切碎分段：30 列终端与满配状态；行首行尾无分隔符：15 列与 30 列终端；折行行宽不超终端宽：15/30/45/80/120 列采样终端；折行保持分段顺序：30 列终端与满配状态
  当 宽屏单行逐字节不变：footer 渲染完成；窄屏折行后全分段可见：footer 渲染完成；折行不切碎分段：footer 折行完成；行首行尾无分隔符：footer 折行完成；折行行宽不超终端宽：footer 折行完成；折行保持分段顺序：对比 120 列单行的分段顺序
  那么 以下各条同时成立：
    - 宽屏单行逐字节不变：footer 恰 1 行且内容与现单行格式逐字节一致（含 3 空格 face gap 与 · 分隔）
    - 窄屏折行后全分段可见：mode、effort、hint、model·provider、ctx、turn、hit、tokens、branch 每段都出现在 footer 区域拼接文本中且 footer 多于 1 行
    - 折行不切碎分段：每个分段完整出现在恰好一行内（无分段跨行断裂）
    - 行首行尾无分隔符：每行 trim 后不以 "·" 开头也不以 "·" 结尾
    - 折行行宽不超终端宽：每行显示宽度不大于终端宽
    - 折行保持分段顺序：各分段首次出现顺序与单行序一致

场景: 25 列以下 mode 不再消失 等 6 项见证
  测试:
    过滤: test_footer_mode_visible_below_old_floor
    过滤: test_footer_full_format_below_narrow_breakpoint
    过滤: test_footer_stats_visible_below_standard_breakpoint
    过滤: test_footer_hint_full_text_at_narrow
    过滤: test_footer_minimal_marker_always_visible
    过滤: test_footer_extra_rows_shrink_content_pane
    层级: 单元
  假设 25 列以下 mode 不再消失：20 列终端与 ask 模式；40 列以下全格式不再降档：30 列终端且有 turn 事件；80 列以下统计段不再消失：60 列终端与满配状态；hint 全文不再降级：30 列终端且回合运行中；minimal 标记常驻不再让位：20 列终端与 Minimal 剖面；footer 增行时 content 面相应收缩：同一满配模型分别在 120 列与 30 列渲染
  当 25 列以下 mode 不再消失：footer 渲染完成；40 列以下全格式不再降档：footer 渲染完成；80 列以下统计段不再消失：footer 渲染完成；hint 全文不再降级：footer 渲染完成；minimal 标记常驻不再让位：footer 渲染完成；footer 增行时 content 面相应收缩：draw 完成
  那么 以下各条同时成立：
    - 25 列以下 mode 不再消失：mode 段可见（旧 MODE_FLOOR_WIDTH 25 之下仍显示）
    - 40 列以下全格式不再降档：provider 后缀在 model 段内且 ctx 为一位小数形态（旧 NARROW_BREAKPOINT 40 之下不降档）
    - 80 列以下统计段不再消失：turn、hit、tokens 三段可见（旧 STANDARD_BREAKPOINT 80 之下仍显示）
    - hint 全文不再降级："esc to interrupt" 全文可见且无 "!" 单字降级形态
    - minimal 标记常驻不再让位：minimal 标记可见（旧定价让位语义废除）
    - footer 增行时 content 面相应收缩：两帧 content 面高度差等于两帧 footer 行数差

场景: 极矮终端低位行裁剪不 panic 等 4 项见证
  测试:
    过滤: test_footer_extreme_short_frame_no_panic
    过滤: test_footer_no_empty_rows_when_segments_absent
    过滤: test_footer_never_mode_color_preserved
    过滤: test_footer_dreaming_segment_wraps
    层级: 单元
  假设 极矮终端低位行裁剪不 panic：20 列 × 5 行终端（退化面）；空分段不产生空行：idle 默认状态（无 hint、无 dreaming、无 branch）；never 模式警示色跨折行保持：30 列终端与 never 模式；dreaming 段参与折行：30 列终端且 dreaming 活跃与满配状态
  当 极矮终端低位行裁剪不 panic：draw 完成；空分段不产生空行：30 列 footer 折行完成；never 模式警示色跨折行保持：footer 折行完成；dreaming 段参与折行：footer 折行完成
  那么 以下各条同时成立：
    - 极矮终端低位行裁剪不 panic：渲染不 panic 且无残留警告
    - 空分段不产生空行：footer 行数等于实际折行数且无空白行
    - never 模式警示色跨折行保持：mode 段 span 保持警示红色且其他段颜色映射不变
    - dreaming 段参与折行："dreaming..." 段完整可见且颜色为黄色 <!-- lint-ack: error-path — 折行正确性场景（原子性/无悬挂分隔/行宽上限/空分段/退化面）即本合约的异常路径主体，2 个 happy path 对 14 个边界场景已失衡于异常侧 --> <!-- lint-ack: decision-coverage — 贪心折行/降档废除/布局动态高度/退化面/禁字符级折行五条决策的可观测场景实际存在（原子=test_footer_wrap_keeps_segments_atomic、降档=mode/full_format/stats/hint/minimal 五条 below-floor 场景、布局=test_footer_extra_rows_shrink_content_pane、退化=test_footer_extreme_short_frame_no_panic、单源=折行正确性硬规则场景组），匹配器只扫决策首行 backtick 与场景步骤文本，这五条决策头为中文陈述句无反引号锚词故未命中 -->

### Rule: subagent-live-view — 子代理实时视图（contract 213 收编）

场景: Ctrl-R 打开视图显示缓冲全量 等 6 项见证
  标签: critical
  测试:
    过滤: test_subagent_view_opens_with_buffered_events
    过滤: test_subagent_view_live_arrival_follows_bottom
    过滤: test_subagent_view_no_task_card_inert
    过滤: test_subagent_view_card_without_rows_inert
    过滤: test_subagent_view_esc_closes_and_restores_editor
    过滤: test_subagent_view_modal_focus_exclusive
    层级: 单元
  假设 Ctrl-R 打开视图显示缓冲全量：最新 task 卡的子代理已缓冲文本、tool_call、tool_result 三类事件；视图打开时新事件实时到达并自动跟随：视图已打开且滚动位置在底部；无 task 卡时 Ctrl-R 为无操作：时间线无任何 task 卡；task 卡无子代理行时 Ctrl-R 为无操作：最新 task 卡存在但其 subagent_rows 为空；Esc 关闭视图并恢复编辑器：视图已打开且提示词含文本；视图打开时字符键不落入提示词缓冲：视图已打开且提示词缓冲为空
  当 Ctrl-R 打开视图显示缓冲全量：按下 Ctrl-R；视图打开时新事件实时到达并自动跟随：该子代理新事件到达；无 task 卡时 Ctrl-R 为无操作：按下 Ctrl-R；task 卡无子代理行时 Ctrl-R 为无操作：按下 Ctrl-R；Esc 关闭视图并恢复编辑器：按下 Esc；视图打开时字符键不落入提示词缓冲：视图打开期间到达一个可打印字符键
  那么 以下各条同时成立：
    - Ctrl-R 打开视图显示缓冲全量：视图打开且三类事件行全部可见、视图标题含 agent 名
    - 视图打开时新事件实时到达并自动跟随：视图行数增长且自动滚动至最新行
    - 无 task 卡时 Ctrl-R 为无操作：视图不打开且时间线与提示词区渲染逐字节不变、不 panic
    - task 卡无子代理行时 Ctrl-R 为无操作：视图不打开且不 panic
    - Esc 关闭视图并恢复编辑器：视图关闭、编辑器恢复绘制且提示词文本逐字节不变
    - 视图打开时字符键不落入提示词缓冲：提示词缓冲保持为空且视图状态不变

场景: Tab 在多子代理行间切换 等 6 项见证
  测试:
    过滤: test_subagent_view_tab_switches_rows
    过滤: test_subagent_view_hydrates_from_run_log
    过滤: test_subagent_view_flattens_all_task_cards
    过滤: test_subagent_view_close_key_never_reaches_router_interrupt
    过滤: test_subagent_view_scroll_up_pauses_follow
    过滤: test_subagent_view_bottom_resumes_follow
    层级: 单元
  假设 Tab 在多子代理行间切换：最新 task 卡有 2 个子代理行且各自缓冲非空；日志源装载补全 lag 丢失的工作内容：进程内缓冲因消费端 lag 仅剩 1 条；并行扇出多卡子代理全部可达：两张 task 卡各有 1 个子代理行；运行中关闭键绝不漏到中断分支：回合运行中且视图已打开；手动上滚暂停自动跟随：视图已打开且用户向上滚动离开底部；回到底部恢复自动跟随：跟随已因上滚暂停
  当 Tab 在多子代理行间切换：在视图中按下 Tab；日志源装载补全 lag 丢失的工作内容：打开视图并从 211 运行日志装载；并行扇出多卡子代理全部可达：Ctrl-R 打开视图；运行中关闭键绝不漏到中断分支：按下 Esc；手动上滚暂停自动跟随：该子代理新事件到达；回到底部恢复自动跟随：滚动回到底部后新事件到达
  那么 以下各条同时成立：
    - Tab 在多子代理行间切换：视图切换为另一子代理的事件流且标题随之变化
    - 日志源装载补全 lag 丢失的工作内容：事件流完整重建且空日志不清空既有缓冲
    - 并行扇出多卡子代理全部可达：行数为 2 且选中最新行、Tab 可达另一卡的行
    - 运行中关闭键绝不漏到中断分支：键分类为关闭视图而非中断（运行中中断会取消全部子代理）
    - 手动上滚暂停自动跟随：滚动位置保持不变（不强制拉底）
    - 回到底部恢复自动跟随：自动滚动至最新行恢复

场景: 只列最新一批派发
  测试:
    过滤: test_subagent_view_lists_only_the_newest_batch
    层级: 单元
  假设 时间线先有一批已结束的 task 卡（行均已结束），随后出现一次父级 TurnUsage 开启新的模型轮次，该轮次再派发一批新的 task 卡
  当 按下 Ctrl-R
  那么 视图行恰为新一批的全部子代理（同批多卡逐张可达），旧批的已结束行一行都不出现

场景: 旧批仍在运行的子代理不得被批次过滤隐藏
  测试:
    过滤: test_subagent_view_keeps_running_rows_from_earlier_round
    层级: 单元
  假设 一个 `background: true` 的派发在较早轮次发起（其卡永远停留在那一轮），其子代理仍在运行；随后父级 TurnUsage 开启新的模型轮次并派发一批前台 task
  当 按下 Ctrl-R
  那么 视图同时包含新一批的全部行与旧批那条仍在运行的行（`x` 是操作者停止该委派的唯一入口，隐藏它等于让失控委托失去操作面）；旧批**已结束**的行仍一行都不出现

场景: 最新一批尚无子代理行时不回退旧批
  测试:
    过滤: test_subagent_view_newest_batch_without_rows_inert
    层级: 单元
  假设 旧批已有子代理行，父级 TurnUsage 开启新的模型轮次后该轮次派发的 task 卡尚未收到任何 start 记录
  当 按下 Ctrl-R
  那么 视图不打开且不 panic，绝不拿旧批的行冒充当前派发

场景: 缓冲超限丢弃最旧 等 6 项见证
  测试:
    过滤: test_subagent_view_buffer_bounded
    过滤: test_subagent_view_error_event_rendered_red
    过滤: test_subagent_view_tool_result_error_visible
    过滤: test_subagent_view_reopen_keeps_buffer
    过滤: test_subagent_view_empty_buffer_degraded_face
    过滤: test_subagent_view_timeline_unchanged
    层级: 单元
  假设 缓冲超限丢弃最旧：单子代理缓冲上限为 4096 事件；Error 事件红字可见：缓冲含一条 Error 事件；工具结果错误行可见：缓冲含一条 is_error 的 tool_result；关闭重开缓冲保留：视图曾显示 10 条事件后关闭；无缓冲行打开视图显示空态：子代理行存在但本进程内无其缓冲（resume 后旧行）；视图开合不改变主时间线：固定事件流已渲染主时间线
  当 缓冲超限丢弃最旧：灌入 5000 个事件后打开视图；Error 事件红字可见：视图渲染；工具结果错误行可见：视图渲染；关闭重开缓冲保留：再次 Ctrl-R 打开；无缓冲行打开视图显示空态：Ctrl-R 打开该行视图；视图开合不改变主时间线：打开再关闭视图
  那么 以下各条同时成立：
    - 缓冲超限丢弃最旧：视图仅呈现最近 4096 个事件且渲染不 panic
    - Error 事件红字可见：该事件行可见且前景色为红色
    - 工具结果错误行可见：该行带错误标记且区别于 ok 行
    - 关闭重开缓冲保留：10 条事件行全部仍在
    - 无缓冲行打开视图显示空态：显示空态提示行且不 panic、不读文件
    - 视图开合不改变主时间线：主时间线拼接文本与开视图前逐字节一致

场景: 审批弹窗盖在实时视图之上 等 6 项见证
  测试:
    过滤: test_approval_dialog_paints_over_the_live_view
    过滤: test_hydrate_merge_keeps_the_unpersisted_tail
    过滤: test_long_lines_wrap_and_follow_reaches_the_true_bottom
    过滤: test_merged_text_block_is_byte_bounded
    过滤: test_stream_buffer_is_byte_bounded_and_keeps_the_newest_text
    过滤: test_single_oversized_fragment_keeps_its_tail_on_a_char_boundary
    层级: 单元
  假设 审批弹窗盖在实时视图之上：视图打开中、子代理触发父 gate 权限询问；日志装载合并不吞未持久化尾部：缓冲含已落地闭合 run 与尚未持久化的开放文本尾部；长行折行渲染且跟随抵达真实底部：视图含超宽文本行、跟随模式开启；合并文本块字节有界：纯文本流持续灌入单块合并；子代理流缓冲按字节有界并保留最新尾部：单个子代理流入 2000 段各 8 KiB 推理；超大单片段按字符边界保留尾部：单个多字节字符片段超过单流上限
  当 审批弹窗盖在实时视图之上：询问弹窗与视图同帧堆叠渲染；日志装载合并不吞未持久化尾部：用运行日志装载该子代理流；长行折行渲染且跟随抵达真实底部：视图渲染；合并文本块字节有界：单块达到 64 KiB 合并上限；子代理流缓冲按字节有界并保留最新尾部：逐段写入流缓冲；超大单片段按字符边界保留尾部：写入流缓冲
  那么 以下各条同时成立：
    - 审批弹窗盖在实时视图之上：弹窗与选项文本可见（视图沉底），与键分发序（dialog 先）一致
    - 日志装载合并不吞未持久化尾部：日志块去重落地、开放尾部保留且无任何行双写
    - 长行折行渲染且跟随抵达真实底部：长行按时间线同一 WordWrapper 折行、折行尾部在跟随态可见
    - 合并文本块字节有界：合并断开新起一块，任何块都不超上限
    - 子代理流缓冲按字节有界并保留最新尾部：缓冲字节不超过单流上限、字节计数与块内容一致、最新片段保留
    - 超大单片段按字符边界保留尾部：缓冲不超过上限且只含完整字符

场景: 全部子代理流共享全局字节预算 等 6 项见证
  测试:
    过滤: test_subagent_streams_total_bytes_bounded
    过滤: test_interrupted_task_freezes_running_rows
    过滤: test_background_task_ack_keeps_rows_running
    过滤: test_background_band_pinned_above_input
    过滤: test_background_band_caps_rows
    过滤: test_foreground_task_rows_stay_off_background_band
    层级: 单元
  假设 全部子代理流共享全局字节预算：32 个子代理各流入 1 MiB 推理；委派调用已出结果时运行行冻结为已中断：task 卡上一行运行中子代理、随后该 task 调用以 interrupted by user 出结果且无 stop 记录；后台委派的派发确认不冻结运行行：background 为 true 的 task 调用以派发确认出结果、子代理仍在运行；运行中的后台委派固定在输入栏上方的条带：两个后台子代理运行中且其后又流入数十行时间线输出；后台条带行数封顶并折叠余量：运行中的后台子代理多于条带行数上限；前台 task 的行不进入后台条带：非 background 的 task 卡带一行运行中子代理
  当 全部子代理流共享全局字节预算：逐个写入；委派调用已出结果时运行行冻结为已中断：渲染该行并相隔一秒再次渲染；后台委派的派发确认不冻结运行行：task 结果落地，随后子代理 stop 到达；运行中的后台委派固定在输入栏上方的条带：渲染一帧；后台条带行数封顶并折叠余量：构造条带行；前台 task 的行不进入后台条带：构造条带行
  那么 以下各条同时成立：
    - 全部子代理流共享全局字节预算：全部流字节总和不超过全局预算，且正在写入的流不被逐出
    - 委派调用已出结果时运行行冻结为已中断：行状态为已中断、两次渲染文本完全相同且含 interrupted after
    - 后台委派的派发确认不冻结运行行：结果落地后行仍为运行中，stop 到达后行为已完成
    - 运行中的后台委派固定在输入栏上方的条带：条带标题含运行数，两行子代理紧随其后，条带下方紧接活动行，时间线被让出空间而非被覆盖；子代理全部结束后条带消失
    - 后台条带行数封顶并折叠余量：仅列出上限行数并附一行 +N more
    - 前台 task 的行不进入后台条带：条带为空

场景: 后台条带由运行时轮询驱动、不依赖子代理事件 等 4 项见证
  测试:
    过滤: test_band_renders_from_the_runner_poll_alone
    过滤: test_runner_poll_is_idempotent_and_preserves_event_data
    过滤: test_retired_delegation_leaves_the_band
    过滤: test_runner_poll_leaves_foreground_cards_alone
    层级: 单元
  假设 后台条带由运行时轮询驱动、不依赖子代理事件：一张 background 为 true 的 task 卡只有派发确认、没有任何 subagent_start 记录（生产真实形态：活通道按工具段重建，确认返回与段结束之间的记录全部丢弃）；轮询同步幂等且不覆盖事件带来的实时数据：同一子代理连续两次出现在仍在运行集合中，其间有一条 tool_call 事件落到该行；子代理退出运行集合后离开条带并不再假装运行：后台行由轮询建立、且该子代理的 stop 记录从未到达；轮询同步不触碰前台 task 的行：前台 task 卡带一行运行中子代理，运行时仍在运行集合为空
  当 后台条带由运行时轮询驱动、不依赖子代理事件：按运行时仍在运行集合轮询同步一次；轮询同步幂等且不覆盖事件带来的实时数据：再同步一次；子代理退出运行集合后离开条带并不再假装运行：运行时仍在运行集合变空并同步；轮询同步不触碰前台 task 的行：同步
  那么 以下各条同时成立：
    - 后台条带由运行时轮询驱动、不依赖子代理事件：条带标题含运行数并列出该子代理行
    - 轮询同步幂等且不覆盖事件带来的实时数据：行数为 1（不重复建行），且第二次同步报告无变化
    - 子代理退出运行集合后离开条带并不再假装运行：行折叠为未知结局、条带消失（不再以 Running 无限计时）
    - 轮询同步不触碰前台 task 的行：该行仍为运行中、同步报告无变化

### Rule: narrow-table-adaptive — 窄屏表格自适应（contract 214 收编）

场景: 宽屏表格网格逐字节不变 等 6 项见证
  标签: critical
  测试:
    过滤: test_markdown_table_wide_width_byte_identical
    过滤: test_markdown_table_renders_as_ruled_grid
    过滤: test_markdown_table_narrow_rows_all_bordered
    过滤: test_markdown_table_narrow_borders_align
    过滤: test_markdown_table_narrow_cell_content_preserved
    过滤: test_markdown_table_narrow_row_height_max_fills_blanks
    层级: 单元
  假设 宽屏表格网格逐字节不变：表格固有显示宽不大于可用宽；既有网格几何测试原样通过：合约 167 既有网格单测不改断言；窄屏每条物理行都是完整边框行：固有显示宽约 60 的三列表格源；跨物理行边框列对齐：单元格折行为多段的三列表格；折行后单元格内容零丢失：单元格含中文长句与英文长词；行高取最大折行数且空缺补白：同一逻辑行中一格折 3 段另一格折 1 段
  当 宽屏表格网格逐字节不变：以可用宽 200 调用 render_markdown_with 渲染与 render_markdown 相同的表格源；既有网格几何测试原样通过：跑 cargo test -p shadow-tui test_markdown_table_renders_as_ruled_grid；窄屏每条物理行都是完整边框行：以可用宽 40 渲染；跨物理行边框列对齐：以可用宽 40 渲染；折行后单元格内容零丢失：以可用宽 30 渲染；行高取最大折行数且空缺补白：以可用宽 30 渲染
  那么 以下各条同时成立：
    - 宽屏表格网格逐字节不变：两者输出行与既有 draw_table 网格逐字节相同
    - 既有网格几何测试原样通过：测试通过
    - 窄屏每条物理行都是完整边框行：每条输出行显示宽不大于 40；每条数据物理行以 │ 开始以 │ 结束
    - 跨物理行边框列对齐：同一逻辑行的各物理行内部边框列显示位置一致；顶规则 ┬ 连接列落在数据行内部边框列上
    - 折行后单元格内容零丢失：折行后内容零丢失，各格折行段去空白拼接与源单元格文本一致
    - 行高取最大折行数且空缺补白：该逻辑行占 3 条物理行；短格的第 2、3 物理行为等宽空白

场景: 收缩赤字按列宽比例分摊 等 6 项见证
  测试:
    过滤: test_markdown_table_shrink_proportional
    过滤: test_markdown_table_shrink_floor_one_cell
    过滤: test_markdown_table_shrink_cjk_display_width
    过滤: test_markdown_table_cell_wrap_word_boundary
    过滤: test_markdown_table_cell_wrap_long_word_hard_break
    过滤: test_markdown_assistant_rendered_cache_width_keyed
    层级: 单元
  假设 收缩赤字按列宽比例分摊：两列最大内容显示宽为 40 与 6 的表格源；每列收缩下限 1 显示格：四列表格与可用宽 20；CJK 按显示宽测量与断行：全中文单元格表格；英文在词边界折行：单元格含多个空格分隔的英文单词且列收缩触发折行；超长词按显示宽硬断：单元格为无空格的 40 显示格长串且列收缩至 8；渲染缓存按宽度键控：含表格的 Assistant 块渲染缓存已按宽 100 建立缓存
  当 收缩赤字按列宽比例分摊：以可用宽 30 渲染触发列收缩；每列收缩下限 1 显示格：渲染触发列收缩；CJK 按显示宽测量与断行：以可用宽 16 渲染触发 CJK 折行；英文在词边界折行：渲染；超长词按显示宽硬断：渲染；渲染缓存按宽度键控：视口宽度变为 40 后再渲染
  那么 以下各条同时成立：
    - 收缩赤字按列宽比例分摊：第一列收缩量大于第二列收缩量；两列内容区显示宽均不小于 1
    - 每列收缩下限 1 显示格：每列内容区显示宽至少 1；每条输出行显示宽不大于 20
    - CJK 按显示宽测量与断行：折行边界不劈开双宽字符；每条输出行显示宽不大于 16
    - 英文在词边界折行：完整单词不被拆分到两个折行段；折行段去空白拼接等于源文本
    - 超长词按显示宽硬断：该格折为 5 段；每段显示宽不大于 8
    - 渲染缓存按宽度键控：表格行按宽 40 重排；无任何行显示宽大于 40

场景: 窄屏测高与实绘逐行一致 等 6 项见证
  测试:
    过滤: test_markdown_block_rows_matches_draw_rows_narrow
    过滤: test_markdown_table_streaming_narrow_reflow
    过滤: test_markdown_table_ragged_row_blank_cells
    过滤: test_markdown_table_floor_grid_beyond_limit
    过滤: test_markdown_table_empty_rows_no_output
    层级: 单元
  假设 窄屏测高与实绘逐行一致：含表格的 Assistant 块；流式截断表格仍被扣留：表格源以未闭合行结尾；流式期间窄屏表格闭合即成形：视口宽 40 且表格源逐增量到达；参差行缺失列补空白格：两列表格中某数据行仅有一格；极限窄屏保持每列 1 格底线：六列表格与可用宽 16（小于 3 乘列数）；空行集表格不产出网格行：空表格（行集为空）
  当 窄屏测高与实绘逐行一致：以宽 40 分别取 block_rows 测高与 TestBackend 实绘时间线物理行数；流式截断表格仍被扣留：渲染；流式期间窄屏表格闭合即成形：表格闭合前；流式期间窄屏表格闭合即成形：表格闭合后；参差行缺失列补空白格：渲染；极限窄屏保持每列 1 格底线：渲染触发底线；空行集表格不产出网格行：渲染
  那么 以下各条同时成立：
    - 窄屏测高与实绘逐行一致：两者相等
    - 流式截断表格仍被扣留：table_open 为真且半表不出屏
    - 流式期间窄屏表格闭合即成形：表格行被 holdback 不出屏；网格一次成形且每条行显示宽不大于 40
    - 参差行缺失列补空白格：该行第二列位渲染为等宽空白格；该行显示宽与规则行一致
    - 极限窄屏保持每列 1 格底线：每列内容区显示宽为 1；网格边框行完整成画
    - 空行集表格不产出网格行：渲染失败不发生，输出为空行集；不产出任何网格边框行

场景: 零宽与组合字符异常单元格不失败
  测试:
    过滤: test_markdown_table_zero_width_no_panic
    层级: 单元
  假设 单元格含零宽字符与组合字符
  当 渲染并触发列收缩
  那么 显示宽按 unicode_width 语义计量
  并且 渲染不失败不 panic

### Rule: bash-cwd-reset-notice-row — bash 结果卡 cwd 重置提示行

场景: 长输出折叠层可见 等 3 项见证
  测试:
    过滤: test_tool_card_cwd_reset_notice_row_summary_tier
    过滤: test_tool_card_cwd_reset_notice_row_spilled
    过滤: test_tool_card_no_notice_row_without_notice
    层级: 单元
  假设 长输出折叠层可见：一条携带 cwd_reset notice 的 40 行 bash 输出结果；Spilled 层可见：一条溢出落盘且携带 notice 的结果；无 notice 不渲染：一条无 notice 的 bash 结果
  当 长输出折叠层可见：结果卡折叠态取行集；Spilled 层可见：结果卡折叠态取行集；无 notice 不渲染：结果卡取行集
  那么 以下各条同时成立：
    - 长输出折叠层可见：提示行在行集可见且恰一次（仅摘要层不吞提示）
    - Spilled 层可见：溢出摘要行之外提示行可见
    - 无 notice 不渲染：行集不含 cwd 重置提示行

### Rule: report-findings-card — code-review findings 卡呈现面

场景: 头行与 display name 等 5 项见证
  测试:
    过滤: test_report_findings_head_summary_and_display_name
    过滤: test_report_findings_collapsed_face
    过滤: test_report_findings_collapsed_cap_elision
    过滤: test_report_findings_expanded_face_and_outcome_markers
    过滤: test_report_findings_row_count_matches_family
    层级: 单元
  假设 头行与 display name：一次 level=high 两条 findings 的调用与一次参数畸形调用；折叠逐条行：一张折叠卡含 verdict 与无 verdict 两 findings；折叠上限省略：一张折叠卡含 10 条 findings；展开组行与 outcome 替换：一张展开卡含 PLAUSIBLE+category 与 outcome=fixed 两 findings；行族与估计器同源：折叠与展开两态各一张卡
  当 头行与 display name：取头行摘要与 display name；折叠逐条行：取折叠行集；折叠上限省略：取折叠行集；展开组行与 outcome 替换：取展开行集；行族与估计器同源：估计器取数与行族长度对账
  那么 以下各条同时成立：
    - 头行与 display name：头行为 `high · 2 findings`，畸形退化为 `(findings report)`，display name 为 `Code review`
    - 折叠逐条行：头行为标签形态且两行各含 `[C]`/`[·]` 标记、file:line 锚与紧凑标签
    - 折叠上限省略：恰渲染折叠上限条且尾行以省略行计量其余 2 条（输出：省略行含计数）
    - 展开组行与 outcome 替换：各 finding 渲染 marker/锚/摘要行、Failure 行与（有则）verdict/category 元行，且 outcome 替换 verdict 标记
    - 行族与估计器同源：两态均恰差一头行（输出：计数一致）

### Rule: vault-tui-face — vault 只读卡与遮蔽解锁

场景: /vault 只读卡两态 等 2 项见证
  测试:
    过滤: test_vault_command_readonly_card_states
    过滤: test_masked_passphrase_input_echo_and_history
    层级: 单元
  假设 /vault 只读卡两态：已解锁库含 2 条目与锁定态两种前提；遮蔽回显与历史零入：会话弹出解锁提示并逐键输入口令
  当 /vault 只读卡两态：提交 /vault；遮蔽回显与历史零入：检查渲染帧与输入历史
  那么 以下各条同时成立：
    - /vault 只读卡两态：解锁态列条目（scope/名称），锁定态仅出锁定提示，两态均无值（输出：卡面行可断言）
    - 遮蔽回显与历史零入：每字符仅以 `*` 出现且历史与回滚缓冲零口令字节（输出：帧断言仅见星号）

### Rule: hook-feedback-visible — 插件反馈必须可见

钩子（Lua 插件或配置钩子）的反馈是**唯一**能让操作者判断「配的插件到底有没有生效」的面。模型已收到完整正文，而操作者一行都看不到时，整条插件链路对人是不可验证的：`code-quality` 报了四条问题、`lsp` 注入了诊断，屏幕上都只剩一句事件名。

因此 `HookContextInjected` 的渲染义务是**同时**给出三件事，缺一件就等于没修：

1. **是谁说的**——插件归因（Lua 插件是 `<模块>#<钩子>`，配置钩子是 `config`），来自记录本身或正文的 stem，绝不回退成生命周期事件名（那是行上已有的信息，且同一事件上的每个插件都会撞成同一个名字）；
2. **说了什么**——正文按行成为标题与明细行，而不是只报「注入发生了」；
3. **不泄漏模型面信封**——`<system-reminder>` 包裹与 `Contents of …` stem 是给模型看的，必须剥掉再渲染。

这条例外只对**模型面信封**成立：`LuaRunReport` 的错误原文与 `shadow.terminal.write` 文本仍只作为会话 JSONL 的事后材料，不作时间线内容（见下方 Forbidden）。

场景: 钩子反馈渲染归因与正文（critical）
  标签: critical
  测试:
    过滤: test_tui_hook_feedback_notice_shows_body
    过滤: test_tui_hook_context_injected_single_line_body_stays_one_row
    层级: 单元
  假设 一条 `HookContextInjected`，正文为 `<system-reminder>\nContents of hook feedback from code-quality#scan hook:` 加一条标题行与两条明细行；另一条正文只有一行
  当 渲染时间线
  那么 以下各条同时成立：
    - 标题行点明插件归因（`code-quality#scan`），不复用生命周期事件名
    - 每条明细各占一行可见，不是只报「注入发生了」
    - 模型面信封（`<system-reminder>` / `Contents of`）不出现
    - 单行正文保留在标题行内，不退化成「(1 lines)」这种计数

### Rule: hook-rewake-activity-line — 完成活动行

场景: 活动行渲染与 blocking 高亮（critical）
  标签: critical
  测试:
    过滤: test_tui_hook_rewake_activity_line
    层级: 单元
  假设 事件流先后到达 blocking 与非 blocking 两条 HookRewake 事件
  当 渲染活动行
  Then 两行均含 hook 名与 outcome、blocking 行带唤起标注且几何不遮输入栏

### Rule: resource-readout — 资源读数

场景: footer 资源读数渲染 等 5 项见证
  标签: critical
  测试:
    过滤: test_footer_resource_readout
    过滤: test_footer_resource_gate_off_by_default
    过滤: test_footer_resource_absent_degrades
    过滤: test_status_panel_resource_section
    过滤: test_resource_alert_rows_refresh_in_place_per_kind
    层级: 单元
  假设 footer 资源读数渲染：UiStats 注入 rss_bytes 与 cpu_milli_pct；默认关闭不重排：tui_footer 为默认值且采样数据已就绪；数据缺失降级：UiStats 资源字段为 None；/status 面板资源段：资源摘要文本注入状态面板；资源告警每类一行原地刷新：同一 memory_growth 连续触发 20 次、随后触发一次 cpu_sustained
  当 footer 资源读数渲染：渲染 footer；默认关闭不重排：渲染 footer；数据缺失降级：渲染 footer；/status 面板资源段：渲染；资源告警每类一行原地刷新：逐次写入时间线
  那么 以下各条同时成立：
    - footer 资源读数渲染：出现 RSS/CPU 段
    - 默认关闭不重排：无资源段且版面与 047 前逐字节一致
    - 数据缺失降级：无资源段且布局不破
    - /status 面板资源段：面板含 RSS/CPU/loop lag/告警行
    - 资源告警每类一行原地刷新：时间线恰两行告警（每类一行）；memory_growth 行携带最新 RSS 与 CPU 读数，cpu_sustained 行携带其 CPU 读数

### Rule: derived-state-one-field — 渲染派生状态收进单个缓存字段

场景: 任务快照失效只有一处 等 3 项见证
  标签: critical
  测试:
    过滤: test_render_cache_is_the_single_invalidation_point
    过滤: test_render_cache_default_preserves_pre_split_dimensions
    过滤: test_resize_invalidates_only_on_change
    层级: 守卫
  假设 任务快照失效只有一处：render/mod.rs 生产段源码；未绘制时的面板尺寸保持原值：未经渲染的 Model；尺寸变化的失效只在变化时发生：缓存里已有换行高度与实测高度
  当 任务快照失效只有一处：扫描 Model 字段表与任务快照折叠点；未绘制时的面板尺寸保持原值：读取 Model::default() 与 Model::new() 的面板尺寸；尺寸变化的失效只在变化时发生：以相同尺寸调用 resize、再以变宽、再以变高调用
  那么 以下各条同时成立：
    - 任务快照失效只有一处：七个派生字段不得平铺在 Model 上、递增语句只在 tasks_changed 体内、 Model 只持有一个 cache 字段
    - 未绘制时的面板尺寸保持原值：两者均为 80x24（派生 Default 会清零，使内容按 1 列换行）
    - 尺寸变化的失效只在变化时发生：相同尺寸保留缓存，任一分量变化都丢弃两份缓存

### Rule: tui-timeline-blocks — 时间线块与文本合并

场景: 相邻块之间恰一空行 等 6 项见证
  标签: critical
  测试:
    过滤: test_timeline_blocks_separated_by_one_blank_row
    过滤: test_tui_user_prompt_block_renders_above_assistant_output
    过滤: test_tui_turn_end_closes_assistant_block_against_next_turn_append
    过滤: test_text_faces_merge_into_prose
    过滤: test_tui_renders_reasoning_muted_block
    过滤: test_tui_reasoning_precedes_assistant_text
    过滤: test_tui_reasoning_split_per_tool_round
    过滤: test_tui_reasoning_never_enters_text_archive
    过滤: test_tui_reasoning_counts_in_wrapped_height
    层级: 单元
  假设 相邻块之间恰一空行：时间线上有两个相邻块；用户提示独占一块且在校内文本上方：一条用户提示夹在两段 assistant 文本之间；跨回合 append 不得粘到上一回合：一个回合结束、下一回合的第一个 delta 到达；文本面合并成段落：连续多段文本与再一个工具调用；推理块渲染与顺序：一段思考流后跟正文；推理按工具轮切分、不并入正文：一个工具调用夹在两段思考之间；以及一段会被换行的长思考
  当 相邻块之间恰一空行：渲染；用户提示独占一块且在校内文本上方：渲染；跨回合 append 不得粘到上一回合：渲染；文本面合并成段落：渲染；推理块渲染与顺序：渲染；推理按工具轮切分、不并入正文：渲染
  那么 以下各条同时成立：
    - 相邻块之间恰一空行：两者之间恰好一个空行（这是 2026-10-31 操作者定案的视觉契约；空行数必须同时进入渲染、 测量与滚动三处，否则三者会不一致）
    - 用户提示独占一块且在校内文本上方：用户输入是自己的一块，且顺序与到达顺序一致
    - 跨回合 append 不得粘到上一回合：上回合的 assistant 块已闭合，新文本开新块（没有回合边界闭合就会粘上去）
    - 文本面合并成段落：连续文本合并成一段（保留起始事件的时间戳），工具调用打断这次合并、其后的文本另起一段
    - 推理块渲染与顺序：思考块用自己的弱化样式并以 `✻ ` 前缀，且在正文上方（顺序等于事件到达顺序）
    - 推理按工具轮切分、不并入正文：工具调用闭合当前思考块、下一个 delta 开新的按阶段块；思考永不并入可见正文流；长思考行 像其它内容一样换行并计入滚动界限

场景: 空推理不建块 等 5 项见证
  测试:
    过滤: test_tui_empty_reasoning_delta_no_block
    过滤: test_reasoning_blank_line_renders_one_row
    过滤: test_tui_reasoning_wire_roundtrip_renders
    过滤: test_tui_replay_consolidated_equals_delta_stream
    过滤: test_measure_equals_drawn_with_live_subagent_rows
    过滤: test_render_cache_invalidated_on_all_mutation_sites_140
    过滤: test_row_fold_invalidates_only_the_owning_card
    过滤: test_markdown_measure_never_seeds_palette_less_cache
    过滤: test_historical_cards_do_not_accumulate_rows
    层级: 守卫
  假设 空推理不建块：一条空的推理 delta；推理空行只占一行：思考里的 `\n\n` 段落间隙；推理的 wire 往返：一条恢复会话重放的持久化 wire 帧；以及三条 delta 与其等价的一条整块事件；绘制与测量一致：一张含子代理行的任务卡；模型的每条内容变更路径；一张卡的行折叠；一个从未绘制过的块；历史卡片不累积行：多张历史任务卡
  当 空推理不建块：渲染；推理空行只占一行：渲染；推理的 wire 往返：渲染；绘制与测量一致：测量并扫描源码；历史卡片不累积行：渲染
  那么 以下各条同时成立：
    - 空推理不建块：不打开任何块，视图与基线逐字节相同
    - 推理空行只占一行：恰渲染一行空行（不多不少，2026-09-20 操作者现场发现）
    - 推理的 wire 往返：反序列化的事件渲染与直接构造逐字节相同；delta 流与整块事件渲染结果一致（155 折叠等价）
    - 绘制与测量一致：每块测量行数与实际绘制行数一致；每条变更路径都调用环绕高度失效（结构守卫）；一张卡的行 折叠只重算该卡；测量绝不把无调色板的结果写进共享 markdown 缓存
    - 历史卡片不累积行：每张卡只渲染自己的行（旧形态的全局侧表让每张历史卡渲染出所有委派的行）

### Rule: tui-task-panel — 任务面板

场景: 面板开合与自动展开 等 6 项见证
  测试:
    过滤: test_ctrl_t_toggles_task_panel
    过滤: test_task_panel_auto_opens_on_nonempty_snapshot
    过滤: test_task_panel_closes_when_visible_set_drains
    过滤: test_task_panel_budget_and_overflow
    过滤: test_task_panel_orders_ids_numerically
    过滤: test_tasks_panel_budget_yields_to_card_capacity
    过滤: test_task_panel_row_styles
    过滤: test_task_panel_completed_rows_leave_after_linger
    过滤: test_task_panel_rows_rebuild_on_snapshot_fold
    过滤: test_tasks_panel_closed_box_above_activity_row
    过滤: test_activity_row_shows_in_progress_task
    过滤: test_band_is_reserved_before_the_dock_panels
    过滤: test_clipped_band_keeps_its_fold_marker
    层级: 单元
  假设 面板开合与自动展开：一次 Ctrl+T；一个非空快照；以及可见集合被排空；预算与排序：六个任务在三行预算下；未补零的十进制 id；以及卡容量受限的停靠区；行样式与完成滞留：三种状态的行；一条刚完成的行；以及一次新的折叠；面板是活动行上方的闭合框：一个展开的任务面板；运行带显示进行中任务：一个进行中的任务；预算为活动卡让路：打开 `/status` 等停靠面板；带被裁剪；卡容量受限
  当 面板开合与自动展开：处理；预算与排序：渲染面板；行样式与完成滞留：渲染；面板是活动行上方的闭合框：渲染；运行带显示进行中任务：渲染运行带；预算为活动卡让路：渲染
  那么 以下各条同时成立：
    - 面板开合与自动展开：Ctrl+T 切换面板；非空折叠自动展开、空折叠不展开；可见行全部离开后面板关闭
    - 预算与排序：按「刚完成 → 进行中 → 待办」排序并截断到预算；id 按数值排序（不是字符串）；预算公式不变而 停靠区为面板预留带
    - 行样式与完成滞留：完成 = 删除线 + 变暗、进行中 = 加粗、待办 = 常规，无 emoji；完成行只显示一个滞留窗口后离开； 新折叠必须重建行（陈旧的缓存会让行消失）
    - 面板是活动行上方的闭合框：它是活动行上方一个闭合的圆角框（2026-09-29 修订）
    - 运行带显示进行中任务：显示该任务的 active_form（无则回落到 subject，再回落到默认）
    - 预算为活动卡让路：带在停靠面板之前先预留（旧形态把它追在最后并与收缩后的预算共享）；被裁剪时仍保留折叠标记 （绘制半部分曾渲染未裁剪版本）

### Rule: tui-panels — 状态面板与 MCP 面板

场景: 状态面板内容与空态 等 4 项见证
  测试:
    过滤: test_status_pane_shows_hit_rate_190
    过滤: test_status_pane_empty_shows_na
    过滤: test_status_panel_closed_box_above_activity_row
    过滤: test_status_pane_esc_dismiss
    过滤: test_status_pane_small_terminal_keeps_close_hint
    过滤: test_mcp_panel_renders_servers_tools_and_failures
    过滤: test_mcp_panel_closed_box_above_activity_row
    过滤: test_mcp_panel_empty_state
    过滤: test_mcp_panel_renders_tool_description_lines
    过滤: test_mcp_panel_navigation_and_expansion
    过滤: test_mcp_panel_follows_cursor_past_pane_height
    过滤: test_mcp_panel_toolless_server_toggle_is_noop
    过滤: test_mcp_panel_key_vocabulary
    层级: 单元
  假设 状态面板内容与空态：有稳态数据与无数据的两种状态；状态面板键面与小终端：一个打开的状态面板；一个装不下所有行的终端；MCP 面板渲染：多个服务器（含失败的）、零服务器、展开的工具；MCP 面板导航与展平行模型：展平的行模型；一个把行数翻倍的展开服务器；一个没有工具的服务器
  当 状态面板内容与空态：渲染；状态面板键面与小终端：按键；MCP 面板渲染：渲染；MCP 面板导航与展平行模型：导航
  那么 以下各条同时成立：
    - 状态面板内容与空态：逐行渲染 core 的 `status_text`（稳态命中率等）；无数据时显示 `n/a` 行而不是空白；面板是 活动行上方的闭合圆角框
    - 状态面板键面与小终端：只有 Esc 与 Ctrl-C 关闭（模态永不困住操作者）；行装不下时尾部锚定的窗口保留关闭提示
    - MCP 面板渲染：每个服务器一行（传输 / 信任 / 工具数）、失败者带错误、展开的服务器插入其工具；空态仍开面板 并渲染空/连接中文案与提示；工具占两行（名字行 + 缩进描述行）；面板是闭合圆角框
    - MCP 面板导航与展平行模型：展开把工具插到服务器行之后、游标保持语义；行数超出窗高时视野跟随游标；无工具的服务器 展开是无操作（不能让人以为按 Enter 有反应）；键面只用既有菜单词汇（130 键冻结）

### Rule: tui-question — 提问对话框

场景: 单选、多选与提交 等 4 项见证
  测试:
    过滤: test_question_number_key_selects_and_submits
    过滤: test_question_multiselect_space_toggle
    过滤: test_question_multi_question_review_flow
    过滤: test_review_allows_partial_submission
    过滤: test_question_other_text_answer
    过滤: test_other_row_captures_space_and_digits
    过滤: test_other_row_captures_paste_text
    过滤: test_question_multi_other_joins_into_answer
    过滤: test_question_annotations_rules
    过滤: test_question_escape_declines
    过滤: test_question_help_line_variants
    过滤: test_question_chat_about_this_clarify
    过滤: test_question_nav_bar_and_review_warning_render
    过滤: test_question_preview_pane_layout_gating
    过滤: test_question_view_suspends_editor_restores_prompt
  假设 单选、多选与提交：四选一、多选、三问流程、以及两问只答一问；Other 行与注解：Other 行被选中并输入自由文本；一次括号粘贴；多选里 Other 被打开；一个带选项预览的答案；Esc 与帮助行：一次 Esc；单选带预览与多选两种布局；以及页脚的对话澄清项；视图与导航栏布局：多问对话；带预览的单选；对话框打开时编辑器里已有半截输入
  当 单选、多选与提交：操作；Other 行与注解：提交；Esc 与帮助行：处理；视图与导航栏布局：渲染
  那么 以下各条同时成立：
    - 单选、多选与提交：数字键选中并立即提交；空格切换选中、Enter 在提交按钮上按顺序以逗号空格连接标签；三问的 单选逐页推进、最后一页的推进按钮读作 Submit；复核提交允许只带已答的那一问
    - Other 行与注解：答案就是那段文本而不是行标签；游标在 Other 行时空格与数字是**输入的字符**；粘贴文本整体 进入；多选时 Other 文本作为额外逗号分隔元素加入答案；匹配选项的预览被附上，Other 残文只在 答案与之不同时作为 notes 附上
    - Esc 与帮助行：Esc 报 Decline（视图只报，park 的解析是 core 的业务）；帮助行按布局变化（预览布局只对带 预览的单选启用）；页脚项（数字或 Enter）结束 Clarify 并带上已答列表
    - 视图与导航栏布局：导航栏显示每问的 header chip（已答带勾）与 Submit 页签；带预览的单选渲染并排预览面板； 对话框打开时编辑器被挂起（半截输入不渲染），关闭后恢复

场景: Other 输入获得真实光标
  测试:
    过滤: test_other_input_caret_moves_and_edits_mid_string
  层级: 单元
  假设 Other 行被选中并已输入文本（append-only 时代改中间一个字要整段重打）
  当 在 Other 行输入、退格与移动光标
  那么 Other 输入获得真实文本光标：插入落在光标处、退格删光标前字符、两端钳制不 panic

### Rule: tui-approval — 审批对话框

场景: 从 park 信号渲染 等 5 项见证
  注: 169 二轮把弹窗真源改为 gate park 驱动——审批视图由 park 临界区发出的 Opened 信号驱动，
    事件流降级纯审计；本场景的选择器随该重构对齐 169 落地测试族，被测行为承诺不变。
  测试:
    过滤: test_approval_view_renders_from_park_signal_injection
    过滤: test_approval_pane_closed_box_above_activity_row
    过滤: test_permission_event_chain_order
    过滤: test_approval_view_selection_highlight
    过滤: test_approval_dialog_renders_text_as_data
    过滤: test_approval_long_command_truncates_with_marker_options_visible
    过滤: test_verdict_events_are_audit_only
    过滤: test_resume_replay_does_not_open_dialog
    过滤: test_rewind_choice_overlay_narrow_frame_no_panic
    过滤: test_resume_picker_renders_rows_cursor_and_filter
    过滤: test_resume_picker_degraded_row_renders_dim
    过滤: test_resume_picker_key_classification
    过滤: test_resume_picker_navigation_clamps_on_empty
  假设 从 park 信号渲染：一次审批 park；以及一次请求与其判定；选中与文本安全：CLI 注入的高亮行；一段含框架样式的被评估文本；一条超长命令；判定事件只做审计：Granted/Denied 事件；以及一个 tail 带 PermissionRequest 的旧会话重放；重开选择器：一个窄到 20 列以下的帧；恢复选择器：一个会话列表；一条降级行；各类按键；一个空列表
  当 从 park 信号渲染：渲染；选中与文本安全：渲染；判定事件只做审计：处理；重开选择器：渲染三选一面板；恢复选择器：渲染并导航
  那么 以下各条同时成立：
    - 从 park 信号渲染：视图由 loop 注入的 park 信号元组渲染（审计事件本身不开对话框，它折叠成一条可观测性 notice）； 面板是活动行上方的闭合圆角框；请求在渲染流中先于判定
    - 选中与文本安全：高亮行被标记并着色；被评估文本作为数据渲染（033）；超长命令在卡片内部截断并带标记， 选项行仍可见
    - 判定事件只做审计：判定事件永不触碰对话框（loop 在决策时已关掉它）；重放不开对话框
    - 重开选择器：宽度被帧**封顶**而不是取最小宽度（取最小会 panic）
    - 恢复选择器：选中行带游标标记与高亮；降级行渲染为暗色（让宿主的注解读作该行的事实）；按键分类只有 按压（普通字符用于打字过滤、Ctrl 组合是动作、Esc/Ctrl-C 关闭）；空列表上导航被钳住而不 panic

### Rule: tui-completion — 补全菜单

场景: 菜单渲染与环绕 等 4 项见证
  测试:
    过滤: test_tui_draws_completion_overlay
    过滤: test_completion_state_wraps
    过滤: test_fuzzy_subsequence_scores
    过滤: test_score_path_table
    过滤: test_rank_files_order_and_cap
    过滤: test_slash_query_hides_after_space
    过滤: test_at_query_trigger_boundaries
    过滤: test_command_row_family_none_for_single_line
  假设 菜单渲染与环绕：一个打开的补全菜单；模糊与评分：子序列匹配、参考评分表、以及一组候选文件；查询边界与 @ 触发：斜杠名后输入了空格；以及一个位于行首、空白之后、词中三种位置的 `@`；单行命令族：一行命令
  当 菜单渲染与环绕：渲染并上下移动；模糊与评分：评分排序；查询边界与 @ 触发：输入；单行命令族：取行族
  那么 以下各条同时成立：
    - 菜单渲染与环绕：菜单覆盖在输入上方、选中行带 `→` 标记、页脚显示 (n/t)；选择游标双向环绕
    - 模糊与评分：精确名 > 前缀 > 子串 > 完整路径，目录加分；`dep` 经三个连续字母命中 deploy；排序最优在前 并截断到上限
    - 查询边界与 @ 触发：名字字段在第一个空格处结束、菜单隐藏；`@` 只在行首或空白之后触发，词中的 `@` 不触发
    - 单行命令族：单行没有「族」概念（返回 None）

### Rule: tui-input-caret — 输入行与光标

场景: 光标定位 等 6 项见证
  测试:
    过滤: test_caret_renders_at_cursor_offset
    过滤: test_caret_position_single_row_after_prompt
    过滤: test_caret_offset_out_of_range_lands_at_text_end
    过滤: test_caret_offset_tail_agreement_at_end
    过滤: test_caret_row_on_wrapped_multiline
    过滤: test_wrap_prefix_cjk_and_ascii
    过滤: test_wrap_cells_control_char_counts_as_one
    过滤: test_render_input_prompt_visible_132
    过滤: test_input_band_render_solid_rules
    过滤: test_full_width_cjk_user_row_parity
    过滤: test_queue_preview_renders_below_input
    过滤: test_queue_preview_truncates_by_display_width
    过滤: test_queue_preview_yields_on_eight_row_terminal
    过滤: test_nav_chips_cjk_display_width
  假设 光标定位：网格表里的各偏移、单行输入、越界偏移、以及行尾；多行换行后的光标行：一个换行的多行提示；CJK 与 ASCII 混排；以及控制字符；输入带与提示可见：一次编辑后的提示；以及输入带；全宽 CJK 用户行一致：一条前缀 + 内容恰好填满或溢出的用户行；队列预览：有排队提示；40 个 CJK 字符；恰好 8 行的终端；导航 chip 的显示宽度：一个 CJK 标题
  当 光标定位：渲染光标；多行换行后的光标行：渲染；输入带与提示可见：渲染；全宽 CJK 用户行一致：测量；队列预览：渲染；导航 chip 的显示宽度：计算 chip 溢出
  那么 以下各条同时成立：
    - 光标定位：光标格由提示 + 每字符宽度推导；单行时位于 `❯ ` 前缀与提示文本之后；越界偏移被钳进规范化 范围并落在文末；偏移驱动面与尾部锚定面在文末一致
    - 多行换行后的光标行：光标落在它所属的可视行；首个换行行不超预算、CJK 计 2 格且从不被劈开；控制字符显示宽度 未知，必须计为 **1 格**
    - 输入带与提示可见：提示在输入行可见（含中文 IME 场景）；输入带上下各有实线水平规则（131 修订）
    - 全宽 CJK 用户行一致：与绘制一致（185 修订）
    - 队列预览：预览作为自己的一行出现在输入带与页脚之间；截断按显示宽度而不是字符数；8 行时预览让位
    - 导航 chip 的显示宽度：按终端格计（CJK 每字符 3 字节 2 格），不按字节也不按字符

场景: 粘贴形态与陈旧偏移不 panic 等 3 项见证
  标签: critical
  测试:
    过滤: test_caret_offset_lone_carriage_return_never_panics
    过滤: test_caret_offset_mid_char_caret_never_panics
    过滤: test_pasted_bare_cr_prompt_renders_without_panicking
  层级: 单元
  假设 裸回车粘贴：输入缓冲为 `a\rb│`、caret 在文末（裸 `\r` 归一成换行但字节数不变）；陈旧偏移：caret 落在多字节字符 `│` 的中间字节上；绘制路径：`a\r意` 的模型用 `TestBackend` 走完整 `draw`
  当 计算光标投影
  那么 裸回车粘贴：caret 落在规范化后的文末，不 panic（旧实现把所有 `\r` 都从偏移里减掉，错位后切在 `│` 中间）；陈旧偏移：caret 向下钳到最近的字符边界后照常投影，不 panic；绘制路径：完整 `draw` 不 panic，`意` 出现在帧里——渲染异常只允许降级，不允许崩溃

场景: 视觉行布局与渲染同源（编辑器消费）
  测试:
    过滤: test_input_visual_rows_matches_the_render_walk
  层级: 单元
  假设 一条软换行的长提示（80 格行宽下 200 格首行 + CJK 尾行）与一个空提示
  当 求视觉行分解（input_visual_rows，编辑器 ↑/↓ 的布局源）
  那么 行界与渲染行走法一致：200 格折成 3 行、硬换行跳过换行字节、CJK 尾行一行、空缓冲
    为单个空行——编辑器的 ↑/↓ 与屏幕所画的行永不分离

### Rule: tui-footer — 页脚

场景: 各段渲染与来源 等 6 项见证
  测试:
    过滤: test_footer_renders_mode_and_effort_segments
    过滤: test_footer_mode_effort_read_from_model_fields
    过滤: test_footer_default_effort_tier_label
    过滤: test_render_footer_stats_model_ctx_always_visible_170
    过滤: test_fmt_tokens_threshold_format
    过滤: test_footer_tokens_from_turn_usage_events
    过滤: test_ctx_permille_ceil_semantics
    过滤: test_footer_decimal_ctx_whole_at_narrow
    过滤: test_footer_narrow_wraps_all_segments_visible_212
    过滤: test_footer_hint_full_text_at_narrow_212
    过滤: test_footer_hint_full_text_fits_at_wide
    过滤: test_footer_exit_hint_full_at_narrow
    过滤: test_footer_lines_never_exceed_width_212
    过滤: test_footer_minimal_marker_always_visible_212
    过滤: test_minimal_marker_and_effort_coexist_narrow
    过滤: test_footer_interrupt_hint_names_esc
    过滤: test_footer_help_open_has_no_hint_text
    过滤: test_footer_narrow_no_bare_question_hint
    过滤: test_footer_never_mode_color_preserved_212
    过滤: test_turn_count_folds_turn_started_events
    过滤: test_reset_usage_flow_zeroes_accumulator
    过滤: test_row_face_distinguishes_unknown_tokens_from_zero
  假设 各段渲染与来源：一个注入的 Model；空档位与令牌格式：各量级令牌数；跨回合的 TurnUsage；以及 90.0%/90.1% 这类边界比值；宽度降级阶梯：30 / 33 / 40 列与标准宽度；提示措辞与帮助态：运行中的回合；帮助打开；窄宽度；never 模式的颜色：权限模式为 `never`；计数与用量重置：若干 TurnStarted；一次 `/compact`；以及一个 usage 未知的回合
  当 各段渲染与来源：渲染页脚；空档位与令牌格式：渲染；宽度降级阶梯：渲染；提示措辞与帮助态：渲染；never 模式的颜色：渲染；计数与用量重置：渲染
  那么 以下各条同时成立：
    - 各段渲染与来源：运行时模式与 effort 领衔页脚并以固定 ` · ` 分隔（纯投影，不读全局状态）；显示档标签是小写 `default`，与任何 wire 档都不同；模型与 ctx% 始终可见，标准宽度再加 cache/tokens/turn/branch
    - 空档位与令牌格式：1000 以下绝对数、以上一位小数 k；令牌流跨回合累加 provider 真值；ctx 用**向上取整**的千分 比（向下取整会让 >90%/>70% 判定丢失精度）；窄宽度下仍是十进制的 ctx 标签
    - 宽度降级阶梯：30 列时**每一段都渲染**（旧的阶梯会丢掉一半的字条），按换行而非丢弃；运行提示与退出提示 在窄宽度下也给出完整文本（换行）；除声明的退化情形外没有一行超出终端宽度；Minimal 标记总是 可见（不再是最低价让位的那一项）；40 列时标记与 effort 并存
    - 提示措辞与帮助态：运行提示点名 `esc` 作为中断键（Ctrl+C 保持静默）；帮助打开时不渲染提示文本、状态段保持 完整；183 的 `?` 折叠提示在 212 之后仍然不出现
    - never 模式的颜色：仍用警告色（182 的颜色语义在 212 的重排下存活）
    - 计数与用量重置：`turn N` 每个 TurnStarted 折一步；compact 把令牌流清零而 turn 计数与 ctx 显示保留； usage 未知与零是两种不同的面（provider 的 usage 帧是回合终态事件，运行中的首个回合不能读成零）

场景: 清空与折叠 等 4 项见证
  测试:
    过滤: test_clear_timeline_and_reset_counters
    过滤: test_compaction_with_summary_clears_timeline_single_notice
    过滤: test_compaction_without_summary_keeps_detailed_notice
    过滤: test_micro_compaction_renders_cleared_overview_without_folding
    过滤: test_partial_compaction_keeps_timeline_and_skips_fold_notice
    过滤: test_header_drops_model_footer_keeps_151
    过滤: test_lag_notice_coalesces
    过滤: test_file_change_notice_folds_to_meta_line
    过滤: test_stream_retried_notice_separates_regenerated_stream
    过滤: test_memory_stale_reminder_renders_as_notice
    过滤: test_provider_adapted_notice_names_param_and_model
    过滤: test_tui_hook_failed_notice
    过滤: test_tui_debug_trace_renders_no_timeline_row
    过滤: test_tui_renders_cache_break_alert
    过滤: test_tui_renders_lua_run_report
    过滤: test_skill_activation_events_on_wire
    过滤: test_tui_hook_feedback_notice_shows_body
    过滤: test_tui_hook_context_injected_single_line_body_stays_one_row
  假设 清空与折叠：`/clear`；一次带摘要的压缩；一次不带摘要的压缩；一次部分压缩（mode from/up_to）；一次空闲微压缩（携带 cleared 概览）；头部只管品牌：一次正常渲染；常驻通知：各类通知事件：lag、外部改动文件、流重试、记忆陈旧、provider 参数适配、钩子失败、一条 debug 追踪、缓存断裂告警、lua 运行报告、技能激活、一条带明细的钩子反馈、一条单行钩子反馈
  当 清空与折叠：处理；头部只管品牌：看头部与页脚；常驻通知：渲染
  那么 以下各条同时成立：
    - 清空与折叠：`/clear` 折叠时间线并清零会话计数；带摘要的压缩折叠时间线并只留一条压缩 notice（旧块与 文本归档清空）；不带摘要的保留时间线并给出详细 reason/strategy 行；部分压缩从不折叠时间线； 空闲微压缩保留时间线并渲染 `Idle compaction: N tool results elided, N tokens released`（会话没有被替换，丢的只是旧工具载荷）
    - 头部只管品牌：头部只有品牌行，模型身份只出现在页脚
    - 常驻通知：各自渲染成对应级别的 notice 行：lag 合并、文件改动折叠成一条暗色 meta 行、流重试通知隔开 两次尝试的文本、技能激活按 wire 形态作为记录渲染并点名技能与入口、debug 追踪不产生任何时间线块（调试面已移到项目事件日志与 `/debug` 面板）、缓存断裂 带命中率与令牌数、插件运行报告渲染为 `plugin run <tool>: ok (wall <n>ms · cpu <n>ms)`（只显示成本形状，不把 terminal 文本当时间线内容；`wall` 标签不可省——缺了它，一行里的两个裸 `ms` 会读成「1ms cpu 1ms」这种没有主语的话）

### Rule: tui-tool-cards — 工具卡

场景: 卡片在内容流里 等 6 项见证
  测试:
    过滤: test_tool_cards_render_inside_timeline_187
    过滤: test_tool_card_queued_marker
    过滤: test_tui_queued_card_static_marker_while_running
    过滤: test_tui_started_fold_flips_card_to_running
    过滤: test_tui_turn_end_archives_queued_cards
    过滤: test_tui_resume_archives_queued_cards
    过滤: test_tui_duration_render_seconds_and_millis
    过滤: test_tui_absent_duration_not_rendered
    过滤: test_tool_display_name_cc_parity
    过滤: test_edit_write_count_summary_family
    过滤: test_edit_card_expanded_failure_shows_error_tiers
    过滤: test_write_preview_all_added
    过滤: test_wrapped_result_summary_never_shows_the_envelope
    过滤: test_wrapped_result_keeps_the_suspicious_findings_prefix
    过滤: test_wrapped_result_with_notice_strips_envelope_and_keeps_every_row_once
    过滤: test_trailing_notice_row_dims_on_diff_face
    过滤: test_tool_card_notice_dedupe_keeps_body_line_repeating_wording
    过滤: test_tui_renders_bash_exec_block
    过滤: test_tui_excluded_bash_exec_dim_styled
    过滤: test_tui_bash_exec_wire_roundtrip_byte_equal
    过滤: test_bash_exec_row_texts_status_shapes
  假设 卡片在内容流里：用户文本、一张卡、assistant 文本；排队与运行的静态标记：一条刚折叠的工具调用；时钟在跑；一条 tool_call_started；回合结束；以及一个旧会话；时长与缺失时长：一条带 ≥1s 时长、一条带 <1s 时长、一条没有 duration_ms 的结果；显示名与结果摘要：一个 `edit` 调用；edit/write 结果；一次失败的替换；一次全新增的写预览；摘要去掉信封：被 033 信封包裹的工具结果；一条带 harness notice 的真实 bash cwd 重置形状；bash_exec 块：一次 `!` 直接执行、一次 `!!`、以及重放的 wire 帧
  当 卡片在内容流里：渲染；排队与运行的静态标记：渲染；时长与缺失时长：渲染；显示名与结果摘要：渲染；摘要去掉信封：渲染；bash_exec 块：渲染
  那么 以下各条同时成立：
    - 卡片在内容流里：三者共享一个面板（没有独立的工具区）
    - 排队与运行的静态标记：折叠即为「已公告未开始」，用静态空心 `◌`；时钟在跑时**仍是静态**标记（不能靠动画暗示进度）； started 把它翻成运行态；回合结束把排队卡归档为静态实心标记；旧会话（v21 及更早）把每张卡都 按排队归档
    - 时长与缺失时长：≥1s 渲染一位小数秒、<1s 渲染整数毫秒且尾部跟在头行上；缺失时长时头文本与 219 之前完全 相同（不留空尾巴）
    - 显示名与结果摘要：卡片头显示面向操作者的名字（`edit` 渲染为 `Update`）；edit/write 结果渲染成计数行（单复数 两臂、只增、替换）；失败替换的展开面走错误层级而不是计数摘要；无操作的替换、缺参数与其它 工具没有预览，卡片回落到通用面
    - 摘要去掉信封：面向操作者的投影剥掉信封（`ls` 摘要为它的 FIRST 行），保留「可疑发现」前缀，notice 跟在 闭合标记之后仍被剥掉且每行只出现一次；notice 行在差异面之后变暗；去重是精确的**尾部**剥离 而不是整行相等扫描（正文里恰好重复同样措辞的行必须留下）
    - bash_exec 块：`!` 落成自己的终端块（`$ command` 头 + 捕获输出体）；`!!` 用暗色调让被排除的块可区分； wire 反序列化后渲染与直接构造逐字节相同；行文本共享 141 的形状并标注截断与取消

### Rule: tui-subagent — 子代理视图

场景: 视图投影可见词汇 等 5 项见证
  测试:
    过滤: test_projection_covers_the_visible_vocabulary
    过滤: test_reasoning_face_renders_the_timeline_grammar
    过滤: test_reasoning_faces_merge_and_stay_separate_from_text
    过滤: test_subagent_view_shows_the_childs_reasoning
    过滤: test_subagent_view_paints_a_bounded_tail
    过滤: test_subagent_view_footer_is_pinned_and_names_the_stop_key
    过滤: test_subagent_view_stop_state_reaches_the_footer
    过滤: test_subagent_view_stream_map_bounded
    过滤: test_stream_buffer_is_bounded_to_cap
    过滤: test_panel_navigation_semantics
    过滤: test_key_classification_and_swallowed_typing
    过滤: test_subagent_rows_bind_by_parent_call_id_under_fanout
    过滤: test_subagent_rows_fifo_fallback_for_legacy_starts
    过滤: test_subagent_start_with_unknown_call_id_degrades_to_notice
    过滤: test_tui_subagent_unknown_card_degrades_to_notice
    过滤: test_tui_subagent_done_fold
    过滤: test_tui_subagent_live_row
    过滤: test_tui_subagent_live_payload_folds_into_row_not_timeline
    过滤: test_resume_archives_unstopped_rows_to_unknown
    过滤: test_task_card_expand_tail_caps_text_block_lines
    过滤: test_task_card_stream_tails_collapsed_is_empty
    过滤: test_timeline_budget_spares_live_delegation_cards
    过滤: test_background_band_survives_a_full_compaction_clear
    过滤: test_hydrate_grown_stream_invalidates_expanded_card_height
    过滤: test_lazy_load_never_attaches_to_unrelated_module_card
    过滤: test_subagent_log_hydration_guard_and_warn_once
    过滤: test_toggle_latest_tool_returns_call_id
  假设 视图投影可见词汇：子代理的各类事件；视图分页与页脚：一个长流的子代理；一次操作者停止；扇出很重的会话；以及导航键；行归属与扇出：一个并行回合里两个任务调用；v19 时代没有 parent_call_id 的行；一个指向不存在卡片的 call id；子代理行的折叠：一次子代理完成；以及一次重放在委派中途结束；任务卡尾部的界限：一个超出行数上限的合并文本块；折叠卡片的流尾部；一个仍持有运行中行的事件卡；一次全摘要 压缩；一次长高了的流；一张不相关的模块卡；以及一次日志水合
  当 视图投影可见词汇：渲染；视图分页与页脚：渲染并操作；行归属与扇出：事件到达；子代理行的折叠：处理；任务卡尾部的界限：渲染
  那么 以下各条同时成立：
    - 视图投影可见词汇：文本/推理/工具调用/工具结果/错误/三个生命周期类型全部覆盖；推理行带与父时间线相同的 `✻ ` 头与两空格续行；子代理的思考是可见面并与文本一样合并，但绝不并入文本流（旧形态用 `_` 臂把每个 reasoning_delta 丢掉）
    - 视图分页与页脚：只绘制有界的尾部；页脚**固定**并点名停止键（旧形态把它当正文行，向上翻就滚走了）；操作者 停止渲染为「按请求停止」而不是失败；流映射与流缓冲都有界（最旧插入的被逐出）；向上滚动接管 跟随、切换环绕并重新武装跟随；`x` 为选中行请求停止且打字被吞掉
    - 行归属与扇出：行按 parent_call_id 绑定到正确的卡；旧行回落到 FIFO；指向不存在卡片时降级为普通 notice （生命周期事件不会被静默丢弃）
    - 子代理行的折叠：仅凭 usage 不得点亮 ok 面（有 usage 而无停止记录的行保持诚实的中性）；带 origin 的子代理 工具调用与 TurnUsage 折进**所属行**的实时面而不是时间线；没有停止记录的重放把行归档为 「未知终止」
    - 任务卡尾部的界限：界限是按**行**而不是按块，尾部被截断；折叠卡的尾部为空；时间线预算不得逐出仍持有运行中 行的任务卡（否则后续每个子事件都成孤儿）；全摘要压缩的清空不得抹掉后台带；流长高要使展开卡 高度失效；读卡不得挂到不相关的模块卡上；水合有守卫并且只警告一次；切换最近工具返回 call id

### Rule: tui-terminal-lifecycle — 终端生命周期

场景: 恢复序列 等 4 项见证
  测试:
    过滤: test_restore_sequence_is_ordered_and_idempotent
    过滤: test_restore_rolls_back_on_partial_enter_failure
    过滤: test_terminal_guard_restores_mouse_capture
    过滤: test_signal_helper_dead_layer_stays_retired
    过滤: test_compact_pivot_overlay_scrolls_selection_into_view
    过滤: test_pivot_notice_positions_by_seq_beyond_preview_width
  假设 恢复序列：一次正常退出；以及备用屏进入失败；鼠标捕获守卫：一个协商的守卫模式；信号处理面：生产源码；布局与浮层：一个真实会话长度溢出浮层的选择器；以及一条首行超宽消息
  当 恢复序列：恢复；鼠标捕获守卫：进入并退出；信号处理面：扫描信号处理；布局与浮层：渲染
  那么 以下各条同时成立：
    - 恢复序列：恢复有序且幂等；进入失败时仍要恢复原始模式（回滚）
    - 鼠标捕获守卫：鼠标捕获随其余一起进入，并在退出时**恰好**禁用一次
    - 信号处理面：旧的辅助层保持退役状态（SIGHUP / stdin-EOF 干净退出面已重绑到生产处理）
    - 布局与浮层：选中项被滚进视野；pivot notice 按 pivot 块记录的 seq 定位（不按首行宽度）

### Rule: tui-markdown-extra — Markdown 与其余渲染面

场景: 标题层级 等 6 项见证
  测试:
    过滤: test_markdown_heading_hierarchy_levels
    过滤: test_markdown_table_emoji_presentation_width
    过滤: test_markdown_table_holdback_unclosed_off_screen_167
    过滤: test_markdown_table_holdback_unclosed_off_screen_214
    过滤: test_lsp_diagnostics_notice_shows_details
    过滤: test_lsp_diagnostics_notice_details_measured_with_indent
    过滤: test_lsp_diagnostics_notice_folds_for_legacy_event
    过滤: test_activity_compacting_label_in_activity_row
    过滤: test_minimal_tui_status_bar_shows_marker
    过滤: test_operator_stop_renders_as_stopped_by_request
    过滤: test_orphan_subagent_usage_is_silent
    过滤: test_status_bar_shows_ide_selection_range
  假设 标题层级：各级标题；表格 emoji 呈现宽度：一个含 `⚠`（U+26A0 + VS16）的单元格；未闭合表格的保留：一个在表格内部结束的流式源；LSP 诊断 notice：一条带 summary/preview 的诊断事件；以及一条 v17 时代没有这对字段的旧事件；活动行与状态栏：进入压缩阶段；一个 Minimal 会话；一次操作者停止；一条无主的子代理 usage
  当 标题层级：渲染；表格 emoji 呈现宽度：测量列宽；未闭合表格的保留：渲染；LSP 诊断 notice：渲染；活动行与状态栏：渲染
  那么 以下各条同时成立：
    - 标题层级：H1/H2 用亮色强调声部、H3+ 降一档，层级在去掉标记后仍成立
    - 表格 emoji 呈现宽度：它占**两格**——unicode-width 只算一格，按它排版会错位
    - 未闭合表格的保留：标记 `table_open`，让流式调用方保留半张表（否则会先渲染半张再重排）
    - LSP 诊断 notice：标题带严重度摘要、正文引用细节行（细节行以两格缩进绘制，所以高度测量必须含那段缩进—— 否则测量与绘制不一致）；旧事件折叠成单行 notice
    - 活动行与状态栏：压缩阶段用专用 spinner 文案替换已用时长；Minimal 标记挂在模式段之后；操作者停止渲染为 「按请求停止」而不是失败；无主的 usage 静默

场景: vault 面板键面 等 3 项见证
  测试:
    过滤: test_vault_panel_key_command_vocabulary_when_idle
    过滤: test_vault_panel_key_full_keyboard_while_unlocking
    过滤: test_at_mention_located_by_caret_not_by_buffer_tail
    过滤: test_second_at_carries_the_applied_prefix_as_drill
    过滤: test_question_preview_gating
  假设 vault 面板键面：空闲态与解锁行打开；@ 提及与钻取：光标位于缓冲区中间时输入 `@`；以及第二次按 `@`；提问预览门控：一个带预览选项的单选问题与一个多选问题
  当 vault 面板键面：按键；@ 提及与钻取：处理；提问预览门控：判定是否启用预览布局
  那么 以下各条同时成立：
    - vault 面板键面：空闲时只有小词汇（Enter 打开输入、`l` 锁定、Esc/Ctrl-C 关闭）；解锁行打开时**整个键盘** 作为口令输入透传
    - @ 提及与钻取：提及由光标定位而不是缓冲区尾部推导；第二次 `@` 把已应用的段作为钻取前缀带上
    - 提问预览门控：只有带预览选项的单选启用，多选不启用

### Rule: diff-parse-bounded — unified diff 解析与最小化

diff 预览要把工具结果里的 unified diff 解析成增删行再最小化重排。解析过松会把散文
当 diff 渲染（屏幕上出现假增删行），最小化做错会改变 diff 的语义（把两段互不相干的
hunk 合成一段）。

场景: 典型 unified diff 与非法输入 等 4 项见证
  标签: critical
  测试:
    过滤: parses_typical_unified_diff
    过滤: rejects_change_without_hunk_header
    过滤: rejects_plain_prose
    过滤: minimal_diff_splits_disjoint_hunks
    过滤: minimal_diff_rotation_agrees_with_lcs_count
    层级: 单元
  假设 一段典型 unified diff；一段缺 hunk 头的片段；一段纯散文；两段互不相干的 hunk
  当 解析并最小化
  那么 以下各条同时成立：
    - 典型 diff 解析出增删行
    - 缺 hunk 头与纯散文都被拒绝（不渲染成假增删行）
    - 不相干的 hunk 各自成段，不合并
    - 最小化的旋转与 LCS 计数一致

场景: 恰好八行不出下溢 等 1 项见证
  标签: critical
  测试:
    过滤: tier_rows_edge_case_exact_eight_lines_no_underflow
    层级: 单元
  假设 卡片内容恰好八行（折叠阈值的边界）
  当 计算行数
  那么 得到 8 行且不发生下溢（边界值不落进少一行的分支）

<!-- 来源: shadow-054 @ 文件提及展开 -->

### Rule: mention-token-grammar — `@` 提及的词法（REQ-SHADOW-054-TOKEN）

提及是**输入行本身**的语法，不是「最后一处 `@` 到行尾的猜测」。补全菜单与提交展开必须
共用这一份扫描，否则菜单认得的提及与提交点并入的文件会分叉：菜单补了 `@a b.md`，提交点
按空格切成两条路径。

三条边界：

- 转义只影响**路径解析**，不改写操作者所见：`\ ` 是路径内空格，`\@` 是字面 `@`，`\\` 是
  字面反斜杠。`file_insert_text` 因此写 `@a\ b.md` 而不是 `@"a b.md"`（引号会让同一行
  出现两种路径书写法，而提交点只认转义）。
- 裸词 `@handle`（既不含 `/` 也不含 `.`）不是路径——它是缩写引用，展开点必须跳过且不告警。
  这一条写进 token 结构（`looks_like_path`），因为把判据留在展开点会让两个消费者各写一份。
- `mentions_in` 返回**全部**提及，`at_mention_at` 返回光标所在的那一个；两者必须由同一个
  扫描产出，逐字节一致。

场景: 一行内多个提及按出现顺序返回（critical）
  标签: critical
  测试:
    过滤: test_mentions_in_returns_every_mention_in_order
    过滤: test_mentions_in_and_at_mention_agree_on_the_same_token
  层级: 单元
  假设 输入 `见 @a.rs 与 @b/c.rs 两处`
  当 取这一行的全部提及
  那么 返回两个提及，路径依次是 `a.rs`、`b/c.rs`，区间落在各自 `@` 到 token 末端；
    光标停在第一个提及内时 `at_mention_at` 给出的区间与 `mentions_in` 的第一项完全相同

场景: 转义让路径里的空格与 `@` 保持字面（critical）
  标签: critical
  测试:
    过滤: test_escaped_space_keeps_one_path
    过滤: test_escaped_at_is_literal
    过滤: test_escaped_backslash_is_literal
    过滤: test_bare_at_word_is_not_a_path
    过滤: test_mention_escape_round_trips_every_reserved_character
    过滤: test_unrecognised_backslash_stays_a_path_separator
  层级: 单元
  假设 输入 `@"my notes.txt"` 的转义写法 `@my\ notes.txt`；`@a\@b.md`；`@dir\\x.rs`；`@handle`；
    `@C:\Users\me\a.rs`（Windows 分隔符，`\U` 不在保留集内）
  当 取全部提及
  那么 第一条给出一条路径 `my notes.txt`；第二条给出路径 `a@b.md`；第三条给出 `dir\x.rs`；
    第四条被标记为不像路径（裸词），供展开点跳过而不告警；第五条原样保留反斜杠分隔符
    （只有空白、终止符、反斜杠与 `@` 需要转义）；补全应用写出的转义对每个保留字符都能读回同一路径

场景: 中文路径与全角空白同样是边界（critical）
  标签: critical
  测试:
    过滤: test_cjk_path_mention_spans_whole_path
    过滤: test_fullwidth_space_separates_mentions
  层级: 单元
  假设 输入 `@文档/设计.md 看看`；输入 `甲　@a.rs`（全角空格分隔）
  当 取全部提及
  那么 中文路径整段成为一个提及；全角空格同样终止前一个 token 并让 `@` 开启新提及

场景: 提及语法不吞普通文本
  测试:
    过滤: test_email_like_at_is_not_a_mention
    过滤: test_mentions_in_empty_line_is_empty
  层级: 单元
  假设 `mail me at a@b.com`；空行
  当 取全部提及
  那么 前者零提及（`@` 不在词首）；后者零提及

### Rule: ide-pill — 输入栏 IDE 缩略 pill

规则归属: REQ-SHADOW-049-PILL

IDE 选区此前只有页脚一处呈现：既不显眼，也无法在提交前撤销，误选的文本于是静默跟着下一条消息
进入模型上下文。pill 把同一份信息搬到操作者的视线焦点上，代价是它与正在打的字共用输入行。

三条约束由此而来，每条都对着一个具体的坏结果：

1. **pill 不进 `prompt` 缓冲区。** 它是渲染期虚拟前缀。一旦把它写进缓冲区，`/` 命令前缀、`@` 提及、
   skill 名与文件路径补全的扫描输入都会带上这段文字，`/co` 不再匹配 `/commit`，`@src` 不再匹配
   `src/` —— 一个显示装饰会把补全面整体打坏。这条是操作者明确的硬约束。
2. **pill 的宽度必须与光标投影共用同一个测量。** 光标是「缓冲区偏移 → 屏幕格」的投影，pill 占据
   row 0 的前若干格。两处各算一次，光标就会在带 pill 时整体左移——这正是历史上 132 那条
   「输入行消失 / 光标落到页脚」缺陷的同类。
3. **摘要行与 pill 都只描述事实。** 注入是否真的发生由 CLI 的提交收口决定；渲染面写「已附加」
   会在 `Handled` 路径上撒谎。

场景: 有 pill 时首行前缀顺序正确
  标签: critical
  测试:
    过滤: test_input_row_renders_pill_before_prompt
    层级: 单元
  假设 model.prompt = "解释一下" 且 IDE pill 为 `[⧉ 12 lines selected] `
  当 渲染一帧
  那么 首行形如 `❯ [⧉ 12 lines selected] 解释一下`——pill 紧跟在 `❯ ` 之后、缓冲区文本之前

场景: 无 pill 时渲染字节不变
  测试:
    过滤: test_input_row_unchanged_without_pill
    层级: 单元
  假设 model.prompt = "解释一下" 且没有 pill
  当 渲染一帧
  那么 首行仍是 `❯ 解释一下`（未接入 IDE 的会话逐字节不变）

场景: pill 的显示宽度计入光标投影
  标签: critical
  测试:
    过滤: test_caret_offset_accounts_for_pill_width
  假设 pill 为 `[⧉ 12 lines selected] `（22 格）与一个 4 格宽的 pill，prompt 分别为空与非空
  当 计算光标位置
  那么 光标列 = `❯ `(2) + pill 显示宽度 + 缓冲区内的格数；无 pill 时退化为原来的 2 + 格数
    （同一函数、同一宽度度量——不得在 pill 路径上另起一份计算）

场景: pill 宽度按显示格而非字符数
  测试:
    过滤: test_pill_width_counts_display_cells
  层级: 单元
  假设 pill 文本含 CJK（`[⧉ In 目录.rs] `，其中「目录」每字两格）
  当 计算 pill 显示宽度作为光标偏移量
  那么 按 unicode 宽度累加（CJK 两格），与渲染时实际占据的格数一致

场景: pill 长于行宽时截断而非溢出
  标签: critical
  测试:
    过滤: test_pill_truncated_to_row_width
  层级: 单元
  假设 终端宽度 20，pill 需要 26 格，prompt 非空
  当 渲染一帧
  那么 每一行都不超出 20 格（pill 被裁到只留一格给正文，且绘制与测量消费同一个裁剪结果），
    不 panic；正文不得被整行推掉

场景: 用户消息块跟随一行 dim 摘要
  标签: critical
  测试:
    过滤: test_user_block_renders_ide_summary_line
    层级: 单元
  假设 一条 `UserPrompt` 事件的 `display_text` 为「解释一下」且 `ide_summary` 为
    `⧉ main.rs 第 10-21 行 · 12 行`
  当 渲染一帧
  那么 原话块之后紧跟一行 dim 摘要；摘要为空时该行不存在（普通提示词零新增行）

场景: 摘要行计入测量与滚动
  标签: critical
  测试:
    过滤: test_ide_summary_line_counted_in_measurement_and_scroll
    过滤: test_ide_summary_wider_than_pane_measures_its_wrapped_rows
  层级: 单元
  假设 一条带摘要的用户块；以及同一个块在窄到摘要必须换行的终端上
  当 测量该块高度、并滚动到底
  那么 测量高度包含摘要那一行（测量 = 绘制，否则滚动边界会少一行）；摘要宽于面板时按换行后的
    行数计入——它被画进会换行的时间线 Paragraph，按一行计数同样会让滚动边界偏短

场景: 页脚不再渲染 IDE 段
  标签: critical
  测试:
    过滤: test_footer_has_no_ide_segment
    过滤: test_status_bar_shows_ide_selection_range
  层级: 单元
  假设 IDE 缓存里有选区快照、model 也不再携带任何 IDE 页脚字段
  当 渲染一帧
  那么 页脚拼接文本不含 `ide:`，任何位置都不出现文件名与行范围的组合
    （该信息只由输入栏 pill 与 `/ide` 承载）。两条见证各守一面：
    `test_status_bar_shows_ide_selection_range` 是该规则的**反向**——它沿用了
    pill 之前那份合约的测试名，断言从「显示 `ide: file.rs:10-15`」翻转为
    「页脚不含该段」；`test_footer_has_no_ide_segment` 守另一面：pill 正在显示时
    也不得漏进页脚。测试名不改，是为了让历史读者能一眼看到这条规则的翻转。

场景: pill 丢弃后渲染立刻消失
  测试:
    过滤: test_ide_pill_cleared_rerenders_without_prefix
  假设 首帧带 pill，随后 model.ide_pill 置空
  当 再渲染一帧
  那么 首行回到 `❯ 解释一下`，且光标列随之左移相应格数（同一帧内 pill 与光标同步）
