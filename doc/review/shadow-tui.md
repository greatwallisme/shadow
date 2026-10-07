# 审核报告：shadow-tui（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码 + 旧 finding 逐条复核 + shadow-cli 接线面核对；未跑 cargo） |
| crate 规模 | 20,904 LOC / 12 文件；`render/mod.rs` 单文件 15,781 行（生产 ~6.4k + 内联测试 ~9.3k，369 个 `#[test]`，较旧报告 +30） |
| 依赖位置 | 依赖 `shadow-protocol` + **`shadow-core`（新）** + ratatui/crossterm/tokio/chrono/pulldown-cmark/unicode-width/serde_json/thiserror/libc；全仓唯一消费方仍是 shadow-cli（`interactive.rs`/`completion.rs`） |
| 参照合约 | 010/011（框架、环境适配）、130/131/132（键盘/视觉/输入）、140/141/142/149/151/152/167/169/174/175/176/177/182/183/185/189/192/195/196/212/213/214/219/232 的 TUI 渲染投影面 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁（test/clippy/fmt/lifecycle）；未做 tmux 实机渲染冒烟；未逐条跑 `agent-spec lifecycle`；未审 shadow-cli `interactive.rs` 11k 行事件循环的逐行语义（仅审其与 shadow-tui 的接线面）；未审 `render/markdown.rs`/`question.rs` 全部内联测试 |

## 0. 结论摘要

**渲染主体工程质量依旧很高，但工程债务几乎原样留存**：TUI 不决策的边界（`Model::apply` 无通配臂的穷尽 match，`render/mod.rs:2811` 起，末尾 `DebugTrace` 臂 `:3252`，无 `_ => {}`）、CJK 列宽、测高/绘制单源、缓存失效守卫、模态纪律、`TerminalGuard` 的 panic 恢复都经得起复核。但 2026-09-23 旧报告的 10 条 finding **全部仍然存在**（仅行号漂移），其中 TU-1/TU-3（011 三条 env-robustness 场景绑在零消费者 helper 上、三条「集成」场景以单元/代理测试冒充）性质最重——它们让「按 spec 评估 TUI 鲁棒性」系统性高估。本轮另发现两处**新**问题：crate 新增 `shadow-core` 依赖边（改变了旧报告的「仅依赖 shadow-protocol」结论与分层叙事），以及 213 子代理实时视图的**全缓冲每帧重建 + 松散内存上界**。

