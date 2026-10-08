spec: task
name: "shadow-050-m1r4-tui-wiring"
inherits: project
tags: [m1, review-fix, tui, done]
depends: [shadow-010-tui-framework, shadow-011-tui-env-adaptation]
estimate: 1.5d
---
## 意图

处置 M1 第四轮评审发现的 TUI 接线缺陷（VER-25/I6，全部 CONFIRMED）。核心问题：裸 `shadow` 交互模式从不构建
AgentLoop、从不订阅实时事件源，模型只在恢复历史后静态渲染，无输入捕获/无 provider，流式 TUI 非功能（010 合约空真）；
011 环境协商层（`TermContext`/`TerminalGuard`/`install_signal_loop`）在生产零调用者，CLI 硬编码 raw mode +
EnterAlternateScreen + TrueColor 且只查 stdin/stdout is_terminal，忽略 TERM/NO_COLOR/tmux；无 RAII 终端恢复
（panic/kill 后终端遗留 raw 态）；Ctrl-C 在 raw 模式清除 ISIG 后作为被忽略的 key event，无法退出；
`TextBuffer::push_delta` 丢内部空行（`"a\n\nb"` 渲染为 `"a\nb"`）；`Model::apply` 忽略 `TextDelta.index` 按到达序拼接；
`Model::scroll` 无上界致空白窗格；`push_line` 用 `Vec::remove(0)` O(n)。修复后交互模式具备真实对话能力、
终端协商与信号处理接线、渲染保真。

## 已定决策

- 交互模式构建 AgentLoop：接入实时事件订阅（provider 流 + 工具执行），模型随事件更新并重绘；输入捕获为 prompt
  缓冲区支持提交对话
- CLI 走 shadow-tui env 协商：`TermContext` 判定模式（含 TERM/NO_COLOR/tmux），`TerminalGuard` RAII 恢复终端
  （覆盖 panic unwind），`install_signal_loop` 接线信号处理
- Ctrl-C 显式处理：恢复终端并中断当前操作（或退出），不再是被忽略的 key event
- `TextBuffer` 保留内部空行（空段打开新行）
- `Model::apply` 按 `TextDelta.index` 排序拼接
- `Model::scroll` 上界 clamp 到内容行数
- `push_line` 改 `VecDeque` 或等价 O(1) 淘汰

## 边界

### 允许修改
- crates/shadow-cli/src/interactive.rs
- crates/shadow-tui/src/render/mod.rs
- crates/shadow-tui/src/render/diff.rs
- crates/shadow-tui/src/env/mod.rs
- crates/shadow-tui/src/env/lifecycle.rs
- crates/shadow-tui/src/env/signal.rs

### 禁止做
- 不把业务决策逻辑写入 TUI 层（TUI 只订阅渲染）
- 不引入无界渲染缓冲（保留既有行数上限）
- 不改变 ratatui 渲染主循环为阻塞轮询

## 完成条件

### Rule: interactive-agent-wired — 交互模式具备对话能力

场景: 交互模式可提交 prompt 并收到流式回复（critical）
  标签: critical
  测试:
    过滤: test_interactive_agent_loop_wired
    层级: 集成
  假设 提供脚本化 provider
  当 在交互模式输入 prompt 并提交
  那么 模型收到事件并在 stdout 渲染流式回复（非静态空屏）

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

## 排除范围

- TUI 工具卡片/diff 的视觉样式调整（合约 010 既有行为）
- 非交互 headless 输出格式