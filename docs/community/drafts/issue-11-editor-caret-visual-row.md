# 编辑器 ↑/↓ 在软换行长段中不移动光标，误触历史切换并覆盖输入

## 环境信息

- shadow 版本 / commit：master `85e97d5e`
- 终端：任意（Windows Terminal + Git Bash、iTerm2 等均可复现）
- 涉及 crate：shadow-cli（interactive/input、editing）

## 复现步骤

1. 在输入框粘贴/输入一段无显式换行的长文本（超过输入框宽度，软换行为多个视觉行；中文长段落最常见）。
2. 按 ↑ 或 ↓ 尝试把光标移到上一/下一视觉行。

## 期望行为

↑/↓ 在输入缓冲区的视觉行之间移动光标；只有光标已在缓冲区首个/末个视觉行时，↑/↓ 才回落到历史切换。

## 实际行为

↑/↓ 不移动光标，而是触发历史切换，当前输入被历史条目**整缓冲区替换**，正在编辑的内容丢失。

## 根因

`crates/shadow-cli/src/interactive/router.rs:184-199`：↑/↓ 的光标/历史判定只认**硬换行**——`prompt[..caret].contains('\n')` / `prompt[caret..].contains('\n')`。软换行（显示宽度折行）产生的视觉行对判定不可见：单硬行的长段落里判定恒为 false，↑/↓ 恒路由到 HistoryPrevious/HistoryNext。历史切换是破坏性的：`prompt.replace_text` 整缓冲区替换、光标落尾（`crates/shadow-cli/src/interactive/input/editor.rs:193-228`）。

次要：即便有显式换行，`caret_up/down` 按字节列保持目标位置（`crates/shadow-cli/src/editing.rs:178-200`），而渲染按显示宽度折行（`shadow-tui/src/render/mod.rs:89-112`），CJK 内容下上下移动后视觉列漂移。

←/→ 逐字符移动光标正常（`router.rs:337-344`），问题仅在纵向。

## 修复方案

把 ↑/↓ 的判定与移动从「硬行」升级为「视觉行」：

1. shadow-tui 导出「输入缓冲区视觉行布局」辅助：按显示宽度折行、输出每个视觉行与字节偏移的映射——复用渲染侧已有的折行与映射逻辑（`wrap_cells_prefix`、`caret_at_offset`，`render/mod.rs:89-112,230-312`），保证编辑器折行与显示折行同源。
2. `router.rs` 判定改为「光标所在视觉行是否存在前/后视觉行」，存在则路由 CaretUp/Down，否则保持既有 HistoryPrevious/Next 回落（输入为空或已在首/末视觉行时历史切换行为不变）。
3. `editing.rs` `caret_up/down` 的目标列从字节列改为显示列，落点用第 1 步的映射计算，消除 CJK 视觉漂移。

## 落点判断

- 影响 crate：shadow-tui（导出布局辅助）、shadow-cli（router 判定 + editing 移动）。
- 冻结表面：不触碰（编辑器键位语义不变，只修正路由判定与列保持方式）。
- 缓存前缀：不触碰。
- 三平台：纯文本布局计算，无平台差异。

## 验收设想

1. 软换行多视觉行长段中按 ↑/↓，光标移到上/下一视觉行的同显示列（具名测试，CJK 与 ASCII 混排各一）。
2. 光标在缓冲区首/末视觉行时 ↑/↓ 仍走历史切换（既有行为回归测试）。
3. 历史切换不误伤：多硬行文本在硬行间 ↑/↓ 移动光标（既有 `caret_up/down` 行为保留，列按显示列断言）。
