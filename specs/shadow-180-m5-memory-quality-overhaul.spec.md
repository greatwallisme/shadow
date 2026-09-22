spec: task
name: "shadow-180-m5-memory-quality-overhaul"
inherits: project
tags: [m5, feature, memory, dream, tui, protocol]
depends:
  - shadow-160-m4-memory-recall-wiring
  - shadow-025-auto-memory
  - shadow-179-m5-post-compact-file-restore
estimate: 2d
---

## 意图

兑现 2026-09-02 用户对 shadow auto-memory 与 CC 2.1.212 的质量差距定夺
（doc/reference/memory-mechanisms-comparison.md 全量取证）：CC 的记忆质量 =
写得好 × 存得对 × 取得准 × 看得见四环闭环，shadow 抄对了常量（200 行/25KiB）
却没抄到常量周围的信息回路。160/025 原地修订已覆盖第一环（提取提示词四件套）、
第二环（每回合预取召回）、第三环的已定决策（dream LLM 反思）。本合约落地
**第三环实现 + 第四环可见性**：dream 反思 prompt 资产与装配、纯代码 DreamPass
退役、settle 后置步、退出臂超时键、TUI 黄色 dreaming... 状态显示（用户硬性
需求：dreaming 时 TUI 状态栏必须显示黄色 dreaming...，结束自动消失）、注入
事件与截断 WARNING 的时间线渲染。

**2026-09-03 原地修订（HEAD 684a974 评审修复，17 findings 中落点在本合约的
8 条）**：dream 事件审计内+补门控（is_audit_event 单源纳入两变体，summary
导出脱敏补齐）、prompt 管道指令改为受限 grep 工具语义、settle 统计根治、
超时孤儿锁根治、ok 语义折叠误导分型、TUI ok 判定类型化、计数面与截断
TOCTOU 收口——全部先入约再改码；新增 Rule: dream-review-fixes 八场景
（含两 critical）。

**2026-09-03 二次原地修订（37f1737 轮复审，落点在本合约的 4 条 + 联动）**：
复审揭出 37f1737 的超时收口修复不完整（run 退出臂仍是裸 `tokio::time::timeout`
+ drop future——只改了 doc comment 未改代码）且 TUI shutdown 臂裸等 future
引入不可关闭回归，用户定夺三件：**超时收口=锁 RAII + 截止期进 future 内部**
（DreamSkip 增 TimedOut 成因；外部 timeout 仅兜底；TUI Ctrl-C 臂改置停标记
回渲染循环，future 自行超支收口后报成因——不再裸等不再冻结）；**dream 事件
发射面三面全接**（interactive /dream 两事件落 store、run/serve 退出臂发
DreamFinished{trigger:"exit"} 落盘、rpc 无会话 store 走 events 返回不落盘
——审计内定夺由此在生产路径生效）；**shutdown 臂 ok 直传**（canceled 文案
携带 finished.ok 真值，不再硬编码 false）。同步修复：四个 vacuous 测试写实
（超时测试必须真越 deadline；成因分型测试必须驱动真实路径）。新增
Rule: dream-shutdown-fixes 五场景。

**2026-09-23 原地修订（shadow-memory 审核清偿 MEM-1/3/4/5/8）**：settle 从
**删除式拒绝**改为**保留式拒绝（keep-and-diagnose）**——解析失败/不安全名/
名不匹配的文件留在磁盘不索引、一文件一诊断（原语义下用户手写的一个
frontmatter 语法小错会在下次 /dream 被静默删除，索引行一并消失）；索引重建改经
`shadow_memory::index_line` 跨 crate 单源（MEM-1，109 修订联动）、已验证名
随条目携带（二次消毒与 `unwrap_or_default` 退役 = MEM-8）；写时裁剪计数
`index_pruned` 与保留诊断 `diagnostics` 进 `DreamOutcome`，经
`diagnostics_suffix` 单源渲染进 interactive /dream 时间线与 run 退出臂
stderr 文面（MEM-5 可见性环闭合）。原「settle 拒绝即删」的零部分写场景
随之改钉为新语义。

## 已定决策

