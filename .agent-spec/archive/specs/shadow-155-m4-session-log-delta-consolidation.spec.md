spec: task
name: "shadow-155-m4-session-log-delta-consolidation"
inherits: project
tags: [m4, review-fix, protocol, rollout, cli, tui, done]
depends:
  - shadow-137-m4-reasoning-persistence
  - shadow-149-m4-tui-live-event-bus
  - shadow-150-m4-token-usage-truthfulness
estimate: 2d
---

## 意图

处置用户实测 finding（2026-08-24）：session JSONL 中一次思考被逐 delta 拆成
上万行——样例会话 01a02e4e 共 15,074 行，reasoning_delta 12,920 行 +
text_delta 2,026 行，占 99.1%，日志失去可读性且体积膨胀。根因是持久化边界
把 run_turn 返回的原始事件列表原样 append_batch，而事件词汇表只有流式增量
形态（TextDelta/ReasoningDelta）、没有完整内容形态。参考项目已实证（2026-08-24）：
codex rollout 以 `RolloutItem::ResponseItem` 记录承载会话（item 级、零 delta），
pi session 以 `MessageEntry` 等 type 条目承载——两家都是「一次思考一条记录、
一条答复一条记录」，没有任何一家逐 delta 落盘。本合约在持久化边界加
「合并投影」：落盘前把相邻同源 delta 合并为单行完整内容事件；live 流（149
总线/TUI 实时渲染）零改动；token 明细已由 150 的 turn_usage 行承载（hit/
miss/completion 三真值），本合约以验收场景钉住其在合并后仍保真。

## 已定决策

- 新增两个合并事件种类（additive）：`EventKind::ReasoningText { text }`
  （type_name `"reasoning_text"`）与 `EventKind::AssistantText { index,
  text }`（`"assistant_text"`），语义为「该块完整文本一次给全」，仅出现在
  持久化文件与回放读取面；live 流仍发 delta 形态
<!-- lint-ack: observable-decision-coverage — 由 roundtrip 与回放等价场景覆盖 -->
- 合并规则单源：shadow-protocol 新增纯函数
  `consolidate_deltas(events: &[Event]) -> Vec<Event>`——严格相邻的同 kind
  且同 index 的 TextDelta 合并、严格相邻的 ReasoningDelta 合并（拼接保序）；
  任一其它事件（含 kind 或 index 变化）切断合并段；合并事件取段首事件的
  ts 与 turn_id，seq 交给 store.append_batch 既有重排机制分配
<!-- lint-ack: decision-coverage — 由切断/退化/透传三场景覆盖 -->
- 落盘单点：`Store::append_batch` 入口对整批调用 consolidate_deltas 后再
  落盘（run / interactive / rpc / serve / subagent child 全部持久化路径经
  此一点自动覆盖，无需逐调用点包裹）；`append` 单事件路径透传不变
- 版本 bump：CURRENT_SESSION_VERSION 5→6（protocol lib.rs；起草时写 4→5，
  但 169 已占 v5——permission_request text 字段，实现按实际占用顺延）；migration 的
  session_migrations 注册 v6 additive 步、versioning 注册表同步登记并钉
  字面量 6（134-136 教训：勿随 CURRENT 常量走）；contract 断言字面量随迁；
  新写入端落 v6 头，旧读取端遇 v6 以 VersionTooNew 明确拒绝，新读取端读
  v5 及更早旧文件零迁移直过
<!-- lint-ack: observable-decision-coverage — 由版本登记与旧头降级两场景覆盖 -->
- 版本感知投影（评审修复）：consolidate_deltas_for_version(events, header_version)
  为投影单源——头 ≥6 落 whole-block 形态；头 <6（旧会话 resume 后追加）把
  合并段等价降级为单条完整文本 delta 行（ReasoningText→ReasoningDelta、
  AssistantText→TextDelta），同一旧词汇表内保 O(块) 行数收敛、头不重写
  （append-only 纪律不破）；新二进制永不向旧头文件写旧 schema 未定义的
  行——VersionTooNew 保护承诺对所有被新二进制写过/续写过的文件保持真，
  旧二进制不会在版本门放行后撞 Corrupt。词汇-版本门知识单源
  EventKind::min_session_version（whole-block 两种类 =6，其余 =1）
