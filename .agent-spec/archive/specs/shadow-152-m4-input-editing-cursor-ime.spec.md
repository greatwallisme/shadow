spec: task
name: "shadow-152-m4-input-editing-cursor-ime"
inherits: project
tags: [m4, review-fix, tui, cli, input, done]
depends:
  - shadow-146-m4-tui-exit-arms-and-input-source-lifecycle
estimate: 1d
---

## 意图

处置用户实测 findings（2026-08-24 验证属实）：输入栏无法在已输入内容中移动
光标（key_router 无 Left/Right/Home/End 映射，编辑模型只有尾插尾删）；拼音
输入法整词提交后只显示第一个字、其余字滞后到下一次输入才浮现。两个根因：
编辑位置从未作为状态存在（prompt 是纯 String，Char 只 push、Backspace 只
pop）；按键路径上每个字符同步执行补全 refresh（含文件系统扫描），
按键事件到下一帧渲染之间的延迟把 IME 整词提交的 Paste 事件拖过一帧以上，
造成「首字先出、余字滞后」的可见形态。本合约建立字节偏移编辑位置、渲染
光标随编辑位、把补全刷新移出按键关键路径，并以带真实延时的补全调度测试
钉死 IME 提交即时上屏。

## 已定决策

- 编辑位置：输入状态改 `(buffer: String, cursor: usize /* 字节偏移，恒在
  char 边界 */)`；Left/Right 单字符移动（集群感知）、Home/End 跳首尾、
  Backspace 删光标前一字符、Delete 删光标后一字符、Char/Insert 在光标处
  插入——全部操作维护边界安全（断言字节偏移始终落在 char 边界）
<!-- lint-ack: decision-coverage — 由 edit-cursor 规则场景覆盖 -->
- 编辑位渲染：`caret_position` 从 wrapped rows + 光标前置前缀推导（132 渲染
  单源原则扩展到编辑位——渲染光标=编辑位置在 wrap 网格的投影，同一份 rows
  计算，任何编辑位不得渲染为串尾之外）
<!-- lint-ack: observable-decision-coverage — 由渲染光标随编辑位场景覆盖 -->
- 键位协议：Left/Right/Home/End/Delete 走 crossterm KeyCode 原生映射，
  kitty keyboard enhancement 协商形态沿用 130/146（无新协商、无新旗标）；
  补全菜单开启时这些键归属补全导航（142 优先级不变）
<!-- lint-ack: decision-coverage — 由键位归属场景覆盖 -->
- 补全调度：`completion::refresh` 移出按键同步路径——按键后置脏标记，刷新
  由防抖任务执行（空闲 120ms 无新按键才扫文件）；菜单已开启时导航与应用
  不受防抖影响（ApplyTab/ApplyEnter 立即生效）。2026-08-25 复审修订：防抖
  必须绑定**调度唤醒源**——空闲等待的 select 以 `last_key_at+120ms` 为锚、
  仅脏标记置位时武装的 sleep_until 臂唤醒循环体执行刷新；无该臂则停手后
  循环停在事件接收上、刷新分支成死代码、实时菜单永不渲染（142 集成场景
  test_pty_completion_menu_renders_live 钉死此面）
<!-- lint-ack: observable-decision-coverage — 由 ime-instant-render 规则场景与 142 实时菜单集成场景覆盖 -->
- IME 提交零丢字断言：Paste 整词经 Insert 插入后**同帧**渲染全部字符——
  132 的 bracketed paste e2e 断言从单行存在升级为「提交后首帧即含全部字符
  且无中间帧只含部分字符」
<!-- lint-ack: observable-decision-coverage — 由整词同帧场景覆盖 -->

## 边界