- **dream 反思 prompt 资产单源**：`specs/assets/shadow-180-dream-prompt.md`
  定稿资产 + crate 内编译副本两份字节一致（160 两副本纪律同构）；四阶段对齐
  CC generateDreamPrompt（team/3717.js 实证），去 logs/team 两段（shadow 无
  对应物）：Orient = 读 MEMORY.md 索引 + skim 主题文件；Gather = 找与代码
  现状漂移的旧记忆 + grep `<project>/.shadow/` 会话 JSONL 转录（narrow grep
  不整读，CC 「Don't exhaustively read transcripts」判据逐字）；Consolidate =
  合并新信号进既有主题文件（不造近似重复）、相对日期转绝对（语境级 LLM
  完成）、删除被现实反驳的事实（fix at the source）；Prune = 索引保持
  200 行 / 25KiB 帽内（引用帽常量）+ 超长索引行（>200 字符）降级——内容归位
  主题文件、行缩短 + 删 stale/superseded 指针 + 解决矛盾；附 Reconcile
  AGENTS.md/CLAUDE.md 段（memory stale → 删或改写记忆；指令文件疑似 stale →
  不改文件、标注矛盾列出交用户）。
  **工具语义一致（2026-09-03 评审修订，finding 3 落点）**：prompt 内不得出现
  shell 管道语法（`grep -rn "..." dir/ | tail`）——dream 子代理工具表 bash
  零注册（本合约已定决策），转录检索指令必须以受限 grep 工具可执行的语义
  表述（grep 工具 + 单文件/模式约束），指令面与能力面一致
<!-- lint-ack: observable-decision-coverage — 由 dream 四阶段与 prompt 守卫场景覆盖 -->
- **纯代码 DreamPass 退役（用户定夺 2026-09-02）**：`DreamPass::run`/
  `run_phases`/`absolutize_dates`/`replace_case_insensitive` 及其测试面整体
  删除（092 就此废除，用户定夺「日期归 LLM」——代码词面替换本就把行文里
  "shipped today" 误换成日期）；`/dream` 与退出臂均改派分叉 LLM 反思代理。
  零双轨残留（025 禁止做钉死）
<!-- lint-ack: observable-decision-coverage — 由退役守卫场景覆盖 -->
- **settle 后置步（确定性收口，103/118 不变量迁移；2026-09-03 评审修订）**：
  LLM 反思 pass 完成后，在锁内跑确定性 settle——读盘 diff 主题文件集合 →
  全部主题名过 `safe_topic_name` 全量校验（**先校验后写**，非法名中止 settle
  且零部分写，103 同源消毒 / 118 先校验后写延续）→ 重建索引（`index_line`
  单源格式，`write_index_capped` 硬帽兜底）。**added/updated 统计（finding 4
  根治）**：基线快照必须在 settle 之前拍摄（进锁后、反思 pass 前），settle
  不得用自身读盘结果自比——`seen_before(&before, path)` 对自摄快照恒真的
  形态退役，topics_added/topics_updated 必须真实反映 diff。LLM 反思阶段的
  产出质量交给 prompt，落盘合法性与索引一致性交给 settle——LLM 不写索引
<!-- lint-ack: observable-decision-coverage — 由 settle 校验中止与统计真实两场景覆盖 -->
- **dream 子代理装配**：完美分叉（同 provider 同 system prompt 同消息前缀，
  160 抽取代理同族）；工具面 read/grep/glob + write/edit 限 store.dir
  （ExtractionGate 同族，bash 零注册——用户定夺）；父沙箱继承 + store 豁免
  （StoreExemptSandbox 同构）；回合帽 `[memory] dream_max_turns` 默认 30
  （反思面大于抽取面）；超时键 `[memory] dream_timeout_secs` 默认 120s
  （非正整数启动报错，同族解析纪律）；两键经 shadow-config 单源解析进
  shadow.toml.example（134 镜像守卫随迁）