| 编号 | 严重度 | 一句话 | 位置 | 状态 |
| --- | --- | --- | --- | --- |
| TU-1 | **P1** | 011 SIGHUP/SIGWINCH/EOF 三场景绑在生产零消费者的纯 helper 上，测试同义反复 | `env/signal.rs:23,31,40`；`shadow-cli/src/interactive.rs:1015` | 旧 finding，仍存在 |
| TU-2 | P2 | `OutputRouter` 生产零消费者，011「交互输出走 stderr」实现面与决策面脱钩 | `env/mod.rs:191`；`shadow-cli/src/lib.rs:263` | 旧 finding，仍存在 |
| TU-3 | P2 | 三条「集成」场景以单元/代理测试冒充（PTY e2e / 冷启动 300ms / 退出恢复终端） | `render/mod.rs:7979,8265,8308` | 旧 finding，仍存在 |
| TU-4 | P2 | `Model` 四处写而不读状态，`tool_index` 随会话无界增长且文档与实现相反 | `render/mod.rs:1993,1841,1038,321` | 旧 finding，仍存在 |
| TU-5 | P3 | 真死代码 `preview_report` / `caret_position` 仅测试引用 | `render/mod.rs:4263,149` | 旧 finding，仍存在 |
| TU-6 | P3 | 未使用依赖 `serde`、`tracing` | `Cargo.toml:16,20` | 旧 finding，仍存在 |
| TU-7 | P3 | 文档卫生：四处错挂/残留 doc 块（另见 NT-3 新增两处同类） | `render/mod.rs:2405,1832,1990,8578` | 旧 finding，仍存在 |
| TU-8 | P3 | 结构守卫脆弱（全源 `Constraint::Length` 计数）；`#[allow]` 与 12 处 `#[expect]` 不一致 | `render/mod.rs:8594,5579` | 旧 finding，仍存在 |
| TU-9 | P3 | `test_dialog_text_sanitized` 名不副实（TUI 层不清洗且未断言清洗） | `render/mod.rs:9079` | 旧 finding，仍存在 |
| TU-10 | P3 | 对外 pub 面远超实际消费；`filter_commands` 无人用的平行实现；空 `tests/` 目录 | `lib.rs:21`；`complete.rs:187` | 旧 finding，仍存在 |
| NT-1 | P3 | 新增 `shadow-core` 依赖边，改变旧报告分层结论；crate CLAUDE.md 未记录 | `Cargo.toml:28`；`render/mod.rs:1860,2563` | 本轮新发现 |
| NT-2 | P3 | 213 子代理实时视图每帧重建**全缓冲**并双重折行，内存上界 4096×64KiB/子代理 | `render/mod.rs:4789,4813`；`subagent_view.rs:23,31` | 本轮新发现 |
| NT-3 | P4 | `wrap_cells_prefix` / `caret_at_offset` 的 doc 粘连，`caret_position` 反而无 doc | `render/mod.rs:46,77,149` | 本轮新发现 |
| NT-4 | P4 | 生产 `unreachable!` 从 2 处增至 5 处，新增 3 处无 justification 注释 | `render/mod.rs:945,964,3019,3385,3525` | 本轮新发现 |
| NT-5 | P4 | `draw()` 内 `scroll` 与 `caret_scroll` 逐字重复计算 | `render/mod.rs:4663-4668` | 本轮新发现 |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| TU-1 | 011 三场景绑零消费者 helper | **仍存在** | `env/signal.rs:23`(`on_sighup`)/`:31`(`on_sigwinch`)/`:40`(`on_stdin_eof`) 函数体即调用传入闭包；全仓调用点仅定义 + 测试（`signal.rs:91-113`、`env/mod.rs:452`）；生产唯一 `install_signal_loop`（`signal.rs:54`）不调用三者；CLI 接线 `interactive.rs:1015` 的 resize 回调是 `|| {}`。`EofAction::Pause`（`signal.rs:15`）仍零构造点 |
| TU-2 | `OutputRouter` 生产零消费者 | **仍存在** | `env/mod.rs:191` 定义、`:275` 测试自建；`lib.rs:22` 重导出；CLI 用自建 `err_out`（`lib.rs:263-267`）；TUI 主渲染走 **stdout**（`interactive.rs:1078`），与 `env/mod.rs:6`「always routed to stderr」及 CLAUDE.md 表述不符 |
| TU-3 | 三集成场景以单元/代理冒充 | **仍存在** | `test_cold_start_to_first_frame`（`:7979`）仍是 TestBackend 单帧 `draw()` 计时；`test_pty_end_to_end_render`（`:8308`）仍是进程内 `CrosstermBackend`+`SharedSink`、无 PTY/子进程/按键；`test_exit_restores_terminal`（`:8265`）仅断言渲染不改 `model.text`（真实守卫在 `env/lifecycle.rs:444,475`） |
| TU-4 | 四处写而不读 | **仍存在** | `tool_index`：声明 `:1993`、insert `:3698`、clear `:4114`，**无读点**（`apply_tool_result :3715` 仍线性扫描全部 blocks）；`Model::text`：`:1841` 写入 `:2651`、clear `:4110`，生产零读者（全仓读点均在测试模块，如 `interactive.rs:11152`）；`waiting_permission`：`:1038`+`:1061` 全仓仅 2 处；`Notice::rendered`：`:321` 字段 + `:373` 访问器，`.rendered()` 全仓 **0 调用**，`push_notice :4163` 丢弃该字段，绘制每帧 `format!` 重排（`render/mod.rs:6315` Notice 臂） |
| TU-5 | 死代码 | **仍存在** | `preview_report`（`:4263`）仅测试（`:13591`）+ `shadow-core/src/prompt/texts.rs:199` 注释；`caret_position`（`:149`）生产零调用，引用只有测试（`:6854,13458-13493`） |
| TU-6 | 未使用依赖 | **仍存在** | `Cargo.toml:16`(`serde`)、`:20`(`tracing`)；`grep tracing` 全 `src/` 0 命中，`serde::`/`Serialize`/`Deserialize` 0 命中（`:393` 的「Serialized」是散文） |
| TU-7 | 文档卫生四处 | **仍存在** | ① `format_duration_ms`（`:2421`）doc 首段是卡片行族文字（`:2405` 起），`:2445` 又重复一遍；② `Model::turn`（`:1832`）「Tool invocation cards…(contract 052).」错挂；③ `tool_index`（`:1990-1993`）残留截断句「instead of a linear scan (contract 052).」；④ 结构守卫注释 `:8578`「six areas」vs `:8594` 断言 `10` |
| TU-8 | 脆弱守卫 + allow/expect 不一致 | **仍存在** | `:8594` `prod.matches("Constraint::Length").count() == 10`（裸字面量计数）；`:5579` `draw_question_overlay` 用 `#[allow(clippy::too_many_lines)]`，全 crate 其余 12 处均为 `#[expect]`（`grep` 计数 12/1） |
| TU-9 | 测试名不副实 | **仍存在** | `test_dialog_text_sanitized`（`:9079`）注释自认「singleline guarantee is enforced at the EVENT SOURCE」，仅断言命令文本渲染 + `rm -rf` 出现 ≤2 次 |
| TU-10 | pub 面过宽 / `filter_commands` / 空 tests | **仍存在** | 逐一交叉核对（crates 外命中=0）：`TurnInfo/NoticeLevel/Subagent*/RenderedMarkdown/McpPanelRow/TextBuffer/ToolCard/ToolResultView/QuestionRow/StreamBlock/StreamFace/SubagentStream/caret_at_offset/activity_*/running_card_marker/tool_arg_summary/tool_display_name/...` 全零外部消费者；`filter_commands`（`complete.rs:187`）CLI 只用 `at_query/fuzzy_score/rank_files/slash_query`（`completion.rs:15`），`refresh` 内联 `fuzzy_score`+排序；`crates/shadow-tui/tests/` 仍为空目录且 `git ls-tree` 不存在 |

