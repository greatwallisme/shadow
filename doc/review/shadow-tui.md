# 审核报告：shadow-tui

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-23 |
| 审核方式 | 静态逐文件通读（生产代码全量 + 内联测试抽样核对）+ 全仓调用点计数（含 pub 面「crate 外零消费者」逐一核实）+ 运行验证：`cargo test -p shadow-tui`、`cargo clippy -p shadow-tui --all-targets`、`agent-spec lifecycle --code crates/shadow-tui specs/shadow-010-*.spec.md` 与 `specs/shadow-011-*.spec.md` |
| crate 规模 | 19,256 LOC / 13 文件；`render/mod.rs` 单文件 14,175 行（生产 ~6.2k + 内联测试 ~8k），其余 12 文件合计 ~5.1k |
| 依赖位置 | 仅依赖 `shadow-protocol`（已核实无 core/cli/server 反向依赖）；全仓唯一消费方是 **shadow-cli**，且只落在 `completion.rs` + `interactive.rs` 两个文件 |
| 合约 | 010（框架）、011（环境适配）、189（AskUserQuestion 的 TUI 面）、219（queued/running 三态的 TUI 面）；另承载 131/137/141/142/151/153/169/183/190/192/193/199/204/212/213/214/217 等合约的渲染投影 |
| 需求追溯 | REQ-SHADOW-009（010/011 `satisfies`）、REQ-SHADOW-004 |
| 审核范围 | `src/**` 全部文件、crate `CLAUDE.md`、spec 010/011/189/219 的 TUI 场景、全仓消费点、shadow-cli 的接线面（`interactive.rs` / `completion.rs` / `lib.rs`） |

## 结论

**分层本身是干净的、渲染主体的工程质量很高**：TUI 不做业务决策的边界守得住（无 core/cli/server 导入，`Model::apply` 是穷尽 match 的全量投影），生产代码零 `unwrap()/todo!()/unimplemented!()`，CJK 列宽、缓存失效、测高与绘制单源都有成体系的守卫测试；`cargo test -p shadow-tui` 339 passed/0 failed，clippy 零警告，010/011 两条 spec 的 lifecycle 全 pass。

问题集中在**「契约场景挂在生产不接线的抽象上」**与**「写而不读的残留状态」**两类，性质与 `doc/review/shadow-sanitize.md` 的 SN-1/SN-2 同型：

- 011 的 `env-robustness` 三条场景（SIGHUP / SIGWINCH / stdin EOF）所绑的 `on_sighup/on_sigwinch/on_stdin_eof` 是**纯 helper，生产零消费者**，其场景测试是「调用函数→断言传给它的闭包被执行」的同义反复；真正干活的是 `install_signal_loop` + shadow-cli 自己的 EOF/信号处理。lifecycle 报的 10/10 pass 只证明「测试存在且通过」，不证明机制接线。
- 011 的「交互输出走 stderr」所绑的 `OutputRouter` 同样**生产零消费者**，生产路由是 shadow-cli 自建的一份实现（`shadow-cli/src/lib.rs:178`）。
- 010/011 的若干「集成」场景由**单元/代理测试冒充**（PTY 端到端、release 冷启动 300ms、强制退出恢复终端），真正的 PTY e2e 在 `crates/shadow-cli/tests/pty_e2e.rs`（合约 131 名下）。
- `Model` 里有四处**写而不读**的状态：`tool_index`（且无界增长，文档宣称的 O(1) 查找实际是线性扫描）、`Model::text` 文本归档（生产无读者）、`Activity::waiting_permission`、`Notice::rendered`。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| TU-1 | **P1** | 011 的 SIGHUP/SIGWINCH/EOF 三场景绑在生产零消费者的纯 helper 上，测试是同义反复；生产机制在别处（`install_signal_loop` + CLI） | `env/signal.rs:11,23,31,40`；`shadow-cli/src/interactive.rs:818` |
| TU-2 | **P2** | `OutputRouter` 生产零消费者，011「交互输出走 stderr」的实现面与决策面脱钩 | `env/mod.rs:191,228,241`；`shadow-cli/src/lib.rs:178` |
| TU-3 | P2 | 三个「集成」场景以单元/代理测试冒充（PTY e2e / release 冷启动 300ms / 强制退出恢复终端） | `render/mod.rs:7387,7673,7716` |
| TU-4 | P2 | `Model` 四处写而不读状态，其中 `tool_index` 还会随会话无界增长 | `render/mod.rs:1954,1829,1030,328` |
| TU-5 | P3 | 真死代码：`preview_report` 与 `caret_position` 仅测试引用 | `render/mod.rs:4005,149` |
| TU-6 | P3 | 未使用依赖 `serde`、`tracing` | `Cargo.toml:16,20` |
| TU-7 | P3 | 文档卫生：重复/错挂的 doc 块与残留句共四处 | `render/mod.rs:2329-2340,1832,1950-1954`；`render/mod.rs:7986` |
| TU-8 | P3 | 结构守卫脆弱（统计全源 `Constraint::Length` 字面量）；`#[allow]` 与 12 处 `#[expect]` 不一致 | `render/mod.rs:7985`；`render/mod.rs:5067` |
| TU-9 | P3 | `test_dialog_text_sanitized` 名不副实：TUI 层不做清洗，测试未断言任何清洗 | `render/mod.rs:8487` |
| TU-10 | P3 | 对外 pub 面远大于实际消费：大量 pub 项 crate 外零消费者、`filter_commands` 是无人用的平行实现、`tests/` 空目录 | `lib.rs:20-28`；`complete.rs:187`；`render/mod.rs` 多处（详见正文） |

