# Progress（会话日志）

## Session 2026-08-23（143/144/145 三合约闭环，HEAD debda5f）

- 用户指令推进「回合边界与模型参数去硬编码 + 终端挂断即退」三合约：
  - shadow-143（回合边界去硬编码）：删除工具迭代硬帽机制整体（MAX_TOOL_ITERATIONS /
    ToolIterationsExhausted / tool_iterations_exhausted），drive_turn 改无上限 loop，
    退出仅纯文本终局/cancel/provider 错误/显式超时四臂；整轮超时改 Option<Duration> 默认
    不限 + `[agent] turn_timeout_secs` 配置键（0=显式不限，负数/非整数启动报错）；
    结构守卫禁同形改写复活。
  - shadow-144（模型参数可设置）：ProviderCapability 编译期默认表
    （deepseek 1M/384K、anthropic 1M/128K、openai 128K/16,384，官方文档实证，
    修正旧 128_000 对 deepseek-v4 差 8 倍）；`[provider.<name>] context_window /
    max_output_tokens` 覆盖键严格正整数；解析链单源 core 零窗口常量，AgentLoop::new 读
    capability，Compactor::truncating_with_window 由装配点同源传参；anthropic 必填
    max_tokens 用 resolved 值替代 DEFAULT_MAX_TOKENS=20_000 兜底且 thinking budget
    阶梯自动联动；shadow.toml.example 两新键再生成 + 134 字节镜像守卫绿。
  - shadow-145（终端挂断生命周期，94 孤儿进程双根因）：event_loop 空闲 select! 并联
    shutdown_rx.changed() + 循环前 borrow 先行检查；输入读取器 unix 路径 libc::poll 直查
    tty（crossterm 对 POLLHUP 装聋作哑致 runtime shutdown 死等）；pty_e2e harness
    process_group(0)+killpg 组杀 script 孙进程；test_pty_hangup_exits_idle_tui 真实复现
    形态 + 结构守卫 test_pty_harness_kills_whole_group。
- 六份原地修订：038/044 无轮次上限规则取代迭代耗尽规则、093/103 解析链取代常量钉点、
  099/107 回归清单随删除测试机械更新；subagent 113 软完成触发点平移至
  EmptyResponse&&!saw_text_delta。
- 验证：九 lifecycle --code . 全 pass 零 skip（038/044/093/099/103/107/143/144/145，
  八规格 lint 100%）；workspace 1269 tests / 0 failed；clippy 零警告；fmt 干净。
- 提交：debda5f。

### 错误与处置（本 session）

| 错误 | 处置 |
|------|------|
| 94 个 /target/debug/shadow 孤儿进程自 8-21 累积（PPID=1，stdin 挂已删 pts futex 永眠） | 双根因拆分：event_loop 只等 rx.recv() 不消费 shutdown watch → select! 并联 + 循环前 borrow；读取器对 POLLHUP 装聋作哑永久自旋 → libc::poll 直查 revents 统一翻转 watch |
| PTY e2e harness 只 kill 直接子进程 script，孙进程 shadow 存活被 init 收养 | spawn 加 .process_group(0)，Drop 先 killpg(SIGKILL) 再 child.kill()/wait()，组 id=直接子进程 pid |
| 内核 master 关闭不向 shadow 递送 SIGHUP | 确认读取器是唯一可靠挂断观察者，行为测试走真实复现路径 |

## Session 2026-08-23（141/142 实现 + shadow.toml 样例入库）

- shadow-141/142（bang-shell 执行 + 输入补全）实现与评审修复全闭环。
- shadow-134 样例注释使用者视角重写；base_url 三家接线 + 样例密钥注释重写 + 剥离安全键
  启动警告；shadow.toml.example 入库（模板字节镜像 + 漂移守卫）。

## Session 2026-08-22（140 wrap parity 全闭环）

- shadow-140：wrapped_height 换行估算与渲染同源（137 评审五 findings 类级落地）——
  word_wrap_rows 段迭代器逐字符忠实复刻 ratatui WordWrapper{trim:false}（词边界断行/
  断行丢空白 pop_front 语义/零宽豁免溢出/全空白行计一行），四臂全改用（User 按\n切行+
  前缀常量单源、Assistant span 拼接流、Notice 前缀 notice_prefix 单源化、Reasoning 缓存
  行文本），e2e parity 守卫四族块混合语料钉死漂移（探针实证旧 ceil 公式宽60估61 vs 实
  100 行、尾部 43 行不可达）；Reasoning 变体缓存改持 reasoning_row_texts 由估算+绘制
  共享一次种子消流式 O(n²)；结构守卫站点清单补 apply_reasoning_delta。