## 2. 本轮新发现

### NT-1（P3）新增 `shadow-core` 依赖边，未见文档同步

- 位置：`Cargo.toml:28`（`shadow-core = { path = "../shadow-core" }`）；消费点 `render/mod.rs:1860`、`:2563`（`Model.queued: shadow_core::tools::QueuedPrompts`）。
- 旧报告明确核过「仅依赖 `shadow-protocol`，无 core/cli/server 反向依赖」。现 TUI 出现**表现层→领域层**依赖边（224 F-12 有意为之：「sdk/server 先例，无环」，已核实 `shadow-core` 不依赖 `shadow-tui`，无环）。
- 问题不在依赖本身，而在**未登记**：`crates/shadow-tui/CLAUDE.md`「边界」节仍只写「TUI 只订阅类型化 `Event` 并渲染；业务逻辑在 `shadow-core`」，未记录这条依赖；根 `AGENTS.md` 的「依赖自下而上 / `shadow-protocol` 是最底层共享真源」叙事也被轻微突破。
- 建议修法：在 crate CLAUDE.md 明记此边与理由；中期考虑把「宿主/注入共享的队列类型」下沉到 `shadow-protocol`（AGENTS.md 指定的共享真源），让 shadow-tui 回到「只协议 + 渲染」的分层。

