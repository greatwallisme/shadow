spec: task
name: "shadow-132-m4-tui-input-review-fix"
inherits: project
tags: [m4, fix, tui, input, probe, render, done]
depends:
  - shadow-131-m4-tui-visual-overhaul
  - shadow-130-m4-tui-keyboard-protocol
  - shadow-010-tui-framework
  - shadow-011-tui-env-adaptation
satisfies: [REQ-SHADOW-009]
estimate: 1d
---

## 意图
<!-- lint-ack: vague-verb — 「enhancement」来自合约 130 冻结的 API 名 `probe_keyboard_enhancement`，是标识符而非行为动词，不可改写 -->

a2d390f（TUI 输入修复）评审发现 5 个真实缺陷，本合约类级修复：

1. **probe 盲读**：`probe_keyboard_enhancement` 在 `TerminalGuard::enter`（raw mode）**之前**运行，
   此时 tty 仍处 canonical+echo 模式——无换行的 DSR 响应 `\x1b[?...$u` 永远到不了 `read()`，
   探针在真实终端上必然超时返回 false，合约 130 的 CSI-u 键盘协议从未激活（codex 参考实现先
   `set_modes()` 再探测）。
2. **probe 超时失效**：探测循环只在 WouldBlock 分支查 deadline，n>0 数据路径不查——启动时持续
   输入（粘贴/按住 Enter）让 100ms 窗口无限延伸、忙碌自旋吞掉全部输入、TUI 启动停滞。
3. **输入超行不可见**（用户报告）：输入栏 `Constraint::Length(1)` + Paragraph 无 wrap，超出终端
   宽度的输入被裁剪；codex 按内容自动增高输入区。
4. **光标错位**：光标列按原始 prompt 计算（`\n` 宽 0），渲染按空格（宽 1），多行粘贴光标偏左 N 格；
   且光标不与渲染布局同源，两处计算必然漂移。
5. **0 宽终端 panic**：`input.x + input.width - 1` 在 `cols 0` 时 u16 下溢——debug 构建 panic
   （违反 shadow-tui CLAUDE.md「渲染异常降级为 notice，不 panic」），release 光标回绕 65535。

修复方向已定（用户拍板）：输入栏多行自适应对齐 codex（wrap + 动态高度 + 光标跟随文本末尾）；
探测后置 raw mode（对齐 codex `set_modes()` 先行）。测试形状死纪律：核心逻辑全部纯函数直测
（`wrap_cells` / `caret_position` / `probe_read_loop`），渲染层 TestBackend 断言，PTY e2e 保持。

## 已定决策

- **探测后置 raw mode**：CLI 先 `TerminalGuard::enter(alt_screen, bracketed_paste, false)`（enhancement
  参数固定 false），再 `probe_keyboard_enhancement().await`，成功后 `guard.enable_keyboard_enhancement()`
  （TerminalGuard 新增公开方法，restore 对称弹栈）。`enter` 的 use_keyboard_enhancement 参数**保留**
  （130 既有 lifecycle 测试继续使用，不做接口破坏）。
- **enable 失败降级**：探测成功但协商失败 → `err_out` stderr 提示 + 继续标准键（不退场、不 panic、
  guard 其余模式不残留——场景「enable 失败降级不退场」与结构守卫场景共同覆盖）。
- **`probe_read_loop` 纯函数**（read 闭包 + deadline + wait 闭包三参数）：**deadline 在循环顶部单点
  检查**（覆盖 n>0 数据路径与 WouldBlock 路径，C1 回归守卫）；实测窗口仍 100ms；WouldBlock →
  wait 5ms；EOF(0) / io 错误 → 立即 false。异步包装层保持 fcntl O_NONBLOCK + F_GETFL/F_SETFL +
  恢复原 flags（C6 已证伪：crossterm 对 EAGAIN 安全重轮询，恢复失败不致命，但仍尽力恢复）。
- **输入栏多行自适应**：`wrap_cells` 纯函数按显示格断行（`unicode-width 0.2.0` 与 ratatui 同源宽度
  真源；CJK 宽字符占 2 格且**永不跨行拆分**；单个字形宽于整行 → 跳过显示，prompt 字符串保留）；
  `input_lines` 把 `\r\n`/`\r` 归一为 `\n` 分行、每逻辑行独立 wrap、`❯ ` 前缀只挂首行；输入区高度
  `min(行数, MAX_INPUT_ROWS=5).max(1)`，行数超限 Paragraph scroll 显示**尾部**（光标保持可见）。