<!-- lint-ack: observable-decision-coverage — 由版本登记场景覆盖 -->
- TextDelta 续接语义（用户回归修复 2026-08-30）：live 回合驱动给每个文本
  碎片赋严格递增的 index（agent/mod.rs 构造点 index 后置 +1，回合全局
  碎片序号），并非「块 id」——合并续接判定骑在已合并段「尾部」index 上
  （新碎片 index 等于尾部 index=同分支形、等于尾部 index+1=生产递增形；
  回退或跳跃即乱序/跨块跳变切断；u32 溢出 checked_add 防回绕误合），合并
  块仍报告段首 index 与段首 envelope。比对若骑段首 index，递增流
  0→1→2→3 会被切成两两成段（评审追加修复闭环的回归形态）。生产形状
  （递增 index 流）必须合并为单行：实测会话 1252 条单字符 assistant_text
  碎片即「仅同 index」规则在生产流上恒空转的回归
<!-- lint-ack: observable-decision-coverage — 由生产形状合并场景覆盖 -->
- 回合内增量刷盘（用户回归修复 2026-08-30）：interactive 回合循环在回合
  进行中按节流窗（500ms）把 live 总线已收到的事件增量 append_batch 落盘
  （LiveTurnFlusher：seq 游标 + pending 缓冲，live 臂逐事件 push、ticker
  臂节流 flush）；完成/失败/挂断/输入流死臂以返回列表（149 单源）过滤
  seq>游标 的尾部补齐落盘，成功后推进游标。终态不变量：文件全部数据行
  seq 全局唯一且无缺口、投影内容与一次整批落盘等价（仅窗口边界处一个块
  切成相邻多行，读取面按 index 排序/拼接兼容）。崩溃/挂断的丢失窗口从
  「整回合」缩小为「节流窗内未刷部分」
<!-- lint-ack: observable-decision-coverage — 由中途刷盘与尾部去重两场景覆盖 -->
- 闭合批切分（155 二轮修订 2026-08-30，用户实测 finding：一段思考在
  session 日志中切成多行相邻 reasoning_text/assistant_text；用户定夺
  「一次思考一行」）：节流窗取批改为「闭合批」——take_batch 只取 pending
  中到最后一个已闭合 run 边界（closed_run_prefix：延续规则与
  consolidate_deltas 完全同构，reasoning 延续 reasoning、text 按
  tail/tail+1 延续且 tail 逐碎片推进）为止的前缀；未闭合的流式块**无条件
  驻留** pending（流多久都不切片），其闭合事件（tool_call/usage/类型切换）
  到达后整块单行落盘。「块仅窗口边界切成相邻多行」的例外在构造上消失。
  流式期间文件不增长的定案语义：开放块内没有任何「已完成的信息」可写
  （CC/pi 同为消息粒度落盘），崩溃只丢未完成块（本来就不完整，无损）；
  已闭合块仍在其闭合事件的一个节流窗内落盘，155b 崩溃保护对全部已完成
  块成立。完成臂/挂断臂的补齐与残留排空语义不变（游标只覆盖已落盘 seq，
  返回列表重投影单行闭合全部驻留）。中间形态记录：曾以 HOLD_WINDOWS=2
  窗（≈1s）强制落盘块首保证可见性，被用户 11 秒长思考实测切 10 行证伪后
  经定夺移除。端到端实证：跨两个窗口的思考段（1.2s 流式）落盘单行
  （探针 reasoning_slow_gateway，旧行数 3 → 新行数 1）
<!-- lint-ack: observable-decision-coverage — 由跨窗口块单行与闭合前驻留两场景覆盖 -->
- 游标连续前缀规则（评审修复 2026-08-30）：事件 seq 是回合局部序（每回合
  从 1 重启），游标只准跨「已落盘的连续前缀」推进——Lagged 接收端跳到
  最新事件后，越隙事件（如 1..5 已落、31..35 到达） PARK 进 skipped 缓冲
  而非并入 pending，游标停在 5 不跳到 35；完成臂尾部谓词 seq>游标 从返回
  列表整批补齐 6..=35（间隙由单源自愈）。失败重试经 store 写边界配合
  天然防重复（write_all 成功即推进计数）；一次中途刷盘失败即降级整回合
  中途刷盘（degraded，无每 tick 重试风暴），完成臂尾部仍全量补齐。挂断/
  输入流死臂的落盘源是 flusher 自身残留（pending+skipped 排序去重），
  绝非 agent.last_events()——被 drop 的 future 到不了该字段赋值点，陈旧
  列表会把上回合失败尾部重复落盘