### 允许修改
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/completion.rs
- crates/shadow-cli/tests/**
- specs/shadow-142-m4-tui-input-completion.spec.md
- specs/shadow-132-m3-input-multiline-fixes.spec.md

### 禁止做
- 不改 UiAction 之外的键位语义表（131「不发明键位」纪律：只加编辑位必需的
  Left/Right/Home/End/Delete，无 vim 风格、无词级跳转——词级跳转另行定夺）
- 不改补全的候选源、模糊算法与菜单渲染（142 面不动；只动刷新时机）
- 不改输入区多行自适应、wrap_cells 与 0 宽守卫（132 面不动）
- 不引入 unicode-segmentation 等新依赖（集群感知以 char 边界 +
  UnicodeWidthChar 现有依赖实现）
- 不改 146 读取器线程形态与 crossterm::event::poll 唯一真源
- 不在 149 之前实现（回合内按键路由复用其循环结构——依赖顺序硬约束）

## 完成条件

### Rule: edit-cursor — 编辑位置与移动

场景: 光标在串中移动（critical）
  标签: critical
  测试:
    过滤: test_cursor_moves_within_buffer
    层级: 单元
  假设 编辑缓冲为 "abc def" 且光标在串尾
  当 依序 Left 三次与 Home 与 Right 两次
  那么 光标字节偏移为 3（首词之后）且编辑缓冲内容不变

场景: 串中插入与删除
  测试:
    过滤: test_insert_and_delete_at_cursor
    层级: 单元
  假设 编辑缓冲 "ac" 且光标在偏移 1
  当 插入 'b' 后以 Backspace 删除
  那么 缓冲回到 "ac" 且光标仍为 1（Backspace 删的是新插入字符）

场景: 尾部 Backspace 等价旧行为
  测试:
    过滤: test_backspace_at_end_matches_legacy
    层级: 单元
  假设 编辑缓冲 "你好" 且光标在串尾
  当 Backspace
  那么 编辑缓冲余首字符且光标在其串尾（旧尾删语义保持）

场景: 字节偏移恒在字符边界
  测试:
    过滤: test_cursor_stays_on_char_boundary
    层级: 单元
  假设 编辑缓冲含 CJK 与 emoji 混合文本
  当 执行全部编辑操作全集（Left/Right/Home/End/Insert/Backspace/Delete）
  那么 任何断点读取光标偏移都在 char 边界（slice 不 panic）

### Rule: caret-renders-at-edit-position — 渲染光标随编辑位

场景: 串中光标渲染位置
  测试:
    过滤: test_caret_renders_at_cursor_offset
    层级: 单元
  假设 编辑缓冲为四字中文且编辑光标位于后两字之前
  当 渲染提示区并读取光标单元格
  那么 光标列在后两字首字形左侧（按 wrap rows 投影，非串尾）

场景: 多行 wrap 下光标行位
  测试:
    过滤: test_caret_row_on_wrapped_multiline
    层级: 单元
  假设 编辑缓冲超过一行宽且光标在第二行中部
  当 渲染
  那么 光标位于第二行对应列（132 的行位公式对编辑位成立）

### Rule: key-ownership — 键位归属

场景: 补全菜单开启时方向键归补全
  测试:
    过滤: test_arrow_keys_owned_by_completion_menu
    层级: 单元
  假设 补全菜单开启
  当 Up/Down 到达
  那么 移动的是菜单高亮项而非编辑光标/历史/滚动（142 优先级对 195 的新箭头语义保持）

场景: 菜单关闭时方向键移动光标
  测试:
    过滤: test_arrows_move_cursor_when_menu_closed
    层级: 单元
  假设 补全菜单关闭
  当 Left/Right 到达
  那么 编辑光标移动（Up/Down 自合约 195 起为光标行移动/历史翻页，不再滚动）

### Rule: ime-instant-render — IME 整词同帧上屏

场景: 整词提交同帧全显（critical）
  标签: critical
  测试:
    过滤: test_ime_commit_renders_whole_word_same_frame
    层级: 单元
  假设 按键路径以真实延时调度补全（防抖任务存在）且待提交整词为四字中文词
  当 IME 以一次 Paste 提交该整词
  那么 提交后首个渲染帧包含全部四字形且不存在只含部分字形的帧

场景: 按键路径无同步文件扫描
  测试:
    过滤: test_key_path_free_of_sync_completion_scan
    层级: 守卫
  假设 interactive.rs 按键处理路径源码
  当 扫描 Char/Insert/Backspace 处理臂
  那么 不存在 completion::refresh 的同步调用（仅脏标记；守卫钉死禁止回移）

场景: 防抖窗口内连续击键只刷一次
  测试:
    过滤: test_debounce_coalesces_rapid_keys
    层级: 单元
  假设 防抖窗口 120ms
  当 60ms 内连续 5 次按键触发脏标记
  那么 窗口收尾时补全刷新仅执行一次

场景: PTY 中文提交端到端
  测试:
    过滤: test_pty_ime_commit_full_word_visible
    层级: e2e
  假设 PTY harness 注入 bracketed paste 中文整词
  当 读取下一稳定帧
  那么 屏幕提示行含整词全部字形且回车提交路径正常

## 排除范围

- 词级跳转（Ctrl-Left/Right）与按词删除——键位语义扩张另行定夺
- IME preedit（组字窗）内联呈现——终端 IME preedit 由终端模拟器绘制，shadow
  不接管；本合约只保证提交后全量同帧
- 补全候选源与模糊算法（142 面不动）
- 149 实时事件总线（依赖其循环结构但不在本合约实现）
