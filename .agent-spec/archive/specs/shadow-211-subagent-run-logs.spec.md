spec: task
name: "子代理运行日志持久化：append_batch 单点分流 + 会话子目录自包含日志族"
inherits: project
tags: [subagent, observability, rollout, persistence, done]
depends: [shadow-187-subagent-attribution-observability, shadow-188-subagent-parallel-fanout, shadow-209-subagent-review-fixes]
estimate: 1d
---

## 意图

子代理（task 工具 spawn 的 child agent）逐轮运行明细目前零落盘：事件经 live channel 到达
传输层后在 `SessionStore::append_batch` 的 `persists_mid_turn` 白名单过滤点被丢弃，父会话
JSONL 每个子代理仅存 start/usage/stop 三行摘要（stop 连最终报告文本都不带），事后无法追溯
子代理运行情况。本期在 append_batch 这个四传输共用的唯一执法点单点分流：凡携带 origin 的
事件按 `subagent_id` 追加写入独立自包含日志文件 `sessions/<parent_session_id>/subagents/
<subagent_id>.jsonl`，父会话文件持久化策略逐字节不变，路径内嵌父会话 id + 首行 header
自描述 + 父侧既有 subagent_start 行三重关联。

## 已定决策

- 布局（场景 `子代理逐轮明细落盘自包含`）：日志根为
  `sessions/<parent_session_id>/subagents/<subagent_id>.jsonl`，相对 `SessionStore` root；
  与 CC 参考实现（sessionPaths.ts:87-89 `agent-<agentId>.jsonl`）同构
- 分流点（场景 `父文件不承载子代理明细`）：`SessionStore::append_batch` 内单点分流，
  分流判据 = `origin.is_some() 且 kind 非 DebugTrace`；四个传输面（cli run/interactive、
  sdk harness、server driver）共用此点零改动获得子日志，不新增任何传输侧调用
- 父文件不变（场景 `父文件不承载子代理明细`、`会话列表不受子日志污染`）：
  `persists_mid_turn` 白名单与其过滤结果原样，父会话 JSONL 逐字节不变
- 子日志首行 header（场景 `header 自描述关联`）：`shadow-protocol` 新增 `SubagentLogHeader`
  类型，字段 `format="shadow-subagent-log"` / `version=1` / `parent_session_id` /
  `subagent_id` / `agent_name` / `parent_call_id` / `created_at`；不复用 `SessionHeader`
  （其 `parent_id` 是 fork 会话语义），不复用 `FORMAT_ID`
- 全量自包含（场景 `子代理逐轮明细落盘自包含`、`白名单摘要行子日志内同样落一份`）：凡分流
  判据命中的事件全部写入子日志，含 start/usage/stop/cache_guard/error 六类白名单行——
  子日志单文件可独立回放全程，不依赖父文件拼接
- 独立编号（场景 `续批追加编号稠密`）：子日志内事件 seq 按文件独立稠密重编号（header 不占
  seq，首个事件 seq=1），跨批次接续；`turn_id`/`ts` 保持事件原值
- 懒创建（场景 `无子代理不产生子目录`）：首个命中事件到达时才创建目录与文件；会话无子代理
  时不产生 `subagents/` 目录；首建目录链每级新建 dirent 在 fresh 落盘时一并 fsync
  （contract 052 header-fsync 同理）
- 默认开启无开关（场景 `默认开启无需配置`）：落盘内容 = 内存已有流量的子集，零新增运行开销；
  不加配置键
- DebugTrace 排除（场景 `debug 事件不落子日志`）：contract 191 debug 面 live-only 语义延伸
  到子日志
- 分流失败保底（场景 `子日志写失败不阻断父落盘`）：子日志为旁路 sink，写失败按同文件
  facts 旁路（contract 194，write_facts）同一先例静默让路、父文件照常落盘——子代理日志
  永不放大为主落盘错误（P1 延伸；父批次重试的重复行风险大于旁路日志缺口）
- 分流时序后置（场景 `父写失败零分流重试不重复`）：分流在父投影落地之后、`session_path`
  校验之后执行——父写失败零分流，调用方重试（interactive 的 turn-tail 尾部重冲刷）对子
  日志幂等、不产生重复行；非法会话 id 在任何子日志路径工作之前报 `SessionIdInvalid`，
  store 根内外零目录副作用（场景 `非法会话 id 零文件系统副作用`）
- 逐子隔离（场景 `单子日志失败兄弟照常落盘`）：同批多子代理时单个子日志写失败只静默弃己组，
  不中止兄弟组的落盘
- Windows 设备名拒绝（场景 `Windows 保留设备名 id 不安全`）：child id 命中 Windows 保留
  设备名（CON/PRN/AUX/NUL/COM0-9/LPT0-9，大小写不敏感）判不安全、拒绝落盘
- delta 整并（场景 `子代理逐轮明细落盘自包含`）：子日志按父会话同一投影纪律
  （contract 155 单源 consolidate，当前 header 词汇）把连续 delta 整并为整块行——
  一行一个完整文本/推理块，与父会话文件同形可对照

## 边界