## 详细发现

### TU-1（P1）011 `env-robustness` 三场景挂在生产零消费者的纯 helper 上，测试同义反复

`env/signal.rs` 定义了三个「处理器」：

```rust
pub fn on_sighup(cleanup: &mut dyn FnMut()) { cleanup(); }          // :23
pub fn on_sigwinch(relayout: &mut dyn FnMut()) { relayout(); }      // :31
pub fn on_stdin_eof(cleanup: &mut dyn FnMut()) -> EofAction { cleanup(); EofAction::Exit }  // :40
```

三者的函数体就是**调用自己的参数**。全仓调用点计数：

| 符号 | crate 外调用点 | crate 内调用点 |
| --- | --- | --- |
| `on_sighup` | **0** | 仅定义 + 测试（`signal.rs:94`） |
| `on_sigwinch` | **0** | 仅定义 + 测试（`signal.rs:109`、`env/mod.rs` 的 `test_tmux_detach_reattach`） |
| `on_stdin_eof` | **0** | 仅定义 + 测试（`signal.rs:101`） |
| `EofAction` | **0** | 同上；且 `EofAction::Pause` **无任何构造点**（`rg 'EofAction::Pause'` 全仓 0 命中） |

唯一接生产的是 `install_signal_loop`（`signal.rs:54`），它**不调用这三个 helper**——它自己 `signal(SignalKind::hangup())?` 等注册监听，然后把事件转给调用方传入的闭包。shadow-cli 的接线是：

```rust
// crates/shadow-cli/src/interactive.rs:818
tokio::spawn(install_signal_loop(
    move || { let _ = shutdown_tx.send(true); },
    || {},                              // ← resize 回调是空闭包
));
```

resize 回调是空闭包；实际的重绘来自 crossterm 自己的事件源（`interactive.rs:2990-3000`：`crossterm::event::poll` 监视 crossterm 的 SIGWINCH pipe 并产出 `Event::Resize`）。stdin EOF 也由 CLI 侧的输入循环自行处理，不经 `on_stdin_eof`。

而三条场景测试是：

```rust
// env/signal.rs:94
fn test_ssh_sighup_clean_exit() { let mut restored = false; on_sighup(&mut || restored = true); assert!(restored); }
// env/signal.rs:101 / :109 同形
```

即「把闭包传进去，断言闭包被调用了」——`on_sighup` 的全部实现就是调用它，测试恒真，与「SSH 断开 → 终端恢复 raw mode 且会话可 resume」没有任何关系。