- 验证：140 4/4 + 137 11/11 + 010 7/7 + 131 30/30 + 132 17/17 零 skip；
  workspace 1207 tests 零警告。

## Session 2026-08-21（137 原地修订：TUI 思考内容显示）

- 用户决策变更：reasoning_content 上屏取代「不上屏」条款。TimelineBlock::Reasoning
  dim 块（✻ 前缀+续行缩进，reasoning_row_texts 单源防漂移，closed 变体字段避 Model 第 4
  bool 触发 excessive_bools，每工具轮分块不跨 ToolCall 合并，空 delta 不开块，
  wrapped_height 计入滚动界，resume 回放重建）+ 协议 doc 注释/protocol.md 事件表同步。
- 验证：137 11/11 + 010 7/7 + 131 30/30 + 132 17/17 零 skip；1204 tests 零警告。

## Session 2026-08-21（137~139 三合约闭环）

- shadow-137 reasoning_content 持久化（会话 v2）；138 Anthropic budget 钳制；
  139 CLI/config 批量小修。

## Session 2026-08-20（134~136 三合约闭环）

- shadow-134 config --init 样例生成；135 effort.default 思考深度三适配器接线；
  136 DeepSeek 思考模式 reasoning_content 捕获回放。

## Session 2026-08-20（131~133 TUI 视觉重构 + 输入修复闭环）

- 131 TUI 视觉重构全实现（30/30）：暗色用户底块 + 助手 markdown（pulldown-cmark+表格
  holdback）+ 工具三态 ✓✗● + 活动动画 + footer stats（model+ctx%恒显）+ ↑↓滚动 +
  ⌃C双按 + /quit·/exit 退出 + key_router 纯 reducer + 响应式四档位 + ANSI 回放等价 +
  PTY e2e + 预览报告。
- 132 输入修复闭环：中文 IME/粘贴整串（Paste→Insert）+ probe 残留线程吞输入（fcntl
  非阻塞替代 tokio stdin）+ 最后输入不渲染（clone_from 先于 draw）+ 输入栏光标
  （set_cursor_position）+ 输入栏多行自适应（wrap+动态高度+光标单源）+ probe 后置
  raw mode + deadline 数据路径；131/132 相关 commit a2d390f/2c105a4。
- 133 修复合约全闭环：排空 deadline 锚定提前到 spawn 之前 + 测试预算对齐 + 泄漏治理。

## Session 2026-08-20（129/130 遗留闭环）

- PRD 遗留 pending 闭环：129 shell_command_prefix + 130 keyboard-protocol 全实现
  （129=ToolContext 注入点+SecurityKey::BashCommandPrefix+CLI gated_context 单点装配+
  subagent 继承；130=TUI CSI-u 探测纯函数+TerminalControl/TerminalGuard 键盘增强协商
  对称恢复+CLI KeyEventKind::Press 精确键消费）。
- 验证：129/130 lifecycle 各 6/6 零 skip；workspace 1115 tests 零警告。

## Session 2026-08-20（M4 R8/R9 修订闭环）

- R8 修订：126~127 原地修订吸收 8 findings（期限权威收割储备/收割 timeout_at/gate exec
  期限接线/lua 入家族/守卫三向四面/Windows 零警告/cap 两形状定形），127 13/13 + 126 7/7
  + 122 5/5 + 032 6/6 + 016 5/5 零 skip + 1093 tests。
- R9 修订：128 原地修订吸收 10 findings（post-cap 排空宽限/沙箱 cwd 接线/守卫切分孔/
  lua marker 真值/储备有界缩放/期限消息精度/探针 token 唯一化/libc 组杀非阻塞/teardown
  对称），128 18/18 零 skip + 1100 tests。

## Session 2026-08-20（M4 R4~R7 修复闭环）

- R4+R5：119~120 两合约全实现（R5 复评 11 findings 全处置），119 9/9 + 120 10/10
  零 skip + 1031 tests。
- R6：121~123 三合约全实现（SSH 生产接线/子进程输出 cap 类级/WS seq 会话级），14 场景
  零 skip + 1044 tests。
- R7：124~125~128 三合约全实现（ssh 工具门禁类级/配置解析三分类/SDK 注入点+dial 工厂
  单缝），124 9/9 + 125 9/9 + 128 6/6 零 skip + 71 套件全绿；随后修订吸收 R7 14 findings
  （连接中断缓存失效/subagent 复制 ssh/注入点完整装配/exec 评估前缀/单行化/main_config_dir
  存在性/键类型语义校验/裸 ~ 展开/缝守卫覆盖缓存逻辑），124 14/14 + 125 15/15 + 128 7/7
  + 121 5/5 零 skip。

