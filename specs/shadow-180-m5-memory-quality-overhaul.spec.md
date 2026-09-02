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
  不改文件、标注矛盾列出交用户）
<!-- lint-ack: observable-decision-coverage — 由 dream 四阶段与 prompt 守卫场景覆盖 -->
- **纯代码 DreamPass 退役（用户定夺 2026-09-02）**：`DreamPass::run`/
  `run_phases`/`absolutize_dates`/`replace_case_insensitive` 及其测试面整体
  删除（092 就此废除，用户定夺「日期归 LLM」——代码词面替换本就把行文里
  "shipped today" 误换成日期）；`/dream` 与退出臂均改派分叉 LLM 反思代理。
  零双轨残留（025 禁止做钉死）
<!-- lint-ack: observable-decision-coverage — 由退役守卫场景覆盖 -->
- **settle 后置步（确定性收口，103/118 不变量迁移）**：LLM 反思 pass 完成后，
  在锁内跑确定性 settle——读盘 diff 主题文件集合 → 全部主题名过
  `safe_topic_name` 全量校验（**先校验后写**，非法名中止 settle 且零部分写，
  103 同源消毒 / 118 先校验后写延续）→ 重建索引（`index_line` 单源格式，
  `write_index_capped` 硬帽兜底）。LLM 反思阶段的产出质量交给 prompt，
  落盘合法性与索引一致性交给 settle——LLM 不写索引
<!-- lint-ack: observable-decision-coverage — 由 settle 校验中止场景覆盖 -->
- **dream 子代理装配**：完美分叉（同 provider 同 system prompt 同消息前缀，
  160 抽取代理同族）；工具面 read/grep/glob + write/edit 限 store.dir
  （ExtractionGate 同族，bash 零注册——用户定夺）；父沙箱继承 + store 豁免
  （StoreExemptSandbox 同构）；回合帽 `[memory] dream_max_turns` 默认 30
  （反思面大于抽取面）；超时键 `[memory] dream_timeout_secs` 默认 120s
  （非正整数启动报错，同族解析纪律）；两键经 shadow-config 单源解析进
  shadow.toml.example（134 镜像守卫随迁）
<!-- lint-ack: observable-decision-coverage — 由退出臂超时键场景覆盖 -->
- **退出臂时序（用户定夺 2026-09-02）**：auto_dream_on_exit=true 时
  drain(extract_drain_timeout_secs) → LLM dream（dream_timeout_secs 上限，
  spawn_blocking 不在 runtime worker 上阻塞）；false 时零行为变化（默认）。
  /dream 手动臂同样派生 LLM 反思代理，锁忙返回忙提示语义不变
- **可见性事件（protocol additive 纪律，用户定夺类型化事件）**：
  `EventKind::DreamStarted { trigger }` / `DreamFinished { ok, summary }`
  两变体（trigger ∈ manual / exit；summary 为 LLM 反思回报的收口摘要）；
  `EventKind::MemoryRecallInjected { topics: Vec<String> }`（160 修订的预取
  注入事件）；三者与 LazyInstructionInjected / TodoReminderInjected 同族
  additive——旧会话文件零该事件照常反序列化。TUI 渲染：DreamStarted 起状态栏
  **黄色 "dreaming..."**，DreamFinished 即消失（用户硬性需求：随起随灭），
  手动 /dream 与退出臂两面同覆盖；MemoryRecallInjected 渲染为 system-reminder
  样式时间线块
<!-- lint-ack: decision-coverage — 由状态栏起灭与注入渲染两场景覆盖（test_status_bar_yellow_dreaming_starts_and_clears / test_memory_recall_injected_renders_as_notice） -->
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
- dreaming 状态不得由 TUI 自行推断（必须来自事件投影，core 不注入 UI）
- 退出臂不得超出 dream_timeout_secs 等待（超时放弃，不留孤儿任务）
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

场景: settle 非法名零部分写（critical）
  标签: critical
  测试:
    过滤: test_dream_settle_invalid_name_zero_partial_write
    层级: 单元
  假设 LLM 产出含一个非法主题名
  当 settle 执行
  那么 全量校验中止、合法条目同样零落盘、锁释放、存储状态不变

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