- **光标单源**：`caret_position(input_rect, rows) -> Option<Position>` 纯函数，从**同一份 wrapped
  rows** 推导（C4 根因=两处计算漂移，本次单源化）。回退链：`input.width == 0` 或 `input.height == 0`
  → `None`（C3 回归守卫，无 u16 下溢）；否则 x = `input.x + 末行宽`（单行时末行含前缀，多行时末行
  无前缀——公式统一为加末行宽），行超宽时 clamp 到 `input.x + input.width - 1`；y = `input.y +
  可见行数 - 1`（场景「0 宽输入区无光标不 panic」逐级覆盖该回退链）。
  [2026-10-06 批4a TU-5 归真修订] 「光标单源」的实现事实=offset 驱动主面
  `caret_at_offset`（draw() 唯一消费面）；`caret_position` 是尾行锚定变体
 （152 场景钉其几何），二者锚定不同非同算法两写。随批修复 caret_at_offset
  的跨行换行计数缺陷（consumed 不数 `\n`，多行 prompt 尾端光标渲染到文本
  下一行——「ab\ncd」尾端实拍 (0,22) 应为 (2,21)），并以「caret==len 时
  offset==tail」交叉判别（单行/多行/CJK/尾换行四形状）把两函数锁进同一
  几何契约；draw 面另加 tmux 实机验证。
- **提交语义不变**：Enter 提交全文（含粘贴的换行），Backspace 逐字符删除，Paste → `Insert` 整串
  入 prompt——132 只修显示与探测，不改键路由语义。
- **测试形状**：`wrap_cells`/`caret_position`/`probe_read_loop` 纯函数表驱动直测（含 C1/C3/C4 回归
  用例）；渲染层 TestBackend 断言多行形状与 0 宽不 panic；PTY e2e 既有单行 CJK 断言原样通过。

## 边界

### 允许修改
- crates/shadow-tui/src/env/keyboard.rs（probe_read_loop 提取 + deadline 单点 + 文档）
- crates/shadow-tui/src/env/lifecycle.rs（TerminalGuard::enable_keyboard_enhancement 公开方法 + 测试）
- crates/shadow-tui/src/render/mod.rs（input_lines/wrap_cells/caret_position + 动态高度布局 + 测试）
- crates/shadow-cli/src/interactive.rs（探测后置接线 + 结构守卫测试）
- crates/shadow-cli/tests/pty_e2e.rs（如需微调；既有断言应原样通过）
- Cargo.toml + crates/shadow-tui/Cargo.toml（workspace 增 `unicode-width = "=0.2.0"`，与 ratatui
  同源同版，已在 lockfile）
- specs/shadow-132-*.spec.md（本合约自身）、相关测试

### 禁止做
- 不允许改 key_router 的 Insert/Char/Submit/Backspace 语义与 Paste 分支（132 只修显示与探测）
- 不允许改 130 既有 lifecycle 测试断言与 `enter` 签名（接口不破坏）
- 不允许改 Event 词汇表 / shadow-protocol（contract 034 冻结）
- 不允许引入 unicode-width 以外的任何新依赖
- 不允许用 unwrap()/todo!()；unsafe 必须保留 SAFETY 注释（undocumented_unsafe_blocks 门禁）
- 不允许把输入区观感验证留给人工（纯函数 + TestBackend + PTY 全自动化）
- 不允许动 071 wrapped_height 缓存与既有结构守卫（test_render_cache_invalidated_on_all_mutation_sites
  等原样通过）
- 不允许回退事件循环 clone_from 先于 draw 的顺序（a2d390f 已正确，132 不回归）

## 完成条件

### Rule: probe-deadline — 探测窗口纪律（deadline 覆盖全部路径）
场景: 响应首读即达
  测试:
    过滤: test_probe_read_loop_response_found
    层级: 单元
  当 probe_read_loop 的首读即含 CSI-u 帧（`\x1b[?1;1$u`）
  那么 返回 true（不等待 deadline）

场景: 响应分片累积
  测试:
    过滤: test_probe_read_loop_split_frame
    层级: 单元
  当 CSI-u 帧跨多次 read 分批到达（终端分片发送）
  那么 累积后返回 true（帧检测对读边界不敏感）

场景: 持续数据越过期限即止（C1 回归）
  测试:
    过滤: test_probe_read_loop_deadline_while_data_flows
    层级: 单元
  假设 每次 read 都返回无帧的持续数据（启动时粘贴/按住 Enter 的形状）
  当 越过 deadline
  那么 返回 false——数据路径同样受期限约束，循环不无限延伸、不忙碌自旋

场景: WouldBlock 至期限返回假
  测试:
    过滤: test_probe_read_loop_would_block_until_deadline
    层级: 单元
  假设 无响应且 read 持续 WouldBlock（不支持 CSI-u 的终端）
  当 100ms 期限到达
  那么 返回 false（标准键降级路径）

场景: EOF 与读错误立即返回假
  测试:
    过滤: test_probe_read_loop_eof_and_error
    层级: 单元
  当 read 返回 0（EOF）或 io 错误
  那么 立即返回 false（不等 deadline）

