spec: task
name: "shadow-151-m4-timeline-merge-tool-visibility"
inherits: project
tags: [m4, review-fix, tui, rendering, done]
depends:
  - shadow-149-m4-tui-live-event-bus
estimate: 1d
---

## 意图

处置用户实测 findings（2026-08-24 验证属实，对照 pi/codex/claude-code）：
TUI 把时间线（content 面板）与工具卡（tools 固定条）拆成上下两个区域，思考与
工具执行的先后顺序被布局结构销毁；工具卡默认折叠只显示一行摘要、结果视图仅
保留首行 80 字符、展开键 `toggle_tool` 在 shadow-cli 全库零调用者——工具输出
实际上永远看不到；header 与 footer 重复显示模型名。本合约把界面重构为单一
时间线（思考/文本/工具/结果按事件顺序交织），工具结果按输出量自适应显示，
绑定展开键位，消除模型名冗余。

## 已定决策

- 单时间线：`ToolCard` 作为时间线块并入 content 流（与文本/思考块同序渲染），
  独立 tools 固定条与其高度预算删除；`draw()` 布局由七区收缩为六区（header /
  sep / content / input / help / footer；2026-09-21 修订注：131 的活动行入列，
  现为九区——header/sep/content/活动行/上缘线/输入/下缘线/help/footer——
  活动行 idle 时零行收敛，结构守卫计数随行 8→9），`MAX_TOOL_CARDS` 驱逐语义随块迁移
  （时间线块预算继承文本块驱逐口径，卡片不再有独立上限通道）
<!-- lint-ack: decision-coverage — 由 single-timeline 规则场景覆盖 -->
- 时序即顺序：时间线块顺序唯一由事件到达顺序决定，表驱动断言「思考→工具调用→
  工具结果→文本→思考」交织序列的渲染行序
- queued 状态档与卡头耗时段（2026-09-21 修订注）：219 引入 `tool_call_started`
  后卡片分 queued（静态 `◌` 不闪）/ running（维持闪烁）/ 终态三档，结果卡头行尾
  增耗时段——语义与场景详见 shadow-219，本合约面不另设场景
<!-- lint-ack: observable-decision-coverage — 由时序交织场景覆盖 -->
- 结果按量显示（collapsed 形态即含结果，分级阈值表驱动）：
  输出 1-4 行 → 全部行渲染；5-32 行 → 首尾各 N 行（N=4）加 `… (+k 行)`
  折叠指示；33 行以上或 Spilled → 首行摘要 + 溢出标记与 spill 路径；
  unified diff 存在时 diff 预览优先于文本分级；
  **edit/write 计数行优先于文本分级（2026-09-01 原地修订，CC 对齐）**：
  核心层结果文本带 `(+N -M)` 行差计数时，折叠结果行渲染
  `Added N lines, removed M lines`（单侧为 0 时只显 Added/Removed 一侧，
  单数用 line）——原始 `edited/wrote ...` 模型文本不出现在操作者面；
  计数行优先于 1-4/5-32/33+ 文本分级（diff 预览仍最优先）
<!-- lint-ack: decision-coverage — 由 result-tier 规则三场景覆盖 -->
- 卡片头行显示名与工具族配色（2026-09-01 原地修订，CC 对齐，用户四项
  定夺之一）：头行形态 `● Bash(命令摘要)`——显示名经 `tool_display_name`
  映射（edit→Update、其余大写、未知工具名原样逐字保留），目标参数括号
  包裹；配色三段拆分：状态符保持状态色（131 契约 ✓ 绿/✗ 红/● dim 不变）、
  显示名取工具族色（`tool_bash`/`tool_read`/`tool_edit` 三新 Palette
  字段，bash=橙、读族=蓝、改族=玫红，ssh=warn、其余=accent）、`(target)`
  段回到状态色；**行文本逐字节不变**——140/177 单源行族纪律不破，
  颜色拆分只发生在 styled 绘制时
