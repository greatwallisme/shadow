spec: task
name: "TUI prompt 历史导航（项目最近 100 条）"
inherits: project
tags: [tui, cli, history, input, rollout, done]
depends: [shadow-195-tui-input-multiline-editing, shadow-003-session-persistence]
estimate: 1d
---

## 意图

输入栏获得 CC 同级的 prompt 历史：`Up`/`Down`（经 195 产出的 `HistoryPrevious`/`HistoryNext`
动作）翻阅本项目最近 100 条用户提交的**原始输入行**并回填编辑，草稿保留、翻到底能回来。
现状 shadow 无任何历史导航——`Up/Down` 让位后这是箭头的主职责。存储为项目
`.shadow/history.jsonl` 单源（用户定夺 D3）：会话 JSONL 的 `UserPrompt` 事件携带 skill 展开
后文本而非原始行，反推不可行；CC 取证 `MAX_HISTORY_ITEMS = 100`、会话条目优先、草稿保存
（useArrowKeyHistory.tsx / history.ts）。

## 已定决策

- 载体：项目 .shadow 目录下的 history.jsonl，一行一条记录（ts / display / session 三字段）；归属 shadow-rollout（.shadow 布局单源），新增 HistoryLog 读写面
- 写时机：TUI 提交被受理且 trim 后非空时追加——skill / slash / `!` bang 命令按原文入史（展开发生在 submit_route 内部，挂点在其之前）
  <!-- 修订 2026-09-30（224）: 「提交被受理」的消费点在 224 后有两个——回合尾
  排水链（本合约 223 既有）与回合中工具边界注入（224）；两者对同一行恰记一次
  （按消费点入史，行在队列与历史间不重复计账） -->
  <!-- 修订 2026-09-30b（2cfbce1 评审 F-2 清偿）: 记录消费点的召回快照失效
  仪式（导航复位 + entries 会话标清空）单源化——idle 提交臂、223 排水链、
  回合尾收束臂三点共用一助手；回合尾收束臂同时补齐 224 注入行（在 core 源
  闭包内入史）的召回可达性，注入行 Up 即可召回 -->
  <!-- 修订 2026-09-30c（2cfbce1+b4cdf1b 评审 F-10 清偿）: 回合尾收束臂从
  修订注约定升级为完成条件场景钉定（见下「回合尾收束臂使注入行可召回」），
  lifecycle 对仪式第三臂与 idle/排水链两臂同等约束——下一个消费点漏调助手
  即场景红 -->
- 截断：追加后条数超过 100 时修剪最旧（整文件重写 ≤100 行，临时文件 + rename 原子替换）。
  2026-09-28 rollout 审核（RO-4）修订注：条数达帽后每次提交都走该重写路径（帽值
  永不再降）——原「rare trim path」措辞归真为「上限之上每次提交都是全量重写，
  上限之下保持单行 O_APPEND 热路径」。
  2026-09-28 bff91a2 复审（F-1/F-10）修订注：锁语义归真+拓扑补全——每次提交
  （帽下与帽上）全程持 **history 根目录 inode** 的独占 flock（crate 单源
  `FlockGuard`；RO-4 修订注原文「持 `history.jsonl` 独占 flock」与实现互斥，
  实现刻意不打在文件上：rename 换 inode 会使旧 fd 的锁失效；unix；非 unix
  no-op 如实记档）；RO-4 修复原本只盖「双方都在帽上」拓扑，帽下 O_APPEND
  路径无锁仍可与重写窗口互踩丢条（F-1）——修订后帽下路径同持该锁，混合拓扑
  丢条窗关闭；flock 在不支持的文件系统上拒绝时**降级为无锁写入并记档**（F-10：
  不静默停记——锁缺失只应回到窄丢条窗，不应让 history 到帽即哑）
- 读序：倒序读（newest-first），`session` 等于当前会话的条目 stable-partition 到最前
  （组内仍 newest-first，CC 同构）；读取窗口即全文件（截断保证 ≤100 条）
- 导航态：事件循环持有 `history_index`（0 = 草稿位）；`HistoryPrevious` 使索引 +1、
  `HistoryNext` 使索引 -1，越界停在端点
- 草稿保留：首按 `Up` 且当前输入 trim 后非空时保存草稿；`HistoryNext` 越过最新条目时
  恢复草稿（草稿为空则恢复空输入）
- 回填：条目整段替换输入缓冲，光标落在文本末尾（readline 惯例；CC 的 cursorToStart 差异
  记为已知偏差，152 光标同步纪律不变）
