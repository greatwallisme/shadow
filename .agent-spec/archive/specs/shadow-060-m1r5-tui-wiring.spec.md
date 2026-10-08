spec: task
name: "shadow-060-m1r5-tui-wiring"
inherits: project
tags: [m1, review-fix, tui, done]
depends: [shadow-010-tui-framework, shadow-011-tui-env-adaptation, shadow-050-m1r4-tui-wiring]
estimate: 2d
---
## 意图

处置 M1 第五轮评审发现的 TUI 渲染与环境适配缺陷（6 项，全部 CONFIRMED）。核心问题：scroll 上界 clamp 按
未换行行数（3000 字符单行卷到 ~79 行但 max scroll=0 无法滚到底；短内容又 clamp 过大露空行）；无自动跟随
（scroll 停留 0，新流式行加在可见区外 → 长回复用户只见静止窗）；TextBuffer 只限行数不限单行长度（无换行
100MB 流 → 单 String 无界 + 每帧全量 re-wrap → OOM/多秒帧）；tool_cards 无界 Vec 无淘汰（对照 5000 行/200
通知 cap）→ 内存线性增长 + ToolResult 查 O(n)；`mode()` 只看 stdout TTY + TERM 忽略 stdin_tty（已活接线）→
`shadow < input.txt` 进全 TUI 闪退/raw 失败而非降级 Plain；diff classify 先查 `+++`/`---` 文件头再查单
`+`/`-` → 内容以 `++`/`--` 开头的变更行标 Other（不染色不计 has_change），此类 diff 预览整个丢弃。修复后
滚动/跟随正确、行与卡片有界、非交互 stdin 降级、diff 分类正确。

## 已定决策

- scroll 上界改为基于换行后的行高：`max = wrapped_height.saturating_sub(viewport)`（不超内容、不漏内容），
  与 ratatui .scroll 行为一致
- 自动跟随：渲染循环检测用户是否手动滚动；未手动滚动时随新 TextDelta 自动滚动到底部
- TextBuffer 单行长度上限（如单行超限截断并在行尾标注），无换行长流不累积无界 String；re-wrap 只对可见区
- tool_cards 加上限（如与 notices 同级 200 或可配置），超限淘汰最旧；ToolResult 查找改为索引或 HashMap 降 O(n)
- `mode()` 纳入 `stdin_tty`：stdin 非 TTY 时降级 Plain/Headless，不进 raw mode/alternate screen
- diff classify 先判单 `+`/`-` 标记，再判 `+++`/`---` 文件头（内容以 `++`/`--` 开头的变更行正确标
  Add/Remove）

## 边界

### 允许修改
- crates/shadow-tui/src/render/mod.rs
- crates/shadow-tui/src/render/diff.rs
- crates/shadow-tui/src/env/mod.rs
- crates/shadow-cli/src/interactive.rs（如跟随判定/滚动状态需在交互侧配合）

### 禁止做
- 不把决策/策略逻辑写入 TUI（TUI 只渲染不决定，合约 010 定义）
- 不改变终端恢复/raw mode 生命周期语义（合约 011/050 定义）
- 不改变 TextBuffer 既有 5000 行淘汰阈值与空行保留行为（合约 050 定义）

## 完成条件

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

## 排除范围

- 终端恢复/raw mode/signal 生命周期（合约 011/050 覆盖）
- ratatui 布局/尺寸计算整体重构（合约 010 覆盖）
- TextBuffer 5000 行淘汰阈值调整（合约 050 定义，不变）