<!-- lint-ack: decision-coverage — 由卡头显示名与配色场景覆盖（test_tool_display_name_cc_parity、test_render_golden_frame_snapshot_scenes 配色臂） -->
- 运行中卡片头行随活动时钟闪烁（2026-09-14 原地修订 + 同日评审修复，用户
  人机功效定夺：运行态必须显在内容区注视点，不能只靠 header 行）：**回合
  活跃**的 pending 卡（卡片 `live` 标记为真且 result 尚为 None）的 head
  marker 在 styled 绘制期替换为 `running_card_marker`——`activity_glyph(
  color_mode, tick, streaming)` 单源（131 闪烁词汇），`●`/`◌` 形状与
  blink 颜色和 header 同相位，且随 header 的 30s 超限升级（131
  `activity_over_threshold`；2026-09-21 修订注：指示器主显示面已迁至输入栏上方
  活动行——单源 `running_card_marker` 不变，本条「同相位/同升级」的比对对象
  相应读作该活动行）同取告警色——wedged turn 信号同样显在注视
  点；无回合在跑时恒 `None`（卡片保持静态状态符）。`live` 标记退役为
  单源清扫：`ToolResult` 折叠、回合结束（`TurnCompleted`，含 interrupted）
  与 resume 重放收尾三处退役——中断/崩溃遗留的 pending 卡回到静态 dim
  `●`，永不随后续回合闪烁。**行文本逐字节不变**——纯文本测量源恒为宽度
  1 的 `●`，替换只发生在 styled 绘制时（140/177 wrap 单源不破）；
  `✓`/`✗` 完成态永不参与闪烁
<!-- lint-ack: decision-coverage — 由运行中卡头闪烁四场景覆盖（test_running_card_marker_blinks_with_activity_clock、test_running_card_head_substitutes_blink_glyph_at_draw_time、test_running_card_marker_matches_header_warn_override、test_stale_pending_card_stays_static_after_turn_end） -->
<!-- [151 修订 2026-10-07 批4d] 第三方复审 TU-4 结果解析面归真：ToolResult→卡解析为时间线块的**有界线性扫描**（MAX_TIMELINE_BLOCKS 帽界），原 `push_tool_card` 注释「call-id set keeps the O(1) result lookup」无本合约背书（本合约只钉时序即顺序与结果按量显示，从未钉 O(1)）——`tool_index` HashSet 三写零读随注释假命题一并退役；卡集合淘汰由时间线块预算治理（contract 052 eviction），解析复杂度 O(帽) 有界，本修订不改变任何渲染行为 -->

- 模块指令加载提示挂卡（2026-09-01 原地修订 + 评审修复，与 172 TUI 面联动）：
  `LazyInstructionInjected` 折入时间线上**读取目标位于被加载模块目录内**的
  最近 read 卡的 attached notices（缩进 `⎿ Loaded <path>` 结果行）——裸
  「最近 read 卡」会把行钉到其他模块的后读卡（评审定罪：同回合多 read 即
  触发），目录匹配根治；时间线无匹配卡（被驱逐或无 read 装配）时降级回
  独立 info notice——事实不丢
<!-- lint-ack: decision-coverage — 由 test_lazy_load_attaches_to_read_card 与 test_lazy_load_never_attaches_to_unrelated_module_card 覆盖 -->
- 展开键位：Ctrl-O 循环展开/折叠「最近一张工具卡」（135 键位协议层透传，
  不发明新键位语义；多卡时仅最近一张展开，其余维持折叠——单键位无寻址
  语义，显式定死）
<!-- lint-ack: observable-decision-coverage — 由 expand-keybinding 规则场景覆盖 -->
- 展开形态：展开卡渲染完整参数与完整结果文本（含尾部），行数上不设渲染截断
  （滚动机制兜底，140 换行估算同源）
<!-- lint-ack: decision-coverage — 由展开全量场景覆盖 -->
- 模型名去冗余：header 的 `· {model} ({provider})` 段删除（idle 状态保留运行
  指示），模型信息唯一呈现位是 footer stats（131 的「model+ctx% 永不丢弃」
  硬底随 footer 保留不动）
<!-- lint-ack: decision-coverage — 由 header-dedup 规则场景覆盖 -->

## 边界

