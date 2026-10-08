spec: task
name: "TUI 输入编辑与多行输入"
inherits: project
tags: [tui, cli, input, editing, keyboard, done]
depends: [shadow-131-m4-tui-visual-overhaul, shadow-152-m4-input-editing-cursor-ime, shadow-142-m4-tui-input-completion, shadow-130-m4-tui-keyboard-protocol]
estimate: 1d
---

## 意图

输入栏对齐 claude code 的编辑能力：键入换行、readline 行编辑键、多行光标移动。shadow 的
`LineEdit` 是单行编辑器（无任何 Ctrl 绑定），`Up/Down` 被时间线滚动占用，用户无法在输入栏
内另起一行。本合约把换行（`Ctrl+Enter` / `Alt+Enter` / 反斜杠兜底）、`Ctrl+A`/`Ctrl+E`/`Ctrl+U`
、多行光标上下移动接入 `key_router` 纯 reducer；`Up/Down` 让位为光标/历史导航，时间线键盘
滚动收敛到 `PageUp`/`PageDown` 与滚轮（滚轮经新增 mouse capture 直接滚动时间线，永不作用于
输入栏）。CC 取证：defaultBindings 的 `up/down: history:previous/next`、反斜杠+Enter 兜底
（useTextInput.ts:370）、readline 键集在 TextInput 内处理。

## 已定决策

- 换行键：`Ctrl+Enter` 与 `Alt+Enter` 在 `key_router` 产出 `Newline` 动作——kitty 增强协议
  终端（合约 130 已 Push DISAMBIGUATE_ESCAPE_CODES）到达为带修饰的 Enter 事件，可与普通
  Enter 区分
- 兜底：输入尾部为反斜杠且光标停在该尾部时按 `Enter` 吃掉该反斜杠并插入新行（CC useTextInput
  `cursor.text[cursor.offset-1] === '\\'` 的收紧版：CC 按光标前缀判定，光标停在行中字面反斜杠
  （Windows 路径、sed 转义）之后按 Enter 会吞字符裂行——shadow 修正为「尾部+光标在尾」判定，
  行中反斜杠场景记为已知偏差）；不支持增强协议的终端以此为本合约唯一换行入口
- `Ctrl+J` 别名：Ctrl+Enter 退化为裸 LF（`\x0a`）的终端到达为 `Ctrl+J`，映射为换行（CC
  历史键位），绝不插入字面 `j`；纯 `j` 仍是普通字符
- 多行缓冲：`LineEdit` 扩为多行（缓冲可含换行符），换行插入即缓冲内写入 `\n`；渲染面
  （`test_render_input_multiline_rows` 既有行折行与行数上限滚动）零改动
- 多行光标：`CaretUp`/`CaretDown` 按**硬换行行**移动光标（v1 不做软 wrap 行），列位置按当前
  行内字节偏移保持并夹紧到字符边界；`key_router` 签名增补 caret 偏移入参（仍为纯函数）
- 行编辑键：`Ctrl+A`/`Ctrl+E` 光标跳当前硬行行首/行尾（单行时即缓冲首/尾）；`Ctrl+U` 从光标
  删到当前硬行行首（readline unixLineDiscard，CC useTextInput 同语义；光标在行尾即整行）
- 提交：`Enter`（非兜底形态）提交整段多行文本，`submit_route` 收到原文；trim 语义不变
- 箭头让位：`Up`/`Down` 产出 `CaretUp`/`CaretDown`；光标已在顶/底硬行时产出
  `HistoryPrevious`/`HistoryNext`（历史回填本体归 196，本合约只钉动作产出）
- 运行中回合面回落（fix round）：回合运行中输入栏不是编辑面（编辑动作整体丢弃），
  `drive_turn` 把竖直键动作（CaretUp/CaretDown/HistoryPrevious/HistoryNext）映射回 131 的
  `Scroll(-1/1)`——运行中键盘上下滚动不因箭头让位而丢失；`!` 直执行循环保持缓冲编辑面不变
  <!-- lint-ack: decision-coverage — 运行中回落是 drive_turn 接线层两行映射，无可建的 195 纯函数场景（key_router 场景仍钉 idle 面） -->

