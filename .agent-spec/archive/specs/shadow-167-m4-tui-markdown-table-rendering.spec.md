spec: task
name: "shadow-167-m4-tui-markdown-table-rendering"
inherits: project
tags: [m4, review-fix, tui, markdown, done]
depends:
  - shadow-131-m4-tui-visual-overhaul
estimate: 0.5d
---

## 意图

处置用户实测 finding（2026-08-25 findings.md「TUI界面新问题」第一条）：TUI 无法
渲染 Markdown 表格。根因实锤——`crates/shadow-tui/src/render/markdown.rs`
LineBuilder 的 `Tag::TableHead | Tag::TableRow | Tag::TableCell` start 分支一律
`close_line()`，每个 Text 事件进通用行流，导致每个单元格独占一行：源
`| a | b | / |---|---| / | 1 | 2 |` 渲染成 `a\nb\n1\n2`，`|` 分隔与列结构
全部丢失。本合约把表格事件流重塑为「行缓冲 + 整行渲染」：单元格文本在表格态
累积，行完成时渲染 `| c1 | c2 |` 管道行，表头后补 `| --- | --- |` 分隔行。

## 已定决策

- 表格态内联累积：`table_depth > 0` 时 Text/Code 追加进当前单元格缓冲、
  SoftBreak/HardBreak 折叠为单空格（单元格是行内一个逻辑单元，不换行），
  行内加粗/斜体/链接标记折叠为纯文本——表格单元格以结构可读优先，不保内联样式
<!-- lint-ack: decision-coverage — 由单元格同行渲染场景覆盖 -->
- 整行渲染时机：pulldown-cmark 的数据行以 `End(TableRow)` 闭合、但**表头行的
  单元格以 `End(TableHead)` 直接闭合（不包 TableRow）**——两个 End 都必须触发
  整行渲染；`Start(TableHead)` 置表头标记，表头行渲染后追加
  `| --- | --- |` 分隔行使表格读作表格
<!-- lint-ack: observable-decision-coverage — 由表头分隔行场景覆盖 -->
- 行缓冲生命周期：`Start(TableRow)`/`Start(TableCell)`/`Start(Table)` 各自
  清空对应缓冲（行/单元格/整表三级），残留缓冲不跨行跨表泄漏
- holdback 语义不动：`source_ends_in_table` 源级判定与 `table_open` 输出保持
  131 已定决策，本合约只改表格行的内容形状

## 边界

### 允许修改
- crates/shadow-tui/src/render/markdown.rs

### 禁止做
- 不改 `source_ends_in_table` 的 holdback 判定语义（131 面不动）
- 不做列宽对齐（各行列宽 padding 是视觉打磨，另行定夺；本合约钉结构正确性）
- 不改非表格事件的处理路径（标题/列表/引用/代码块行为零变化）

## 完成条件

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

## 排除范围

- 列宽对齐与表格样式（颜色/边框）打磨
- table_open 的流式消费接线（调用方何时采用 holdback 另立）