### 允许修改
- crates/shadow-tui/src/render/mod.rs
- crates/shadow-tui/src/lib.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/tests/**
- specs/shadow-131-m4-tui-visual-overhaul.spec.md
- specs/shadow-137-m4-tui-reasoning-display.spec.md

### 禁止做
- 不改 `Event`/`EventKind` schema 与事件语义（151 纯渲染层合约）
- 不改 Reasoning 块的 dim 样式与 `✻` 前缀形态（137 决策面不动，仅位置随
  单时间线迁移）
- 不改输入区多行自适应与 caret 单源语义（132 面不动）
- 不改 footer stats 的宽度降级次序与 model+ctx% 硬底（131 面不动）
- 不引入新的键位语义（Ctrl-O 已在 135 键位协议定义，仅接线；不发明
  vim 风格或前缀寻址）
- 不加新依赖
- 不改 PTY e2e harness 的进程组探测形态（146 面不动）

## 完成条件

### Rule: single-timeline — 单时间线交织

场景: 工具卡并入时间线（critical）
  标签: critical
  测试:
    过滤: test_tool_cards_render_inside_timeline
    层级: 单元
  假设 Model 应用「文本 delta → 工具调用 → 工具结果 → 文本 delta」事件序列
  当 渲染全屏
  那么 四类内容按事件顺序出现在同一 content 流且不存在独立工具面板区

场景: 时序交织保序
  测试:
    过滤: test_timeline_interleaves_reasoning_and_tools
    层级: 单元
  假设 Model 应用「思考 delta → 工具调用 → 工具结果 → 思考 delta → 文本」
  当 渲染并按行序提取内容标记
  那么 行序为 思考行 → 工具卡行 → 结果行 → 思考行 → 文本行（与事件序一致）

场景: 独立工具面板删除结构守卫
  测试:
    过滤: test_no_separate_tools_pane_structural
    层级: 守卫
  假设 render/mod.rs 生产段源码
  当 扫描 draw() 布局装配
  那么 不存在 tools 独立高度预算与 tool_lines 固定条渲染形态且布局为六区
      （2026-09-21 修订注：131 活动行入列后为九区，守卫计数 8→9）

场景: 既有滚动与自动跟随不回归
  测试:
    过滤: test_timeline_scroll_and_follow_preserved
    层级: 单元
  假设 时间线含超过一屏的混合块（思考/工具/文本）
  当 滚动到底部再上滚
  那么 包含工具卡行的整条时间线可达（140 换行估算含工具卡行，尾部可达）

### Rule: result-tier — 结果按量分级显示

场景: 短输出全显
  测试:
    过滤: test_tool_result_short_shows_all_lines
    层级: 单元
  假设 工具结果为 3 行文本
  当 折叠卡渲染
  那么 3 行全部呈现且无折叠指示

场景: 中等输出首尾折叠
  测试:
    过滤: test_tool_result_mid_folds_head_tail
    层级: 单元
  假设 工具结果为 20 行文本
  当 折叠卡渲染
  那么 呈现首 4 行与尾 4 行且含 `… (+12 行)` 折叠指示

场景: 长输出与 Spilled 摘要
  测试:
    过滤: test_tool_result_long_and_spilled_summary
    层级: 单元
  假设 工具结果分别为 100 行文本与 Spilled 引用
  当 折叠卡渲染
  那么 两者均呈现摘要行 + 溢出/spill 标记，不渲染全量

场景: diff 优先于文本分级
  测试:
    过滤: test_diff_preview_takes_precedence
    层级: 单元
  假设 结果文本含 unified diff
  当 折叠卡渲染
  那么 渲染 diff 预览且不叠加文本分级形态

场景: edit 计数行与 Update 头行（2026-09-01 修订）
  测试:
    过滤: test_edit_card_head_and_result_count_row
    层级: 单元
  假设 edit 工具调用其结果文本含 `(+1 -0)` 行差计数
  当 折叠卡渲染
  那么 头行为 `✓ Update(<path>)` 且结果行为 `Added 1 line`，
  原始 `edited ...` 模型文本不出现在操作者面

场景: 运行中卡头随活动时钟闪烁（2026-09-14 修订，critical）
  测试:
    过滤: test_running_card_marker_blinks_with_activity_clock
    层级: 单元
  假设 回合进行中且时间线含回合活跃 pending 卡（live 标记为真、result 尚
  为 None）
  当 活动时钟跨过 blink 相位边界（tick 0 → ACTIVITY_BLINK_TICKS）
  那么 `running_card_marker` 返回的字形在 `●`/`◌` 间翻转且与
  `activity_glyph` 单源同值；无回合在跑时返回 `None`（卡片保持静态状态符）

场景: 运行中卡头绘制期替换与 wrap 单源不破（2026-09-14 修订）
  测试:
    过滤: test_running_card_head_substitutes_blink_glyph_at_draw_time
    层级: 单元
  假设 回合活跃 pending 卡 head 行纯文本恒以宽度 1 的 `●` 开头
  当 styled 绘制期以运行中 marker 渲染两个相位、随后完成该卡
  那么 head marker 分别呈现 `●`(Cyan)/`◌`(DarkGray) 且与纯文本宽度一致
  （140/177 wrap 单源不破）；完成卡恒显 `✓` 静态状态符

场景: 运行 marker 随活动行 30s 超限升级同色（2026-09-14 评审修复；2026-09-21
      比对对象随 131 迁移改读活动行）
  测试:
    过滤: test_running_card_marker_matches_activity_row_warn_override
    层级: 单元
  假设 回合进行中且活动时钟越过 ACTIVITY_WARN_SECS（30s）
  当 活动行与卡头各自取色
  那么 两者同取告警色（wedged turn 信号显在注视点）；阈值内两者同取
  blink 色——单源同相位含升级臂

场景: 中断遗留 pending 卡不随新回合闪烁（2026-09-14 评审修复）
  测试:
    过滤: test_stale_pending_card_stays_static_after_turn_end
    层级: 单元
  假设 回合被中断（tool_call 永无 ToolResult）后发起新回合
  当 回合结束清扫 live 标记后以运行中 marker 渲染该卡
  那么 卡头保持静态 dim `●` 不参与闪烁；在飞期间该卡头随 blink 时钟取色

场景: 模块指令加载挂 read 卡（2026-09-01 修订）
  测试:
    过滤: test_lazy_load_attaches_to_read_card
    层级: 单元
  假设 时间线含 read 卡随后到达 LazyInstructionInjected 事件
  当 事件折入
  那么 read 卡追加 `⎿ Loaded <path>` 行且无独立 notice；无 read 卡时
  降级为独立 `Loaded module instructions:` notice（事实不丢）

### Rule: expand-keybinding — Ctrl-O 展开

场景: Ctrl-O 展开最近卡全量
  测试:
    过滤: test_ctrl_o_expands_latest_card
    层级: 集成
  假设 时间线含三张折叠卡
  当 用户以 Ctrl-O 请求展开
  那么 最近一张卡展开为完整参数与完整结果文本

场景: Ctrl-O 再按折叠
  测试:
    过滤: test_ctrl_o_toggles_back
    层级: 集成
  当 已展开状态下用户再次以 Ctrl-O 请求
  那么 该卡折叠回复分级形态

场景: 运行中键位可用
  测试:
    过滤: test_ctrl_o_available_during_turn
    层级: 集成
  假设 回合进行中（149 实时流已接入）
  当 用户以 Ctrl-O 请求展开
  那么 键位生效（中断/退出语义不被抢占，135 键位事件形态）

### Rule: header-dedup — 模型名单点呈现

场景: header 不再显示模型名（critical）
  标签: critical
  测试:
    过滤: test_header_drops_model_footer_keeps
    层级: 单元
  假设 Model 处于一回合后状态（turn 含 deepseek/deepseek-chat）
  当 渲染 header 行与 footer 行
  那么 header 不含模型名与 provider 名且 footer 含 deepseek 模型段

场景: 窄宽降级不回归
  测试:
    过滤: test_narrow_footer_model_floor_preserved
    层级: 单元
  当 以 30 列宽渲染 footer
  那么 模型裸名与 ctx% 仍呈现（131 硬底保持）

## 排除范围

- 工具执行的实时流式接入（149 范围；本合约钉形态，实时性由 149 事件流携带）
- token 统计呈现（150 范围）
- ask 审批交互框（153 范围）
- markdown 渲染器与用户块样式（131 其余面不动）
- WebUI/ANSI 回放投影的同步改造（回放投影沿用既有 timeline 投影，块种类
  增加后如需调整另行合约）