- 时间线滚动收敛：`PageUp`/`PageDown` 保持 `Scroll(-5/5)`；新增 mouse capture 协商模式入
  `TerminalGuard`（enable/disable 对称，沿 011 raw/alt-screen/bracketed-paste 恢复族形态）；
  `Event::Mouse` 的 `ScrollUp`/`ScrollDown` 映射 `Scroll(-1/1)`，其余鼠标事件忽略；滚轮永不
  作用于输入栏或历史导航
- 菜单优先：补全菜单开着时 Up/Down 箭头归菜单导航，不产出 CaretUp/CaretDown/
  HistoryPrevious/HistoryNext（钉于「补全菜单开着时箭头仍归菜单」场景）
<!-- lint-ack: precedence-fallback-coverage — 完整模态链（审批框/question 框先于路由器）由 153/189 既有场景守卫，非 195 自身可证面 -->
- 131 场景修订：`test_key_router_arrow_up_down_scroll` 钉定的「Up/Down 滚动时间线」被本合约
  取代，authoring 修订该场景为 PageUp/PageDown 滚动语义（选择器随语义更换为
  `test_key_router_page_keys_still_scroll`，6110351 评审教训）
<!-- lint-ack: decision-coverage — 跨合约 authoring 指令：修订落在 shadow-131 的该场景本身，非 195 场景面可证，指令已履行于 131 修订 -->
<!-- lint-ack: decision-coverage — 负向约束：wire 面不变由既有 contract 回归测试守卫，无可建的 195 自身场景 -->
- 零 wire 变更：`shadow-protocol` 事件词汇、`CURRENT_SESSION_VERSION`、contract 快照面不动；
  多行文本原样进 `UserPrompt` 事件

<!-- lint-ack: error-path — 换行/行编辑的异常面以 no-op 场景钉定（行首 Ctrl+U、菜单互斥、兜底吞反斜杠），无外部 I/O 失败路径可建 -->

## 边界