### NT-2（P3）213 子代理实时视图每帧全缓冲重建 + 双重折行 + 松散内存上界

- 位置：`render/mod.rs:4789`（`for block in &stream.blocks { push_stream_face }`）、`:4813`（`total_rows` 对全部行再 `wrap_rows_ratatui`），随后 `Paragraph::wrap().scroll()` 又折行一次；上界来源 `subagent_view.rs:23`(`SUBAGENT_STREAM_CAP=4096`)、`:31`(`SUBAGENT_TEXT_MERGE_MAX=64KiB`)，map 帽 `:37`(`=128`)。
- 分析：主时间线已按 185 合约做**视口切片**（`viewport_lines :6139` 只建跨界 block），但子代理覆盖层不做任何切片——每帧把最多 4096 个 block 全部展开成行、再全量折行求 `total_rows`，然后交给 `Paragraph` 再折一次。内存上界按常量相乘为 4096×64KiB = **256 MiB/子代理**（map 再 ×128 = 32 GiB 理论上界），文档只以「实践数倍够用」定界。
- 建议修法：给覆盖层补视口切片（镜像 185 的 offset 行走 + straddler 内偏移），保存每 block 行数缓存；`total_rows` 复用切片时已算出的行数，避免二次全量折行；把 `SUBAGENT_STREAM_CAP × SUBAGENT_TEXT_MERGE_MAX` 的乘积上界在文档中写明或收紧（例如总量帽）。

### NT-3（P4）doc 粘连：`wrap_cells_prefix` / `caret_at_offset`，`caret_position` 反无 doc

- 位置：`render/mod.rs:46-51`（描述一个**已不存在**的 `wrap_cells` 的段落在 `wrap_cells_prefix` 之上，`:52` 才是它自己的 doc）；`:77-81`（描述 `caret_position` 语义与「fallback chain」的段落在 `caret_at_offset` 之上，`:82` 才是它自己的 doc）；`:149` `caret_position` 本身**无任何 doc**。
- 建议：把 `:46-51`、`:77-81` 两段归还/删除，给 `caret_position` 补 doc 或（更优）直接按 TU-5 删除它。

### NT-4（P4）生产 `unreachable!` 从 2 处增至 5 处，3 处缺 justification 注释

- 位置：`render/mod.rs:945`、`:964`（旧有，带「quality-gate justified-unreachable」注释）；新增 `:3019`、`:3385`、`:3525`（仅内联消息，无「quality-gate」注释）。
- 分析：`:3385`/`:3525` 的 index 来自同源扫描，实际不可达；`:3019` 是「先按 enum guard 匹配、再 `match` 重取载荷」的借位写法，可用 `if let EventKind::Compaction{..} = &event.kind` 消掉该不可达臂。
- 建议：`:3019` 改为 `if let` 提取；`:3385`/`:3525` 补上 crate 既有的 justification 注释（或在能证明不可达处改用 `let ... else` + 降级 notice），保持旧报告「生产路径无 panic 面」结论对 `unreachable!` 也成立。

### NT-5（P4）`draw()` 内重复计算

- 位置：`render/mod.rs:4663-4668`：`scroll` 与 `caret_scroll` 是**逐字相同**的表达式（`input_rows.len().saturating_sub(input_height)`）。二者值恒等，其一多余。
- 建议：合并为一个变量，`caret_at_offset(...)` 与 `Paragraph::scroll(...)` 共用。

## 3. 性能优化建议（渲染帧、重绘、分配、视口、markdown/表格）