<!-- lint-ack: observable-decision-coverage — 由退出臂超时键场景覆盖 -->
- **退出臂时序（用户定夺 2026-09-02；2026-09-03 评审修订超时孤儿根治）**：
  auto_dream_on_exit=true 时 drain(extract_drain_timeout_secs) → LLM dream
  （dream_timeout_secs 上限）；false 时零行为变化（默认）。/dream 手动臂同样
  派生 LLM 反思代理，锁忙返回忙提示语义不变。**超时不留孤儿（finding 5
  根治）**：超时放弃不得靠 drop future 实现——锁释放与 settle 收口必须在
  超时路径同样执行（结构性保证：锁 RAII/收口在 future 内部不可被外部 drop
  跳过，或超时臂显式补锁释放），锁文件不得残留至多 1h stale 窗口；TUI
  /dream 臂的 shutdown 弃跑同纪律（零孤儿锁零孤儿任务钉死，禁止做段已钉）
- **可见性事件（protocol additive 纪律，用户定夺类型化事件）**：
  `EventKind::DreamStarted { trigger }` / `DreamFinished { ok, summary }`
  两变体（trigger ∈ manual / exit；summary 为 LLM 反思回报的收口摘要）；
  `EventKind::MemoryRecallInjected { topics: Vec<String> }`（160 修订的预取
  注入事件）；三者与 LazyInstructionInjected / TodoReminderInjected 同族
  additive——旧会话文件零该事件照常反序列化。**审计面（2026-09-03 用户定夺：
  审计内+补门控）**：`is_audit_event()` 单源门控纳入 DreamStarted /
  DreamFinished 两变体（shadow-audit project() 既有两臂由死代码转活），
  会话导出含 dream 生命周期记录；DreamFinished.summary 为 LLM 生成内容，
  导出脱敏单源 redact_event 补 summary sanitize（与 MemoryRecallInjected
  content 同族，finding 12 落点）。TUI 渲染：DreamStarted 起状态栏
  **黄色 "dreaming..."**，DreamFinished 即消失（用户硬性需求：随起随灭），
  手动 /dream 与退出臂两面同覆盖；MemoryRecallInjected 渲染为 system-reminder
  样式时间线块
<!-- lint-ack: decision-coverage — 由状态栏起灭与注入渲染两场景覆盖（test_status_bar_yellow_dreaming_starts_and_clears / test_memory_recall_injected_renders_as_notice）；审计内定夺由 audit-projection 场景覆盖 -->
- **ok 语义与类型化通道（2026-09-03 评审修订；2026-09-03 二次修订）**：
  DreamOutcome.ok 只表达 settle 成败；锁被占、prompt 注入被拒、stale 锁
  竞争失败、**超支自行收口**四种成因必须分型回报（枚举/结构化面），消费面
  （/dream 文案、run_exit_dream 文案、TUI notice 级别）按成因分型渲染——
  不得把一切非成功折叠为 busy 误导排障（finding 7/11 落点）。interactive
  的 DreamFinished.ok 判定不得用报告文案字符串前缀反推
  （`starts_with("dream: consolidated")` 退役）——ok 从类型化 DreamOutcome
  直传（finding 16 落点）；shutdown 弃跑臂同样直传内层真值——canceled 文案
  的 ok 必须携带内层 DreamReport.ok（future 自行收口成功时 ok=true，
  硬编码 false 退役，复审 finding 8 落点）
- **超时收口机制（2026-09-03 二次修订，用户定夺）**：consolidate 锁在
  `run_dream` 内以 RAII guard 持有——锁释放绑定 guard Drop，任何退出路径
  （正常/错误/超支/panic 展开路径返回后）不得依赖尾部语句显式释放；截止期
  在 future 内部执行——反思回合循环每回合检查剩余预算，超支时自行停止子
  回合、跑 settle 收口、以 `DreamSkip::TimedOut` 成因返回（settle 仍执行，
  锁随 guard 释放，锁文件零残留）；外部 `tokio::time::timeout` 只作兜底
  （防 future 卡死在非协作点，正常路径先于外部 deadline 返回）——裸
  timeout 包裹整段 pass 且 deadline 臂 drop future 的形态退役（复审
  finding 1 根治；合约内「不得超出 dream_timeout_secs 等待」由此改述为
  「退出臂的**报告**不晚于 deadline 后一个收口余量出现」，等待由 future
  内部协作截止保证有界）
