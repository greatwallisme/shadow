# TUI 摘要类文案按字符数截断，CJK 宽字符下显示宽度翻倍导致卡片行错乱

## 环境信息

- shadow 版本 / commit：master `85e97d5e`（更早版本同样存在）
- 终端：任意支持 CJK 的终端（Windows Terminal + Git Bash、iTerm2、tmux 均可复现）
- 涉及 crate：shadow-tui、shadow-cli（interactive）

## 复现步骤

1. 执行一个会产生较长中文输出的工具调用（例如让 agent 读一个中文为主的文件后产出摘要）。
2. 观察工具结果折叠卡摘要行、task 卡头描述、rewind/compact 选择器预览行。

## 期望行为

摘要行按显示宽度截断，中英文都不超过面板宽度，不产生二次换行错乱。

## 实际行为

摘要按字符数截断。CJK 每字占 2 显示格，实际渲染宽度可达上限的 2 倍，超出面板宽度后由 ratatui 二次换行，卡片行错乱、截断失效。

## 根因

unicode-width 已正确接入 wrap、光标投影、页脚、markdown 表格等热路径（`shadow-tui/src/render/mod.rs:89-112,230-312,9114`、`markdown.rs:592-625`）。漏网的是按字符数截断的三处：

1. `crates/shadow-tui/src/render/mod.rs:1066-1073` — `truncate(text, max_chars)` 用 `chars().count()` 比较、`chars().take()` 截取。消费点：
   - `mod.rs:951` 工具结果折叠卡摘要（`MAX_SUMMARY_CHARS = 80`，mod.rs:40）
   - `mod.rs:3143-3150` task 卡头 `description_digest`
2. `crates/shadow-cli/src/interactive/commands.rs:478` — rewind/compact 选择器 `pivot_preview` 截 60 字符。

仓库已有宽度感知实现 `truncate_to_width`（`render/mod.rs:9619-9632`），页脚与排队预览已在用，上述摘要路径未接入。

## 修复方案

三处消费点统一切换到 `truncate_to_width`（按显示宽度截断），`truncate()` 实现改为委托 `truncate_to_width` 以消除按码点截断的入口。涉及 shadow-tui 与 shadow-cli 两个 crate，不触碰缓存前缀与冻结表面。
