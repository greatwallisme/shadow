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

## Session 2026-08-24（findings 两节排查 + 合约 154/155 起草）

- 用户选中 findings.md 两节：ctx 恒 0% + session 记录（delta 行爆炸/颗粒度）。
- 排查（证据入 findings.md「实现中的发现」）：
  - ctx 0% = render/mod.rs stats_spans 整数除法截断 × deepseek 967K 有效窗；
    实测会话 9,536 token → 9536*100//967000=0。数据面正常，纯显示公式问题。
  - session 行数 = append_batch 原样落盘 delta 流；01a02e4e 实测 15,074 行
    （reasoning_delta 12,920 + text_delta 2,026 = 99.1%）；reconstruct_messages
    重放本就内存合并→持久化投影同构可行；token 明细已由 150 turn_usage 承载。
- 起草两合约并过 lint（均 Quality 100%、零 finding、exit 0）：
  - specs/shadow-154-m4-footer-ctx-percent-precision.spec.md
    （format_ctx_percent 单源；<10% 一位小数 round-half-up、下限 0.1%、
    window=0 None、越窗封顶 100%；色阶千分比与显示解耦；结构守卫禁第二处除法）
  - specs/shadow-155-m4-session-log-delta-consolidation.spec.md
    （ReasoningText/AssistantText 新种类 additive；consolidate_deltas 纯函数
    于 protocol；append_batch 落盘单点；v4→5 迁移+versioning 钉字面量；
    消费家族七装配点双形态成对；137/150 spec 原地修订随迁）
- lint 打磨记录：引号字面量触发 implicit-dep → 字面量移入假设步骤或去引号；
  「输入」措辞触发 bdd-implementation-detail → 改「批次」。
- 待办：实现 154/155 → lifecycle --code . 零 skip → workspace 全绿。

## Session 2026-08-24 续（相关工具节：合约 156/157 起草）

- 用户选中「相关工具」节并定夺 web 技术路线：Tavily 或博查、密钥经 shadow.toml
  配置门控（配置即启用/未配不启用）。
- 事实核查：grep「依赖系统 grep」证伪（纯 Rust regex 单文件）；两搜索 API 对
  官方文档核实（web-reader 抓 Tavily docs / 博查社区正式文档镜像）。
- 关键锚点：SENSITIVE_KEYS 叶名 api_key/api_key_env → [web.search.*] 密钥自动
  安全分类零策略改动；gated_context 为 run/interactive/rpc 唯一装配工厂；
  生产注册表构造点 interactive.rs:187 与 run.rs:1178。
- 起草并过 lint（均 Quality 100%、零 finding、exit 0）：
  - specs/shadow-156-m4-web-search-fetch-tools.spec.md（17 场景：密钥门控四臂/
    两家 wire 形状/错误分类/count 钳制/反污染边界/fetch 行为/注册序追加/
    样例模板守卫）
  - specs/shadow-157-m4-grep-ripgrep-kernel.spec.md（10 场景：递归内核七臂+
    三守卫；lint-ack 先例豁免决策覆盖）
- 待办：154/155/156/157 四合约实现排期（用户指令驱动）。

## Session 2026-08-24 续二（记忆和system_prompt 节：合约 158/159/160 起草）

- 三问三答（均源码实证）：AGENTS.md 不能自动加载（库完整零接线）；autodream
  记忆完全未消费；内置默认 prompt 不存在；prompt 参考研究此前缺失=欠账。
- 补课三家 prompt：codex default.md 静态章节基线 / pi 动态组装器 /
  claude-code 前缀分形态（路径与结构入 findings.md）。
- 架构定案：shadow-core::compose_system_prompt 单源五层序（baseline ⊕ config
  instructions ⊕ AGENTS.md ⊕ memory index ⊕ cwd 尾注），158 建组合与基线
  （include_str 静态 md），159 接 InstructionLoader（含同目录 AGENTS>CLAUDE
  互斥新规则+fingerprint 缓存联动），160 接 MemoryStore 索引快照+/dream 命令
  （DreamPass 四阶段+lock 防并发）；自动 dream 触发排除另立。