- **TUI /dream shutdown 时序（2026-09-03 二次修订，用户定夺）**：Ctrl-C /
  hangup 臂不得在 select 臂内裸 await dream future（屏面冻结、进程不可
  关闭形态退役）——置 stop 标记后立即回渲染 select 循环；反思循环每子
  回合检查 stop 标记，标记置位即停止子回合、跑 settle 收口、锁随 guard
  释放，DreamFinished 携真实成因与 ok 上屏（复审 finding 3 根治；shadow-145
  「信号必被观察」纪律延续到 dream 臂）
- **dream 事件发射面（2026-09-03 二次修订，用户定夺：三面全接）**：审计内
  定夺要生效，事件必须真实落进会话 JSONL——interactive /dream 手动臂的
  DreamStarted/DreamFinished 在 `model.apply`（TUI 可见）之外同批 append 进
  会话 store（落盘）；退出臂发射 `DreamStarted { trigger: "exit" }` 与
  `DreamFinished { ok, summary }` 两事件并落盘（stderr 文案照旧，复审
  finding 5 落点：审计导出可见 dream 生命周期）——**退出臂=run（headless）
  与 interactive 退出面**两处（均有会话 store）；serve 无进程退出边界
  （162 排除范围既有：exit-drain/dream 系长驻服务非目标），延续零发射零
  落盘（用户定夺 2026-09-03：serve 维持 162 排除，不新建退出边界）；rpc
  无会话 store（065 豁免）stderr 照旧零落盘。trigger 词汇表单源：退出臂
  取值 `exit`，手动臂取值 `manual`（挂在 `EventKind::DreamStarted.trigger`，
  DreamFinished 变体无 trigger 字段——退出臂两事件以 started 的 trigger
  携带 exit 面）
- **索引截断 WARNING（160 修订读时检测）的落点**：装配期
  `memory_layer` 对 MEMORY.md 双帽读时截断 + WARNING 行；同一次截断在
  timeline 落一条 notice（操作者可见），TUI 渲染为普通时间线通知——不新增
  事件变体，复用既有 notice 通道
<!-- lint-ack: decision-coverage — 由 test_index_truncation_notice_on_timeline 覆盖 -->
- **回调面边界**：core 不注入 UI——dreaming 状态经事件流投影到 TUI，TUI 只
  渲染不决策（关键不变量）；退出臂在 TUI shutdown 时序内启动 dream 时，
  状态显示随 DreamStarted 事件上屏、DreamFinished/进程退出即清
<!-- lint-ack: decision-coverage — 由状态栏场景的事件驱动断言（零自行推断）覆盖 -->
- 信任门延续：dream/预取/注入全部走 `open_memory_store` 单点（未受信项目
  零开启，160 门不重开）
<!-- lint-ack: decision-coverage — 160 既有场景 test_untrusted_project_memory_store_not_opened / test_memory_gate_missing_config_is_closed 原样延续覆盖，本合约不重开门 -->

## 边界

