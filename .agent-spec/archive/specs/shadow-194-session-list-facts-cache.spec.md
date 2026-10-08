spec: task
name: "会话列表 facts 缓存与降级呈现"
inherits: project
tags: [rollout, resume, performance, picker, done]
depends: [shadow-003-session-persistence, shadow-192-tui-resume]
estimate: 1d
---

## 意图

`SessionStore::session_summaries()` 是 resume picker、`--continue` 与启动 unclean-exit 检查共用的
列表单源，但现行实现每个会话文件全量读入并逐行反序列化，成本为 O(全部会话总字节) 一次
（`read_list_facts` 全扫描），零事件 fork 子会话还触发 `resume()` 全链重建，超过
`SESSION_SIZE_LIMIT` 的文件静默从列表消失。调研（doc/session-list-redesign.md）证实
CC / codex / pi 三家均不扫全文件，且 `SessionSummary` 全部字段写时已知——全扫描是历史
惯性而非必需。本合约以 sidecar 事实缓存收敛该成本，并把超限/损坏会话从静默剔除改为
降级行显式呈现。

## 已定决策

- 载体：每会话一个旁路小文件 `<id>.facts.json`（D1 定案），与 jsonl 同目录同名前缀，
  内容为 `event_count` / `title` / `first_prompt` / `closed` / `inherited_count`（即 fork_point）
  加对账戳 `stamp { jsonl_size, jsonl_mtime_nanos }`；`SessionSummary` 的全部字段由此投影，
  jsonl 恒为真源，facts 永远可丢弃重建
- 写时机：会话创建写初值；`append`/批量 append 成功后 O(1) 增量更新 `event_count` 与戳；
  `SessionTitleSet` / `SessionClosed` 事件落盘时同步更新对应字段；fork 创建时写入
  `inherited_count`；facts 写失败不阻塞 jsonl 主路径（只损失一次性能，下次对账失败重建）
- 原子写：facts 经临时文件 + rename 原子替换，崩溃不留半文件，写后目录无 `.tmp` 残留
- 读路径：`session_summaries()` 读 header 首行 + `facts.json`；对账戳与 jsonl 现值
  （size + mtime）一致则直接采信 facts 字段；缺失、戳不一致或 JSON 损坏则降级为现行
  `read_list_facts` 全扫描并顺手写回 facts（D5 惰性重建，无后台预热）
- fork 消除：列表读子会话 `inherited_count` 自 facts，零事件 fork 子会话不再触发
  `resume()` 全链重建（根治 P2）；fork 语义与 `store.resume` 重建路径不变
- 降级呈现（D3）：超过 `SESSION_SIZE_LIMIT` 或 mid-file 损坏的文件不再静默剔除——
  `SessionSummary` 携带 `degraded` 标记与原因（`oversized` / `corrupt`），picker 渲染灰行
  并在元数据行注记原因，Enter 恢复被拒并输出 notice；其 jsonl 内容仍不被读取。
  2026-09-28 rollout 审核（RO-9）修订：原因词汇增加 `too-new`——版本比本二进制
  新的文件在列表面呈现为 too-new 降级行（`SessionDegraded::TooNew`），不再折入
  `corrupt` 误导运维（「文件损坏」与「需要升级 shadow」是两个事实）；load 面
  同一文件本就报 `VersionTooNew`，两侧 reason 语义一致化；cli picker 消费随迁。
  2026-09-28 bff91a2 复审（F-5）修订：too-new 门禁前置到 typed header 解析
  **之前**（原始 version 全宽判定）——版本超出 `SessionVersion` u32 宽度的
  文件在此前会因 typed 解析失败被 `.ok()?` 静默剔除（整行消失），修订后同样
  呈现 too-new 降级行（行字段从原始 header 宽容提取，created_at 不可解析时
  回落 stamp mtime）；facts 戳命中臂仍显健康行（既有 stamp 信任模型，不追）。
  2026-09-29 修订注（shadow-cli 审核 CLI-13）：降级拒绝的口径分工——picker 列表阶段
  拒绝（本条）；UUID 精确引用面放行至 resume 阶段由 `store.resume` 精确错误（`TooLarge`
  等）拒绝，两口径并行为设计：精确引用属显式意图，resolve_resume_arg 注释已随此语义订正。
  2026-09-29 复审修订注（77ec1b2 F-3）：放行口径只覆盖 `session_title` 的 `Ok(None)`
  形（仅头文件/超限）；`VersionTooNew`/`Corrupt` 等 Err 形在解析阶段即以 store 自身
  分类词汇拒绝（`ResumeMatch::Refused`，192 修订注），折叠为「no session matches」
  对在场文件属假话，退役
- 单会话查询面：`session_title` / `session_event_count` / `session_last_seq` 同走 facts
  读路径（戳命中即免全扫描），`--continue` 与启动 unclean-exit 检查共用面行为不变