<!-- lint-ack: observable-decision-coverage — 由间隙驻留与残留排空两场景覆盖 -->
- 刷盘执行面与完成优先（评审修复 2026-08-30）：节流刷盘经 FlushLane
  （单槽 oneshot）派发至 spawn_blocking 阻塞任务执行 append_batch（fsync
  不再驻留事件循环——渲染/按键/live 消费不再被慢盘拖停）；新批派发时在
  途旧批 detach（其批交回 pending，落盘与否则由尾部谓词按游标裁决）。
  （2026-09-21 修订：detach 退役，改为单飞纪律，见下条修订决策）
  回合 select 声明 biased; 且 run future 列首位——完成与挂断同轮就绪时
  完成臂确定性胜出（随机选臂会把已完成回合的 Ok 列表丢在挂断臂地板上）
<!-- lint-ack: observable-decision-coverage — 由结构守卫与 flush lane 两场景覆盖 -->
<!-- lint-ack: observable-decision-coverage — 由中途刷盘与尾部去重两场景覆盖 -->
- 单飞刷盘与双写根治（155 修订 2026-09-21，用户实测 finding：会话
  01a0c19b 三组相邻 reasoning_text 字节级相同且同一纳秒 ts（×2/×2/×3），
  会话 01a0c15f 一组 tool_result 同签名——同一事件对象被追加落盘多次，
  store 写边界按行重编号 seq 掩盖了重号）。两条重入窗口：其一 FlushLane
  在途 detach——被 detach 旧批的阻塞写可能随后落盘成功，而其批已按「未
  落盘」交回 pending 重发；其二 Lagged 后 resync_from 以 seq 大于 cursor
  过滤时 cursor 尚未随在途批结算推进，在途批事件被整体灌回 pending，结
  算成功后驻留 pending 被下一窗重发。修法三面：lane 单飞——在途未回报
  前 busy 为真、不派新批（detach 与 requeue 机制退役；慢盘超窗时跳窗，
  事件由后窗或完成臂尾部补齐）；settle 成功臂清偿——cursor 推进同步清
  出 pending 中不大于 cursor 的重入副本；take_batch 落盘前缀过滤兜底
  （不大于 cursor 的事件永不出批），settle 失败前插排序去重
  （sort_unstable_by_key 加 dedup_by_key——重入副本排在前插批之后、重复
  不相邻，裸 dedup_by_key 会双副本并存；2026-09-21 同日评审修订）。既有
  不变量全部保持：游标不跨未落盘间隙、收尾臂先 settle 再过滤、fsync 不
  驻留事件循环、500ms 节流窗与闭合批切分不变
<!-- lint-ack: observable-decision-coverage — 由单飞跳窗与重入清偿两场景覆盖 -->
- 收尾臂在途结算等待与空批重窗（155 修订 2026-09-21 同日评审修复，第三
  双写窗口）：settle 的 try_recv 观察不到写盘未回报的批次，回合四个收
  尾臂（完成 Ok、完成 Err、挂断、输入死）紧随其后的尾谓词按陈旧 cursor
  过滤，会把在途批事件再追加一遍而 lane 写随后落盘——同一批事件两次成
  功 append。收尾臂改 settle_waiting：取走在途完成口并等待其回报（已回
  报即返回，写任务死亡按失败结算），游标先到真实盘面再过滤；等待无额外
  代价——尾写本就要在同一父文件锁上排队。空批重窗：整块开放 delta 块每
  窗取批为空，空批不派发后节流锚无人刷新，take_batch 全量扫描退化为每
  tick 一次——空批时 rearm_after_empty_take 重置节流锚，扫描恢复每窗
  一次，闭合事件仍在一个窗内落盘
<!-- lint-ack: observable-decision-coverage — 由收尾臂等待、排序去重与空批重窗三场景覆盖 -->
- 双形态读取兼容：凡 match EventKind 的消费家族必须同时处理 delta 形态
  （旧会话文件）与合并形态（新会话文件）——家族全表：cli run.rs
  （reconstruct_messages）、cli interactive.rs（resume 种子路径）、core
  agent/mod.rs、core subagent、sdk harness、server lib、tui render reducer
<!-- lint-ack: universal-claim — 由旧文件恢复与混合重建两场景覆盖 -->
- TUI 回放渲染：reducer 对 ReasoningText 直接整块入 dim 时间线（137 形态
  不变）、AssistantText 直接入 markdown 正文块（131 形态不变），与对应
  delta 序列累积后的渲染结果等价