### 允许修改
- crates/shadow-memory/src/**
- crates/shadow-core/src/memory/**
- crates/shadow-core/src/prompt/**
- crates/shadow-protocol/src/**
- crates/shadow-commands/src/**
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/src/tui（状态栏与时间线渲染）
- crates/shadow-config/src/lib.rs
- shadow.toml.example
- specs/assets/shadow-180-dream-prompt.md

### 禁止做
- 纯代码 DreamPass 与 absolutize_dates 不得保留（零双轨，用户定夺钉死）
- dream 子代理不得获得 store.dir 之外写权；bash 不进其工具表
- dream 反思 prompt 不得出现 specs/assets 与 crate 副本漂移（两副本守卫）
- settle 不得在校验通过前写任何主题文件（先校验后写）
- settle 的拒绝臂不得删除文件（保留式拒绝：2026-09-23 修订钉死——不合法
  文件留盘不索引+指名诊断，删除是用户的决定；settle 的职责是让**索引**
  合法，不是替用户清理磁盘）
- settle 的索引重建不得手写 `- [` 形格式模板（跨 crate 单源
  `shadow_memory::index_line` 是唯一构造点，109 修订联动；已验证名随条目
  携带，二次消毒与空名回退退役）
- settle 的 added/updated 统计不得以 settle 自身读盘结果为基线自比
  （评审 finding 4 钉死，2026-09-03）
- 超时放弃不得以 drop future 跳过锁释放与 settle 收口（评审 finding 5
  钉死，2026-09-03；2026-09-03 二次修订补充：锁释放必须绑定 RAII guard
  Drop，尾部显式 remove_file 语句与裸 timeout-drop 均不满足本条——
  37f1737 只改注释未改代码的形态禁止复发）
- dream 反思循环必须在每个子回合检查协作截止（剩余预算）与 stop 标记，
  不得依赖外部 timeout 兜底作为唯一终止路径（2026-09-03 二次修订钉死）
- dream 反思 prompt 不得包含受限工具表不可执行的 shell 管道指令（评审
  finding 3 钉死，2026-09-03）
- DreamFinished.ok 判定不得从报告文案字符串反推（评审 finding 16 钉死，
  2026-09-03）
- dreaming 状态不得由 TUI 自行推断（必须来自事件投影，core 不注入 UI）
- 退出臂的报告与退出不得晚于 dream_timeout_secs 之后一个收口余量
  （超时放弃语义保留：等待的有界性由 future 内部协作截止保证，不以
  外部 drop future 实现——2026-09-03 二次修订改述，消除与「不得 drop
  future 跳过收口」的自相矛盾；不留孤儿任务）
- TUI /dream shutdown 臂不得裸 await dream future（必须置停标记回渲染
  循环——2026-09-03 二次修订钉死，防屏面冻结与不可关闭）
- 不引入向量/embedding/语义检索（红线）

## 排除范围

- cron 式夜间调度（CC /dream nightly，待调度面立项）
- team memory
- dream 反思的增量/断点续跑（超时即放弃，下会话重跑）

## 完成条件

### Rule: dream-reflect — LLM 反思 dream

场景: /dream 触发 LLM 反思四阶段（critical）
  标签: critical
  测试:
    过滤: test_dream_command_runs_reflection_and_reports
    层级: 集成
  假设 记忆目录含冗余与矛盾条目且 provider 脚本化返回反思回合
  当 执行 /dream
  那么 分叉代理跑四阶段、settle 重建索引压回上限、DreamStarted/DreamFinished
  事件落流、摘要回显时间线

场景: settle 拒绝保留式——非法名文件留盘不索引（critical，2026-09-23 修订改钉）
  标签: critical
  测试:
    过滤: test_dream_settle_refused_file_kept_and_diagnosed
    层级: 单元
  假设 store 含一合法主题与一植名的非法 frontmatter 名文件
  当 settle 执行
  那么 合法文件逐字节不变、非法文件保留在磁盘、恰好一条指名诊断、
  索引重建只含合法主题、零越界路径

场景: settle 解析失败文件保留+诊断（2026-09-23 修订新增，MEM-3/4）
  测试:
    过滤: test_dream_settle_unparsable_file_kept_and_diagnosed
    层级: 单元
  假设 一主题文件 description 折行使文件不可被自家解析器解析
  当 settle 执行
  那么 文件保留在磁盘、获得一条 unparsable 诊断、索引重建不含它
  （不合法与该删除从此分离：删除权交还用户）

场景: settle 诊断报告尾单源渲染（2026-09-23 修订新增，MEM-5）
  测试:
    过滤: test_dream_outcome_diagnostics_suffix_renders
    层级: 单元
  当 `DreamOutcome::diagnostics_suffix` 渲染
  那么 裁剪计数与每条拒绝各占一行、干净 settle 渲染空串
  （interactive 与 run 退出臂同面追加同一文本）

场景: 反思摘要过注入卫生（2026-09-23 二次修订新增，MEM-2 操作员面）
  测试:
    过滤: test_dream_summary_sanitized
    层级: 集成
  假设 反思 LLM 回报含标签形与不可见字符的收口摘要
  当 `run_dream` 在唯一捕获点装配 `DreamOutcome.summary`
  那么 摘要经与 settle 诊断标签同款的清洗（角度括号中性化、不可见剔除）
  并且 纯文本内容原样存活（timeline/stderr/session 三面继承干净形）

场景: 纯代码 pass 退役守卫（critical）
  标签: critical
  测试:
    过滤: test_legacy_dream_pass_removed_structural
    层级: 守卫
  当 扫描 shadow-memory 与消费面生产段
  那么 DreamPass::run / absolutize_dates / replace_case_insensitive 定义
  与调用不存在（零双轨）

场景: dream 反思 prompt 两副本一致
  测试:
    过滤: test_dream_prompt_asset_matches_compiled_structural
    层级: 守卫
  当 对比 specs/assets/shadow-180-dream-prompt.md 与编译副本字节
  那么 完全一致且含四阶段标题、索引帽引用、Reconcile 段（防资产漂移）

场景: dream 子代理工具面受限
  测试:
    过滤: test_dream_agent_registry_excludes_bash
    层级: 单元
  当 构造 dream 子代理注册表
  那么 read/grep/glob 在表、write/edit 经门限 store.dir、bash 零注册、
  越界写被拒并留诊断

场景: 退出臂 LLM dream 超时与零孤儿
  测试:
    过滤: test_exit_dream_respects_timeout_no_orphan
    层级: 集成
  当 auto_dream_on_exit=true 且 dream 超过 dream_timeout_secs
  那么 退出路径不等待超出上限、放弃不留孤儿任务；false 时零执行

### Rule: visibility — dreaming 状态与注入渲染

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

场景: 截断 WARNING 时间线可见
  测试:
    过滤: test_index_truncation_notice_on_timeline
    层级: 单元
  当 装配期发生索引读时截断
  那么 时间线落一条截断 notice（帽别 + 丢弃量）

### Rule: config-and-guards — 配置键与守卫族

场景: dream 两键样例镜像守卫
  测试:
    过滤: test_example_template_documents_dream_keys_structural
    层级: 守卫
  假设 shadow.toml.example 全文
  当 扫描 [memory] 段
  那么 dream_max_turns / dream_timeout_secs 样例与注释在场且与解析器键位
  一一对应

场景: dream 超时键非正整数启动报错
  测试:
    过滤: test_invalid_dream_timeout_rejected_at_startup
    层级: 单元
  当 dream_timeout_secs 配置为 0 或负数
  那么 启动以分类错误拒绝而非回落默认

### Rule: dream-review-fixes — HEAD 684a974 评审修复（2026-09-03 新增）

场景: dream 生命周期进审计投影（critical）
  标签: critical
  测试:
    过滤: test_dream_events_in_audit_projection
    层级: 单元
  当 对 DreamStarted / DreamFinished 事件跑 is_audit_event 与 audit project
  那么 两变体均过门控且产出审计记录（trigger 与 ok/summary 摘要可见），
  summary 经导出脱敏 sanitize（credential 形态清洗）

场景: settle 统计真实（critical）
  标签: critical
  测试:
    过滤: test_dream_settle_added_updated_reflect_pre_pass_snapshot
    层级: 单元
  假设 反思 pass 前基线快照含 1 个主题文件、反思后落盘 3 个（2 新 1 更新）
  当 settle 执行
  那么 topics_added=2、topics_updated=1（自摄快照恒真形态退役）

场景: 反思 prompt 零 shell 管道
  测试:
    过滤: test_dream_prompt_no_shell_pipeline_structural
    层级: 守卫
  当 扫描 prompt 资产与编译副本
  那么 不含 shell 管道语法（`| tail` 等），转录检索指令以受限 grep 工具
  语义表述，两副本守卫同步改写

场景: 超时零孤儿锁（critical）
  标签: critical
  测试:
    过滤: test_dream_timeout_releases_lock_no_orphan
    层级: 单元
  假设 反思回合持续超过 dream_timeout_secs（2006-09-03 二次修订：
  测试必须以受控时钟或可阻塞 provider 真实越过 deadline——瞬时完成的
  pass 恒真断言形态退役）
  当 反思循环超支自行收口（协作截止触发，非外部 drop future）
  那么 锁文件即刻释放（RAII guard Drop，不残留至 stale 窗口）、settle
  已执行（存储合法态）、返回 DreamSkip::TimedOut 成因、后续 /dream
  立即可用

场景: 超时成因分型回报
  测试:
    过滤: test_dream_outcome_reports_distinct_causes
    层级: 单元
  当 锁被占、prompt 注入被拒、stale 锁竞争失败、超支自行收口四种成因
  分别发生（二次修订：测试必须驱动真实路径产生各成因——同义反复断言
  形态退役；注入被拒系防御臂——反思注入 prompt 恒非空故生产路径不可达，
  其类型化回报经消费面文案穷尽与编译期枚举穷尽钉死；锁竞争经真实并发
  持锁面驱动竞争家族判定）
  那么 四种成因以可区分的类型化形态回报，文案不再统一折叠为
  busy/锁占用误导（DreamOutcome::default() 当失败用法的形态退役）
<!-- lint-ack: external-io-error-strength — 锁文件即被测行为面：Locked/竞争成因经真实临时 store 的锁文件与 fixture 边界驱动（fixture filesystem 系本地真实文件），无外部网络/真实服务依赖 -->

场景: interactive ok 类型化直传
  测试:
    过滤: test_interactive_dream_ok_from_typed_outcome
    层级: 单元
  当 /dream 完成并构造 DreamFinished 事件
  那么 ok 从类型化 DreamOutcome 直传、文案仅作展示（starts_with 前缀
  反推退役）

场景: 记忆层装配单次读取同源
  测试:
    过滤: test_memory_layer_single_read_with_truncation
    层级: 单元
  当 装配记忆层
  那么 注入内容与截断警告出自同一次 read_index + truncate（双读 TOCTOU
  退役），两次查询间索引变化不产生警告与内容不一致

### Rule: dream-shutdown-fixes — 37f1737 轮复审修复（2026-09-03 二次修订新增）

场景: TUI /dream shutdown 臂置停标记回渲染循环（critical）
  标签: critical
  测试:
    过滤: test_dream_shutdown_arm_sets_stop_and_redraws_structural
    层级: 守卫
  当 扫描 interactive 生产区 /dream 路由段
  那么 shutdown 臂置 stop 标记后即回渲染 select（段内无裸
  `(&mut dream_fut).await`、无立即 break 弃跑构造报告形态）、draw 臂在场
  持续绘制、DreamFinished 只由 future 自身的报告驱动上屏（复审 finding
  3/8：屏面冻结与硬编码 ok:false 形态退役）

场景: stop 标记协作收口——settle 与锁释放
  测试:
    过滤: test_dream_stop_marker_settles_and_releases_lock
    层级: 单元
  假设 反思回合期间 stop 标记被置位（Ctrl-C / hangup）
  当 反思循环下一子回合检查协作截止
  那么 停止子回合、跑 settle 收口、锁随 RAII guard 释放（零残留）、
  以 TimedOut 成因返回且 ok 反映 settle 真值（硬编码 false 退役）

场景: interactive 手动臂 dream 两事件落盘
  测试:
    过滤: test_interactive_dream_events_persisted_to_store
    层级: 集成
  当 interactive /dream 手动臂完成一次收敛
  那么 DreamStarted{trigger:"manual"} 与 DreamFinished{ok:直传, summary}
  在 model.apply 之外同批 append 进会话 store（审计导出可达），文件内
  两事件按 started → finished 序、seq 随批重编号连续
<!-- lint-ack: implicit-dep — trigger 词汇 manual / exit 由本合约已定决策「可见性事件」EventKind::DreamStarted.trigger 词汇表单源定义，场景内重复 Given 即漂移 -->

场景: run / interactive 退出臂事件落盘 trigger=exit
  测试:
    过滤: test_run_exit_dream_persists_events_trigger_exit
    层级: 单元
  当 run（headless）或 interactive 退出面以 auto_dream_on_exit 跑退出梦
  （会话 store 在场）
  那么 DreamStarted{trigger:"exit"} 与 DreamFinished{ok,summary} 落进会话
  文件（stderr 文案照旧）；超支自行收口时 DreamFinished.ok 携带内层
  settle 真值、summary 描述收口结果
<!-- lint-ack: implicit-dep — trigger 词汇 manual / exit 由已定决策「可见性事件」词汇表单源定义（同上场景 ack） -->

场景: 无会话 store 面零落盘
  测试:
    过滤: test_run_exit_dream_without_store_skips_persist
    层级: 单元
  当 rpc（065 豁免）或无会话 run 以退出梦收尾
  那么 stderr 文案照旧、会话文件零新增（零落盘、零事件推送）、锁照常
  释放
