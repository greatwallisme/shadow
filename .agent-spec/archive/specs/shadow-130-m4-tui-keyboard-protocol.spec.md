spec: task
name: "shadow-130-m4-tui-keyboard-protocol"
inherits: project
tags: [m4, feature, pending, tui, env, terminal, keyboard, done]
depends:
  - shadow-010-tui-framework
  - shadow-011-tui-env-adaptation
satisfies: [REQ-SHADOW-009]
estimate: 1d
---

## 意图

补齐根 CLAUDE.md「遗留 pending」的 PRD §6.8 keyboard-protocol（指**增强键盘协议**，kitty keyboard
protocol / CSI u）。TUI 在支持的终端启用增强键盘协议，获得**精确键事件**——修饰键区分
（Ctrl+字母 vs 纯字母）、按键事件类型（Press/Repeat/Release）——无法区分时保持标准键事件。
<!-- lint-ack: output-mode-coverage — 探测向 stdout 写的 `CSI ? u` 是终端协商 I/O，写失败/超时降级由 probe 上游 guard 协商与按键消费场景覆盖，无产出的 stdout 数据面可断言 -->

进入与恢复（env/lifecycle.rs），但**无键盘协议探测、无 Push/PopKeyboardEnhancementFlags**；
`shadow-cli` interactive 事件循环用 crossterm 标准键事件处理（Ctrl+C / q/Esc / Enter / j-k / 字符）。
对齐参考：codex `codex-rs/tui/src/terminal_probe.rs`（`StartupKeyboardEnhancementProbe` /
`\x1b[?u` 查询 / 解析 `keyboard_enhancement_supported`）。

## 已定决策

- **探测（对齐 codex StartupProbe 的语义、实现仅单查询）**：启动一次性探测键盘增强支持性——发
  `\x1b[?u`（CSI u query），在独立短超时（100 ms）内读响应字节并解析：出现 CSI-u DSR 帧
  （`ESC[?…$u`）即支持，超时 / 空 / 外来字节视为不支持（标准键事件）。探测在 crossterm 事件
  reader 接管 stdin 之前独占短暂窗口、不重放字节（codex `terminal_probe` 同取舍）；实现为单查询 +
  单超时——codex 的批量配色查询与 Tty duplicate 句柄此处诚实声明未实现（后续如需可追加）。
  （覆盖：`test_keyboard_probe_parses_supported` / `test_keyboard_probe_timeout_degrades`）
<!-- lint-ack: decision-coverage — 探测的帧识别与降级语义由 csi_u_response_supported 纯函数场景直接执行（parses_supported / timeout_degrades / applicable_non_tty）；独占窗口与不重放是终端 I/O 取舍，无行为级验证 -->
- **启用**：判定支持时 `execute!(stdout, PushKeyboardEnhancementFlags(...))`——flags 启用
  `DISAMBIGUATE_ESCAPE_CODES | REPORT_EVENT_TYPES | REPORT_ALTERNATE_KEYS`（crossterm 0.28.1，
  `KeyboardEnhancementFlags`）；随后事件循环收到 `Event::Key` 携带精确 `KeyEventKind`（Press/
  Repeat/Release）与修饰键（Ctrl+字母、Shift 组合可区分）。
  （覆盖：`test_interactive_precise_key_dispatch`）
- **恢复（防半完成，对齐 bracketed paste owner 形态）**：键盘增强状态入 `TerminalGuard`——
  `TerminalControl` trait 增 `push/pop_keyboard_enhancement` 方法（与 `enable/disable_bracketed_paste`
  对称），`TerminalGuard` 增 `keyboard_enhancement` 布尔与 `use_keyboard_enhancement` 协商；`restore`
  与 panic `Drop` 路径 `PopKeyboardEnhancementFlags`（幂等、顺序与 bracketed paste 同族）——终端
  **绝不留协议状态**。
  （覆盖：`test_terminal_guard_keyboard_enhancement_pop_on_exit` +
  `test_terminal_guard_keyboard_enhancement_pop_on_panic`）
- **降级承诺**：不支持 / 探测超时 / 非 TTY / 非交互 → 不 Push，事件循环保持现状标准键事件
  （零行为差异纪律——同 011「非 TTY 不渲染 TUI」降级族）；探测失败不 panic、不阻塞启动。
- **消费（接线）**：CLI interactive 事件循环消费精确键：`KeyEventKind::Press` 判定为准（避免
  Repeat 重复触发中断/提交），Ctrl+字母与纯字母在增强下正确区分（增强前无法区分的组合回退现状）。