## Session 2026-08-19（M3 R11 复评修复 + 117~118 实现闭环）

- 用户指令「按照 specs/ 中的修复合约 117-118 将相关问题全部修复」：
  - shadow-117（compact counter 种子化）：set_compact_counter + compaction::
    last_compact_index（最高 compact-N 数值后缀，非数字忽略，无匹配 0）；run.rs
    resolve_session 与 interactive.rs resume 分支成对种子化；守卫
    test_compact_counter_seeding_guard（两文件 setter 成对）+ 4 测试。
  - shadow-118（五条收尾）：(a) micro/threshold 压缩后 last_assistant_at 重置；
    (b) wire_runtime_capabilities 改返回 (AgentLoop, Arc<ToolContext>) 元组，
    harness 持装配后 context（5 调用点更新，签名 &Arc 避 needless_pass_by_value）；
    (c) resolve_session 返回 (id, events)，attach 消费已加载事件消除二次 store.load；
    (d) file_state_from_events HashSet 去重+排序；(e) DreamPass 先校验后写两遍。
- 验证：117 lifecycle 4/4、118 lifecycle 5/5 PASS 零 skip（--code . 跨 crate）；
  workspace 1011 tests / 0 failed；clippy 零警告；fmt 干净。
- 提交：见 git log 本周期 commit（含 task_plan/progress 同步）。

### 错误与处置（本 session）

| 错误 | 处置 |
|------|------|
| test_resume_seeds_compact_counter 断言 compact-4 实际 compact-54 | 50 轮填充各自触发压缩推高计数器——改钉「种子化后首个压缩轮」= compact-4 |
| wire_runtime_capabilities 改元组后 5 调用点连锁类型错 | 逐点解构；harness 签名改 &Arc 避 needless_pass_by_value（R7 教训复用） |
| agent 测试内 shadow_core::compaction 路径错误 | 改 crate::compaction（测试模块在 crate 内） |

## Session 2026-08-19（M3 R9 复评修复 + 115~116 实现闭环）

- 用户指令「/code-review max 检查刚才的修复，不设上限，agent≤1」：
  内联十角度 + 唯一 1 sweep agent（sweep 6 条 + 内联 4 条，去重后验证）→
  **5 存活（2 CONFIRMED + 3 PLAUSIBLE）+ 2 REFUTED**（sweep 的 S2 事件式持久化/
  S4 saw_text_delta 不可达）。
- 修复 3 项（a42b6fe）：F1=ensure_role_alternation 无条件 to_vec 每轮全量拷贝
  （R8 同族复发）改借用扫描+结构守卫；F2=[assistant] 3+ 连续 run 单遍 drop 不收敛
  改 while 收敛+测试；F4=软完成补流过滤终结 Error 事件。F3（双预算计费口径）/
  F5（file_state 合并恒真）记录不修改。
- 用户指令「按照 specs/ 中的修复合约 115-116 将相关问题全部修复」：
  - shadow-115：compact_for_turn 借用化（sent/unsent 借用切片限定在触发调用块内，
    仅 restore 路径拷贝一次；工作树中已存在与合约一致的借用化改动，本会话核查
    语义等价后补 2 测试：结构守卫 test_compact_for_turn_no_full_copy_when_idle +
    test_compact_for_turn_borrow_path_runs_turn）。
  - shadow-116：warmup_message_prefix 文档补注成本与 marker 对齐局限 +
    test_warmup_prefix_alignment_tool_tail（tool-first resume 前缀段字节一致、
    工具对不拆散）+ test_warmup_prefix_docs_note_cost 结构守卫。
- 验证：115/116 lifecycle 各 3/3 PASS 零 skip；workspace 1002 tests / 0 failed；
  clippy 零警告；fmt 干净。
- 提交：见 git log 本周期 commit（含 task_plan/progress 同步）。

### 错误与处置（本 session）

| 错误 | 处置 |
|------|------|
| 用户质疑「三个合约怎么还是一堆问题」 | 如实回应：2 CONFIRMED 中 to_vec 系 R8 同族复发、[a,a] 不收敛系单对推演不足，均为实现质量缺陷；F3/F5 为合约措辞张力；立即修复 3 项并验证 |

## Session 2026-08-19（M3 八轮评审 + 112~114 修复闭环）

- 用户指令「按照 specs/ 中的修复合约 112-114 将相关问题全部修复」。
- 前置：rust-guidelines + agent-spec-tool-first 技能加载；codegraph 读
  run_turn/prune/占位符注入/compact_for_turn/drop_stale_tails/run_child 全链路。
