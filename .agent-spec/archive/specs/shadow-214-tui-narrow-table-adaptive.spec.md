spec: task
name: "TUI 窄屏表格自适应重排"
inherits: project
tags: [tui, markdown, table, width, done]
depends:
  - shadow-131-m4-tui-visual-overhaul
  - shadow-167-m4-tui-markdown-table-rendering
  - shadow-185-m5-tui-viewport-rendering
estimate: 1d
---

## 意图

markdown 表格网格当前按内容固有显示宽一次性成形（`draw_table` 无宽度输入），是渲染管线中
唯一不看终端宽度的内容：固有宽超过视口宽时绘制层 Paragraph 软折行把每条网格行撕成多段、
边框逐行漂移且行高膨胀。本合约给表格建立宽度感知重排：窄屏（固有显示宽大于可用宽）时
列收缩、单元格在框内折行，宽屏输出逐字节不变。修复面仅 Assistant markdown 块
（`render_markdown` 生产调用只有测高与绘制两处），是合约 167 网格语义的窄屏延伸。

## 约束

- 宽屏（表格固有显示宽不大于可用宽）时输出与既有 draw_table 网格逐字节相同
- 窄屏时每条数据物理行以 │ 开始以 │ 结束，且每条输出行显示宽不大于可用宽
- 折行后 内容零丢失，且各格折行段去空白拼接与源单元格文本一致
- 测高 block_rows 与屏上绘制用同一渲染函数与同一宽度，物理行数逐行一致

## 已定决策

- `宽屏` 路径：`render_markdown(source)` 无宽签名保留，语义等于「不收缩」；既有网格单测
  不改断言原样通过，成为宽屏逐字节守卫
- `render_markdown_with` 增加可用宽参数；绘制路径
  `markdown_lines` 携带视口内容宽，测高路径 Assistant 臂以同一宽度调用
- `列收缩`：赤字按各列最大内容显示宽比例分摊（大列多缩），每列内容区下限 1 显示格
- `折行`：单元格按列显示宽在框内折行，每条物理行都是完整 `│ … │` 边框行；逻辑行物理行数
  取各格折行数的最大值，短格空缺段补等宽空白
- `CJK`：列测量与折行断点统一用 unicode_width 显示宽，折行边界不劈开双宽字符
- `词边界`：英文单词在空格边界折行优先，无空格超长串按显示宽硬断
- `缓存`：Assistant 块 markdown 渲染缓存按宽度键控，宽度变化后以新宽度重渲
- `参差行`：列数不足的数据行缺失列位渲染等宽空白格（行宽与规则行一致）
- `底线`：每列收缩至 1 显示格仍放不下（可用宽小于 3 乘列数）时保持每列 1 格的完整网格，
  不另设降级形态（用户定夺 2026-09-20 A 案，无键值兜底）
- `holdback`：`source_ends_in_table` 流式扣留语义不变

## 边界

### Allowed Changes
- crates/shadow-tui/src/render/markdown.rs
- crates/shadow-tui/src/render/mod.rs
- specs/shadow-214-tui-narrow-table-adaptive.spec.md

### Forbidden
- 不得引入新 cargo 依赖，不得引入 ratatui Table widget（保持块流自绘网格）
- 不得改变合约 131 的流式 holdback 语义与 palette 单源注入
- 不得破坏合约 185 测高与绘制同源纪律
- 不得修改 user / reasoning / notice / 工具卡的渲染路径
- 不得让宽屏路径输出与既有网格产生任何字节差异

## 排除范围

- 工具卡与子代理视图的表格显示（两者不渲染 markdown 表格，不在影响面）
- 水平滚动查看宽表
- 极限窄屏的键值块等降级形态

## 完成条件

场景: 宽屏表格网格逐字节不变
  标签: critical
  测试:
    过滤: test_markdown_table_wide_width_byte_identical
    层级: 单元
  假设 表格固有显示宽不大于可用宽
  当 以可用宽 200 调用 render_markdown_with 渲染与 render_markdown 相同的表格源
  那么 两者输出行与既有 draw_table 网格逐字节相同

场景: 既有网格几何测试原样通过
  测试:
    过滤: test_markdown_table_renders_as_ruled_grid
    层级: 单元
  假设 合约 167 既有网格单测不改断言
  当 跑 cargo test -p shadow-tui test_markdown_table_renders_as_ruled_grid
  那么 测试通过

场景: 窄屏每条物理行都是完整边框行
  测试:
    过滤: test_markdown_table_narrow_rows_all_bordered
    层级: 单元
  假设 固有显示宽约 60 的三列表格源
  当 以可用宽 40 渲染
  那么 每条输出行显示宽不大于 40
  并且 每条数据物理行以 │ 开始以 │ 结束

场景: 跨物理行边框列对齐
  测试:
    过滤: test_markdown_table_narrow_borders_align
    层级: 单元
  假设 单元格折行为多段的三列表格
  当 以可用宽 40 渲染
  那么 同一逻辑行的各物理行内部边框列显示位置一致
  并且 顶规则 ┬ 连接列落在数据行内部边框列上