1. **子代理视图补视口切片**（见 NT-2）：当前 `render/mod.rs:4789/4813` 每帧全缓冲展开 + 全量折行；这是本 crate 目前唯一「无界于缓冲量」的绘制热路径，长委派下会线性拖慢每次 tick 帧。
2. **assistant markdown 每变更帧渲染两遍**：`draw()` 先 `measured_content_height`（`:6034`）走 `block_rows` 的 Assistant 臂；缓存未命中时该臂用 `render_markdown_with(source, MdColors::default(), …)` 做一次**一次性渲染**（`:3893-3898`，刻意不落缓存以避免毒化调色板），随后 `content_paragraph`→`push_block_lines` 再用调色板版渲染一次（`:6056` 起）。即每个变更的助手块一帧内 markdown 解析两次。建议：把缓存键扩为 `(width, palette 指纹)` 或让测高路径以调色板版渲染并落缓存（消除「染色毒化」顾虑），使一次内容变更只解析一次。
3. **`Model::text` 纯开销**（TU-4）：每个 `TextDelta` 既进时间线 block 又 `push_delta` 进归档（`flush_text :2651`），上限 5000 行 × 10000 字符且生产无读者——长会话下是翻倍的字符串内存与拼接成本。若确认无读者应删除或 `#[cfg(test)]` 化。
4. **`tool_index` 无界增长**（TU-4）：`push_tool_card :3698` 只插不删，`MAX_TIMELINE_BLOCKS=200` 淘汰 block 时不同步移除 → 长会话每 tool_call 一条且永不回收。删除字段与注释里的 O(1) 宣称，或改成真正的索引并随淘汰同步。
5. **footer/状态段每帧重建 String**：`stats_segments :6707` 每帧 `format!` 并 `stats.branch.clone()`，`footer_lines :6627` 每帧拼 `Vec<(String,Color)>`。回合一运行即 10fps 重绘，属小头；可用 `stats` 的世代号做缓存键（同 174 面板 `tasks_rows_cache` 的既有做法）。
6. **可见性收敛本身也是性能面**（TU-10）：pub 面越宽，后续难以判断哪些行族/缓存是真正被消费的，容易再造平行实现（`filter_commands` 即例）。收敛后再谈逐帧分配更可控。
7. 已在位的正例（无需改）：测高/绘制单源（`wrapped_height` 记忆化 :3800、`block_rows` 逐块缓存 :3828、`resolve_viewport` 单源 :6182）、主时间线视口切片（`:6139`）、`RenderedMarkdown` 按宽度缓存、`Footer` 贪心原子折行（212）、markdown 表格按宽度收缩（214）。

## 4. 易用性优化建议（键位、补全、提示、窄屏、可发现性）

1. **让 011 env-robustness 场景对得上真实行为**（TU-1/TU-3）：SIGHUP 断言「会话落盘 + `--resume` 可续」、SIGWINCH 断言 crossterm `Event::Resize` 驱动的重绘、EOF 断言 CLI 退出路径；`test_pty_end_to_end_render` 指向 `crates/shadow-cli/tests/pty_e2e.rs`，冷启动场景改为真进程计时或把 spec 假设改述为「单帧渲染耗时」。否则任何按 spec 阅读 TUI 鲁棒性的人都会误判。
2. **`OutputRouter` 接线或删除**（TU-2）：接进 CLI 输出路径，或删字段/重导出并把 011 决策改述为「数据走 stdout、非 TUI 进度走 stderr（实现见 shadow-cli）」；同时澄清 TUI 主渲染走 stdout（`interactive.rs:1078`），修正 `env/mod.rs:6` 与 CLAUDE.md 的「always routed to stderr」。
3. **删除零消费者 helper**：`on_sighup/on_sigwinch/on_stdin_eof/EofAction`（TU-1）与 `preview_report`/`caret_position`（TU-5）。当前 `EofAction::Pause` 无构造点，属「看似有能力的死面」，误导调用方以为存在暂停/恢复流程。
4. **窄屏保持现有正确行为，仅补可发现性**：212 折行、214 表格收缩、`queued_preview_line`（`:6772`）截断均以显示宽度计（CJK 正确）。可补充 `?` help 里对「Esc 中断回填输入栏」「Ctrl+R 子代理视图」「@文件 /斜杠补全」的一行提示，降低键位发现成本。
5. **补全菜单**：`CompletionState` 光标环绕、Esc 不改文本、Tab 只应用不提交都有测试；但 `filter_commands` 与 CLI 内联实现并存（TU-10）——两处排序若漂移会产生「菜单顺序与测试直觉不一致」。建议让 CLI 复用 `filter_commands`（把 `ItemKind` 作为闭包参）或删除它，消除第二实现。