- 目标形态定稿资产：specs/assets/shadow-155-session-record-sample.jsonl——
  合并后会话文件的逐字段样例（头 + user_prompt/turn_started/reasoning_text/
  assistant_text/tool_call/tool_result/turn_usage/assistant_text 各一行），
  实现后的脚本化会话落盘结果必须与该形态逐 kind 一致；token 明细行
  （hit/miss/completion 三真值）位于每回合尾部，人眼可直接读；
  该资产为**活样本**，header version 由测试钉住恒等于
  CURRENT_SESSION_VERSION（随 wire 演进随动）；该资产的历史版本快照以
  冻结证物旁档留存（`*.v10.jsonl` / `*.v11.jsonl`，header version 恒定
  不随动，187-F17 修复：升版须另立新文件、不得原地改写销毁历史字节）
- 受影响既有断言随语义机械更新（099 先例；评审修复修订：合并断言的落点是
  store 落盘边界——live 返回流按 149/137 契约保持逐 delta 断言不变，合并
  形态由 store 侧 test_append_batch_persists_consolidated_events 家族断言）；
  spec 137 的逐 delta 持久化表述、spec 150 的 CURRENT_SESSION_VERSION=4
  断言原地修订
- 216 修订（2026-09-21）：重建面（`reconstruct_messages`）按重试边界跳过
  `stream_retried` 废弃的流片段——重建前缀与活会话消息存储字节一致；双形式
  收敛语义与合并落盘边界不变（判定单源在 protocol，场景见 216）
- 2026-09-22 评审修订（PT-4）：`min_session_version` 的 `_ => 1` 兜底退役——
  match 展开为穷尽臂（v1 家族合并分组，Compaction/ToolResult 的模式守卫臂保持
  在其复合兜底臂之前），新增变体缺臂即编译失败（与 `type_name` 同级护栏）；否则
  新词汇静默按 v1 计并被写进任意旧头文件——omission pass 门被兜底架空的失效形态。
  既有全部行为零变化（值表由 词汇-版本门单源 场景钉住），穷尽性由
  test_min_session_version_exhaustive_arms 结构守卫钉住

## 边界

