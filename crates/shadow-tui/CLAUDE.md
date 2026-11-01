# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-tui — ratatui 块流 TUI 框架与终端适配（合约 010/011）

两个关注点严格分离：

## 模块

- `render/`（010）— 把 `shadow-protocol` 事件流投影为屏幕状态：流式文本、可折叠工具调用卡片、
  工具卡三态（219：queued=静态 `◌` 不闪 / running=闪烁 / 终态，起跑靠 `tool_call_started` fold；
  结果卡头行尾耗时段 `· 1.5s`，有值才显），
  diff 预览、`AskUserQuestion` 全屏问题对话框（`render/question.rs`，contract 189：`QuestionView`
  纯视图状态 + `QuestionKey` 单源键处理——含 Other 行空格/数字/粘贴（IME 整段提交）捕获；作答组装在 `shadow-core`
  的 `build_outcome` 单源，本层只投影 `raw_answers`），
  vault 只读卡与遮蔽解锁面板（`draw_vault_panel_overlay` 浮层 + `/vault` 路由：锁定/解锁/
  条目三面 + `VaultPanelKey` 键盘词汇；口令逐键回显 `*`，字符零入编辑行/回滚缓冲/会话
  日志）。**无业务逻辑**；通过
  `ratatui::backend::TestBackend` 无真实终端即可全量测试。
  渲染健壮性：渲染异常降级为 notice，不 panic。footer 命中率段只投影 core 快照
  （`UiStats.cache_hit`）：cache break 时 hit 塌落为真实值是 core 侧既定语义
  （2026-10-14 修订：破坏即折叠稳态窗，晚一个调用可观测的物理滞后除外），
  数值源在 core 折叠逻辑、不在本层——定谳见 `crates/shadow-core/CLAUDE.md`
  「已知设计语义」节
- `env/`（011）— 终端环境适配：TTY 检测、颜色协商、`TERM`/`NO_COLOR` 降级、stderr 路由、
  raw-mode / alternate-screen 生命周期、信号处理（SSH/tmux/CI 等环境鲁棒性）
- `error.rs` — 类型化错误

## 边界

- TUI 只订阅类型化 `Event` 并渲染，**从不决策**；业务逻辑在 `shadow-core`
- 不得发明事件词汇表（单源 `shadow-protocol`）

## 依赖

- `shadow-protocol`（事件类型单源）与 `shadow-core`（`tools::QueuedPrompts`
  排队输入的纯视图投影，`render/mod.rs` 持有类型不调业务）——shadow-core 依赖边
  为 213 子代理实时视图时期加入，早先「TUI 仅依赖 protocol」的分层结论已过时
  （第三方复审 2026-10-07 NT-1 记档）

## 验证

```bash
cargo test -p shadow-tui
cargo clippy -p shadow-tui --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-tui.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-tui.spec.md   # 跨 crate 一律 --code .
```

## tmux 实机 TUI 调试法（不依赖用户截图）

TestBackend 探针无法复刻真实终端的尺寸/折叠行为时，用 tmux 直接跑真二进制并程序化观察：

```bash
# 1) 开一个与用户尺寸一致的 detached 会话（示例 133 列 x 42 行）
tmux new-session -d -s shadowdbg -x 133 -y 42
# 2) 在其中启动 shadow（stderr 重定向到文件以接收调试插桩）
tmux send-keys -t shadowdbg "env DEEPSEEK_API_KEY=... SHADOW_TRUST_PROJECT=1 ./target/release/shadow 2>/tmp/dbg.log" Enter
# 3) 提交任务 / 裁决审批框（y/a/n 均为无换行单键）
tmux send-keys -t shadowdbg "任务描述" Enter
tmux send-keys -t shadowdbg "y"
# 4) 抓取真实屏幕状态（任意时刻）
tmux capture-pane -t shadowdbg -p
# 5) 结束后清理
tmux kill-session -t shadowdbg
```

要点：
- **必须用刚构建的二进制**——复验前重新 `cargo build --release -p shadow-cli`，
  旧二进制会让插桩/修复看起来「没生效」（本轮实测踩坑）。
- 渲染类插桩走 `eprintln!` 到重定向文件；抓屏用 `capture-pane -p`，
  CJK 字符在 buffer 里以「字+空格」形态出现，grep 断言要按「字 分」带空格形态。
- ask 审批框会阻塞回合，循环 `grep Yes, proceed` + 注入 y 直到回合完成。