`agent-spec lifecycle --code crates/shadow-tui specs/shadow-011-...spec.md` 对本 crate 输出 **10/10 pass、零 skip**，但 pass 的依据只是「按名字找到了测试且它通过」（工具输出的 `reason` 为 `covered by explicit test ...`）。这与 `shadow-sanitize` 审核中 SN-1/SN-2 的定性一致：**spec 与文档声称的机制不存在于生产路径**，任何按文档评估 011 鲁棒性的人都会高估一层。

**建议**（二选一）：
1. 把这三条场景改绑到真实路径：SIGHUP 断言会话落盘 + `--resume` 可续（在 shadow-cli 侧，`pty_e2e.rs:866 test_pty_hangup_exits_idle_tui` 已有同类实证）；SIGWINCH 断言 crossterm `Event::Resize` 驱动的重绘；stdin EOF 断言 CLI 的退出路径。同时删除 `on_sighup/on_sigwinch/on_stdin_eof`/`EofAction` 四个零消费者符号（或让 `install_signal_loop` 真正复用它们）。
2. 若决定保留 helper 作为「可测试的组合点」，则把 spec 011 的场景改述为对 `install_signal_loop` 的断言，并至少在 crate 内给 helper 加一条「被 `install_signal_loop` 调用」的结构守卫——现状是 helper 与真路径之间连调用关系都不存在。

### TU-2（P2）`OutputRouter` 生产零消费者，011 的 stderr 路由决策与实现脱钩

`env/mod.rs:191` 的 `OutputRouter<D, I>`（`write_data`/`write_status`/`print_status`）是 spec 011 决策「交互输出走 stderr，stdout 保留数据」的**唯一落地物**，但：

- 全仓 `shadow_tui::OutputRouter` 调用点 **0**（`env/mod.rs` 内 6 处引用全部是定义与测试；`lib.rs:23` 是一次 `pub use` 重导出，无人使用）。
- 生产的 stderr 路由是 shadow-cli 自建的一份：`crates/shadow-cli/src/lib.rs:178-182`（`/// Writes a progress / diagnostic line to stderr`）。
- 场景 `test_interactive_output_on_stderr`（`env/mod.rs:343`）在测试里 `OutputRouter::new(Vec::new(), Vec::new())` 自建实例再断言分流——**自证闭环**，与 CLI 的真实输出路径无关。
- 附带事实：TUI 主渲染目标是 **stdout**（`interactive.rs:837` `CrosstermBackend::new(std::io::stdout())`），这与 spec 011「交互输出走 stderr」的字面表述也不一致（全屏 TUI 用 stdout 是惯例，但 spec 与 `CLAUDE.md` 的 env 条目都在描述 stderr 路由）。

**建议**：把 `OutputRouter` 接进 shadow-cli 的输出路径（替换其自建 helper），或删除 `OutputRouter` 与 `lib.rs` 的重导出、把 011 决策改述为「数据走 stdout；非 TUI 面的进度/诊断走 stderr（实现见 shadow-cli）」，并让场景断言 CLI 的实际行为。

### TU-3（P2）三个「集成」场景以单元/代理测试冒充

| 场景（spec） | spec 的 `假设/当/那么` | 实际测试 |
| --- | --- | --- |
| `test_pty_end_to_end_render`（011，集成） | PTY 环境 spawn 真实二进制，喂按键，抓 ANSI 字节流 | `render/mod.rs:7716`：进程内 `CrosstermBackend` + 自建 `SharedSink` 字节缓冲，**无 PTY、无子进程、无按键**；测试自注「Hermetic PTY proxy」 |
| `test_cold_start_to_first_frame`（010，集成） | release 二进制与基准环境，从进程启动到 TUI 首帧可交互 < 300ms | `render/mod.rs:7387`：`TestBackend` 上单帧 `draw()` 的耗时 < 300ms（进程已启动、编码已完成、无终端协商、无键盘探测） |
| `test_exit_restores_terminal`（010，集成） | 一次强制退出 → 终端恢复 raw mode 且备用屏幕退出 | `render/mod.rs:7673`：只断言「渲染不改 `model.text`」；测试自注「that lifecycle lives in `env`, verified there」 |

