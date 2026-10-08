spec: task
name: "shadow-131-m4-tui-visual-overhaul"
inherits: project
tags: [m4, feature, tui, render, visual, responsive, animation, markdown, done]
depends:
  - shadow-010-tui-framework
  - shadow-011-tui-env-adaptation
  - shadow-130-m4-tui-keyboard-protocol
satisfies: [REQ-SHADOW-009]
estimate: 5d
---

## 意图

当前 TUI 是极简流式渲染（纯文本 + `* <notice>` + `▸ <tool> <call_id>` 单色行、仅 5 色且大半内容无色、
输入区不可见、无运行状态反馈、无 markdown、无上下文/缓存/token 用量、无多尺寸适配），与主流 agent
TUI（pi、claude-code、codex）观感差距大。

本合约做视觉重构：皮/**暗色用户底块角色区分 + markdown 富文本渲染 + 实时 stats 状态栏 + 活动动画 +
多尺寸响应式**。**用户已拍板的方向性决策（本合约执行，不再开放）**：
- 退出=连续两次 Ctrl+C（首次中断/确认、二次退出，超时自动取消）+ `/quit` / `/exit`；运行中首次 Ctrl+C=interrupt。
- 滚动=**↑/↓ 方向键 + PageUp/PageDown**（**移除 j/k**，不引入任何自创键位）。
- footer 右侧**恒显 model·provider 与上下文已用%**（任意宽度降级也不允许丢这两项）。
- **不引入 cost 单价/估算**（无 `$` 面）。
- 测试形状分层：关键逻辑（markdown 渲染 / 动画字形 / 键位路由 / footer 降级）必须是**纯函数或 reducer 被
  fixture 直接执行**，事件循环只做薄 I/O 壳——这是「测试形状≠生产形状」在本合约的死纪律。

## 已定决策

- **视觉基调（对齐 pi/claude-code 暗色底 + codex 语义色）**：用户消息通栏暗色底块（`› ` 前缀，行宽 pad
  实现通栏 bg；2026-09-20 修订：**空白提示行例外——渲染恰一空行、无 pad 无 bg**，带 pad 的
  空白行是 whitespace-only 行，wrapped Timeline Paragraph 的 WordWrapper（`Wrap { trim: false }`）
  把每条 whitespace-only 行画成两物理行（与 137 reasoning 空行翻倍同根同修），空行渲染恰一
  物理行），助手消息 markdown 渲染无背景（首行 `• ` bullet + 续行缩进）。角色区分靠「是否有底」，
  不靠标签/边框。
- **markdown 渲染**：TextDelta 流即 markdown 源（source-driven，同 codex）。新增依赖
  `pulldown-cmark 0.10`（workspace、default-features=false）。块级渲染标题（保留 `#`）/列表/引用/围栏
  代码块/表格，行内 code→cyan、bold/italic→修饰、link→cyan+下划线；**克制裁式：仅 4 语义色 + dim/bold
  修饰，防撞终端主题**（codex styles.md 法则）。**代码块逐源行一行，内部空行渲染恰一空行**
  （2026-09-20 修订：旧 `split('\n')` + 关闭后跳过循环把每条内部空行当块尾随换行吞掉（0 空行），
  改 `split_inclusive('\n')` 按终结符关行——无终结符的 chunk 保持开行供下一 Text 事件续接
  （pulldown 可能从行中切分代码文本），终结符紧跟终结符即空行，`close_line` 对空开行仍发
  `Line::default()` 恰一物理行）。流式**表格 holdback**：表格 block 未结束前不上屏，避免
  折坏的半表（对齐 codex streaming/table_holdback）。
- **流式渲染策略（防性能/结构回归）**：已提交的历史块渲染为行并**缓存**（对齐 071 行缓存纪律——只对
  未提交的流式尾部做增量 markdown 解析，绝不每帧对全量文本重解析）；TextDelta 按块追加进 md 源缓冲，
  尾部解析结果并入已缓存行序列。
- **工具卡**：三态状态符 `●`(无结果/进行) / `✓`(成功·绿) / `✗`(失败·红) + 工具名 + **单行可读摘要**
  （按工具名提取：bash→command 参数、read/grep/glob→path、edit/write→path、ssh→action，fallback 单行
  JSON）+ 输出 `⎿` 缩进（dim）+ diff 双色保留。
- **通知分级**：`·`(信息) / `⚠`(警告·黄) / `✖`(错误·红) / `ⓘ`(安全提示·青)。
- **header 1 行**：纯品牌行 `shadow`（`{model} ({provider})` 身份段已由 151 迁往 footer；
  **2026-09-23 修订（用户 findings）**：`run|idle` 状态词迁往活动行——旧实现以
  `model.turn` 判状态，而它是 footer 身份段字段（首个回合后永为 `Some`），
  状态词自首回合起永久卡 `run`、`idle` 从不可见，状态源唯一改归 `activity.running`）。
  活动指示（`●⇄◌` working 闪烁 / `●` streaming + 时长；2026-09-10 修订）
  **2026-09-21 迁移（用户 findings，人机功效：注视点在内容区底部而非顶部）**：
  自 header 右侧迁出为独立**活动行**，驻内容区底部、输入栏上缘线之上；极矮终端（高度<8）随输入带
  一并丢弃；glyph、分级时长、30s 超限告警升级与 compacting 专文案整体随迁
  （151 工具卡 blink marker 与活动行仍同 `running_card_marker` 单源同相位）。
  **2026-09-23 常驻化（用户定夺）**：活动行恒占 1 行——运行显 `● run {分级时长}`
  （compacting 时状态词换专文案 `● compacting {分级时长}`），idle 显暗色 `idle`
  字样；布局带与滚动算术按恒 1 行计。
  时长分级格式（2026-08-30 原地修订，用户 findings）：`<60s → Ns`；`<1h → Nm Ns`
  （如 `2m 5s`，整分显 `2m 0s`）；`>=1h → Nh Nm Ns`（如 `1h 2m 3s`）——纯
  `activity_label(elapsed_secs)` 函数职责，空格分隔、达到的档位各段恒显
  （零值段不省略：`1h 0m 3s` 显三段）。
- **footer**：左侧情境提示——空闲 `? for shortcuts`、运行 `⌃C to interrupt`、待退出 `press ^C again to exit`；
  右侧 stats（按宽降级）：`model·provider`(恒显) + `ctx {n}%`(必显, >70 黄 >90 红) + `cache {n}%` +
  `↑{in} ↓{out}` + `turn{N}` + `{branch}`。
  （2026-09-15 修订，用户 findings）：右段 `{mode}` 退役——与合约 182 左侧常驻 mode 段重复显示；
  footer 的 permission mode 仅由 `PermissionMode.label()` 左段单源呈现，全行恰出现一次
  （唯一性守卫 `test_render_footer_stats_model_ctx_always_visible`）。
- **输入区可见**：`❯ {prompt}`（prompt 由 interactive 每帧同步进 Model），边框/状态不引入自创色。
- **既有渲染契约保留（不可推翻）**：`TextBuffer`（5000 行上限/行字符 cap/开行语义）、`MAX_TOOL_CARDS=200`
  与 eviction、`wrapped_height` 按(宽,高)缓存与 `invalidate_wrapped_height` 总调用纪律、071/052 结构守卫
  （`test_render_cache_invalidated_on_all_mutation_sites` 等）**全部原样保留**——本合约只在 Model 现有
  结构上**增字段与改渲染投影**，不重写数据容器；CJK 宽字符/滚动 clamp/eviction/PTY 既有测试原样通过。
- **Palette 扩展（精确字段）**：保留既有 5 字段（accent/warn/error/add/remove）不变，新增
  `user_bg: Color`（用户消息底块）、`ok: Color`（工具成功 ✓）、`dim`（次要/快捷键提示，用 `Color::DarkGray`
  或等价）、`ctx_warn: Color` / `ctx_error: Color`（ctx% >70/>90 阈值色）；`Default` 保持真色/256 兼容色值。
- **活动动画**（2026-09-10 修订，bug.md 指示器条）：idle 100ms 重绘循环（仅 turn 进行中启用）；
  `activity_glyph(color_mode, tick, streaming)` **纯函数**——静默工作（thinking/工具运行）在
  **全部色彩模式**下 `●`/`◌` 形状闪烁（`ACTIVITY_BLINK_TICKS=5` @100ms=500ms 半周期 1Hz；
  None 模式形状是唯一通道故同样闪烁）；streaming 保持 `●`（文本到达自带反馈）+ 颜色脉冲改
  blink 相位键控（原 tick 奇偶=5Hz 闪烁过快）；TrueColor streaming 保留 8 相位亮度扫波。
  `streaming` 生命周期闭环：回合开始/完成、`ToolCall` 事件、compact/bang 开始均置 false，
  仅 `TextDelta` 置 true（`streaming_flag_for` 单源三站点）——原实现只在审批弹窗置 false，
  第二轮合起的静默工具期恒显陈旧 ● streaming（用户「不知道运行还是停了」的直接根因）。
  tick 臂绘制门控同步收紧：`!dialog_parked && (frame_dirty || stats 变化 || blink 翻转)`——
  静默工具期 10fps 恒绘制收敛为 2fps（elapsed 时钟 0.5s 粒度仍前进，不重蹈 2026-09-01
  冻结时钟覆辙）；`activity_label(elapsed_secs)`
  纯函数、按活动指示行决策的分级时长格式输出（`45s` / `2m 5s` / `1h 2m 3s`）、
  elapsed > 默认工具期限(30s) 变黄（网络中断/卡死可感知，配既有 run/tool 期限兜底）。
- **权限等待高亮**：`PermissionRequest` → activity=waiting（footer/输入区高亮「正在等待批准」，非阻塞）。
- **响应式（对齐 §6.8 终端矩阵 + codex footer 智能降级）**：宽度档位 宽(≥120, **内容区全宽渲染，不
  限宽不居中**——2026-08-31 修订：原「内容限宽 100 居中」在 200+ 列终端两侧各空 ~55 列（shadow9.png），
  codex/claude-code 亦无内容限宽先例；footer 档位降级不变) / 标准(80-119,
  全量) / 窄(40-79, 仅 model·ctx%) / 极窄(<40, 仅 model·ctx%)；`CHROME_ROWS` 固定
  4 改按高度动态（极矮<8 隐藏工具区/输入区；2026-09-21 修订：活动行同弃））；SIGWINCH 重排**不丢内容**（scroll 在新宽度 wrapped-height
  上重建 clamp、follow 姿态保持，071 缓存按(宽,高)失效已就绪）；0 宽/0 高不 panic。
- **stats 数据面（全部经 core 查询，不改 protocol/034）**：ctx 已用=`estimate_tokens_messages(messages)`、
  窗口=`budget().effective_window`；cache=`cache_diagnostics().steady_state_hit_rate()`；↑tokens=诊断累计
  hit+miss（prompt=hit+miss 精确）；↓tokens=TextDelta 累计估算；turn=`next_turn_id()`；model/provider=
  TurnInfo；branch=本地 git（非 git 回退 cwd 短名）（mode 右段已退役，见 footer 决策条 2026-09-15 修订）。
- **观感规格（样式契约，自动化验证的唯一真源）**：每个 UI 元素有精确的语义色/修饰规格，测试逐 cell
  断言——用户底块 `bg=user_bg` 且通栏；`✓` 绿；`✗` 红；`●`(进行) dim；`⚠` 黄；`✖` 红；`ⓘ` 青；
  ctx%>70 黄、>90 红；header brand 与 model 恒显色；次要/快捷键提示 dim；markdown code cyan、
  bold/italic 修饰、link cyan+下划线、代码块 dim、引用绿。**观感=可断言的样式契约**，不依赖肉眼。
- **Golden 帧快照（全 buffer 级，自动化）**：多场景（用户+助手 md+工具三态+通知+stats+输入区）× 多尺寸
  （120/80/60/30/极窄）× 关键帧序列（activity tick 0..N）的**完整 cell 快照**（字符+fg/bg/modifier 矩阵）
  作为 golden 断言集——不仅是"含某文本"子串，而是整帧字符与样式精确匹配（现有
  test_golden_frame_render 升级为快照集）。
- **会话级 golden 矩阵（穷举真实路径，逐帧锁死）**：golden 不是一两个静态场景，而是**脚本化真实会话
  事件流**——prompt 提交 → 流式增量 → 工具调用 → 工具结果(成功/失败/落盘) → 通知五级 → 压缩 → 错误 →
  子代理 → 权限请求 → 退出确认 → 帮助 → 动画 tick 帧 → resize → 极窄屏——**每个事件后的每一帧**都是
  完整 cell golden。用户实际看到的任何画面必为该矩阵某场景的实例；矩阵外画面=测试缺口，立即补场景。
- **全场景渲染预览（一次性人工核对交付物）**：实现交付时生成渲染预览报告——golden 矩阵全部场景帧经
  TestBackend 输出为完整 ASCII 渲染（带样式标注），一次展示核对；任何不符即修复并把该帧加入 golden
  场景（问题自动成为测试，用户无需描述——指出区域即可，实现方负责描述/修复/锁死）。预览文件生成
  本身有自动化断言（文件存在且与 golden 帧一致）。
- **PTY 端到端自动化会话（替代人工验收，不允许留给用户）**：以 openpty/伪终端 spawn 真实 `shadow` 子进程，
  脚本喂键（提交 prompt、⌃C 双按、方向键滚动、`/quit`），抓取 ANSI 字节流断言：用户底块颜色序列、✓ 绿
  工具卡、状态栏 stats、动画帧推进都在真实 crossterm 后端下出现；断言失败即测试失败。**观感验证全自动化，
  无手工步骤**。
- **同一条渲染/键路由入口（防测试-生产分叉）**：渲染只有 `Renderer::draw` 一个入口——interactive 每帧
  与全部测试调用同一函数（TestBackend 与 CrosstermBackend 共享同一 cell 源，ratatui 保证两后端 cell
  一致性）；键路由只有 `key_router(event, ui_state) -> Action` 纯 reducer——事件循环无内联键分支。
  **结构守卫**（family guard 先例）断言：interactive 生产代码无第二渲染调用、无内联键分支、渲染/路由
  区域无 `#[cfg(test)]` 分叉——守卫必红即回归。
- **ANSI 回放等价（铁证，杜绝「测试过但实际不符」）**：对同一 Model 场景，三步证明——
  (a) `TestBackend` 渲染得 golden cell 矩阵（字符+fg/bg/modifier）；
  (b) `CrosstermBackend` 渲染同一 Model 得 ANSI 字节流；
  (c) `vt100`（dev-dependency，仅测试）把 ANSI 字节**解析回 cell 矩阵**；
  (d) 断言 (a)==(c) **逐 cell 相等**——真实终端后端所见与测试 golden 数学化一致。
  新增 `vt100` 到 shadow-tui dev-dependencies（仅测试用，不进生产依赖树）。
- **测试形状分层（死纪律）**：
  1) 纯函数直测：markdown→styled lines、`activity_glyph` 三模式+帧序列（tick 0..N 输出第 k 帧字形，不等
     真实时间）、**键位路由 reducer**（真实 crossterm `KeyEvent` 构造喂入；Ctrl+C 双按状态机含超时取消、
     /quit、/exit、↑↓/PgUp/PgDn、?帮助、⌃C 中断）、工具摘要/三态推导、footer 降级决策
     （`(width, stats) -> 段`）。
  2) TestBackend 渲染层：样式契约逐 cell 断言 + 多尺寸矩阵 + golden 帧快照集（含动画帧序列）＋用户底块/
     工具三态/输入区/stats 注入/markdown 上屏/表格 holdback/跨尺寸 resize 不丢 scroll。
  3) PTY/ANSI 边界：CrosstermBackend→字节缓冲→ANSI 颜色序列断言（每种语义色 escape 正确）＋
     **ANSI 回放等价**（vt100 解析回 cell 与 TestBackend golden 逐 cell 相等）。
  4) **端到端 PTY 会话（上述独立条目）**：真实子进程+脚本键+ANSI 断言，替代任何人工验收。
<!-- lint-ack: decision-coverage — 「测试形状分层（死纪律）」是工程治理决策而非用户可见行为：其落实由各层测试形状本身（纯函数 fixture / reducer 直测 / 单入口守卫 / ANSI 回放）互相验证，无独立行为场景 -->

- [131 修订 2026-10-06 批4a TU-5] 「全场景渲染预览生成」场景随 `preview_report`
  退役：该面是交付期一次性人工核对的辅助报告器（非生产渲染路径，生产零调用），
  golden 矩阵场景族为合约面常驻；预览退役后交付核对由 golden 场景全集自证。

## 边界

### 允许修改
- crates/shadow-tui/src/render/mod.rs（Model/Palette/Renderer 重构）
- crates/shadow-tui/src/render/markdown.rs（新增：pulldown-cmark 渲染 + 表格 holdback）
- crates/shadow-tui/src/render/diff.rs（保留，视觉升级）
- crates/shadow-tui/src/lib.rs（re-export 适配）
- crates/shadow-cli/src/interactive.rs（键位路由 reducers/重绘循环/stats 拉取/prompt 同步/退出状态机；
  `/quit` `/exit` 走现有 slash 命令分支——`/compact` 先例（事件循环内 `text == "/compact"` 分支），
  同一层处理，不改协议词汇）
- Cargo.toml + crates/shadow-tui/Cargo.toml（workspace 增 pulldown-cmark 0.10, default-features=false）
- specs/shadow-131-*.spec.md（本合约自身）、相关测试

### 禁止做
- 不允许改 shadow-protocol EventKind / 会话 schema（contract 034 冻结；stats 只能经 core 查询）
- 不允许引入 cost 单价/估算（无 `$` 面）
- 不允许保留或新造自创键位（q 退出/j-k 滚动/t 展开等）；滚动只用 ↑/↓+PageUp/PageDown，退出只用
  ⌃C 双按+/quit+/exit，帮助只用 `?`
- 不允许事件循环里内联业务决策（键位路由必须是 reducer 纯函数被直测；循环只是「读事件→喂 reducer→
  执行 Action→重绘」薄壳）
- 不允许动画测试 sleep 真实时间（测 reducer/glyph 帧序列 + 注入时钟）
- 不允许固定 CHROME_ROWS 导致极矮屏空窗（高度动态）
- 不允许响应式降级丢 model 或 ctx%（任何宽度必显）
- 不允许管线输出语义改变（`shadow run` headless/JSON 路径不受影响；本合约只动 interactive TUI）
- 不允许把观感验证留给人工（样式契约 + golden 快照 + PTY 会话全自动化；无手工验收步骤）
- 不允许样式断言用「含文本」糊弄（必须是样式契约逐 cell 或整帧 golden 精确断言）

## 完成条件

### Rule: markdown-rendered — 助手消息 markdown 富文本渲染
场景: 块级语法渲染
  测试:
    过滤: test_markdown_block_heading_bold_code_blockquote
    层级: 单元
  当 解析含标题/粗体/围栏代码块/引用的 md（纯函数 `render_markdown`）
  那么 产出结构正确的 styled lines：标题保留 `#` 且 bold、粗体 bold、行内码 cyan、代码块整体 dim、
      引用绿色前缀（fixture 直接执行，不依赖真实终端）

场景: 行内语法渲染
  测试:
    过滤: test_markdown_inline_code_link_em
    层级: 单元
  当 解析含行内码/链接/斜体的 md
  那么 行内码 cyan、链接 cyan+下划线、斜体 italic（克制 4 语义色 + 修饰）

场景: 有序列表编号递增
  测试:
    过滤: test_markdown_ordered_list_increments_item_numbers
    层级: 单元
  当 解析 `1. / 2. / 3.` 顺序列表（话语料 bug.md 症状：全部序号渲染为 1）
  那么 逐项编号从列表起始号发出并递增（`1. / 2. / 3.`），无序列表保持 `•`

场景: 有序列表起始号与嵌套
  测试:
    过滤: test_markdown_ordered_list_start_number_and_nesting
    层级: 单元
  当 解析起始号非 1 的有序列表与嵌套子弹列表
  那么 起始号被保留（`3. / 4.`）、无序子层为 `•`、子层结束后外层编号恢复递增

场景: 流式表格 holdback
  测试:
    过滤: test_markdown_table_holdback_unclosed_off_screen
    层级: 单元
  假设 表格 block 尚未结束（流式中途截断）
  当 渲染该帧
  那么 表格行不上屏（避免半表）——表格换行后完整上屏（对齐 codex table_holdback）

场景: 代码块内部空行渲染恰一空行
  测试:
    过滤: test_markdown_code_block_blank_line_renders_one_row
    层级: 单元
  假设 围栏代码块内两行代码之间含空行
  当 渲染一帧
  那么 两行代码之间缓冲区中恰有一条全空白物理行（`split_inclusive('\n')` 按终结符关行，
      内部空行不再被当块尾随换行吞掉）

### Rule: activity-indicator — 思考/输出可见与动画可测
场景: 三色级字形
  （2026-09-10 修订：静默工作=全色彩模式含 None 的 ●/◌ 形状闪烁；streaming=●+
    相位键控颜色脉冲；None streaming=静态 `•`）
  测试:
    过滤: test_activity_glyph_truecolor_ansi_static
    层级: 单元
  当 以 TrueColor/Ansi256/None 三种 color_mode 调 `activity_glyph`
  那么 静默工作 blink-on 相返回 `●`、blink-off 相返回 `◌`；streaming 相返回 `●`
    且 None streaming 返回静态 `•`（纯函数断言）

场景: 动画帧序列（不等真实时间）
  测试:
    过滤: test_activity_glyph_frame_sequence_differs
    层级: 单元
  当 连续 tick 0..N
  那么 blink 相位翻转处字形/样式不同、同相位内保持稳定（1Hz 推进非 5Hz 频闪；
    以注入 tick 驱动，非 sleep）

场景: 静默工作全模式可见闪烁（critical）
  （2026-09-10 修订，bug.md 指示器条：工具运行期与卡死可区分——形状交替是
    无色通道下唯一信号）
  标签: critical
  测试:
    过滤: test_activity_glyph_blinks_in_every_color_mode
    层级: 单元
  当 以 None/16/256/TrueColor 四模式分别取 blink-on 与 blink-off 相位字形
  那么 每一模式的形状都在 `●`/`◌` 间交替（运行中恒可见，不依赖颜色能力）

场景: 闪烁节拍 1Hz 无频闪
  测试:
    过滤: test_activity_blink_cadence_holds_within_phase
    层级: 单元
  当 取一个相位内的全部 5 个 tick 与下一相位的全部 5 个 tick
  那么 相位内字形恒定（无频闪）、相位边界精确翻转（500ms 半周期）

场景: 超时可感知
  测试:
    过滤: test_activity_label_elapsed_over_threshold_warns
    层级: 单元
  当 elapsed 越过默认工具期限阈值(30s)
  那么 指示进入告警色（网络中断/卡死可感知的视觉信号）

场景: 时长分级格式
  测试:
    过滤: test_activity_label_tiered_duration_format
    层级: 单元
  当 activity_label 分别格式化 45 / 59 / 60 / 125 / 3600 / 3723 秒
  那么 输出 45s / 59s / 1m 0s / 2m 5s / 1h 0m 0s / 1h 2m 3s
    （<60s 纯秒；<1h 分秒两段；>=1h 时分秒三段；零值段不省略）

场景: 活动指示驻输入栏上方行（2026-09-21 迁移, critical）
  标签: critical
  测试:
    过滤: test_activity_indicator_renders_above_input
    层级: 单元
  假设 回合活动中的模型渲染一帧
  当 读取完整帧行
  那么 活动行恰为输入栏上缘线之上的一行，含闪烁 glyph 与分级时长，
      且 header 行无指示器残留

场景: header 纯品牌行且状态词驻活动行（2026-09-23 修订）
  测试:
    过滤: test_header_drops_model_footer_keeps
    层级: 单元
  假设 已有回合的模型渲染一帧
  当 读取完整帧行
  那么 header 行仅含品牌 `shadow`、无 run/idle 状态词与模型身份段，
      footer 仍携带模型段

场景: idle 帧活动行显 idle（2026-09-23 常驻化）
  测试:
    过滤: test_idle_frame_activity_row_shows_idle
    层级: 单元
  假设 idle 模型渲染一帧
  当 读取完整帧行
  那么 输入栏上缘线之上的常驻活动行显暗色 `idle` 字样，
      且全程无指示器 glyph（闪烁专属运行态）

场景: 极矮终端丢弃活动行
  测试:
    过滤: test_short_terminal_drops_activity_row
    层级: 单元
  假设 回合活动中的模型以高度小于 8 行渲染一帧
  当 读取完整帧行
  那么 无活动行（随输入带同弃，内容区保满行数）

### Rule: key-router — 键位路由为纯 reducer
场景: 翻页键滚动
  测试:
    过滤: test_key_router_page_keys_still_scroll
    层级: 单元
  当 PageUp/PageDown 键入（reducer 输入）
  那么 产生 Scroll(±N) Action（↑/↓ 自合约 195 起归光标/历史导航，滚轮经鼠标捕获滚动）

场景: Ctrl+C 双按退出与中断
  测试:
    过滤: test_key_router_ctrl_c_double_exit
    层级: 单元
  假设 空闲态
  当 首次 ⌃C
  那么 进入 Exiting 状态（footer 显示 press ^C again），再按一次 → Exit
  并且 超时后自动回 Idle（reducer 推进，不 sleep）

场景: 运行中 ⌃C 中断
  测试:
    过滤: test_key_router_ctrl_c_interrupts_running
    层级: 单元
  假设 turn 进行中
  当 ⌃C
  那么 产生 Interrupt Action（取消信号，不退出）

场景: 斜杠命令退出
  测试:
    过滤: test_key_router_slash_quit_exit
    层级: 单元
  当 输入 `/quit` 或 `/exit` 提交（slash 层）
  那么 产生 Exit Action（`/compact` 等其它斜杠不受影响）

场景: 帮助开关
  测试:
    过滤: test_key_router_question_help_toggle
    层级: 单元
  当 键入 `?`
  那么 帮助总览开/关切换（reducer 状态翻转）

场景: 帮助内容完整
  测试:
    过滤: test_render_help_overlay_lists_exit_scroll_slash
    层级: 单元
  当 打开帮助总览（ShortcutOverlay 形态：整行 dim、单列）
  那么 包含完整键位清单：`↑/↓` 历史/光标、`PageUp/PageDown` 翻页、滚轮滚动、
      `Ctrl+Enter`/`Alt+Enter`/`\+Enter` 换行、`Ctrl+A/E/U` 行编辑、`Ctrl+C` 中断运行/双按退出、
      `/quit` `/exit` 退出、`/compact`、`?` 关闭帮助（用户可据此完成全部操作，无隐藏键位）

### Rule: tool-cards — 工具三态与单行摘要
场景: 三态状态符
  测试:
    过滤: test_render_tool_status_ok_err_pending
    层级: 单元
  当 分别注入无 result / ok / !ok 的 ToolCard
  那么 渲染为 `●`(dim) / `✓`(绿) / `✗`(红) 状态符（帧断言）

场景: 单行可读摘要
  测试:
    过滤: test_tool_arg_summary_extraction
    层级: 单元
  当 对各工具参数构造卡
  那么 bash→command 字段、read/grep/glob→path、edit/write→path、ssh→action；
      未知/非法→单行 JSON fallback（纯函数断言）

### Rule: user-block — 用户消息暗色底块
场景: 通栏底部与前缀
  测试:
    过滤: test_render_user_block_background
    层级: 单元
  当 UserPrompt 事件入 Model 后渲染
  那么 首行 `› ` 前缀 + 行宽 pad 的暗色 bg（TextBackend buffer 断言该行存在 bg 样式、其余内容不受影响）

场景: 空白提示行渲染恰一空行
  测试:
    过滤: test_user_blank_line_renders_one_row
    层级: 单元
  假设 多行提示文本两行之间含空行
  当 渲染一帧
  那么 两行之间缓冲区中恰有一条全空白物理行（空白行无 pad——pad 产生的 whitespace-only
      行会被 wrapped Paragraph 双画，block_rows 估算臂与 push_block_lines 绘制臂同规则镜像）

### Rule: footer-stats — 实时 stats 与最低保真
场景: model 与 ctx% 恒显
  测试:
    过滤: test_render_footer_stats_model_ctx_always_visible
    层级: 单元
  假设 注入 (ctx, cache, tokens, turn, branch) stats（ctx 经 `estimate_tokens_messages` /
      `budget().effective_window`、cache 经 `steady_state_hit_rate`、↑tokens 为诊断 `hit+miss` 和 < W
      、↓ 为 TextDelta 累计、turn 经 `next_turn_id`、branch 由 CLI 注入）
  当 标准宽度渲染
  那么 footer 显示 model·provider 与 ctx%＋cache/↑↓/turn/branch（右段 stats）；
      permission mode 全行恰出现一次（合约 182 左段单源，右段 mode 退役）

场景: 窄屏分段折行
  测试:
    过滤: test_footer_narrow_wraps_all_segments_visible
    层级: 单元
  当 宽度 120→80→60→30 逐个渲染
  那么 丢弃阶梯已退役（合约 212），全部分段贪心折行整段可见、行首行尾零悬挂分隔，**model 与 ctx% 始终可见**；
      每宽不 panic（响应式矩阵）

场景: 极窄只剩必显
  测试:
    过滤: test_render_extreme_narrow_model_ctx_only
    层级: 单元
  当 极窄(<40)渲染
  那么 footer 仅剩 model·ctx% 且输入区前缀压缩、不丢内容、不 panic

场景: 全宽度矩阵不 panic
  测试:
    过滤: test_render_all_widths_no_panic
    层级: 单元
  当 120/80/60/30/极窄各渲染含消息+工具+通知的 Model
  那么 全部不 panic 且每帧含 model 与 ctx%

场景: 宽屏内容区全宽渲染
  测试:
    过滤: test_render_wide_screen_full_width_content
    层级: 单元
  当 在 ≥120 列（如 211 列）终端渲染含 markdown 消息的 Model
  那么 内容行铺满整帧宽度（首列即内容起始列，无居中 inset 留白），折行按整帧宽计，
      model.content_width == 帧宽（滚动界与渲染同一面积）

### Rule: resize-keep — SIGWINCH 重排不丢内容
场景: 跨尺寸滚动保持
  测试:
    过滤: test_render_resize_keeps_scroll_position
    层级: 单元
  假设 长文本手工上滚到 p
  当 宽度 100→50→100 变更
  那么 scroll 在新宽度 wrapped-height 上重建 clamp、follow 姿态保持、可视文本不重置到顶（071 缓存按
      (宽,高)失效复用）

### Rule: input-visible — 输入区可见
场景: prompt 渲染
  测试:
    过滤: test_render_input_prompt_visible
    层级: 单元
  假设 model.prompt = "ls -la"
  当 渲染
  那么 出现 `❯ ls -la` 输入行（挂在 footer 上方；空 prompt 仍显示 `❯ `）

### Rule: ansi-smoke — 真实终端边界
场景: PTY ANSI 输出含颜色
  测试:
    过滤: test_render_pty_ansi_smoke_colors
    层级: 单元
  当 经 CrosstermBackend 渲染含用户块/工具✓/警告通知的帧到字节缓冲
  那么 字节含 ANSI 颜色序列（用户底块 bg、✓ 绿、⚠ 黄）与文本（`test_crossterm_backend_ansi_stream` 形态）

### Rule: golden-visual — 观感全自动化（无人工验收）
场景: 整帧 golden 快照
  测试:
    过滤: test_render_golden_frame_snapshot_scenes
    层级: 单元
  当 以多场景（用户+助手 md+工具三态+通知+stats+输入区）× 多尺寸（120/80/60/30/极窄）渲染
  那么 每帧完整 cell 快照（字符+fg/bg/modifier 矩阵）与 golden 精确一致（非子串断言）

场景: 样式契约逐元素
  测试:
    过滤: test_render_style_contract_elements
    层级: 单元
  当 渲染含全部 UI 元素的帧
  那么 按观感规格逐 cell 断言：用户底块 bg=user_bg、✓ 绿、✗ 红、● 进行 dim、⚠ 黄、ⓘ 青、
      ctx%>70 黄 >90 红、header brand、快捷键 dim、md code cyan/bold/italic/link 修饰
      （样式契约=唯一真源，断言失败即测试失败）

场景: 动画帧序列 golden
  测试:
    过滤: test_render_activity_frame_sequence_golden
    层级: 单元
  当 以注入 tick 0..N 渲染活动指示帧
  那么 帧序列快照呈现推进（TrueColor 亮度波 / ANSI ●↔◦ 交替 / None 静态），与 golden 序列一致
      （观感与节奏自动化断言，不 sleep 真实时间）

场景: PTY 端到端会话（真实子进程）
  测试:
    过滤: test_pty_e2e_session_scripted_keys
    层级: 集成
  当 以伪终端 spawn 真实 `shadow` 子进程并脚本喂键（提交 prompt / ⌃C 双按 / ↑↓ 滚动 / `/quit`）
  那么 抓取的 ANSI 输出断言：用户底块颜色序列、工具✓ 绿卡、状态栏 stats、动画帧推进、双按退出路径
      ——全部在真实 crossterm 后端下出现；断言失败即测试失败（替代人工验收）

场景: 单入口守卫（渲染/键路由无分叉）
  测试:
    过滤: test_render_single_entry_guard
    层级: 守卫
  当 扫描 interactive 与 render 生产源码
  那么 渲染仅经 `Renderer::draw` 单入口、键路由仅经 `key_router` reducer（无内联键分支）、
      渲染/路由区域无 `#[cfg(test)]` 生产分叉——守卫必红即回归（family guard 先例）

场景: 会话级 golden 矩阵（穷举真实路径）
  测试:
    过滤: test_golden_session_scenario_matrix
    层级: 集成
  当 按脚本事件流推进 Model（prompt→流式→工具调用→结果成功/失败/落盘→通知五级→压缩→错误→子代理→
      权限请求→退出确认→帮助→动画 tick 帧→resize→极窄屏）
  那么 每个事件后每一帧均与 golden 逐 cell 相等（字符+fg/bg/modifier）——用户可见画面全集被锁定，
      矩阵外画面=测试缺口

场景: ANSI 回放等价（真实后端 == 测试 golden）
  测试:
    过滤: test_pty_ansi_replay_matches_testbackend_golden
    层级: e2e
  当 同一 Model 场景分别经 TestBackend（golden cell 矩阵）与 CrosstermBackend（ANSI 字节流，
      再由 `vt100` 解析回 cell 矩阵）
  那么 两 cell 矩阵逐 cell 相等（字符+fg/bg/modifier）——真实终端后端所见与测试 golden 数学化一致，
      杜绝「测试通过但实际运行与设计不符」

### Rule: memory-render-faces — 记忆呈现面（2026-09-24 自 180 迁入）
场景: 内容区 Saved/Improved 横幅（2026-09-23 三次修订新增）
  测试:
    过滤: test_memory_saved_banner_rendered
    层级: 单元
  当 TUI 收到 MemorySaved { verb: "saved"|"improved", topics } 事件
  那么 时间线渲染「Saved N memories / Improved N memories — 文件清单」
  通知（CC renderMemorySaved banner 同构）

场景: 状态栏黄色 dreaming... 随起随灭（critical）
  标签: critical
  测试:
    过滤: test_status_bar_yellow_dreaming_starts_and_clears
    层级: 集成
  当 DreamStarted 事件到达 TUI
  那么 状态栏显示黄色 dreaming...；DreamFinished 事件到达即消失
  并且 手动 /dream 与退出臂两面均覆盖（事件驱动，TUI 零自行推断）

场景: 记忆注入渲染为 reminder 样式块
  测试:
    过滤: test_memory_recall_injected_renders_as_notice
    层级: 单元
  当 MemoryRecallInjected 事件到达 TUI
  那么 渲染为 system-reminder 样式时间线块并列出注入主题名