- 条数无上限（D2 定案）：沿用 mtime 降序 + UUIDv7 id 降序平手裁决，不引入扫描帽与分页
- 零 wire 变更：`shadow-protocol` 事件词汇与 `CURRENT_SESSION_VERSION` 不动，`EventKind`
  不加臂，`shadow-contract` 快照面不动；`session_ids()` 的 `.jsonl` 后缀过滤不变，
  facts 文件天然不进枚举
- 192 场景修订：192 的「超大文件跳过不拖死 picker」场景钉的是「该文件不出现于条目」，
  被本合约降级呈现语义取代，须 authoring 修订该场景措辞（6110351 评审教训：新语义
  取代旧合约钉定行为时修订旧场景，测试选择器名保持不变）
<!-- lint-ack: decision-coverage — 跨合约 authoring 指令：行为覆盖在 192 的「超大文件跳过不拖死 picker」场景（test_picker_skips_oversized_files），其措辞已按本条修订为降级呈现语义，指令已履行，不属 194 自身场景面 -->

## 边界

### Allowed Changes
- crates/shadow-rollout/src/**
- crates/shadow-cli/src/**
- crates/shadow-tui/src/**
- specs/shadow-194-session-list-facts-cache.spec.md
- specs/shadow-192-tui-resume.spec.md

### Forbidden
- 不修改 `shadow-protocol` 事件词汇、wire 版本常量与迁移矩阵
- 不引入数据库/向量检索/本地模型依赖
- 不改动 jsonl 追加-only 纪律与 torn-tail 截断语义
- 不建后台预热/预重建链路（D5 惰性定案）
- 不引入条数上限、扫描帽与分页交互（D2 定案）
- 不把降级行的装载与恢复拒绝决策放进 `shadow-tui`（TUI 只渲染）
- 不写占位/mock 实现

## 排除范围

- 渐进装载（首屏 stat 行 + 后台补 facts，D4 定案不随首轮立项）
- 跨项目会话列举与会话删除/归档
- serve/webui/rpc 侧 resume 面
- picker 预览（Ctrl+V）与过滤 matcher 的行为变更
- 超限阈值的调整（`SESSION_SIZE_LIMIT` 维持 512MB）

## 完成条件

<!-- lint-ack: bdd-rule-grouping — 场景按命中/增量/降级/容错四个维度平铺，维度即规则，无需二次分组 -->

场景: 戳一致时列表直接采信 facts 不扫描事件行
  测试:
    过滤: test_session_summaries_adopt_facts_on_stamp_match
    层级: 单元
  假设 会话已有与 jsonl 对账戳一致的 `facts.json` 且其中 `event_count` 为人为标记值
  当 调用 session_summaries
  那么 返回的 `event_count` 为该标记值（证明读取自 `facts.json` 而非事件行扫描）
  并且 列表按 mtime 降序 + id 降序与现行排序一致

场景: append 后 facts 计数与戳同步更新
  测试:
    过滤: test_append_updates_facts_count_and_stamp
    层级: 单元
  假设 会话存在且 facts 已建立
  当 向该会话 append 一条事件
  那么 `facts.json` 的 `event_count` 增加 1 且 `stamp` 与 jsonl 现值一致

场景: 标题事件落盘同步更新 facts
  测试:
    过滤: test_title_set_updates_facts
    层级: 单元
  假设 会话存在且无标题
  当 追加 source 为 user 的 `SessionTitleSet` 事件
  那么 `facts.json` 携带该标题且来源为 user

场景: 干净退出标记同步更新 facts
  测试:
    过滤: test_session_closed_updates_facts
    层级: 单元
  假设 会话存在且 `closed` 为 false
  当 追加 `SessionClosed` 事件
  那么 `facts.json` 的 `closed` 变为 true

场景: fork 创建写入继承计数
  测试:
    过滤: test_fork_writes_facts_with_inherited_count
    层级: 单元
  假设 父会话存在且事件数大于 0
  当 对父会话执行 fork
  那么 子会话 `facts.json` 的 `inherited_count` 等于 fork 点 seq 且文件即时存在

场景: 零事件 fork 子会话列表不经全链重建
  测试:
    过滤: test_fork_child_listed_without_full_chain_rebuild
    层级: 单元
    替身: 临时 store 真事件流
  假设 祖先链为千事件祖会话经两级 fork 派生出零事件孙会话
  当 调用 session_summaries
  那么 孙会话出现在列表且 `event_count` 等于其 `inherited_count`
  并且 `resume()` 全链读回不被列表路径触发

场景: facts 缺失降级全扫描并写回
  测试:
    过滤: test_missing_facts_triggers_rebuild_and_writeback
    层级: 单元
  假设 会话 jsonl 存在而 `facts.json` 被删除
  当 调用 session_summaries
  那么 列表字段与现行全扫描语义一致且 `facts.json` 被重建写回

场景: 截过期降级全扫描且值正确
  测试:
    过滤: test_stale_stamp_falls_back_to_full_scan
    层级: 单元
  假设 会话追加过事件而 `facts.json` 的 `stamp` 停留在旧值
  当 调用 session_summaries
  那么 该会话字段按事件流实际值返回且 `facts.json` 被重建

场景: facts 损坏降级重建不崩溃
  测试:
    过滤: test_corrupt_facts_falls_back_to_full_scan
    层级: 单元
  假设 `facts.json` 内容为非法 JSON
  当 调用 session_summaries
  那么 列表正常返回且 `facts.json` 被重建为合法内容

场景: 超限会话呈现降级行并注记原因
  测试:
    过滤: test_oversized_session_degraded_row
    层级: 单元
  假设 store 内存在超过 `SESSION_SIZE_LIMIT` 的会话文件
  当 调用 session_summaries
  那么 该会话以携带 `degraded` 原因 oversized 的条目出现且文件内容不被读取

场景: 损坏会话呈现降级行并注记原因
  测试:
    过滤: test_corrupt_session_degraded_row
    层级: 单元
  假设 会话文件中部存在无法解析的事件行
  当 调用 session_summaries
  那么 该会话以携带 `degraded` 原因 corrupt 的条目出现且不中断其余会话列举

场景: header 行不可解析的会话呈现 corrupt 降级行（2026-10-06 批4c1 N-5 修订新增）
  测试:
    过滤: test_unparseable_header_degrades_its_row
    层级: 单元
  假设 会话文件首行（header）为无法解析的 JSON
  当 调用 session_summaries
  那么 该会话以携带 `degraded` 原因 corrupt 的降级行出现（身份=文件 stem，其余字段取 stamp 兜底），
    不再静默消失；文件 IO 失败（读取窗口内被删/无权限）仍走跳过语义——打不开的文件
    不是损坏会话（[194 修订 2026-10-06 批4c1，第三方复审 rollout N-5 用户定夺 a + 评审
    C4] 本合约意图「从静默剔除改为降级行显式呈现」随伸到 header 面；Io 与 Corrupt
    分流系评审 C4，防 readdir-读窗口竞态出幽灵行）

场景: 版本过新会话呈现 too-new 降级行并注记原因（2026-09-28 RO-9 修订新增）
  测试:
    过滤: test_list_face_too_new_degraded_row_reason
    层级: 单元
  假设 磁盘上存在版本号超出当前支持的会话文件
  当 调用 session_summaries
  那么 该会话以携带 `degraded` 原因 too-new 的条目出现且不中断其余会话列举

场景: 版本超出 u32 宽度的会话仍呈现 too-new 降级行而非消失（2026-09-28
  bff91a2 复审 F-5 修订新增）
  测试:
    过滤: test_list_face_u32_overflow_version_still_lists_too_new
    层级: 单元
  假设 会话 header 的 version 字段超出 `SessionVersion` 的 u32 宽度
  （typed 解析必然失败）
  当 调用 session_summaries
  那么 该行以 too-new 降级出现且行字段从原始 header 宽容提取
  （不再被 typed 解析失败静默剔除）

场景: picker 灰行渲染与恢复拒绝
  测试:
    过滤: test_picker_renders_degraded_row_and_refuses_enter
    层级: 单元
  假设 列表存在一条 `degraded` 条目
  当 picker 渲染该条目并对其按 Enter
  那么 灰行显示原因注记且恢复被拒并输出 notice 且活动会话不变

场景: facts 不可写不阻塞追加主路径
  测试:
    过滤: test_append_succeeds_when_facts_unwritable
    层级: 单元
    替身: facts 路径目录占位
  假设 会话的 `facts.json` 路径被同名目录占据
  当 向该会话 append 一条事件
  那么 jsonl 追加成功且事件完整且不产生错误外泄

场景: facts 原子替换无临时文件残留
  测试:
    过滤: test_facts_write_leaves_no_temp_file
    层级: 单元
  假设 会话存在且触发一次 facts 重建
  当 重建写回完成
  那么 sessions 目录内无 `.tmp` 后缀残留文件且 `facts.json` 为完整合法 JSON

场景: 单会话查询面走 facts 命中
  测试:
    过滤: test_single_session_queries_read_facts
    层级: 单元
  假设 会话已有与 jsonl 戳一致的 `facts.json` 且 `event_count` 为人为标记值
  当 调用 session_event_count 与 session_title
  那么 返回值来自 `facts.json` 标记值而非事件扫描

场景: continue 目标经 facts 路径保持不变
  测试:
    过滤: test_continue_target_uses_facts_path
    层级: 集成
    替身: 临时 store 真事件流
  假设 store 内多个会话中其一 mtime 最新且全部 facts 有效
  当 以 continue 面解析恢复目标
  那么 选中会话与 mtime 最新会话一致
  并且 启动检查对 closed 为 true 的最近会话不输出恢复提示
  并且 启动检查对 closed 为 false 的最近会话输出恢复提示