## 5. 稳定性优化建议（终端恢复、panic、事件总线、平台差异）

1. **终端恢复链路稳健**（通过）：`TerminalGuard`（`env/lifecycle.rs`）RAII + `Drop` 恢复，覆盖 enable 失败回滚（`:528`）、panic 展开（`:475`）、鼠标/键盘增强对称 pop（`:405,573`）；`install_signal_loop`（`signal.rs:54`）监听 HUP/INT/TERM/WINCH，非 Unix 平台 no-op。
2. **信号面冗余但无害**：`install_signal_loop` 注册了 SIGWINCH 却把 `on_resize` 丢弃（CLI 传空闭包 `interactive.rs:1015`），真实重绘来自 crossterm 自己的 SIGWINCH 管道（`interactive.rs:3843` 注释所述）。建议要么让 CLI 真正消费该回调，要么从 `install_signal_loop` 移除 WINCH 分支，消除「已实现重布局」的假象（与 TU-1 同源）。
3. **生产 panic 面**：除 NT-4 的 `unreachable!` 外，`draw_question_overlay`（`:5583`）的 `self.pages[self.page]` 均有 `on_review()`/`cursor_on_other()`/`multi_select_current()` 前置守卫，`payload.questions[index]` 与 `pages[index]` 等长且不并发变更；生产段无 `unwrap`/`todo!`/`unimplemented!`（全 `src/` grep 0 命中，仅 5 处 `unreachable!`）。建议把 NT-4 三处补齐后恢复「生产无 panic」的严格表述。
4. **`Model` 共享队列句柄的克隆语义**：`Model.queued` 是 `shadow_core::tools::QueuedPrompts`（`Arc<Mutex<VecDeque>>`，`queued_prompts.rs:23`），`Model::clone`（仅测试用，`:8272`）会**共享同一队列**而非深拷贝；若未来生产代码依赖 `clone` 做快照会与直觉不符。建议在 `Model::queued` 字段 doc 标注「clone 共享句柄」。
5. **平台差异**：键盘增强探测在 Windows 直接返回 `false`（`keyboard.rs:155` 段），Unix 用 `fcntl` O_NONBLOCK + `libc::read`（`:121-146`），非阻塞失败即降级，无泄漏（探测结束恢复 flags）；`install_signal_loop` 非 Unix 为 no-op。均属已声明的平台门控，未见越界。
6. **事件词汇表纪律**：`Model::apply` 对 `EventKind` 无通配臂、新词汇加入即编译失败（232 新增 `WorkspaceDirsChanged` 即并入 no-op 折叠组，`render/mod.rs:2943`）；TUI 未自造词汇，`render/subagent_view.rs` 的 `project_face` 是穷尽 `match` + `_ => None` 的**显式**投影白名单（非继承词汇表），合规。

## 6. 通过的检查项