真正覆盖这些行为的是别处的测试：PTY 端到端在 `crates/shadow-cli/tests/pty_e2e.rs`（19 个 `test_pty_*`，合约 131 名下，用 util-linux `script` 起真 TTY、程序化抓屏）；终端恢复在 `env/lifecycle.rs:475 test_exit_restores_raw_mode`（011 名下，mock control 记录 enable/disable 序，含 panic 路径）。

问题不是「没测」，而是**同名场景与测试语义不符**：`test_pty_end_to_end_render` 这个名字在 shadow-tui 下永真，而 spec 011 用它充当「PTY 端到端」的验收。shadow-sanitize 审核对同类现象（场景名对得上但断言的是别的机制）按 P1/P2 计。

**建议**：把 010/011 的这三条场景改绑到真相：`test_pty_end_to_end_render` 指向 `shadow-cli/tests/pty_e2e.rs` 的实机用例（或把 spec 011 的 PTY 场景标注为跨 crate 实现，与 sanitize 审核里 `test_chokepoint_reapplication_single_layer` 跨 crate 绑定的做法一致）；冷启动场景要么改成真进程计时（放进 shadow-cli 的 CLI 契约测试），要么把 spec 的 `假设 release 二进制与基准环境` 改述为「单帧渲染耗时」。

### TU-4（P2）`Model` 四处写而不读的状态

| 状态 | 写入点 | 读取点 | 影响 |
| --- | --- | --- | --- |
| `tool_index: HashSet<String>`（`render/mod.rs:1954`） | `push_tool_card`（:3539，`:3541` 处 insert）插入；`clear_timeline`（:3875）清空 | **无** | 每产生一个 tool_call 就插入一条，`MAX_TIMELINE_BLOCKS` 淘汰 block 时**不删元素** → 长会话下无界增长。字段文档称「a `ToolResult` resolves its card in O(1) regardless of the flow's eviction」，但 `apply_tool_result`（:3558）实际是 `for block in &mut self.blocks` 线性扫描；`push_tool_card` 的注释同样宣称「the call-id set keeps the O(1) result lookup」。**文档与实现相反** |
| `Model::text: TextBuffer`（:1829） | `flush_text`（:2560，`:2568` 处 push）每个 delta 都 push；`clear_timeline`（:3869，`:3871` 处清 text） | 仅测试（`render/mod.rs` 多处 + `shadow-cli/src/interactive.rs:8968,12667,12717` 全在测试模块内） | 生产无读者：渲染源已是 timeline blocks（131），这份「archive; contract 010 semantics preserved」是纯成本（≤5000 行 × 每行 ≤10000 字符，且每个 delta 双写） |
| `Activity::waiting_permission`（:1030） | 仅 `Activity::idle()` 初始化一个 `false`（:1053） | **无**（全仓 2 处命中＝声明＋初始化） | 死字段；且 `#[expect(clippy::struct_excessive_bools, reason = "the four flags ARE the phase state (running/streaming/waiting/compacting)")]` 用它当豁免理由 |
| `Notice::rendered`（:328）+ `Notice::rendered()`（:373） | `Notice::new` 构造 `format!("* {message}")` | **无**（`.rendered` 全仓仅 `render/mod.rs:374` 一处，即访问器自身） | 文档称「built once at construction so the per-frame loop does not re-format a fresh String（contract 071）」；`push_notice`（:3905）把 `levels/message/details` 搬进 `TimelineBlock::Notice` 后**丢弃 `rendered`**，绘制路径每帧 `format!("{}{message}", notice_prefix(*level))` 重新格式化——恰好是它声称要避免的事 |

**建议**：`tool_index` 要么接成真正的索引（`apply_tool_result`/`apply_tool_call_started` 走它，并在 block 淘汰时同步移除），要么删除字段与相关注释；`Model::text` 若确无读者（除测试）则删或标注为 test-only（并同步 010 的 archive 表述）；`waiting_permission` 删除；`Notice::rendered` 要么让绘制路径真的消费它（`push_notice` 时把成品行带进 block），要么删字段/访问器并把 071 的表述改到实际机制上。

### TU-5（P3）真死代码：`preview_report`、`caret_position`