### 允许修改
- crates/shadow-protocol/src/event.rs
- crates/shadow-protocol/src/lib.rs
- crates/shadow-rollout/src/store.rs
- crates/shadow-contract/src/**
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/subagent/**
- crates/shadow-tui/src/render/mod.rs
- crates/shadow-sdk/src/harness.rs
- crates/shadow-server/src/lib.rs
- specs/shadow-137-m4-reasoning-persistence.spec.md
- specs/shadow-150-m4-token-usage-truthfulness.spec.md

### 禁止做
- 不改 run_turn 广播/返回的 live delta 流——149 总线契约与 TUI 实时渲染
  面零改动，合并仅发生在持久化投影单点
- 不删除 TextDelta / ReasoningDelta 事件词汇（live 流与旧文件兼容依赖）
- 禁止半完成形态：消费家族七个装配点中任何一处只处理新形态或只处理旧
  形态——双形态处理必须成对出现在同一变更
- 不物理重写既有会话文件（迁移只做读取兼容登记，历史文件原样保留）
- 不引入 JSONL 行以外的编码或压缩形态
- 不为「回合中途崩溃丢当回合增量」恢复逐 delta 落盘——增量刷盘仍以节流窗
  （500ms）为粒度经 append_batch 投影合并落盘，窗口内未刷部分丢失语义
  维持；禁止绕过 append_batch 直写文件或绕过合并投影逐 delta 落盘
- 游标禁止跨越未落盘间隙推进（防 Lagged 间隙被 seq>游标 谓词永久封死）；
  挂断/输入流死臂禁止以 agent.last_events() 为落盘源（被 drop 的 future
  从未到过其赋值点）；中途刷盘失败禁止无退避逐 tick 重试（一次失败即
  degraded，完成臂尾部补齐）；fsync 禁止驻留事件循环（经 spawn_blocking
  阻塞任务执行）；收尾臂尾部落盘必须先 settle 并等待在途写回报再过滤
  （try_recv 观察不到未回报批，按陈旧 cursor 过滤会把在途批事件二次追
  加——settle_waiting，2026-09-21 同日评审修订）；中途刷盘禁止 detach 在途批
  （单飞纪律：在途未回报不派新批——被 detach 批的落盘结果不可知，重排
  队副本会双写已落盘行）；take_batch 禁止产出不大于游标的事件（已落盘
  行不得二次追加）
- append_batch 写边界（store 侧单源）：计数推进以 write_all 成功为准，
  sync_all 失败容忍（best-effort 警告）——write 已落字节后 sync 报错时
  返回 Err 且计数已推进，重试不会重复已写行（撕裂尾由 046 读取侧修剪兜底）
- 不动 audit redaction 投影面（新种类经既有 catch-all 通道，不在 sanitize
  自建清单）

## 排除范围

- per-tool-call 级用量细分（用量粒度维持 turn_usage 一行一回合一一150 已定）
- 会话导出 / share 面格式改造
- WebUI/server 对会话内容的呈现方式
- 旧会话文件的批量转置/瘦身工具

## 完成条件

### Rule: consolidation-projection — 合并投影规则

场景: 思考流合并为单行（critical）
  标签: critical
  测试:
    过滤: test_consolidate_reasoning_deltas_single_line
    层级: 单元
  假设 待合并的三条思考增量文本为 "The"、" user"、" asks"
  当 consolidate_deltas 合并该批次
  那么 输出恰一条 ReasoningText 且 text 为三条增量按序直拼（The user asks，拼接保序）

场景: 助手文本按分支合并为单行（critical）
  标签: critical
  测试:
    过滤: test_consolidate_text_deltas_single_line
    层级: 单元
  假设 同一分支的三条文本增量依次为 "你好"、"，"、"世界" 且 index 均为 0
  当 consolidate_deltas 合并该批次
  那么 输出恰一条 AssistantText 且 index=0、text 为三段按序直拼（你好，世界，无分隔符）

场景: 工具调用切断合并段
  测试:
    过滤: test_consolidate_tool_call_breaks_run
    层级: 单元
  假设 批次按序含以下事件:
    | 顺序 | 事件种类   | index | 文本 |
    | 1    | TextDelta  | 0     | a    |
    | 2    | ToolCall   |       |      |
    | 3    | TextDelta  | 0     | b    |
  当 consolidate_deltas 合并该批次
  那么 输出三行且顺序为文本 a / 工具调用 / 文本 b，两段文本各自成行不跨工具拼接

场景: 分支 index 变化切断
  测试:
    过滤: test_consolidate_index_change_breaks_run
    层级: 单元
  假设 批次按序含 TextDelta(index=2,text=a) 与 TextDelta(index=1,text=b)，
  另批含 TextDelta(index=0,text=a) 与 TextDelta(index=5,text=b)
  当 consolidate_deltas 分别合并两批
  那么 回退批与跳跃批各输出两行且各自保留原 index 与原文本
  （index 回退或跳变切断；递增 0→1 为生产形状不切断）

场景: 生产形状递增 index 流合并为单行（critical）
  标签: critical
  测试:
    过滤: test_append_batch_consolidates_production_shaped_indices
    层级: 集成
  假设 live 回合驱动发出的五条文本碎片 index 严格递增（0..=4）、文本为
  「你」「好」「，」「世」「界」
  当 append_batch 落盘该批次
  那么 会话文件恰一条 assistant_text 数据行（index=0、text=你好，世界）——
  生产形状回归钉（实测 1252 条单字符碎片回归的复现与修复断言）

场景: 单条 delta 退化为单行
  测试:
    过滤: test_consolidate_single_delta_passthrough_shape
    层级: 单元
  假设 批次仅含一条文本为 x 的思考增量
  当 consolidate_deltas 合并该批次
  那么 输出恰一条等文思考行且无其它事件

场景: 纯工具回合透传不变
  测试:
    过滤: test_consolidate_non_delta_batch_untouched
    层级: 单元
  当 consolidate_deltas 处理不含任何 delta 的批次（如 [ToolCall]）
  那么 输出与原批次逐事件相等（不产生空合并行）

场景: turn_usage 行保真
  测试:
    过滤: test_consolidate_preserves_turn_usage_line
    层级: 单元
  当 consolidate_deltas 处理含 TurnUsage{7,3,5} 的混合批次
  那么 输出恰一条 turn_usage 行且三字段与原批次相等（150 真值不被合并吞掉）

### Rule: persistence-single-point — 落盘单点与行数收敛

场景: append_batch 落盘合并形态（critical）
  标签: critical
  测试:
    过滤: test_append_batch_persists_consolidated_events
    层级: 集成
  当 向临时 store append_batch 六条 delta（三条 reasoning + 三条 text 同支）
  那么 读回恰两条事件（一条 reasoning_text、一条 assistant_text）且会话
  文件恰两数据行

场景: 合并后 seq 连续
  测试:
    过滤: test_consolidated_events_seq_continuous
    层级: 集成
  当 上例落盘后读回
  那么 两条事件 seq 按 append_batch 既有机制连续分配

场景: 落盘单点结构守卫
  测试:
    过滤: test_store_append_path_consolidates_structural
    层级: 守卫
  假设 crates/shadow-rollout/src/store.rs 生产段源码
  当 扫描 append_batch 函数体
  那么 存在对 consolidate_deltas 的调用（绕过投影的直接落盘形态不存在）

场景: 旧头文件续写不产生新种类行（critical）
  标签: critical
  测试:
    过滤: test_append_batch_to_old_header_keeps_old_vocabulary
    层级: 单元
  假设 头 version:5 的既有会话文件与一批相邻 delta 事件
  当 append_batch 追加该批
  那么 落盘行只含旧词汇（无 reasoning_text/assistant_text）且每合并段恰一条
  完整文本 delta 行（O(块) 收敛保持、read 侧重建载荷等价、头原样不重写）

场景: 词汇-版本门单源
  测试:
    过滤: test_min_session_version_pins_vocabulary_gates
    层级: 单元
  当 读取各事件种类的 min_session_version
  那么 whole-block 两种类为 6、delta 两种类为 1（投影降级判定的知识单源）

场景: 词汇-版本门穷尽臂结构守卫（2026-09-22 评审修订）
  测试:
    过滤: test_min_session_version_exhaustive_arms
    层级: 守卫
  当 扫描 min_session_version 函数源码
  那么 不含 `_ =>` 通配臂（新增变体缺臂即编译失败，词汇-版本门无法被静默降为 v1）

场景: live 流保持 delta 形态守卫
  测试:
    过滤: test_agent_live_stream_still_emits_deltas_structural
    层级: 守卫
  假设 crates/shadow-core/src/agent/mod.rs 生产段源码
  当 扫描回合驱动的事件构造
  那么 ReasoningDelta 与 TextDelta 的构造点仍在（live 流未改合并形态，
  禁止「删 live 发合并」的半完成实现）

### Rule: dual-form-compat — 双形态读取兼容与回放

场景: 旧 delta 文件恢复不回归（critical）
  标签: critical
  测试:
    过滤: test_resume_old_header_delta_file_reconstructs_messages
    层级: 集成
  假设 手工构造 v4 头 + 逐 delta 事件的会话文件
  当 resume 读取并重建消息
  那么 助手文本与思考内容各恰一段、内容与 delta 拼接一致（旧形态直过）

场景: 混合形态文件重建不重复
  测试:
    过滤: test_reconstruct_mixed_delta_and_consolidated
    层级: 单元
  当 reconstruct_messages 处理 delta 形态与合并形态交错的历史
  那么 助手文本与思考各恰一次、无重复无丢失（双形态成对处理的回归钉）

场景: TUI 回放渲染等价
  测试:
    过滤: test_tui_replay_consolidated_equals_delta_stream
    层级: 单元
  当 Model 分别应用三条 ReasoningDelta 与一条等文 ReasoningText（text 分支
  同理对比 AssistantText）
  那么 两组渲染行完全相等（dim 块与 markdown 形态不变，仅事件形态不同）

场景: 落盘结果与目标形态资产一致
  测试:
    过滤: test_session_file_matches_record_sample_asset
    层级: 集成
  当 驱动含一轮完整交互的脚本化会话并读回文件
  那么 各行 kind 序列与 specs/assets/shadow-155-session-record-sample.jsonl
  的形态一一对应（思考单行、答复按支单行、工具对相邻、回合尾用量行）

场景: 万级 delta 流规模收敛
  测试:
    过滤: test_consolidate_scales_thousand_deltas_to_single_line
    层级: 单元
  当 单层一千条同源思考增量经合并投影
  那么 输出恰一条事件（行数从 O(delta) 收敛为 O(块)，复现用户万五行会话形态）

场景: 合并投影幂等
  测试:
    过滤: test_consolidate_idempotent
    层级: 单元
  当 对合并输出再次执行 consolidate_deltas
  那么 二次输出与一次输出逐事件相等（防双重合并回归）

场景: 落盘物理行形状
  测试:
    过滤: test_consolidated_jsonl_physical_line_shape
    层级: 单元
  当 读回一条合并事件并检查其 JSONL 原文
  那么 单行 JSON 依次含 seq、ts、turn_id 三字段与 kind 对象，种类名为
  reasoning_text 且文本字段为合并全文（snake_case 命名、整行无裸换行）

场景: 新种类 roundtrip 与版本登记（critical）
  标签: critical
  测试:
    过滤: test_session_version6_registration_and_roundtrip
    层级: 单元
  当 读取版本常量、migration 注册表与新种类 serde 形态
  那么 CURRENT_SESSION_VERSION 为 6、session_migrations 含 v6 additive 步、
  versioning 注册表钉字面量 6、两类事件以 snake_case 种类名 roundtrip，
  且合成 v7 头以 VersionTooNew 拒绝（保护语义非静默跳过）

### Rule: midturn-flush — 回合内增量刷盘

场景: 挂起流窗口内磁盘已有闭合块（critical）
  标签: critical
  测试:
    过滤: test_midturn_flush_lands_during_parked_stream
    层级: 集成
  假设 provider 流在首个 delta 后挂起（with_hold_after_first）、live 总线
  已交付该 delta 且节流窗已过
  当 LiveTurnFlusher 执行回合中刷盘
  那么 已闭合块（prompt、turn 头）回合结束前已在盘；开放的 text 块不
  中途落盘为碎片行（155 修订：一次块一行，块内文件不增长）；
  释放挂起完成回合后尾部补齐，全部数据行 seq 唯一无缺口、投影文本与
  返回列表一致（streaming tail）

场景: 尾部补齐跳过已落盘前缀
  测试:
    过滤: test_flusher_tail_skips_already_landed_prefix
    层级: 单元
  假设 中途窗口已落 seq 1..=2、返回列表覆盖 seq 1..=4
  当 flush_tail 以游标过滤后落盘
  那么 仅 seq 3..=4 落盘（四碎片终态两行、无重复行）；对全落盘列表
  再次 flush_tail 为无操作（游标推进后幂等）

场景: Lagged 间隙驻留而非封死（critical）
  标签: critical
  测试:
    过滤: test_flusher_gap_parks_instead_of_sealing
    层级: 单元
  假设 seq 1..=5 已落盘（游标=5）、接收端 lag 跨过 6..=30 后 31..=35 到达
  当 后续事件 push 进 flusher 且完成臂以返回列表补尾
  那么 越隙事件驻留 skipped（pending 不并入、游标停在 5 不跳 35）；
  尾部谓词自返回列表整批落盘 6..=35（间隙自愈、投影合并为单行、
  全 30 碎片内容完整）

场景: 挂断臂排空残留而非终局视图
  测试:
    过滤: test_flusher_hangup_drains_residue_not_last_events
    层级: 单元
  假设 回合进行中挂断（drop(run)）、flusher 持 pending=[2,3] 与
  skipped=[31]（last_events 为空或陈旧）
  当 挂断臂执行残留排空
  那么 落盘源是 pending+skipped 按 seq 排序去重（[2,3,31]）且排空
  一次性完成（二次排空为空）；生产代码挂断臂内无 last_events() 调用

场景: 失败降级与重试退避
  测试:
    过滤: test_flusher_failed_attempt_degrades_with_backoff
    层级: 单元
  假设 一次中途刷盘尝试失败（如 ENOSPC 窗口）
  当 settle 提交失败结果
  那么 该回合中途刷盘整体降级（due() 恒假、无逐 tick 重试风暴）、
  失败批前插回 pending（在途期间新 push 的事件按 seq 序排其后）、
  完成臂尾部仍自返回列表全量补齐

场景: 跨窗口思考块落盘单行（critical）
  标签: critical
  测试:
    过滤: test_flusher_closed_batch_keeps_reasoning_block_whole_across_windows
    层级: 单元
  假设 一个 reasoning 块跨节流窗流式（窗口 1 内无闭合事件）
  当 窗口 1 取批（块驻留）且窗口 2 前闭合事件到达
  那么 窗口 1 取批为空（开放块驻留 pending）；闭合批携带整块与闭合事件、
  投影为单行 reasoning_text（块不按窗口切片）

场景: 开放块跨任意窗口驻留到闭合
  测试:
    过滤: test_flusher_open_run_holds_until_closing_event
    层级: 单元
  假设 一个 text 块持续流式
  当 连续多个窗口检查（块未闭合）
  那么 每次取批均为空（开放块无条件驻留、文件不增长）；闭合 usage 帧
  到达后整块单行落盘（块 + closer 同批、投影恰一行 assistant_text）

场景: 完成优先结构守卫（critical）
  标签: critical
  测试:
    过滤: test_turn_loop_struct_prefers_completion_over_shutdown
    层级: 守卫
  假设 crates/shadow-cli/src/interactive.rs 生产段回合循环源码
  当 扫描回合 select 与挂断臂
  那么 select 声明 biased; 且 run future 为首位分支（同轮就绪完成臂
  确定性胜出）；挂断臂经 drain_residue() 排空且无 last_events() 调用

场景: flush lane 单飞派发（在途未回报不派新批）
  测试:
    过滤: test_flush_lane_single_flight_skips_when_busy
    层级: 单元
  假设 FlushLane 单槽（oneshot 完成口）已有一条在途刷盘
  当 查询 busy 并在在途未回报时尝试派发
  那么 busy 为真、本窗跳过且在途批不被 detach；完成口报告 (批,成败)
  配对正确且观察后 busy 复假；发送端死亡（Closed）报告失败

场景: resync 重入副本在结算时清偿（critical）
  标签: critical
  测试:
    过滤: test_flusher_settle_purges_resync_overlapped_batch
    层级: 单元
  假设 批次 1..=5 已取走且写盘在途、接收端 Lagged 后 resync_from 以未
  结算 cursor 把 1..=6 灌回 pending
  当 settle 提交在途批成功且 cursor 推进至 5
  那么 pending 仅剩 6（1..=5 重入副本被清偿）；下一窗取批仅含 6..=7、
  不含任何不大于 cursor 的事件（已落盘行不二次追加）

场景: 取批落盘前缀过滤兜底
  测试:
    过滤: test_flusher_take_batch_drops_landed_prefix
    层级: 单元
  假设 pending 中混有不大于游标的事件（如 3..=4 已落盘、5..=6 未落盘）
  当 take_batch 取批
  那么 已落盘的 3..=4 被丢弃、出批仅含 5..=6（兜底保证任何重入路径都
  不能二次追加已落盘行）

场景: 收尾臂等待在途写回报再过滤（critical）
  标签: critical
  测试:
    过滤: test_settle_waiting_waits_out_inflight_before_tail
    层级: 单元
  假设 批次 1..=5 已取走并派发、完成口尚未回报（写盘在途）
  当 try-observe settle 观察不到回报（cursor 仍为 0）、随后 settle_waiting
  等待完成口回报成功
  那么 cursor 推进至 5 且 pending 无不大于 5 的 seq（尾谓词按真实盘面
  过滤，在途批不再被尾写二次追加）；lane 复归空闲

场景: 失败臂重入副本排序去重
  测试:
    过滤: test_settle_failure_dedups_resync_overlap_copies
    层级: 单元
  假设 批次 1..=5 已取走且写盘失败、resync 把 1..=6 灌回 pending（副本
  位于前插批之后、重复不相邻）
  当 settle 提交走失败臂排序去重
  那么 pending 恰含 1..=6 各一份且按 seq 升序、cursor 仍为 0、回合
  degraded（裸 dedup_by_key 留双副本的形态不再出现）

场景: 空批取批重窗节流
  测试:
    过滤: test_empty_take_rearms_throttle_window
    层级: 单元
  假设 pending 仅含一条未闭合 TextDelta（整块开放 run）、节流窗 500ms
  当 窗到取批为空并 rearm_after_empty_take 重置节流锚
  那么 同一时刻 due 为假、一个窗后 due 复真（开放块期 take_batch 全量
  扫描维持每窗一次，不随 ticker 每 tick 重扫）

场景: 写边界计数推进结构守卫
  测试:
    过滤: test_store_write_boundary_advances_count_before_sync_structural
    层级: 守卫
  假设 crates/shadow-rollout/src/store.rs 生产段 append_batch 函数体
  当 扫描 write_all / counts.insert / sync_all 的相对位置
  那么 计数插入位于 write_all 之后、sync_all 容忍检查之前（write 已落
  字节即推进，重试永不重复已写行）

场景: 半截回合尾部重建良构
  测试:
    过滤: test_reconstruct_unterminated_turn_tail_is_well_formed
    层级: 单元
  假设 会话文件以 UserPrompt + TurnStarted + ToolCall + 流式文本结尾、
  无终态事件（崩溃/挂断留下的半截回合形态）
  当 resume 后 reconstruct_messages 重建消息
  那么 重建为 [user, assistant(流式部分文本)] 两消息（角色交替合法）、
  未解析 ToolCall 被 064 过滤清除、部分文本作为 assistant 自身内容重放