- 召回不触发补全菜单（2026-09-29 修订）：`Up`/`Down` 回填安装的文本不是「打字输入」，
  不置补全脏标记，并就地关闭已开菜单——补全菜单只对真实编辑反应（CC 同语义）。缺陷
  取证：斜杠命令 verbatim 入史（写时机决策）使命令之后最新历史条目即命令本身，回填
  文本以 `/` 开头令 142 的补全菜单自动打开，而菜单开着时 Up/Down 全归菜单键（142 键位
  规则），历史导航被永久劫持、命令前历史不可达（tmux 实机复现：`/clear` 后连按 4 次
  Up 钉死 `/clear` 条目，Esc 关菜单后导航恢复、`history message two/one` 逐一可达）。
  本修订不改变斜杠命令原文入史决策（2026-09-29 用户定夺：保留入史）。
- 编辑后召回须清补全脏标记（2026-09-29c 修订）：只关菜单不清脏标记时，armed 的
  152 防抖唤醒在召回后恰 120ms 以召回文本重跑补全刷新——斜杠/文件前缀文本令菜单
  无键自开、导航劫持复活（评审定谳：`completion_dirty` 全文件仅刷新点自身清零，
  召回臂幸存）。召回臂同点清标记，防抖窗内「编辑→召回」夹毒窗口由 pty 回归钉定。
- 导航中编辑：回填后编辑文本不重置索引，继续 `Up`/`Down` 从当前索引移动；提交或手动
  清空后索引复位为草稿位、草稿丢弃
- 提交去重不做：连续相同提交照常入史（CC Up/Down 导航不去重，仅 ctrl+r 搜索去重）
- 损坏行跳过：坏 JSON 行跳过不致命（CC 同语义）；文件缺失时导航为 no-op
- 零 wire 变更：history.jsonl 不入会话 wire schema，`shadow-protocol` 与 contract 快照面不动
<!-- lint-ack: decision-coverage — 负向约束：不入 wire 由既有 contract/audit 回归守卫，无可建的历史导航自身场景 -->

## 边界