- `preview_report`（`render/mod.rs:4005`）：crate 外无代码消费者（`shadow-core/src/prompt/texts.rs:199` 只是一条注释提及，说明它「no production caller」）；crate 内只有定义 + 测试（:12025/:12029）。它是有意保留的人工评审产物（09-13/09-14 交付物），但确实以 pub API 形式随库发布。
- `caret_position`（`render/mod.rs:149`）：生产零调用；引用只有测试模块的 import（:6262）与三个用例（:11895/:11905/:11918）。输入行的 caret 已由 `caret_at_offset`（:92，生产在用）承接。

**建议**：`caret_position` 直接删除（被 `caret_at_offset` 取代）；`preview_report` 要么移进 `#[cfg(test)]` 或 `examples/`，要么保留但在 `CLAUDE.md` 里点明它是「非生产交付物」。

### TU-6（P3）未使用依赖

`crates/shadow-tui/Cargo.toml` 声明了 `serde`（:16）与 `tracing`（:20），全 `src/` 内 **0 处引用**（`rg 'tracing'` 无命中；`serde::`/`Serialize`/`Deserialize` 无命中，只有 `serde_json` 在用）。属清单面的死配置（与 shadow-sanitize 审核 SN-9 同型）。

**建议**：删除这两行；`chrono`/`tokio`/`libc`/`pulldown-cmark`/`unicode-width`/`thiserror`/`serde_json`/`ratatui`/`crossterm`/`shadow-protocol` 均有实际使用，保留。

### TU-7（P3）文档卫生：重复/错挂的 doc 块与残留句

1. **`format_duration_ms` 与 `tool_card_row_texts` 的 doc 粘连**（`render/mod.rs:2329-2340`）：`tool_card_row_texts` 的整段文档（"One timeline tool card's display rows (contract 151)…by construction."）被拼到 `format_duration_ms` 的文档前面，随后又在 :2347-2356 原样重复一遍给 `tool_card_row_texts`。结果 `format_duration_ms` 的文档首段在描述卡片行族（与函数无关），而 `tool_card_row_texts` 是正常的一份。这是 746a304（「时长格式化单源」）落盘时的复制粘贴残留。
2. **`Model::turn` 字段文档错挂**（:1831-1832）：首句 "Tool invocation cards keyed in arrival order (bounded, contract 052)." 描述的是已被移除的工具卡片侧栏（现存于 `blocks` 的注释），与实际字段「Active turn information, if any.」无关。
3. **`tool_index` 字段文档残句**（:1950-1954）："…Replaced the former index map when cards left the side pane." 之后多出一句孤立的 "instead of a linear scan (contract 052)."，是被截断句子的尾巴。
4. **结构守卫注释与断言不符**（:7986）：`test_no_separate_tools_pane_structural` 的注释写「the draw layout is six areas」，同一测试随后断言九个 `Constraint::Length`（并带注释「nine-area layout」）——7cc085a 把八带扩成九带时改了计数没改首句。

**建议**：四处一次清掉；第 1 条建议同时把 `format_duration_ms` 的文档改成它自己的描述（现文档块里那段 219 duration face 文字是对的，只要去掉前面粘连的卡片行族段落）。

### TU-8（P3）脆弱结构守卫 + `#[allow]`/`#[expect]` 不一致

- `test_no_separate_tools_pane_structural`（:7985）用 `prod.matches("Constraint::Length").count() == 9` 守卫「没有独立工具面板」。这是个**全源字面量计数**而非结构断言：任何在别处新增 `Layout::vertical([Constraint::Length(n)])`（例如给某个 overlay 加一条定高行）都会让这条守卫误报，而它想守的「tools pane 不复存在」与该计数并无因果关系。同类守卫 `test_no_second_ctx_division_structural`（:11626）用「禁用串必须不出现」的负向断言，健壮得多。
- crate 内 12 处 `#[expect(...)]`，唯独 `draw_question_overlay`（:5067）用 `#[allow(clippy::too_many_lines, reason = ...)]`。两者语义不同：`expect` 在 lint 不再触发时会报「unfulfilled expectation」从而暴露过期豁免；`allow` 不会。仓库纪律（`AGENTS.md`）要求 item 级豁免带 reason（已满足），但同一 crate 混用会让过期豁免静默留存。