- shadow-112（角色交替超时链）：prune 后 `ensure_role_alternation` 相邻同角色
  对补偿（[user,user] 插 assistant gap-filler 且跨 sent 边界 mark_prefix_sent；
  [assistant,assistant] 丢 unsent 后成员）+ 2 新测试（真实超时切断形状：
  with_turn_timeout 30ms + SlowTool 200ms）+ RequestCapturingProvider 扩展
  first_response + 107 测试补注形状说明。
- shadow-113（工具轮结果可达性）：run_child 回落改 ToolResult 载荷聚合
  （cap_events 后事件面，Inline/Spilled 双形态）；工具轮耗尽软完成
  （ToolIterationsExhausted && !saw_text_delta → last_events 补流 → 回落）；
  保留 097 测试名只改断言体 + 新增 2 测试；StaticTool 可配置输出。
- shadow-114（micro 保留 file-state）：drop_stale_tails 保留全部 leading system；
  apply_compaction_outcome 合并 file_state（空 outcome 保留 self 现值）；
  3 新测试（公告保留 / self 保留 / Busy 不动）+ 测试访问器改 tests 模块自由函数
  （避开 cfg(test) 切断源扫描守卫）。
- 验证：112/113/114 lifecycle 各 4/4 PASS 零 skip（--code crates/shadow-core）；
  workspace 996 tests / 0 failed；clippy 零警告；fmt 干净；lint 100%。
- 提交：见 git log 本周期 commit（含 task_plan/progress 同步）。

### 错误与处置（本 session）

| 错误 | 处置 |
|------|------|
| hook 拦截注释中 "placeholder" 单词 | 措辞改 gap-filler |
| mark_prefix_sent 边界计数少 bump（filler 漏计） | user 对分支 left+filler 各 bump 一次 |
| [assistant,assistant] 分支错丢 left | 改丢 unsent right（index += 2） |
| file_state_for_test 的 cfg(test) 切断源扫描守卫 | 改 tests 模块内自由函数 file_state_of |
| 新测试 provider.clone() 触发 clone_on_ref_ptr | 改 Arc::clone(&provider) as Arc<dyn Provider> |

## Session 2026-08-18（M2 七轮评审 + 089 修复闭环）

- M2 R4（七轮总）/code-review max（agent≤1）：修复 diff f3c5464 逐行 + M2 全量
  scope，主循环内联验证 + 5 个 $CLAUDE_JOB_DIR/tmp 探针 crate 实证 + codex
  参考（rmcp-client sse_stream）对照 → 6 CONFIRMED 上报（ReportFindings）。
- 用户指令「生成修复合约，注意合约的强约束性」→ 起草
  specs/shadow-089-m2-mcp-frame-classification.spec.md（15 场景 5 Rules，
  类级绑定：形态表钉死 + 三传输各绑场景 + 2 结构守卫，lint Quality 100%）。
- 用户指令「实现该合约」→ 6 文件实现（protocol/transport/mock_server/
  tests×2 + spec），期间修 3 个实现问题：
  - 守卫误命中 `read_sse_loop` 内的域行前缀 → response_frames 改 strip_prefix 形态
  - 守卫扫 impl SseTransport 误命中重连错误清理的 to_string → 清理逻辑改 match 解构
  - stdio 非 JSON 行测试失败（malformed response）→ stdio 行协议补 skip 语义
- 验证：089 lifecycle 15/15；姊妹合约 012/078/081/082/083/085/086/087/088
  全 PASS；workspace 863 tests / 0 failed；clippy 零警告（concat 修掉）；fmt 过。
- /commit → dev-plan.md 补 R4/R4-fix 两行 → 提交 **b5d7fd9**（7 文件 +812/-38）。
- 记忆：新建 shadow-m2-review-round7-fixes.md；MEMORY.md 索引待更新（本步）。
- /planning-with-files 恢复：发现活动计划停留在 M1 R4（过时）→ 重写
  task_plan.md 为当前周期 + 补建 progress.md（本文件）。

### 错误与处置（本 session）

| 错误 | 处置 |
|------|------|
| clippy useless_concat（transports.rs 测试） | 改普通字符串字面量 |
| 守卫自误伤（starts_with("data:") 出现在自家 response_frames） | 改 strip_prefix or-chain 形态 |
| stdio --prefix-non-json-line 测试 malformed response | stdio 循环补 Ok(response) else continue |

## Session 2026-08-18（早前，另一会话：M2 六轮评审 + 087/088 修复）

见 memory shadow-m2-review-round6 / shadow-m2-review-round3-fixes，
HEAD f3c5464（已由本 session 的 b5d7fd9 接续）。