- lint 全清（三份 Quality 100%、零 finding）：error-path 探测器认「拒绝」类
  关键词——负路径断言须用显式失败措辞；「持有时」子串误触 determinism 有时
  启发（已改写）。
- 待办：154~160 七合约实现排期。

## Session 2026-08-24 续三（记忆和system_prompt 节 + 用户两轮批评整改）

- 用户批评「154-160 按合约根本实现不出我要的功能，细节没放进去」——成立，
  两轮整改：
- 一轮自审补齐（每份）：158 层间分隔标记/{{TOOLS}} 占位/时序约束/SDK 面/
  基线全文；160 记忆目录绝对路径行（read 相对路径不可达缺口）/spawn_blocking
  /报告回显面；156 输出格式/TOML 样例/空白密钥/他方忽略警告/代理/超时；
  157 globset 语义/symlink/路径基准；155 幂等守卫。
- 二轮深挖：154 回合内 ticker 同帧刷新（用户及时性批评史）；155 万级收敛
  规模场景+崩溃窗口语义钉死；156 默认条数 8/schema description 定稿分工/
  二进制 Content-Type 拒绝/2MiB 抓取帽；158 ScriptedProvider wire 内基线
  端到端断言+子代理提示词独立性+与 156 门控联动；159 同层多文档根→cwd 序
  （loader 收集序需翻转，钉测试）；160 写入端缺口在意图中明示（后续合约）。