- **红线**：无 SQLite/嵌入式库/向量检索/embedding/Responses API/本地模型；`Cargo.toml` 各依赖走 workspace 单源（`libc` 为平台特例直写 `0.2`）。
- **TUI 只渲染不决策**：`src/` 不导入 shadow-cli/server/provider/rollout/config/execpolicy；唯一 shadow-\* 依赖是 `shadow-protocol` 与**新增的 `shadow-core`**（仅取 `QueuedPrompts` 数据句柄，NT-1）；`Model::apply` 无通配臂的全量投影。
- **glyph 表**：219 三态 `queued=◌ 静态 / running=闪烁 / 终态`（`activity_glyph :2020`、`running_card_marker :2060`）；`◌ ● ✓ ✗ ⎿ •` 单源；绘制期只换 glyph 不改行文本（宽度恒 1，测高不失效）。
- **无 `unwrap()/todo!()/unimplemented!()`**：生产段全量 grep 0 命中；`unreachable!` 5 处（NT-4）。
- **无 file 级 `#![allow]`**；item 级 12 处 `#[expect]` + 1 处 `#[allow]`（TU-8 的不一致点）。
- **渲染鲁棒性**：零宽/极窄/极矮/空提示均有显式用例（`test_render_zero_width_input_no_panic` 等），`draw_question_overlay` 有 `inner.width<4||height<2` 早退，`draw_floating_card` 有 `zone.height<2` 自隐（010 2026-09-29b）。
- **测量/绘制单源（140/185/214）**：`wrapped_height`↔`push_block_lines` 共享行族；表格按宽度收缩；`BlockHeight` 按宽度键控且各变更点 `invalidate`。
- **缓存前缀纪律**：TUI 只投影 `UiStats.cache_hit`（core 快照），未在本层做命中率计算或断点推断。

## 7. 建议优先级

1. **TU-1 / TU-3**（P1/P2）：先定「改绑真实路径 vs 改述场景」；这两条决定 010/011 里有多少「验收」是虚的，不处理则后续任何按 spec 评估 TUI 鲁棒性者都会误判。改绑成本低（`pty_e2e.rs`、`lifecycle.rs` 测试已在位）。
2. **NT-1 / NT-2**（P3，本轮新增）：NT-1 补文档 + 中期把共享队列类型下沉 `shadow-protocol`；NT-2 给子代理视图补视口切片并收紧内存上界——这是当前唯一无界的绘制热路径。
3. **TU-4**（P2）：唯一有实际运行影响的缺陷（`tool_index` 无界增长 + 文档与实现相反）；同批清掉 `Model::text`/`waiting_permission`/`Notice::rendered`，并修正 `Activity` 的 `#[expect]` 理由（其「四个 flag」引用含死字段）。
4. **TU-2**（P2）：决定 `OutputRouter` 接线或删除，并同步 011 决策 / CLAUDE.md / `env/mod.rs` 的 stderr 表述（澄清主渲染走 stdout）。
5. **TU-5 / TU-6 / TU-7 / NT-3 / NT-4 / NT-5**（P3/P4）：文档与死码收尾，成本最低、一次性可清。
6. **TU-8 / TU-9 / TU-10**（P3）：结构守卫改对符号形状断言、`#[allow]`→`#[expect]`、`test_dialog_text_sanitized` 更名、pub 面可见性收敛（内部类型降 `pub(crate)`、删 `filter_commands` 平行实现与空 `tests/`）——机械量大，建议与下一次动 `render/` 的合约一起做。

## 8. 设计与实现差距（2026-10-04 补审）