**建议**：把结构守卫改成对具体符号/调用形状的断言（例如断言生产段不含 `tools_height` / `fn tool_lines`——已有——再补一条覆盖区数来源的单源断言，而不是裸计数）；把 `#[allow]` 改成 `#[expect]`。

### TU-9（P3）`test_dialog_text_sanitized` 名不副实

`render/mod.rs:8487` 的 `test_dialog_text_sanitized` 只做两件事：断言审批框渲染出命令文本、断言 `"rm -rf"` 出现次数 ≤2。测试自己的注释就说明了「the singleline guarantee is enforced at the EVENT SOURCE (the core flattens control characters before emitting)」——也就是说，**TUI 层不做任何清洗**，而测试名却宣称「dialog text sanitized」。

这不是缺陷（清洗确实在上游 core，符合 033 的单源纪律），但测试名会让后续评审误以为 TUI 侧有清洗守卫。另外 TUI 侧确实没有任何守卫能防止「上游退化后控制字符进入端到端绘制」——`draw_approval_overlay` 直接 `wrap_cells_prefix` 后进 Paragraph。

**建议**：改名为 `test_dialog_text_renders_command_once` 之类；若认为 TUI 侧值得加一道纵深守卫，可补一条断言「审批文本中的 C0 控制字符不进入渲染行」并把上游单源纪律写进注释。

### TU-10（P3）对外 pub 面远大于实际消费

shadow-tui 以 `pub mod render/env/complete` 暴露公开面，模块内几乎所有 `pub` 项都对外可达。实际消费方只有 shadow-cli 的 `interactive.rs` + `completion.rs` 两个文件（`shadow_tui::xxx` 限定引用 140+ 处，另有 `use shadow_tui::{...}` 导入后的裸名使用）。

以下 pub 项经全仓 `rg "\b<符号>\b" crates/ --glob '!crates/shadow-tui/**'` 逐一核实为**零外部消费者**（crate 内部仍在用，属对外冗余 API 面）：

- render 类型/结构：`TurnInfo`、`Notice`、`NoticeLevel`、`SubagentRow`、`SubagentUsageFold`、`SubagentState`、`RenderedMarkdown`、`McpPanelRow`、`TextBuffer`、`ToolCard`、`ToolResultView`、`QuestionRow`、`QuestionPageState`、`StreamBlock`、`StreamFace`、`SubagentStream`。
  （注：外部对 `Notice` 的命中全部是 `TimelineBlock::Notice` 变体与一条文档注释，不是 `Notice` 结构体；而 `TimelineBlock` 本身、`Activity`、`PermissionMode`、`EffortLevel`、`BlockHeight`、`Palette`、`UiStats`、各 Picker/Panel 类型与其余 Key 枚举则确有 shadow-cli 消费，不在此列。）
- render 自由函数/常量：`caret_at_offset`、`activity_glyph`、`activity_label`、`activity_over_threshold`、`running_card_marker`、`tool_arg_summary`、`tool_display_name`、`command_row_family`、`bash_exec_row_texts`、`compact_direction_options`、`format_ctx_percent`、`ctx_permille`、`format_rate_percent`、`COMPLETION_MAX_VISIBLE`、`COMPLETION_POPUP_MIN_WIDTH`、`EXPANDED_COMMAND_ROWS_CAP`、`EXPANDED_RESULT_ROWS_CAP`、`DEFAULT_TEXT_LINE_CHARS`（`preview_report`、`caret_position` 同为零外部消费者，见 TU-5）。
- render 子模块重导出：diff 的 `DiffLine`/`DiffLineKind`/`parse_unified_diff`；markdown 的 `MarkdownRender`/`MdColors`/`render_markdown`/`render_markdown_with`。
- env：`OutputRouter`（见 TU-2）、`TerminalControl`（trait，仅作 `TerminalGuard` 的 bound 在内部使用）、`EofAction`/`on_sighup`/`on_sigwinch`/`on_stdin_eof`（见 TU-1）、`csi_u_response_supported`/`keyboard_probe_applicable`。
- complete：`filter_commands`、`score_path`、`MAX_FILE_CANDIDATES`。
- error：`TuiError`（CLI 只经 `TerminalGuard` 返回值的 `Display` 输出，未命名该类型）。

