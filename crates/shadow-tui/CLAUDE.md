# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-tui — ratatui 块流 TUI 框架与终端适配（合约 010/011）

两个关注点严格分离：

## 模块

- `render/`（010）— 把 `shadow-protocol` 事件流投影为屏幕状态：流式文本、可折叠工具调用卡片、
  diff 预览。**无业务逻辑**；通过 `ratatui::backend::TestBackend` 无真实终端即可全量测试。
  渲染健壮性：渲染异常降级为 notice，不 panic
- `env/`（011）— 终端环境适配：TTY 检测、颜色协商、`TERM`/`NO_COLOR` 降级、stderr 路由、
  raw-mode / alternate-screen 生命周期、信号处理（SSH/tmux/CI 等环境鲁棒性）
- `error.rs` — 类型化错误

## 边界

- TUI 只订阅类型化 `Event` 并渲染，**从不决策**；业务逻辑在 `shadow-core`
- 不得发明事件词汇表（单源 `shadow-protocol`）

## 验证

```bash
cargo test -p shadow-tui
cargo clippy -p shadow-tui --all-targets
agent-spec lifecycle --code crates/shadow-tui specs/shadow-010-tui-framework.spec.md
```