场景: 折行后单元格内容零丢失
  测试:
    过滤: test_markdown_table_narrow_cell_content_preserved
    层级: 单元
  假设 单元格含中文长句与英文长词
  当 以可用宽 30 渲染
  那么 折行后内容零丢失，各格折行段去空白拼接与源单元格文本一致

场景: 行高取最大折行数且空缺补白
  测试:
    过滤: test_markdown_table_narrow_row_height_max_fills_blanks
    层级: 单元
  假设 同一逻辑行中一格折 3 段另一格折 1 段
  当 以可用宽 30 渲染
  那么 该逻辑行占 3 条物理行
  并且 短格的第 2、3 物理行为等宽空白

场景: 收缩赤字按列宽比例分摊
  测试:
    过滤: test_markdown_table_shrink_proportional
    层级: 单元
  假设 两列最大内容显示宽为 40 与 6 的表格源
  当 以可用宽 30 渲染触发列收缩
  那么 第一列收缩量大于第二列收缩量
  并且 两列内容区显示宽均不小于 1

场景: 每列收缩下限 1 显示格
  测试:
    过滤: test_markdown_table_shrink_floor_one_cell
    层级: 单元
  假设 四列表格与可用宽 20
  当 渲染触发列收缩
  那么 每列内容区显示宽至少 1
  并且 每条输出行显示宽不大于 20

场景: CJK 按显示宽测量与断行
  测试:
    过滤: test_markdown_table_shrink_cjk_display_width
    层级: 单元
  假设 全中文单元格表格
  当 以可用宽 16 渲染触发 CJK 折行
  那么 折行边界不劈开双宽字符
  并且 每条输出行显示宽不大于 16

场景: 英文在词边界折行
  测试:
    过滤: test_markdown_table_cell_wrap_word_boundary
    层级: 单元
  假设 单元格含多个空格分隔的英文单词且列收缩触发折行
  当 渲染
  那么 完整单词不被拆分到两个折行段
  并且 折行段去空白拼接等于源文本

场景: 超长词按显示宽硬断
  测试:
    过滤: test_markdown_table_cell_wrap_long_word_hard_break
    层级: 单元
  假设 单元格为无空格的 40 显示格长串且列收缩至 8
  当 渲染
  那么 该格折为 5 段
  并且 每段显示宽不大于 8

场景: 渲染缓存按宽度键控
  测试:
    过滤: test_markdown_assistant_rendered_cache_width_keyed
    层级: 单元
  假设 含表格的 Assistant 块渲染缓存已按宽 100 建立缓存
  当 视口宽度变为 40 后再渲染
  那么 表格行按宽 40 重排
  并且 无任何行显示宽大于 40

场景: 窄屏测高与实绘逐行一致
  测试:
    过滤: test_markdown_block_rows_matches_draw_rows_narrow
    层级: 单元
  假设 含表格的 Assistant 块
  当 以宽 40 分别取 block_rows 测高与 TestBackend 实绘时间线物理行数
  那么 两者相等

场景: 流式截断表格仍被扣留
  测试:
    过滤: test_markdown_table_holdback_unclosed_off_screen
    层级: 单元
  假设 表格源以未闭合行结尾
  当 渲染
  那么 table_open 为真且半表不出屏

场景: 流式期间窄屏表格闭合即成形
  测试:
    过滤: test_markdown_table_streaming_narrow_reflow
    层级: 单元
  假设 视口宽 40 且表格源逐增量到达
  当 表格闭合前
  那么 表格行被 holdback 不出屏
  当 表格闭合后
  那么 网格一次成形且每条行显示宽不大于 40

场景: 参差行缺失列补空白格
  测试:
    过滤: test_markdown_table_ragged_row_blank_cells
    层级: 单元
  假设 两列表格中某数据行仅有一格
  当 渲染
  那么 该行第二列位渲染为等宽空白格
  并且 该行显示宽与规则行一致

场景: 极限窄屏保持每列 1 格底线
  测试:
    过滤: test_markdown_table_floor_grid_beyond_limit
    层级: 单元
  假设 六列表格与可用宽 16（小于 3 乘列数）
  当 渲染触发底线
  那么 每列内容区显示宽为 1
  并且 网格边框行完整成画

场景: 空行集表格不产出网格行
  测试:
    过滤: test_markdown_table_empty_rows_no_output
    层级: 单元
  假设 空表格（行集为空）
  当 渲染
  那么 渲染失败不发生，输出为空行集
  并且 不产出任何网格边框行

场景: 零宽与组合字符异常单元格不失败
  测试:
    过滤: test_markdown_table_zero_width_no_panic
    层级: 单元
  假设 单元格含零宽字符与组合字符
  当 渲染并触发列收缩
  那么 显示宽按 unicode_width 语义计量
  并且 渲染不失败不 panic

<!-- lint-ack: bdd-rule-grouping — 17 场景按约束面平面铺开（宽屏/窄屏/分配/缓存/流式/退化），Rule 分组不增益，沿 213 先例 -->

