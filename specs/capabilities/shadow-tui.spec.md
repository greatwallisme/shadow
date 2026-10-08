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