### Allowed Changes
- crates/shadow-rollout/src/**
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/run.rs
- specs/shadow-196-tui-prompt-history.spec.md

### 禁止做
- 不做 ctrl+r 历史搜索 UI（排除范围）
- 不把 history.jsonl 写入会话 jsonl 目录或纳入 wire/audit 面
- 不从会话 JSONL 的 UserPrompt 事件反推历史（展开文本非原始行）
- 不引入数据库 / 向量检索依赖
- 不改 `run` 模式与 rpc 模式的既有行为（历史为 TUI 交互面专属；run.rs 仅限共享路径辅助）

## 排除范围

- 粘贴内容引用与 paste store（CC 的 pastedContents 面）
- bash mode 过滤（CC 的 modeFilter）
- 跨项目共享历史文件（CC 全局文件 + project 字段；shadow 用 per-project 文件天然隔离）

## 完成条件

场景: 提交落盘历史条目
  测试:
    过滤: test_submit_appends_history_entry
    层级: 单元
  假设 项目 .shadow 目录可写
  当 提交 prompt "修复登录页"
  那么 history.jsonl 追加一行且 display 为 "修复登录页"、session 为当前会话 id

场景: slash 命令原文入史
  测试:
    过滤: test_slash_line_recorded_verbatim
    层级: 单元
  当 提交 "/init 补测试"
  那么 落盘 display 为 "/init 补测试"（skill 展开前的原文）

场景: bang 命令原文入史
  测试:
    过滤: test_bang_line_recorded_verbatim
    层级: 单元
  当 提交 "!cargo test -p shadow-core"
  那么 落盘 display 为该 bang 原文

场景: 超过 100 条修剪最旧
  测试:
    过滤: test_history_trimmed_to_100
    层级: 单元
  假设 history.jsonl 已有 100 条
  当 再提交一条
  那么 文件恰为 100 条且最旧一条被移除、最新一条在尾部

场景: 满员并发提交不丢条（2026-09-28 RO-4 修订新增；仅 unix——非 unix 无
  flock，该保证不存在，与 crate 单源 `FlockGuard` 的记档先例一致）
  测试:
    过滤: test_concurrent_full_history_appends_never_lose_entries
    层级: 单元
  假设 history.jsonl 已满 100 条且两个句柄并发提交
  当 双方完成写入
  那么 全部提交均在史、无一条被重写窗口吞掉

场景: 帽下与帽上混合并发提交不丢条（2026-09-28 bff91a2 复审 F-1 修订新增；
  仅 unix——锁降级面同上记档）
  测试:
    过滤: test_concurrent_mixed_history_appends_no_loss
    层级: 单元
  假设 history.jsonl 有 99 条且两个句柄并发提交（一方跨帽触发重写）
  当 双方完成写入
  那么 全部后继提交均在史（trim 只吃最旧的 seed——丢条窗回归必有缺席）

场景: Up 回填最近一条
  测试:
    过滤: test_up_recalls_most_recent_prompt
    层级: 单元
  假设 历史含条目且当前输入为空
  当 按 Up（空输入在唯一硬行，产出 HistoryPrevious）
  那么 输入缓冲回填为最近一条且光标在文本末尾

场景: 历史召回不打开补全菜单（2026-09-29 修订新增）
  测试:
    过滤: test_pty_up_recall_does_not_open_completion_menu
    层级: 集成
  假设 history.jsonl 最新条目为 `/` 开头命令、更早有一条普通文本（预置夹具）
  当 真机 pty 中按 Up 两次
  那么 第一次回填命令文本且补全菜单不出现（无 (n/total) 计数行）
  并且 第二次越过命令条目回填更早文本（导航不被菜单劫持）

场景: 编辑后召回不重开补全菜单（2026-09-29c 修订新增）
  测试:
    过滤: test_pty_recall_after_edit_does_not_reopen_completion_menu
    层级: 集成
  假设 history.jsonl 最新条目为 / 开头命令、召回前 120ms 防抖窗内恰有一次真实编辑（预置夹具）
  当 真机 pty 中键入 / 后立即按 Up、越过防抖窗后再按 Up
  那么 补全菜单全程不出现（无 (n/total) 计数行）
  并且 第二次 Up 越过命令条目回填更早文本（导航不被防抖唤醒重开的菜单劫持）

场景: 首按 Up 保存非空草稿
  测试:
    过滤: test_first_up_preserves_nonempty_draft
    层级: 单元
  假设 当前输入为 "草稿内容"
  当 按 Up
  那么 草稿被保存且输入回填为最近历史条目

场景: Down 越过最新条目恢复草稿
  测试:
    过滤: test_down_returns_to_preserved_draft
    层级: 单元
  假设 已从草稿翻入历史
  当 连按 Down 到索引 0 以下
  那么 输入恢复为保存的草稿

场景: 手动清空复位历史导航
  测试:
    过滤: test_history_nav_sync_input_resets_on_clear
    层级: 单元
  假设 已翻入历史且草稿已保存
  当 输入被手动清空（Backspace / Ctrl+U 后缓冲为空）
  那么 索引复位为草稿位（Up 重新从最新开始）且草稿丢弃（Down 不再恢复旧草稿）

场景: 空输入进入的历史无草稿位
  测试:
    过滤: test_down_past_newest_restores_empty_input
    层级: 单元
  假设 空输入起翻且未保存草稿
  当 连按 Down 越过最新条目
  那么 输入恢复为空且缓冲为空串

场景: 当前会话条目优先
  测试:
    过滤: test_current_session_entries_first
    层级: 单元
  假设 历史含本会话条目 A 与更早的其他会话条目 B
  当 首按 Up
  那么 回填 A（本会话条目先于更早的他会话条目）

场景: 损坏行跳过
  测试:
    过滤: test_history_reader_skips_corrupt_line
    层级: 单元
  假设 history.jsonl 中间夹一行非法 JSON
  当 读取历史列表
  那么 非法行被跳过、其余条目按序可用且读取不报错

场景: 文件缺失导航 no-op
  测试:
    过滤: test_history_missing_file_noop
    层级: 单元
  假设 .shadow/history.jsonl 不存在
  当 按 Up / Down
  那么 输入缓冲不变且无 panic

场景: 回填文本可编辑再提交
  测试:
    过滤: test_recalled_prompt_edits_and_resubmits
    层级: 单元
  假设 已回填一条历史
  当 编辑其文本后按 Enter
  那么 提交的是编辑后文本且新条目按原文落盘

场景: 连续相同提交不去重
  测试:
    过滤: test_consecutive_duplicate_submits_both_recorded
    层级: 单元
  当 连续两次提交同一文本
  那么 history.jsonl 出现两条该文本条目

场景: 回合尾收束臂使注入行可召回
  测试:
    过滤: test_injected_line_recallable_after_turn
    层级: 集成
  假设 回合中排队行已在工具边界注入并入史
  当 回合完成收束后按 Up
  那么 输入栏召回该注入行