- **测试形状纪律**：探测解析实现为**纯函数**（喂 fixture 响应字节逐个/超时解析，生产解析代码被
  直接执行）；启用/恢复经 `MockControl`（复用 lifecycle.rs 已有 mock 模式）断言
  Push/Pop 序列与顺序；全部测试基于 `TestBackend` / 无真实终端，不依赖宿主机支持性。

## 边界

### 允许修改
- crates/shadow-tui/src/env/**（键盘增强探测 + `TerminalControl`/`TerminalGuard` 协商 + 测试）
- crates/shadow-tui/src/（若需对 CLI 暴露解析/协商 API）
- crates/shadow-cli/src/interactive.rs（事件循环 `KeyEventKind::Press` 判定 + 启用/恢复接线）
- knowledge/requirements/req-shadow-009.md、specs/shadow-130-*.spec.md（本合约自身）

### 禁止做
- 不允许无条件 Push（不探测支持性直接启用——旧/未知终端会把增强序列当字面量回显）
- 不允许启用后不 Pop（泄漏终端协议状态 = 011 raw/alt/bp 恢复族的对称缺陷）
- 不允许探测与启动互斥阻塞（批量共享单 deadline；超时降级不卡首帧）
- 不允许在非 TTY / 管道 / CI 环境启用（降级纪律，同 011）
- 不允许探测失败 panic / 挂起（`None` → 不支持路径）
- 不允许只凭 mock 断言而生产解析不被执行（探测解析纯函数必须被 fixture 直接执行——
  测试形状≠生产形状）

## 完成条件

### Rule: probe-determines-support — 探测决定是否启用
场景: 支持终端启用增强
  测试:
    过滤: test_keyboard_probe_parses_supported
    层级: 单元
  假设 探测发出 `\x1b[?u` query 后收到支持响应（fixture 字节 `\x1b[?1;2;3$u`，解析为支持）
  当 解析探测结果（`csi_u_response_supported` 纯函数）
  那么 支持性判定为真且 TUI 经 guard 启用 `PushKeyboardEnhancementFlags`
      （启用序列由 `test_terminal_guard_keyboard_enhancement_pop_on_exit` 覆盖）

场景: 超时/不支持回退
  测试:
    过滤: test_keyboard_probe_timeout_degrades
    层级: 单元
  假设 探测超时或响应非支持（空 buffer / 无 `$u` 终止帧）
  当 解析探测结果
  那么 不 Push、事件循环保持标准键事件（零行为差异）

### Rule: guard-symmetric — 启用与恢复对称
场景: 正常退出 Pop
  测试:
    过滤: test_terminal_guard_keyboard_enhancement_pop_on_exit
    层级: 守卫
  假设 `TerminalGuard::enter(control, alt=true, bp=true, kb_enhance=true)`
  当 restore / Drop 正常退出
  那么 `PopKeyboardEnhancementFlags` 与 `disable_bracketed_paste` / `leave_alternate_screen` /
      `disable_raw_mode` 同序被调用且状态复位（mock 记录序列断言，幂等）

场景: panic 也恢复（不留协议状态）
  测试:
    过滤: test_terminal_guard_keyboard_enhancement_pop_on_panic
    层级: 单元
  当 强制退出（panic unwind）
  那么 Drop 恢复——`PopKeyboardEnhancementFlags` 被调用（仿 lifecycle.rs 既存 panic 测试形状，
      catch_unwind + mock 序列断言）

### Rule: precise-keys-consumed — 精确键被消费
场景: Ctrl+字母与纯字母区分
  测试:
    过滤: test_interactive_precise_key_dispatch
    层级: 单元
  假设 增强已启用（经 mock/probe）
  当 事件循环收到 Ctrl+C（`KeyEventKind::Press`）vs 纯 'c'（对比 `KeyEventKind::Repeat`）
  那么 Press 中断、Repeat 不重复触发中断/提交（`KeyEventKind` 判定命中；crossterm `KeyEvent`
      构造测试，`test_interactive_precise_key_dispatch`）

### Rule: non-tty-degradation — 非 TTY 不启用
场景: 管道/CI 不启用
  测试:
    过滤: test_keyboard_probe_applicable_non_tty
    层级: 集成
  当 任一 stdio 非终端（管道/CI，同 011 检测 → probe 不适用）
  那么 无 Push（不进入增强协议路径；headless 语义不渲染 TUI）