其中 **`filter_commands`（`complete.rs:187`）是「无人用的平行实现」**：模块文档说命令/技能名走子序列模糊匹配，但 shadow-cli 的 `completion::refresh`（`completion.rs:304-320`）是内联 `fuzzy_score` + 自己排序（因为它需要同时携带 `ItemKind`），从未调用 `filter_commands`。也就是说同一个聚合有两份实现，导出的那份零消费者。

另有 `crates/shadow-tui/tests/` 是一个**空目录**（`git ls-tree` 中不存在，仅存于工作树）——010 的「排除范围」把 PTY e2e 划给 011，011 的场景又都落在 `src/` 内联，该目录目前无内容。

**建议**：给这层做一次可见性收敛——把纯内部类型（`TextBuffer`/`ToolCard`/`Notice`/`Subagent*`/`QuestionRow` 等）降为 `pub(crate)`，把 `lib.rs` 的重导出收缩到真实消费面；`filter_commands` 要么被 shadow-cli 采用（把 `ItemKind` 作为闭包参数传入），要么删除；空 `tests/` 目录删除。

## 通过的检查项

- **红线**：无 SQLite / 嵌入式库 / 向量检索 / embedding / Responses API / 本地模型；无 `unwrap()`/`todo!()`/`unimplemented!()`（生产段全量 grep，仅 2 处 `unreachable!` 且都带「quality-gate justified-unreachable」理由：`render/mod.rs:937,956`）；无 file 级 `#![allow]`；`Cargo.toml` 各依赖走 workspace 单源。
- **边界（TUI 只渲染不决策）**：`crates/shadow-tui` 不导入 shadow-core/cli/server/provider/rollout/config/execpolicy（`rg 'shadow_(core|cli|server|provider|rollout|config|execpolicy)' src/` 零命中）；唯一外部 shadow-\* 引用是 `shadow-protocol`（`use shadow_protocol::{Event, EventKind, EventOrigin, ToolResultRef}`）。反向依赖干净。
- **事件投影穷尽性**：`Model::apply` 对 `EventKind` 是**无通配臂**的穷尽 match（`:2727` 起），新增词汇会编译失败；malformed/out-of-order 载荷（未知 call_id 的结果、`arguments: null`）降级为 notice 而非 panic（`test_render_error_no_crash` :7686）。事件词汇表单源来自 `shadow-protocol`，TUI 未自造。
- **渲染鲁棒性**：生产路径无 panic 面（无 unwrap/panic；`question.rs` 的 `self.pages[self.page]` 访问均被 `on_review()`/`current_spec()`/`cursor_on_other()` 前置守卫覆盖）；零宽/极窄/极矮终端有显式用例（`test_render_zero_width_input_no_panic`、`test_footer_extreme_short_frame_no_panic`、`test_rewind_choice_overlay_narrow_frame_no_panic`、`test_render_all_widths_no_panic`）。
- **测量/绘制单源（140/185/214）**：`block_rows`（测高）与 `push_block_lines`（绘制）共享 `tool_card_row_texts`/`bash_exec_row_texts`/`reasoning_row_texts` 的行族；测高走 ratatui 自己的 `WordWrapper`（`wrap_rows_ratatui` → `Paragraph::line_count`），并有 `test_wrapped_height_matches_rendered_rows_all_blocks`、`test_viewport_slice_matches_full_build_bytes`、`test_measure_never_seeds_palette_less_cache` 等守卫；`BlockHeight` 按宽度键控、在每个变更点 `invalidate`（`test_block_cache_invalidated_on_all_mutation_sites`）。
- **219 三态语义**：`ToolCard.started`（queued→running）由 `ToolCallStarted` fold 单独翻转；`styled_card_rows` 在绘制期做 queued=`◌` 静态 / running=闪烁 / 终态=静态的替换，且**不改行文本**（宽度恒 1，测高不失效）；回合终态与 resume 归档分别把 queued/running 退静态（`test_tui_queued_card_static_marker_while_running` critical、`test_tui_turn_end_archives_queued_cards`、`test_tui_resume_archives_queued_cards`、`test_stale_pending_card_stays_static_after_turn_end`）。耗时段 `format_duration_ms` 单源（1.5s / 870ms，字段缺席不显示）。
- **189 对话框纪律**：视图层零业务语义（`raw_answers` 只投影，`build_outcome` 在 core 单源），键处理 `apply_key` 单源供 idle/回合中两站点复用；Other 行捕获空格与数字（`test_other_row_captures_space_and_digits`）、数字直选即选即交、复核屏部分提交、CJK 题头按显示宽度截断（`test_nav_chips_cjk_display_width`）均有对应用例；编辑器挂起/复原字节一致（`test_question_view_suspends_editor_restores_prompt`）。
- **模态纪律**：审批框/`/mcp`/`/status`/`/resume`/`/rewind`/`/compact`/子代理视图/问题框共用一个 `editor_suspended` 判定与 `draw_modal_overlays` 栈序（子代理视图在栈底，保证 Esc 落到上层对话框），各 overlay 的 `inner.width < 4 || inner.height < 2` 早退防窄帧 panic。
- **CJK 宽度**：`unicode-width` 贯穿 markdown 表格收缩、nav chip 截断、输入 caret 投影，且 VS16 emoji 序列按 2 格计（`markdown.rs` `char_pair_width`）；`test_wrap_cells_cjk_and_ascii`、`test_full_width_cjk_user_row_parity`、`test_markdown_table_streaming_narrow_reflow` 覆盖。
- **缓存前缀纪律不越界**：TUI 只投影 `UiStats.cache_hit`（core 快照），未在本层做任何命中率计算或断点推断；`footer` 命中率段与 core 的「break 不同步」既定语义一致（`crates/shadow-core/CLAUDE.md`「已知设计语义」节）。
- **测试基线**：`cargo test -p shadow-tui` → **339 passed / 0 failed**；`cargo clippy -p shadow-tui --all-targets` → **零警告**；`agent-spec lifecycle --code crates/shadow-tui specs/shadow-010-tui-framework.spec.md` → **7/7 pass**，`specs/shadow-011-tui-env-adaptation.spec.md` → **10/10 pass**（均零 skip/零 uncertain，但 TU-1/TU-3 指出其中部分 pass 的语义问题）。