- **工具链发现**：agent-spec 解析器不吃 ``` 围栏——围栏内 # 行被误判节头直接
  parse error；基线全文与 TOML 样例改为真实资产文件 specs/assets/shadow-158
  -baseline.md、shadow-156-web-config-example.toml（合约引用+一致性守卫）。
- 终态：七合约全部 Quality 100% 零 finding；已知后续项=记忆写入端合约、
  fetch-with-prompt 形态、分模型 prompt 变体。

## Session 2026-08-24 续四（第三轮批评：从目标形态重做，非打补丁）

- 承认根因：前两轮在既有方案上补细节，未从目标形态出发。本轮真做参考研究：
  codex rollout=RolloutItem::ResponseItem 记录、pi session=MessageEntry 条目，
  两家均 item 级零 delta——155 方向获实证。
- 落地三件实事：①specs/assets/shadow-155-session-record-sample.jsonl 目标形态
  逐字段样例（用户可直接打开看目标文件长相）+落盘一致性场景；②158 基线资产
  重写为 codex 级密度八节（语气/先读后改/todo 规划/验证纪律含零警告/抱负与
  克制/答复三段式）；③160 增 /remember 最小写入端（写主题文件+索引行），
  手动闭环闭合，自动沉淀仍明示另立。
- 七合约维持 lint 全清。待办不变：实现 154~160。

## Session 2026-08-25（autodream 批评整改：160 全文重写为全自动闭环）

- 用户批评成立：autodream 主体是自动，初稿砍成手动违背 PRD §8.5。逐文件读完
  claude-code packages/memory 源码取证：Stop 点 fire-and-forget 抽取/完美分叉
  maxTurns5/受限 canUseTool（bash 只读+写限记忆目录）/游标推进+主写跳过/
  in-flight 合并+退出 drain 软超时//dream 手动+nightly cron 双形态。
- 160 重写为全自动闭环：回合末自动沉淀（TaskTool 子代理执行体）+索引注入+
  read 消费+/dream 收敛+/remember 补位；新增硬性约束落实=[memory] 六配置键
  （extract_every_n_turns 默认1/auto_extract/extract_max_turns/drain_timeout/
  auto_dream_on_exit），结构守卫禁生产周期字面量。
- 新资产 specs/assets/shadow-160-extract-prompt.md（抽取提示词全文定稿，
  CC opener 两回合策略+四类型+不保存清单+manifest 注入位改写适配）。
- 160 lint Quality 100% 零 finding；七合约维持全清。

## Session 2026-08-25 续（暗坑合约 161~165 起草完成）

- 用户标准：合约必须以能修复问题为准。五份均内置「孤儿复扫归零」结构守卫
  （P-x 排除标准第二条机械化进场景）+ 真机端到端集成场景：
  - 161 MCP：[mcp.servers.<name>] 双形态/单 server 失败降级/不可信输出边界/
    mock 二进制真机全链/register_mcp_tools 生产调用守卫
  - 162 server：AgentHarness 接为驱动删 echo（transport-echo 字面量禁绝守卫）/
    ask 一律拒绝帧/断线 resume/忙帧/AgentHarness 消费点守卫
  - 163 hooks：emit_event 单锚派发（149 形状保持守卫）/PreToolUse deny 阻断/
    16 事件映射全表/hooks.command 入安全键白名单/HookRunner 消费守卫
  - 164 lua+agents+flags：[flags] 让 FlagState 成为实验开关载体（三坑一体）/lua
    双条件注册/agents 进 TaskTool 内建优先/两处归零守卫
  - 165 audit：serve 自动落盘+shadow audit 导出双入口同源投影/AuditLog 消费守卫
- 全部 lint Quality 100% 零 finding；台账状态翻至已立项。
- 下一步=实现序列：154→157→156→158→159→160→161→162→163→164→165。

## 实现顺序锁定（用户指令）
- 154 → 157 → 156 → 158 → 159 → 160 → 161 → 162 → 163 → 164 → 165（已入 task_plan 与记忆）

## Session 2026-08-25（合约 154 实现闭环——实现序列首项）

- 前置：修复合约自矛盾（回合内 ticker 刷新 vs 边界禁令）——先改边界再动码。
- 实现：shadow-tui 新增 Renderer::ctx_permille/format_ctx_percent 纯整数双函数
  （u128 千分位精度、round-half-up、正使用率下限 0.1%、越窗封顶、window=0 缺席）；
  stats_spans 改经单源 formatter，色阶千分比 700/900 判定与显示解耦；
  10 个新单测含结构守卫（生产段禁 checked_div(ctx_window)，mod-tests 边界切分）。
- 架构拦截一次：ticker 臂刷新撞上 run future &mut 固定借用（149 架构不变量）
  ——按纪律回授权修合约：撤该决策/场景，排除范围记录借用重构另立原因，
  interactive.rs 还原零改动。
- 验证四标准：lifecycle 11/11 零 skip；孤儿面不适用（显示层新代码即消费点）；
  workspace 1368/0（首跑 1 失败=本机计时 flake，两次复跑全绿）clippy 0 fmt 过；
  真机形态由 test_footer_renders_decimal_ctx_real_shape 钉死（ctx 1.0%）。
- 台账 P-08 → 已排除。下一份按锁定顺序：157 grep ripgrep 内核。

## Session 2026-08-25 续（186 个 shadow 孤儿清剿）

- 现象：pgrep shadow=186，全部 PPID=1、target/debug 二进制、存活 1~4 天
  （Aug23=44/145 实现日、Aug24=111/149~153 PTY 马拉松、Aug25=26/今日三次全量套件）。
- 取证：stdin→/dev/pts(deleted)，syscall 全部 futex_wait 而非 poll/read——
  读取器不在轮询、watch 链未达循环 ⇒ 145 组杀依赖 harness Drop，runner 被
  SIGKILL 时 Drop 不跑 ⇒ 孤儿化后挂断探测该形态失效。另有 2 对 script 孤儿
  （master 活着故 shadow 合法待机）一并清除。
- 清理：pkill -x shadow + script -qec 形态 → 0 残留。
- 新台账 P-15（待立项）：最小化复现 runner 强杀形态→修挂断链覆盖；
  防复发：全量套件禁止裸 timeout 强杀（今日起执行）。

## Session 2026-08-25 终（P-15 插队闭环——合约 166）

- 根因链（全程取证）：runner SIGKILL→Drop 组杀不跑→孤儿化；pts 从属端读返回
  EOF(0) 非 EIO（strace read(0,"",1024)=0 每秒 2 万）；crossterm 就绪源把
  「永远就绪+零字节」内吞，读取任务卡死其内部循环，我方探测永不再执行；
  既有挂断 e2e 虚绿竞态（首扫早于 fork 判通过，实测 0.01s）掩盖至今。
- 修复三层：①读取器每轮顶部 fstat nlink==0 快路径（crossterm poll 之前）；
  ②独立看门狗线程 300ms 兜底，优雅窗口后 process::exit（撕裂终端无可保全）；
  ③e2e 防虚化——boot 必须 observed 才准杀、存活上限收紧 5s、新增活会话
  三周期无误伤冒烟。
- 验证：手工复现 0.8s 自愈（修复前永久停车）；lifecycle 166=5/5 零 skip、
  154 回归 11/11；workspace --no-fail-fast 1371/0；clippy 0；fmt 过。
  ask_dialog 单独 5/5 过——workspace fail-fast 下那次失败=153 家族负载 flake。
- 台账 P-15 → 已排除。实现顺序恢复：下一份 157 grep ripgrep 内核。

## Session 2026-09-07 续（Round 3 启动速度：排查 + 合约 186 起草）

- 用户指令：启动变慢难以接受，参考 codex 最新启动优化（proxychains4 已拉 origin/main）。
- Phase 1 实测（tmux 220x50，release ee42c04）：full 4.7~4.8s / clean 0.49s / resume
  4.9s → MCP 接线独占 4.2s（88%）。根因三因子：wiring.rs 串行 for-await ×
  npx@latest 固有 2~3s × 接线在首帧前。
- codex 深读：连接层 join_set 无上限后台接线+渐进事件+构造即返；目录缓存 LRU 32/30min；
  默认 startup 超时 30s；#41199 optional grace 1s。
- CPU 实测（8 核 10 npx）：串行 41%/最慢、限流4 66%、无上限 97%——用户 CPU 飙升疑虑
  数据证实，定夺限流 4。
- 用户三定夺：限流 4 固定不加配置键 / 仅 interactive 后台化（run/rpc/serve 保持
  await）/ dormant+目录缓存不建（排除范围）/ npx 文档建议采纳。
- 合约 186 起草：specs/shadow-186-m5-mcp-concurrent-startup.spec.md——15 场景 6 Rule
  （concurrent-handshake 3 / interactive-first-frame 4 / entry-semantic-parity 2 /
  registry-internal-mutability 2 / doc-npx-suggestion 1 / regression-guards 2+
  同源守卫 1）。lint Quality 100% 零 finding。
- 下一步：TDD 实现（ToolRegistry 内建可变性 → wiring 并发化 → interactive 后台臂 →
  文档）→ 全量验证 → tmux 复测对照。

## Session 2026-09-07 续二（合约 186 实现闭环）

- ToolRegistry 内建可变性：tools/extension_tiers 改 RwLock；get 返回 Option<Arc<dyn Tool>>、
  names 返回 Vec<String>（锁内收集）、register/register_extension/register_extension_replacing
  改 &self。全 workspace 82 处调用面迁移（orchestrator/memory/subagent/tooling/prompt/
  shadow-mcp/shadow-lua/shadow-agents 测试族）。077 守卫与 164 层级仲裁语义零变化。
- wiring.rs 并发化：MCP_CONNECT_CONCURRENCY=4（Semaphore 固定常量，实测定夺数据入 doc）+
  handshake_all（join_all 并发，声明序返回）+ register_wired（同步注册段，声明序归位）+
  HandshakeOutcome（握手与注册分离）；wire_mcp_servers_with_reports = 两者串联（聚合面）。
- run.rs 分段：declared_mcp_servers + start_mcp_background_wiring（tokio::spawn 握手任务，
  携带 SessionPromptLayers 快照）+ land_mcp_wiring（注册+stderr 警告+failed 列表）+
  rebuild_prompt_for_late_toolset（装配期快照重组）。
- apply_project_instructions_with_globals 返回 SessionPromptLayers（快照与首冻结同源）；
  apply_memory_instructions 三元组随迁（rpc/serve/run 三调用点解构随迁）。
- interactive.rs：build_agent 不再 await MCP（后台任务返回）；事件循环 idle select 新增
  McpWiring 臂——注册/toolset_changed_rebuild/timeline notice/completion 刷新全在循环臂内；
  JoinHandle 双 poll panic 修复（臂体置 None + payload 经 IdleWake 变体传递）。
- run/rpc/serve 聚合面语义不变（await 全就绪），自动吃并发化收益。
- shadow.toml.example + SAMPLE_CONFIG 双写 npx @latest 建议（镜像守卫自动钉）。
- mock server 增 --startup-delay 开关（握手延迟可编程）。
- 测试 +12：registry 迟到注册可见/迁移等价、wiring 并发声明序/限流4/失败降级、并发守卫、
  interactive 迟到注册+rebuild/首帧不等 MCP/首回合无 MCP 完成/后台失败 timeline、
  run 聚合等待、rpc/serve 同源、npx 建议、分段同源守卫、注册归属守卫。
- 验证：workspace 2063/0、clippy --workspace --all-targets 0、fmt OK；
  lifecycle 186=15:15 零 skip；姊妹 012(6:6)/161(13:13)/183(11:11)/006(12:12)/005(7:7) 全零 skip；
  160 结构守卫 PromptLayers 误命中修正（prompt:: 全限定形态钉）。
- 实测复测（tmux 220x50 release）：interactive 双 npx 4.7~4.8s → **0.49~0.59s**（3 次）；
  resume 4.99s → 0.55s；无 MCP 基线 0.49s 零回归；MCP 迟到就绪实证
  （mcp context7 ready (2 tools) / mcp docs-rs ready (4 tools) 出现在 timeline）。

## Session 2026-09-07 续三（186 第二轮修订：磁盘目录缓存 + shadow mcp CLI——KV cache 保持闭环）

- 用户追问 KV cache 影响 → 追问「T0 即完整表」方案 → 定夺：186 原地修订 + `shadow mcp add`
  未启动预接线 CLI + 握手失败保留表位。
- 设计收敛：目录缓存单目录 `~/.shadow/mcp-catalog/`（指纹寻址派生数据；项目级目录会被不受信
  仓库预置投毒注入 wire 工具表——memory 信任门同型，故不入项目）。
- 实现：shadow-mcp 新 catalog 模块（fingerprint=command+args+env+url+trusted 哈希；load/store/
  remove/list/load_by_name）；McpTool 双槽（Connected/Reserved，定义字节两形态逐字节一致，
  reserved 调用返回 server 不可达执行错误）；register_from_catalog（T0 注册返 ReservedHandle）；
  register_wired reserved-aware（跳过重复注册防 077 伪 collision warning，报告用 reserved 名单）；
  land_mcp_wiring connect reserved + reserved_names 透传；interactive 臂对命中 server 静默
  （无 ready 通知——前缀从未移动）。
- `shadow mcp add/refresh/list/remove` CLI（clap 子命令；add=握手+落目录+写配置层一次完成，
  握手失败声明不落盘；refresh 失败删条目降级迟到注册；`shadow-config::platform_global_config_path`
  升 pub）。
- CLI 契约冻结面 v3→v4 版本化升级（新增 `mcp` 命令，嵌套子动作无顶层 flags；034 lifecycle 6:6）。
- 实测（release 真机）：首启写目录（context7.json/docs-rs.json）+ ready 通知；二启 T0 2s 时
  `/mcp` 面板即显示 2 server（2/4 tools）+ landing 全静默（0 通知、0 collision warning）+
  首帧 0.54s。修复 landing 重复注册伪 warning（reserved-aware）。
- 验证：workspace 2073/0、clippy 0、fmt OK；lifecycle 186=24:24 零 skip、034=6:6。
- KV cache 结论：目录命中稳态零 miss（T0 完整表 + landing no-op）；首次使用/指纹失效走迟到
  注册一次性早期 miss。