<!-- 注解一律写在注释里：行内中文括号会使 glob 解析失败。 -->
<!-- rollout/store.rs：append_batch 分流 + 子日志写入与编号状态（沿用 counts 的 stamp 缓存模式）。 -->
<!-- protocol/subagent_log.rs 新文件：SubagentLogHeader 及其 wire 词汇测试。 -->
<!-- rollout/tests 或 store.rs 内联 tests：全部新场景选择器。 -->
<!-- doc/dev-plan.md：仅追加 211 记录行。 -->

### Allowed Changes

- crates/shadow-rollout/src/store.rs
- crates/shadow-rollout/src/subagent_log.rs
- crates/shadow-rollout/src/lib.rs
- crates/shadow-rollout/tests/**
- crates/shadow-protocol/src/subagent_log.rs
- crates/shadow-protocol/src/lib.rs
- specs/shadow-211-subagent-run-logs.spec.md
- doc/dev-plan.md

### 禁止做

- 不改父会话 JSONL 的持久化结果：`persists_mid_turn` 白名单原样，父文件逐字节不变
- 不改 `Event` schema、不 bump `CURRENT_SESSION_VERSION`（子日志复用既有 Event 序列化，
  独立文件族自带 version=1）
- 不复用 `SessionHeader` / `FORMAT_ID` 作为子日志首行（防冒充 fork 会话）
- 不改 `session_ids` / `session_summaries` / `resume` 的扫描与行为（子目录不得进入会话列表、
  resume、unclean-exit 崩溃候选）
- 不在 shadow-core / shadow-tui / shadow-cli / shadow-sdk / shadow-server 落任何改动
  （分流在 rollout 单点完成）
- 不加配置开关（默认开启为本期定案）
- 不给子日志新增事件 kind 或注入面（observability 落盘不进对话）

## 排除范围

- 子日志的查看面（CLI 查询命令 / TUI 面板）——另立约
- 子日志的清理、轮转与保留策略
- 会话删除命令（本不存在）
- depth-2 grandchild 事件到达根传输层的行为改动——本期只约定「到达即按各自 subagent_id
  归属正确文件」，不到达仍属 core 事件流现况
- 子日志尺寸限额（父文件 SESSION_SIZE_LIMIT 不外溢）

## 完成条件

场景: 子代理逐轮明细落盘自包含（critical）
  标签: critical
  测试:
    过滤: test_subagent_log_self_contained_transcript
    层级: 单元
  假设 append_batch 收到含 origin 的混合批次（assistant 文本、tool_call、tool_result、turn_usage）
  当 分流执行
  那么 sessions 下 parent id 子目录内存在 subagent id 命名的 jsonl，含 header 行与全部命中事件、
  事件 seq 从 1 起稠密

场景: 父文件不承载子代理明细（critical）
  标签: critical
  测试:
    过滤: test_parent_session_free_of_child_transcript
    层级: 单元
  假设 同一混合批次含逐轮明细与六类白名单行
  当 分流执行后读回父会话文件
  那么 父文件仅含白名单 origin 行与 origin=None 行、无任何逐轮明细行

场景: header 自描述关联
  测试:
    过滤: test_subagent_log_header_carries_parent_binding
    层级: 单元
  假设 origin 带 subagent_id、agent_name、depth 与 parent_call_id
  当 首次落盘
  那么 首行 format 为 shadow-subagent-log 且 parent_session_id、subagent_id、agent_name、
  parent_call_id 与来源一致

场景: v19 无 parent_call_id 行仍落盘
  测试:
    过滤: test_v19_origin_without_parent_call_id_logs
    层级: 单元
  假设 origin.parent_call_id 为 None（v19 时代行）
  当 分流执行
  那么 header 的 parent_call_id 为 null 且事件行完整落盘

场景: 白名单摘要行子日志内同样落一份
  测试:
    过滤: test_whitelist_rows_also_land_in_child_log
    层级: 单元
  假设 批次含带 origin 的 subagent_start、subagent_usage、subagent_stop
  当 分流执行
  那么 三行在父文件与子日志各存一份、内容一致

场景: 并行 fan-out 各归各文件
  测试:
    过滤: test_parallel_subagents_log_to_distinct_files
    层级: 单元
  假设 同一批次含两个不同 subagent_id 的 origin 事件
  当 分流执行
  那么 两个独立文件各自只含己方 subagent_id 的事件、互不串行

场景: 同批内孙代事件归属自身文件
  测试:
    过滤: test_grandchild_events_log_to_own_file
    层级: 单元
  假设 同一批次含 depth=1 与 depth=2 两个 subagent_id 的 origin 事件
  当 分流执行
  那么 孙代行落在以孙代 subagent_id 命名的文件且 depth 保持 2

场景: 续批追加编号稠密
  测试:
    过滤: test_subagent_log_appends_dense_across_batches
    层级: 单元
  假设 同一 subagent_id 的两个批次先后 append
  当 第二批分流执行
  那么 子日志 seq 接续第一批不断裂不重叠、既有行不被改写

场景: 无子代理不产生子目录
  测试:
    过滤: test_no_subagent_no_subagents_dir
    层级: 单元
  假设 会话仅 append origin=None 批次
  当 分流执行
  那么 该会话目录不存在、父文件照常落盘

场景: 会话列表不受子日志污染
  测试:
    过滤: test_session_list_ignores_subagent_dir
    层级: 单元
  假设 子日志文件已落盘
  当 session_ids 与 session_summaries 扫描
  那么 返回结果与无子日志时一致、子日志文件不作为会话出现

场景: debug 事件不落子日志
  测试:
    过滤: test_debug_trace_excluded_from_subagent_log
    层级: 单元
  假设 批次含带 origin 的 DebugTrace 事件
  当 分流执行
  那么 DebugTrace 不出现在子日志也不出现在父文件、批次内其余事件正常落盘

场景: resume 读回父会话不受子日志影响
  测试:
    过滤: test_resume_unaffected_by_subagent_logs
    层级: 单元
  假设 父会话已落盘且子日志存在
  当 store resume 该会话
  那么 载入事件集与无子日志时一致

场景: 默认开启无需配置
  测试:
    过滤: test_subagent_logging_default_on_without_config
    层级: 单元
  假设 会话以默认构造的 SessionStore 落盘、无任何配置步骤
  当 含 origin 事件的批次 append
  那么 子日志文件直接存在（默认开启无开关决策）

场景: 子日志写失败不阻断父落盘
  测试:
    过滤: test_subagent_log_failure_does_not_block_parent
    替身: occupied_path_directory
    层级: 单元
  假设 子日志文件路径被同名目录占位（子日志写必失败）
  当 含 origin 事件的批次 append
  那么 append 返回 Ok 且父文件照常承载白名单行（失败保底决策）

场景: 父写失败零分流重试不重复
  测试:
    过滤: test_subagent_log_divert_after_parent_lands_no_retry_duplicates
    层级: 单元
  假设 会话文件路径被目录占位（父写必失败）后恢复原文件并重试同一批次
  当 失败轮与重试轮先后 append
  那么 失败轮子日志零落盘、重试轮恰好一份 header 一份事件行且 seq 为 1

场景: 非法会话 id 零文件系统副作用
  测试:
    过滤: test_invalid_session_id_no_filesystem_side_effect
    层级: 单元
  假设 append_batch 收到字符集非法的会话 id（含 .. 或 /）
  当 批次 append
  那么 返回 SessionIdInvalid 且 store 根内外均无新建目录

场景: 单子日志失败兄弟照常落盘
  测试:
    过滤: test_sibling_child_log_survives_one_child_failure
    层级: 单元
  假设 同批两个子代理、首个子日志路径被目录占位（写必失败）
  当 分流执行
  那么 append 返回 Ok、被占路径保持目录、兄弟子日志照常承载己方行

场景: 跨实例续批编号仍稠密
  测试:
    过滤: test_child_log_dense_across_store_instances
    层级: 单元
  假设 同一根先后构造两个 SessionStore 实例、同一子代理跨实例续批
  当 第二实例分流执行
  那么 子日志恰一行 header、事件 seq 全程为 1 起稠密

场景: 全 live-only 批并发分流子日志仍稠密（2026-09-28 rollout 审核 RO-6
  修订新增：早退分支的子日志分流同样在父会话进程内互斥下执行——
  「子锁只在父锁下获取」对父面与早退两条路径为真）
  测试:
    过滤: test_concurrent_live_only_batches_child_log_dense
    层级: 单元
  当 同一 store 实例的两个克隆句柄并发向同一会话推全 live-only 子代理增量批
  那么 子日志事件 seq 无重复且为稠密前缀（2026-09-28 bff91a2 复审 F-7 修订：
  原文「与分流批次总数一致」超出测试见证——合约 213 去重游标下体量不作担保，
  先到的 (ts,seq) 游标可把后到的整批合法丢弃；见证是稠密非体量）

场景: Windows 保留设备名 id 不安全
  测试:
    过滤: test_child_id_path_safety
    层级: 单元
  假设 child id 为 CON、nul、Com1、lpt9 之一
  当 child_id_is_path_safe 判定
  那么 全部返回 false 且 console 与 null-object 返回 true

场景: 合并 run 重报价不重写尾部
  测试:
    过滤: test_child_log_divert_dedup_survives_consolidated_runs
    层级: 单元
  假设 同一 text-delta run 随 mid-turn 批与回合尾批两次到达分流
  当 第二次分流执行
  那么 日志恰一条合并行（游标取写入侧源事件，非文件末行的 run 头 ts）

场景: 同 ts 新 seq 事件不被游标吞掉
  测试:
    过滤: test_child_log_divert_keeps_same_ts_newer_seq_event
    层级: 单元
  假设 新事件 ts 恰等于游标 ts 而 seq 更大
  当 分流过滤（(ts, seq) 字典序）
  那么 该事件照常落地（严格 ts 过滤的永久丢行排除）
<!-- lint-ack: bdd-rule-grouping — 修复合约平铺场景，与 105/187/206/208/209 既有修复合约结构一致，无 Rule 提升面 -->
