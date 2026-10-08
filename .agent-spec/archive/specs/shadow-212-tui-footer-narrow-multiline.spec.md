spec: task
name: "状态栏窄屏多行折行：footer 丢弃式降档废除，任何宽度全分段可见"
inherits: project
tags: [tui, footer, render, layout, fix, done]
depends: []
estimate: 0.5d
---

## 意图

TUI 状态栏（footer）当前是单行渲染，宽度不足时按阶梯**整段丢弃**：turn/hit/tokens/branch
只在 ≥80 列出现、effort 与 provider 全名只在 ≥40 列出现、permission mode 只在 ≥25 列出现、
hint 全文放不下降级为 `!` 甚至消失（131/154/182/205 四代契约叠加的丢弃式降档）。
用户裁定窄屏「只显示部分内容」是缺陷：改为**贪心折行多行显示**——分段按固定顺序连排，
一行放不下整体换行，任何宽度下全部分段可见；宽屏（单行放得下全部）显示与现状逐字节一致。

## 已定决策

- 折行形态=贪心折行 [2026-09-19 用户定夺]：分段为原子折行单位（分段永不从中间切开），
  分段连同其前导分隔符一起跟随换行；一行放不下整体移到下一行
- 降档阶梯全废除 [2026-09-19 用户定夺]：删除 `STANDARD_BREAKPOINT`/`NARROW_BREAKPOINT`/
  `MODE_FLOOR_WIDTH` 三常量及全部分支；所有宽度统一全格式——`model·provider` 全名、
  ctx 一位小数（compact 整数/`<1%` 形态随 154 降档语义一并废除）、`·` 分隔（窄屏单空格
  退化废除）、hint 全文（`!` 阶梯废除）、mode/effort/minimal 标记常驻（mode <25 丢弃与
  minimal 标记定价让位废除）
- 分段顺序=现单行序不变：mode · [minimal] · effort · hint · (3 空格 face gap) ·
  [dreaming...] · model · ctx · turn · hit · tokens · branch；宽屏逐字节与现状一致
  （face gap 仅在同一行内状态面与统计面之间出现，折行边界处不产生行首缩进或行尾悬挂空白段）
- 折行正确性硬规则：任何行显示宽度 ≤ 终端宽；行首永不出现 `·` 分隔符；行尾永不悬挂
  `·` 分隔符；无分段时折行不产生空行
- 布局：footer 区高度=折行行数（动态），计入 chrome 公式；content_height `.max(1)` 兜底
  不变；footer 行数增加时 content 面相应收缩
- 退化面（契约声明，不做特殊处理）：极端矮终端（footer 需要的行数超过 屏高−header−sep−
  content 最低 1 行）footer 低位行被物理裁剪；单分段自身宽于终端宽（如 <20 列的长
  model·provider）该段独占一行、超出部分被终端裁剪——两者均为终端物理放不下的退化形态，
  不引入字符级硬切
- 折行由分段单源控制：禁止用 `Paragraph::wrap` 字符级自动折行实现（字符级 wrap 会切碎
  分段且 trim 语义不可控）
- 颜色语义不变：never 红、dreaming 黄、ctx >90% error / >70% warn、effort/minimal/hint
  dim、model accent——跨折行保持

## 边界