### Rule: probe-after-raw-mode — 探测后置于 raw mode
场景: 协商后置接线（结构守卫）
  测试:
    过滤: test_probe_negotiation_after_guard_structural
    层级: 守卫
  当 扫描 interactive.rs 生产源码
  那么 `TerminalGuard::enter` 调用位于 `probe_keyboard_enhancement().await` 之前、且
      `guard.enable_keyboard_enhancement()` 位于探针之后、且协商失败分支含 stderr 提示
      `err_out`——顺序回归即红（canonical 模式探针必然盲读，顺序是特性存亡的单一开关；
      stderr 提示即 output-mode 覆盖）

场景: 后置协商对称恢复
  测试:
    过滤: test_terminal_guard_post_enter_keyboard_enhancement
    层级: 守卫
  当 guard 以 enhancement=false 进入后调用 `enable_keyboard_enhancement()`
  那么 keyboard_enhancement_active() 为 true，restore 后为 false，事件序含
      enable_kb/disable_kb（对称弹栈，与 130 Pop 家族一致）

场景: enable 失败降级不退场
  测试:
    过滤: test_terminal_guard_post_enter_enable_failure_degrades
    层级: 守卫
  当 control 的 enable_keyboard_enhancement 返回错误
  那么 方法返回 Err、guard 保持 raw/alt/bracketed 等其余模式、restore 不弹 disable_kb
      （降级=标准键，终端状态不残留）
  并且 CLI 接线以 stderr 提示后继续（err_out 提示存在、不退出——结构守卫场景断言源码形状）

### Rule: input-multiline — 输入栏多行自适应
场景: 超宽文本按格断行
  测试:
    过滤: test_wrap_cells_cjk_and_ascii
    层级: 单元
  当 wrap_cells 处理 ASCII/CJK 混合文本（宽度真源 `unicode-width 0.2.0` 与 ratatui 同版）
  那么 每行不超过 max_cells 显示格、CJK 占 2 格且不跨行拆分、单个字形宽于整行跳过显示、
      空串产出单个空行（表驱动断言）

场景: 换行输入多行渲染
  测试:
    过滤: test_render_input_multiline_rows
    层级: 单元
  假设 model.prompt 含 `\n`（IME 粘贴多行形状，`\r\n`/`\r` 归一为换行）
  当 渲染
  那么 渲染结果含多行：首行含 `❯ ` 前缀与首段文本，后续行无前缀（TestBackend 逐行断言
      CJK 投影形状）

场景: 动态高度封顶滚动
  测试:
    过滤: test_render_input_rows_capped_scrolled
    层级: 单元
  当 prompt 行数超过 MAX_INPUT_ROWS=5
  那么 高度封顶 5 行且滚动显示尾部：首行前缀随滚动移出、末行可见、内容区不塌陷

场景: 光标位于末行文本末尾（单源，C4 回归）
  测试:
    过滤: test_caret_position_multiline_last_row
    层级: 单元
  当 caret_position 以多行 wrapped rows 计算
  那么 光标在最后可见行文本末尾（x=末行宽，无前缀列偏移；单行时 x=2+文本宽——公式统一为
      x=末行宽，单行末行即含前缀）

场景: 0 宽输入区无光标不 panic（C3 回归）
  测试:
    过滤: test_caret_position_clamped_and_zero_width
    层级: 单元
  假设 input.width==0 或 input.height==0
  那么 caret_position 返回 None（无 u16 下溢，回退链第一级）
  当 行宽超出 input.width
  那么 x 钳制到 `input.x + input.width - 1`（回退链第二级，逐级覆盖）

场景: 0 宽终端整帧渲染不 panic
  测试:
    过滤: test_render_zero_width_input_no_panic
    层级: 单元
  当 以 TestBackend(0, 10) 渲染含中文 prompt 的 Model
  那么 整帧 draw 正常返回（渲染健壮性：异常降级为 notice 不 panic——shadow-tui CLAUDE.md）

场景: 空 prompt 输入行仍可见
  测试:
    过滤: test_render_input_prompt_visible
    层级: 单元
  当 model.prompt 为空
  那么 prompt 行仍渲染 `❯ `（131 既有契约保持）

### Rule: submit-semantics — 提交语义不回归
场景: 粘贴多行完整入 prompt
  测试:
    过滤: test_key_router_paste_inserts_whole_text
    层级: 单元
  当 Event::Paste 携带多行中文文本
  那么 产生 Insert 且文本原样入 prompt（换行保留，Enter 提交全文——132 不改键路由语义）

场景: PTY 端到端粘贴渲染
  测试:
    过滤: test_pty_e2e_bracketed_paste_chinese_input
    层级: 集成
  当 真实 `shadow` 子进程收到 bracketed paste（中文）
  那么 ANSI 输出逐列出现 8 个中文字形（列 3..=17）且光标停在前缀后列 19（
      132 修复后既有断言原样通过，布局不漂移）