## 建议优先级

1. **TU-1 / TU-3**：先定「改绑真实路径还是改述场景」——这两条决定 010/011 里有多少「验收」是虚的；不处理的话，后续任何按 spec 评估 TUI 端鲁棒性的人都会误判（与 shadow-sanitize 的 SN-1/SN-2 是同一类风险）。改绑成本低：`shadow-cli/tests/pty_e2e.rs` 与 `env/lifecycle.rs` 的测试都已在位。
2. **TU-4**：唯一有实际运行影响的缺陷（`tool_index` 无界增长 + 文档与实现相反）；`Model::text`/`waiting_permission`/`Notice::rendered` 是同一次清理可以做掉的残留。
3. **TU-2**：决定 `OutputRouter` 接线或删除，并同步 011 决策/CLAUDE.md 的 stderr 表述（顺带澄清 TUI 主渲染走 stdout）。
4. **TU-6 / TU-7 / TU-8 / TU-9**：清单与文档收尾，成本最低、一次性可清。
5. **TU-5 / TU-10**：可见性收敛（内部类型降 `pub(crate)`、收缩重导出、删 `filter_commands` 平行实现与空 `tests/`）——量比较大但机械，建议与下一次动 `render/` 的合约一起做。
6. 结构性观察（非缺陷，供后续决策）：`render/mod.rs` 单文件 14,175 行（生产 ~6.2k），承载 17+ 合约的渲染投影；`render/` 下已拆出 diff/markdown/question/subagent_view 四个子模块，但 timeline/overlay/工具卡三大块仍集中在 `mod.rs`。若后续继续增面，建议按「timeline 投影 / overlay 家族 / 卡片行族」再拆一层。