一句话结论：TUI 对设计面的渲染投射（resume/rewind picker、降级灰行、多行输入、CJK 列宽）均已落地；差距仅在 011 环境鲁棒性验收场景与生产路径脱钩（TU-1/TU-3）、`shadow-core` 新依赖边未登记，以及 L10n 等 roadmap 项。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `doc/session-list-redesign.md:141`（D3） | 超限/损坏会话渲染为降级行并注记原因 | 已实现（dim 行；原因串由 host 提供） | 一致 | `crates/shadow-tui/src/render/mod.rs:1367-1382,5302-5308,14341`；`crates/shadow-cli/src/interactive.rs:2081-2091` |
| `specs/shadow-192-tui-resume.spec.md:36-43` | picker 两条目行、fuzzy 过滤、Ctrl+V/R/F 键位 | 已实现 | 一致 | `crates/shadow-tui/src/render/mod.rs:1367-1497,5262` |
| `specs/shadow-193-checkpoint-rewind.spec.md:69-73` | rewind picker 渲染（prompt 首行 + 相对时间 + 文件改动标记） | 已实现 | 一致 | `crates/shadow-tui/src/render/mod.rs:1499-1617,5336` |
| `specs/shadow-195-tui-input-multiline-editing.spec.md:27` | 多行输入渲染零改动、行数上限滚动 | 已实现 | 一致 | `crates/shadow-tui/src/render/mod.rs:13369` |
| `specs/shadow-010-tui-framework.spec.md` / `specs/shadow-011-tui-env-adaptation.spec.md` | 010 渲染只投影不决策；011 环境适配（SIGHUP/SIGWINCH/EOF） | 渲染边界守住（`Model::apply` 穷尽 match）；但 011 三场景绑在生产零消费者的 helper，测试同义反复（旧 TU-1/TU-3） | 偏离 | `crates/shadow-tui/src/env/signal.rs:23,31,40`；`crates/shadow-cli/src/interactive.rs:1015` |
| `crates/shadow-tui/CLAUDE.md` 边界节 | 「TUI 只订阅 `shadow-protocol` 的 `Event` 并渲染」的分层叙事 | 新增 `shadow-core` 依赖边（`Model.queued: shadow_core::tools::QueuedPrompts`）未登记（本轮 NT-1） | 文档未回改 | `crates/shadow-tui/Cargo.toml:28`；`crates/shadow-tui/src/render/mod.rs:1860,2563` |
| `doc/prd.md:279` | 英文 UI；L10n 进 roadmap | 仅英文 UI（v1 设计即英文） | 一致（v1） | `doc/prd.md:279,953` |

明确 deferred / excluded（非差距）：

| 设计项 | 出处 | 状态 |
| --- | --- | --- |
| 渐进装载（D4，首屏 stat 行 + 后台补 facts） | `doc/session-list-redesign.md:142`；`specs/shadow-194*.spec.md` 排除范围 | 定案不随首轮立项 |
| L10n 中文 UI | `doc/prd.md:279,953` | roadmap，非 v1 |
| picker 全文深搜（CC Fuse 同型） | `specs/shadow-192-tui-resume.spec.md:102` | 排除范围 |
| 跨项目会话列举 / 会话删除归档 | `specs/shadow-192-tui-resume.spec.md:100-101` | 排除范围 |
| 终端矩阵 tmux 实机冒烟 | `crates/shadow-tui/CLAUDE.md`「tmux 实机 TUI 调试法」节 | 调试手段，非设计缺口 |

<!-- 清偿批注 2026-10-07（第三方复审修复战役批4d，e9c1af2）：TU-4 已修复——tool_index HashSet 三写零读退役（本报告 :43「无界增长」与建议 4 的前提随字段退役一并消解；push_tool_card/apply_tool_result 注释按有界线性扫归真，spec 151 修订注）；TU-10 已修复——根 re-export 11 符号退役（外部零消费者实证）、filter_commands 退役（cli 直接消费 fuzzy_score）、空 tests/ 删；NT-1 已修复——shadow-tui/CLAUDE.md 补 shadow-core 依赖边记录。本表 TU-4/TU-10/NT-1 行「仍存在」状态自此失效，以 e9c1af2 为准。 -->
<!-- 清偿批注 2026-10-05（第三方复审修复战役批1）：TU-1 已修复（提交面=批1 commit）。三个零消费者 helper（on_sighup/on_sigwinch/on_stdin_eof/EofAction）整体退役，011 三场景重绑生产路径（挂断源汇流 shutdown watch 结构守卫 test_hangup_paths_converge_on_shutdown_watch + resize wake=crossterm SIGWINCH poll 结构守卫）；本文件行号与「仍存在」状态自此失效，以批1提交为准。 -->