### Allowed Changes
- crates/shadow-cli/src/editing.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/completion.rs
- crates/shadow-tui/src/env/**
- crates/shadow-tui/src/render/**
- specs/shadow-195-tui-input-multiline-editing.spec.md
- specs/shadow-131-m4-tui-visual-overhaul.spec.md
- specs/shadow-152-m4-input-editing-cursor-ime.spec.md

### 禁止做
- 不引入 vim 模式与 vim 键位（j/k 移动等）
- 不改审批框 / question 框 / `!` 直执行的 Esc 语义（运行中 Esc 中断归 197）
- 不做软 wrap 行间光标导航（v1 排除范围）
- 不允许启用 mouse capture 后不恢复（011 恢复族对称缺陷）
- 不改 shadow-protocol 事件词汇与 wire 版本常量

## 排除范围

- ctrl+r 历史搜索、ctrl+w/k/y kill 系、ctrl+_ 撤销（CC 有而用户未要求）
- 历史条目的存储与回填行为（归 196）
- 运行中输入排队（mid-turn 编辑仍按现状忽略）

## 完成条件

场景: Ctrl+Enter 插入新行
  测试:
    过滤: test_key_router_ctrl_enter_inserts_newline
    层级: 单元
  假设 输入为 "第一行" 且光标在末尾
  当 按 Ctrl+Enter（Enter+CONTROL 修饰）
  那么 缓冲变为 "第一行\n" 且产出 Newline 动作、光标在新行行首

场景: Alt+Enter 插入新行
  测试:
    过滤: test_key_router_alt_enter_inserts_newline
    层级: 单元
  假设 输入非空
  当 按 Alt+Enter（Enter+ALT 修饰）
  那么 产出 Newline 动作且缓冲插入换行

场景: 反斜杠兜底换行
  测试:
    过滤: test_enter_after_backslash_eats_backslash_inserts_newline
    层级: 单元
  假设 输入为 "第一行\\" 且光标在末尾
  当 按 Enter（无修饰）
  那么 反斜杠被移除、缓冲变为 "第一行\n" 且不产生 Submit

场景: 多行文本照常提交
  测试:
    过滤: test_key_router_enter_submits_multiline
    层级: 单元
  假设 输入为 "a\nb" 且无尾随反斜杠
  当 按 Enter
  那么 产出 Submit("a\nb")

场景: Ctrl+A 与 Ctrl+E 跳当前行行首行尾
  测试:
    过滤: test_line_edit_ctrl_a_ctrl_e_move_caret
    层级: 单元
  假设 输入为 "ab\ncd" 且光标在第二行 b 与 c 之间
  当 按 Ctrl+A
  那么 光标到第二行行首（字节偏移 3）
  当 再按 Ctrl+E
  那么 光标到缓冲末尾

场景: Ctrl+U 从光标删到当前行行首
  测试:
    过滤: test_line_edit_ctrl_u_kills_to_line_start
    层级: 单元
  假设 输入为 "ab\ncd" 且光标在第二行 d 之后
  当 按 Ctrl+U
  那么 第二行内容被删除、第一行 "ab" 与换行保留

场景: 行首按 Ctrl+U 为 no-op
  测试:
    过滤: test_line_edit_ctrl_u_noop_at_line_start
    层级: 单元
  假设 光标在任一硬行行首
  当 按 Ctrl+U
  那么 缓冲与光标不变

场景: 多行光标上下移动
  测试:
    过滤: test_line_edit_caret_up_down_between_lines
    层级: 单元
  假设 输入为 "ab\ncdef" 且光标在第二行 e 之后
  当 按 Up
  那么 光标到第一行（列夹紧到第一行行宽内）
  当 再按 Down
  那么 光标回到第二行

场景: 顶行按 Up 产出历史动作
  测试:
    过滤: test_key_router_top_line_up_yields_history_previous
    层级: 单元
  假设 光标在第一硬行
  当 按 Up
  那么 产出 HistoryPrevious 且缓冲不变

场景: 底行按 Down 产出历史动作
  测试:
    过滤: test_key_router_bottom_line_down_yields_history_next
    层级: 单元
  假设 光标在最后硬行
  当 按 Down
  那么 产出 HistoryNext 且缓冲不变

场景: 补全菜单开着时箭头仍归菜单
  测试:
    过滤: test_arrow_keys_owned_by_completion_menu
    层级: 单元
  假设 补全菜单处于打开状态
  当 按 Up / Down
  那么 产出菜单导航动作且不产出 CaretUp/CaretDown/HistoryPrevious/HistoryNext

场景: 滚轮滚动时间线
  测试:
    过滤: test_wheel_scroll_scrolls_timeline
    层级: 单元
  假设 会话时间线可滚动
  当 到达 ScrollUp 鼠标事件
  那么 时间线上滚一行且输入栏与历史导航态不变

场景: mouse capture 启停对称恢复
  测试:
    过滤: test_terminal_guard_restores_mouse_capture
    层级: 守卫
  假设 TerminalGuard 进入
  当 guard drop 或显式 restore
  那么 EnableMouseCapture 与 DisableMouseCapture 恰好各执行一次且先于 raw mode 退出序中的既有恢复面

场景: PageUp/PageDown 保持滚动
  测试:
    过滤: test_key_router_page_keys_still_scroll
    层级: 单元
  假设 任意输入态
  当 按 PageUp / PageDown
  那么 产出 Scroll(-5) / Scroll(5)

场景: Ctrl+J 别名换行
  测试:
    过滤: test_key_router_ctrl_j_inserts_newline
    层级: 单元
  假设 任意输入态
  当 按 Ctrl+J（legacy 终端的 Ctrl+Enter 退化形态）
  那么 产出 Newline 动作且纯 j 仍产出 Char(j)

场景: 松键事件不产生动作
  测试:
    过滤: test_key_router_release_event_inert
    层级: 单元
  假设 kitty 协议终端报告 Release 半事件
  当 到达 Enter 或字符键的 Release
  那么 产出 None（不提交、不插入）而 Repeat 仍产出编辑动作
  <!-- lint-ack: verification-metadata-suggestion — 绑定测试为纯 reducer 内存断言（单元），无真实外部 I/O；「终端报告」字样触发启发式误报（004/021/027 同例） -->