### Allowed Changes
- crates/shadow-tui/**
- specs/shadow-212-tui-footer-narrow-multiline.spec.md

### 禁止做
- 不改 header 行与 content 面渲染逻辑（非 footer 面）
- 不改 shadow-core / shadow-cli / shadow-protocol（纯 TUI 渲染面，零事件词汇变更）
- 不新增 cargo 依赖
- 不改 permission_mode/effort 标签词汇与颜色映射（只改布局与折行）
- 不用 Paragraph::wrap 字符级自动折行实现 footer
- 不改 completion overlay 与模态 overlay 的绘制面

## 排除范围

- header 行的宽度适应（另一渲染面，现状不在本合约）
- WebUI/server 会话界面（无此降档面）
- /status 面板与 help overlay 内容（不折行面）

## 完成条件

场景: 宽屏单行逐字节不变
  测试:
    过滤: test_footer_wide_single_line_unchanged
    层级: 单元
  假设 120 列终端与满配状态（mode/effort/hint/model/ctx/turn/hit/tokens/branch 全有）
  当 footer 渲染完成
  那么 footer 恰 1 行且内容与现单行格式逐字节一致（含 3 空格 face gap 与 · 分隔）

场景: 窄屏折行后全分段可见
  测试:
    过滤: test_footer_narrow_wraps_all_segments_visible
    层级: 单元
  假设 30 列终端与满配状态
  当 footer 渲染完成
  那么 mode、effort、hint、model·provider、ctx、turn、hit、tokens、branch 每段都出现在 footer 区域拼接文本中且 footer 多于 1 行

场景: 折行不切碎分段
  测试:
    过滤: test_footer_wrap_keeps_segments_atomic
    层级: 单元
  假设 30 列终端与满配状态
  当 footer 折行完成
  那么 每个分段完整出现在恰好一行内（无分段跨行断裂）

场景: 行首行尾无分隔符
  测试:
    过滤: test_footer_wrap_no_dangling_separator
    层级: 单元
  假设 15 列与 30 列终端
  当 footer 折行完成
  那么 每行 trim 后不以 "·" 开头也不以 "·" 结尾

场景: 折行行宽不超终端宽
  测试:
    过滤: test_footer_lines_never_exceed_width
    层级: 单元
  假设 15/30/45/80/120 列采样终端
  当 footer 折行完成
  那么 每行显示宽度不大于终端宽

场景: 折行保持分段顺序
  测试:
    过滤: test_footer_wrap_preserves_segment_order
    层级: 单元
  假设 30 列终端与满配状态
  当 对比 120 列单行的分段顺序
  那么 各分段首次出现顺序与单行序一致

场景: 25 列以下 mode 不再消失
  测试:
    过滤: test_footer_mode_visible_below_old_floor
    层级: 单元
  假设 20 列终端与 ask 模式
  当 footer 渲染完成
  那么 mode 段可见（旧 MODE_FLOOR_WIDTH 25 之下仍显示）

场景: 40 列以下全格式不再降档
  测试:
    过滤: test_footer_full_format_below_narrow_breakpoint
    层级: 单元
  假设 30 列终端且有 turn 事件
  当 footer 渲染完成
  那么 provider 后缀在 model 段内且 ctx 为一位小数形态（旧 NARROW_BREAKPOINT 40 之下不降档）

场景: 80 列以下统计段不再消失
  测试:
    过滤: test_footer_stats_visible_below_standard_breakpoint
    层级: 单元
  假设 60 列终端与满配状态
  当 footer 渲染完成
  那么 turn、hit、tokens 三段可见（旧 STANDARD_BREAKPOINT 80 之下仍显示）

场景: hint 全文不再降级
  测试:
    过滤: test_footer_hint_full_text_at_narrow
    层级: 单元
  假设 30 列终端且回合运行中
  当 footer 渲染完成
  那么 "esc to interrupt" 全文可见且无 "!" 单字降级形态

场景: minimal 标记常驻不再让位
  测试:
    过滤: test_footer_minimal_marker_always_visible
    层级: 单元
  假设 20 列终端与 Minimal 剖面
  当 footer 渲染完成
  那么 minimal 标记可见（旧定价让位语义废除）

场景: footer 增行时 content 面相应收缩
  测试:
    过滤: test_footer_extra_rows_shrink_content_pane
    层级: 单元
  假设 同一满配模型分别在 120 列与 30 列渲染
  当 draw 完成
  那么 两帧 content 面高度差等于两帧 footer 行数差

场景: 极矮终端低位行裁剪不 panic
  测试:
    过滤: test_footer_extreme_short_frame_no_panic
    层级: 单元
  假设 20 列 × 5 行终端（退化面）
  当 draw 完成
  那么 渲染不 panic 且无残留警告

场景: 空分段不产生空行
  测试:
    过滤: test_footer_no_empty_rows_when_segments_absent
    层级: 单元
  假设 idle 默认状态（无 hint、无 dreaming、无 branch）
  当 30 列 footer 折行完成
  那么 footer 行数等于实际折行数且无空白行

场景: never 模式警示色跨折行保持
  测试:
    过滤: test_footer_never_mode_color_preserved
    层级: 单元
  假设 30 列终端与 never 模式
  当 footer 折行完成
  那么 mode 段 span 保持警示红色且其他段颜色映射不变

场景: dreaming 段参与折行
  测试:
    过滤: test_footer_dreaming_segment_wraps
    层级: 单元
  假设 30 列终端且 dreaming 活跃与满配状态
  当 footer 折行完成
  那么 "dreaming..." 段完整可见且颜色为黄色
<!-- lint-ack: error-path — 折行正确性场景（原子性/无悬挂分隔/行宽上限/空分段/退化面）即本合约的异常路径主体，2 个 happy path 对 14 个边界场景已失衡于异常侧 -->
<!-- lint-ack: decision-coverage — 贪心折行/降档废除/布局动态高度/退化面/禁字符级折行五条决策的可观测场景实际存在（原子=test_footer_wrap_keeps_segments_atomic、降档=mode/full_format/stats/hint/minimal 五条 below-floor 场景、布局=test_footer_extra_rows_shrink_content_pane、退化=test_footer_extreme_short_frame_no_panic、单源=折行正确性硬规则场景组），匹配器只扫决策首行 backtick 与场景步骤文本，这五条决策头为中文陈述句无反引号锚词故未命中 -->
