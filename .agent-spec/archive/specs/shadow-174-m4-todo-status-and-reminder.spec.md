spec: task
name: "shadow-174-m4-todo-status-and-reminder"
inherits: project
tags: [m4, feature, todo, task, core, tui, prompt, config, done]
depends:
  - shadow-158-m4-default-system-prompt-baseline
estimate: 2d
---

## 意图

处置 todo 面与参考实现的差距（原始双差距：条目无状态、无提醒机制，见
doc/reference/prompt-mechanisms-comparison.md §3）。**[2026-09-24 质询修订]**
用户质询定案三缺陷升级为全面重造（doc/review/todo-feature-audit.md）：①存储为
项目级共享单文件 `<cwd>/.shadow/todo.json`，跨会话累积永不清理（实测 90 条）；
②TUI 零呈现，用户无从得知任务进度；③提醒臂读污染文件把陈旧列表整包注回每个
新会话。对照 Claude Code 2.1.212 默认任务体系（会话级文件库、ID 寻址四工具、
面板呈现、10/10 提醒+开关，decoded/3231/3518/3520/4822/4823 亲读取证）修订
本合约：存储收归会话伴生文件、todo 单工具退役换 TaskCreate/TaskUpdate/
TaskGet/TaskList 四工具、任务变更事件化驱动 TUI 面板与活动行、提醒改读会话库
并放宽节拍加开关。原「单工具 action 面 + 项目级文件 + 字符串数组迁移」决策
整体退役。

## 已定决策

- **[2026-09-24 质询修订]** 存储作用域重划：任务库为会话伴生文件
  `.shadow/sessions/<session-id>.todo.json`（与会话 JSONL 同目录平铺布局）；
  文件内容 = `{"next_id": <u64>, "completed_since": <rfc3339|null>,
  "tasks": [{"id", "subject", "description", "status", "active_form"?}]}`，
  id 从 1 单调递增、删除不复用（`next_id` 记水位，CC highwatermark 同型）；
  `completed_since` 记全完成驻留起点（存在非 completed 任务时为 null，供
  5 秒驻留判定，跨重启确定性）；写侧原子性沿 043（temp+fsync+rename），腐损文件
  在写路径降级重建（043 写侧语义同构）；项目级旧 `.shadow/todo.json` 归档
  退役，迁移读路径删除（归档属部署步骤非运行时路径）；[2026-09-25 清理批
  修订] 会话根路径与目录创建单源 shadow-rollout（sessions 目录 0700 纪律
  对伴生库同样生效）
<!-- lint-ack: observable-decision-coverage — 由落盘形状/单调/腐损/归档场景覆盖 -->
- **[2026-09-24 质询修订]** 会话身份接线：`ToolContext` 增可选 `session_id`
  （可更新共享单元——shadow 的 /clear、/compact、/rewind、/resume 均 fork 换代
  会话 id，换代点同步更新该单元，工具与提醒边界读时取当前值；
  [2026-09-24 评审修订] 身份单元更新落在该换代操作全部可失败步骤成功之后——
  压缩/回溯失败保持 parent 身份，无半切换态，073 同型）；未接线（None）
  时四工具返回分类错误且零写盘，提醒边界静默跳过（无身份即无库，不回退项目级
  文件）；[2026-09-25 评审修订] 身份 id 落为库路径组件，须过 rollout 转写面同一
  字符集规则（单源 `validate_session_id`）——工具面分类错误、写面（sweep/carry）
  拒绝，锻造 id 既逃不出 0700 根也躲不掉保留清扫
- **[2026-09-24 质询修订]** 会话换代迁移纪律：延续型 fork 四位点——/compact、
  pivot 压缩（027 修订形）、/rewind、/resume 拾取器 Fork——经单源
  `carry_over` 把任务库迁到新会话 id（清单跨压缩与回溯存活）；[2026-09-25
  评审修订] 行文更正：自动压缩为同 id 压缩回合不 fork、无需迁移（原「五点」
  枚举的行号实指 sweep 臂，系行文精度问题）；/clear fork 不迁移（空库起步，
  符合清屏语义）；按 id 续用的 /resume 命令无 fork 只重指身份单元；
  run/serve/SDK 生产段无 fork 调用点（rg 实证），任务库自然存活；结构守卫
  沿 invariant_guards R8 既有模式钉死：全部 `store.fork(` 生产位必须落入
  该分类处置，新增 fork 点漏分类即守卫红；[2026-09-25 评审修订] carry 失败
  （含腐损母库）不再静默——迁移点向操作者呈 notice，压缩/回溯本身不因清单
  搬运失败而失败；延续型 fork 的显示折算在 carry 之后补折（盘上真态对齐
  与搬库时序锁定，显示与库同步离开换代臂）；[2026-09-25 第三战役清偿]
  carry 失败面四面统一：/compact 与 pivot 的失败消费臂同走子库盘上真态
  折算（显示与库锁步，notice 报告列表未动），与 /rewind、拾取器 Fork 的
  refold 同语义
- **[2026-09-24 质询修订]** 工具族替换（CC 2.1.212 默认形状，
  decoded/3518/3519/3520/3522）：`TaskCreate {subject, description,
  active_form?}` 一次调用一任务、恒 pending、返回分配 id；`TaskUpdate
  {task_id, subject?, description?, active_form?,
  status?(pending/in_progress/completed/deleted)}` 按 id 局部改字段，deleted
  即移除条目；`TaskGet {task_id}` 返回含 description 全量；`TaskList` 零参
  汇总每条 `#<id> [<status>] <subject>` 行；未知 task_id 返回分类错误；
  [2026-09-25 评审修订] `active_form` 显式 null 即清除（缺省不动，presence
  从原始参数判别）；零字段更新的 no-op 不重写库文件（mtime 是保留清扫的
  新鲜度判据）；deleted 臂与字段同发时回包点名被忽略字段；
  [2026-09-25 第三战役清偿] 同值更新=no-op——与既有值判等后才计变更
  （subject/description/active_form 同走，status 判等在先），同值重提交
  零写盘、回包 unchanged，习惯性重提交不再刷新保留清扫的新鲜度判据；
  触达/快照面按名 is_builtin 门（扩展顶替单名时其结果不武装 harness
  写面），事件发射臂自带内联 sentinel 门；
  旧 todo 单工具注册退役（action 面整体删除，无兼容期——用户定夺四工具形状）
<!-- lint-ack: decision-coverage — 由四工具语义场景组覆盖 -->
- **[2026-09-24 质询修订]** 状态纪律：不强制单进行中互斥（CC 软纪律同型——
  多条 in_progress 合法，由工具描述提示「一次推进一条」）；completed 非终态、
  可再改（CC updateTask 直接置值同型）；原「completed 不可复活/单进行中互斥/
  重名拒绝（name IS the address）」守卫随 id 寻址与工具退役一并撤销
- **[2026-09-24 质询修订]** 自动清库：库内全部任务 completed 且驻留满 5 秒
  （命名常量单源）即清空文件；sweep 由边界驱动——任务操作后、回合末、会话
  关闭臂三处执行（[2026-09-24 评审修订] 提醒边界不在驱动位——禁止做条款钉死
  边界纯读，回合末臂在回合收尾发清库空快照）；每次清库即时发布空
  `TodoUpdated` 快照事件（显示面随清空收起；resume 侧以盘上真态对齐显示）；
  [2026-09-25 评审修订] sweep 失败不折算为空快照发布（空列表=「工作已消失」
  的假话）——发布跳过，下次成功 mutation 重发真态（回合末臂仅在整库清空时
  发布空快照，不承担重发；[2026-09-25 第三战役清偿] 承诺面与实现对齐）；
  存在未完成任务时文件保留（resume 同会话重开即恢复清单；
  /clear 为新会话即新空库）
<!-- lint-ack: observable-decision-coverage — 由清库/驻留/保留/恢复场景覆盖 -->
- **[2026-09-24 质询修订]** 任务变更事件化：成功 TaskCreate/TaskUpdate 后由
  回合驱动层发 `TodoUpdated { tasks: Vec<TaskSnapshot> }` 全量快照
  （TaskSnapshot 仅 id/subject/status/active_form 展示字段，不携
  description）；wire 词汇表 additive 扩展（v25），resume reconstruct 回放
  保持前缀零分叉（TodoReminderInjected 同构三面：事件+回放+TUI 折算；
  不入审计投影）；失败任务调用零事件；[2026-09-24 评审修订] v25 为真实注册
  步——CURRENT_SESSION_VERSION 推进 + shadow-contract 注册表/迁移链/changelog
  三件套同源（TodoUpdated 的 min_session_version 专臂绑 25，旧 v24 读取器
  对新文件按版本过新分类拒绝，不落损坏类）
- **[2026-09-24 评审修订]** 支柱身份接线：任务工具在全部有会话身份的支柱
  可用——run/interactive 既有解析分支接线；serve 装配以 ServeHarness 实建
  会话 id 写身份单元（提醒开关与 30 天清扫同点接线，关停臂清库）；rpc 无
  会话存储（065 豁免），以合成会话身份接线（仅伴生库文件落盘，无会话
  JSONL，30 天清扫回收）；SDK 内嵌面身份由宿主持有并经
  `ToolContext::set_session_id` 注入（未注入即决策行既有分类错误面）
- **[2026-09-24 评审修订]** 任务工具不经执行策略字符串门：gate_permission
  是「`<tool> <path>`」路径目标形状（edit/write/apply_patch 族），任务工具
  的 subject/task_id 是模型自拟自由文本，不进 shell 策略评估器（与
  read/grep/glob/lua/web 同类）；工具仍过 006 权限编排管道（main_agent_only、
  并发分类、审批编排不受影响）
- **[2026-09-24 质询修订]** TUI 呈现：Ctrl+T 开合任务面板（输入栏上方内嵌，
  StatusPanel 先例——无导航态；[2026-09-25 评审修订] 关闭键=Esc 全循环态、
  Ctrl+C 仅空闲态，busy/bang 的 Ctrl+C 保持中断/取消语义）；行渲染三态
  completed=`✓`+删除线+暗、in_progress=`▮`+加粗、pending=`▢`+常规
  （[2026-09-25 评审修订] glyph 落实 TUI 既有符号表文本符号，无 emoji 码点）；
  行预算 `min(5, max(3, rows-14))`、终端高 ≤10 行时零行，超预算
  折叠为 `… +N pending, N in progress` 尾注；可见集排序 completed（新近在
  前）→in_progress→pending、段内 id 升序；空列表自动收起面板；
  [2026-09-25 评审修订] 非空快照自动展开面板（CC set_expanded_view 同型，
  下次折算重判——操作者关闭存活到下一次 mutation；[2026-09-25 第三战役
  清偿] 自动展开仅 mutation 折算面——resume/启动/fork 折算走 passive fold
  不自动展开，锚定 audit「首次 create/update」字面与 CC resume 重放形状）；
  completed 行驻留
  30 秒后离开面板（CC RECENTLY_COMPLETED_TIMEOUT 同值，纯显示逐出，
  锚=首次所见不重盖；[2026-09-25 第三战役清偿] 锚不跨会话——会话切换
  折算前清锚重锚定，id 每库从 1 起号，不得以旧会话时钟裁定新列表的
  逐出与排序；可见集全逐出时面板随最后一行收起——不可见面板不吞键；
  标题计数=未逐出任务数，与行区一致）；活动行显示进行中任务的 active_form（缺省 subject）；
  [2026-09-25 清理批修订] 状态词
  字面量单源=shadow-protocol 的 TaskSnapshot 伴生词表与谓词，core 的
  as_str 与 TUI 的状态匹配同走该源，禁两侧各自拼写；提醒 open-work 门同走
  谓词（禁状态词字面量）
- **[2026-09-24 质询修订]** 保留清扫：30 天保留清扫删除陈旧
  `<session-id>.todo.json` 伴生文件（只扫 todo 伴生文件，不动会话正文；
  CC cleanupPeriodDays=30 同值；[2026-09-25 第三战役清偿] 清扫面可跳过
  指定会话自身的伴生文件——常驻 serve 的每时 janitor 跳过本会话活库，
  启动装配面全扫）
- **[2026-09-24 质询修订]** 子代理隔离：四工具 `main_agent_only=true`，
  子代理工具面不可见（原 todo 共写项目文件面随之消灭）
- 提醒机制（**[2026-09-24 质询修订]** CC 10/10 同型，
  decoded/4486/4487）：回合边界检查——会话任务库含至少一条非 completed 且
  距上次任务工具触达超过 `TODO_REMINDER_AFTER_TURNS = 10` 个回合、且距上次
  提醒超过 `TODO_REMINDER_INTERVAL_TURNS = 10` 个回合时，对话尾部追加一条
  user 位系统提醒消息：CC task_reminder 原文型文本（任务工具引导句
  TaskCreate/TaskUpdate + 列表引导句 + 当前列表渲染每条
  `#<id> [<status>] <subject>`（[2026-09-24 评审修订] 与 TaskList 行格式
  同源渲染，无句点——原「`#<id>.`」句点形状随单源化退役））；触达计数在任何
  成功的 TaskCreate/TaskUpdate 后归零；提醒每回合至多一条；配置开关
  `todo.reminder_enabled`（默认开，`get_bool` 既有合并链）关闭时零提醒；
  [2026-09-25 第三战役清偿] 提醒读面同走会话身份 charset 守卫（与写面
  单源同谓）——非法 id 零读盘零注入，穿越路径不进模型上下文不落审计
<!-- lint-ack: observable-decision-coverage — 由触发/触达归零/开关/抑制场景覆盖 -->
- 提醒通道与缓存语义：尾部追加 `<system-reminder>` 包裹消息（172 同通道同
  包裹形态），前缀零破坏；已发送对话流不重写
<!-- lint-ack: decision-coverage — 由提醒前缀零破坏场景覆盖 -->
- [174 评审修订] 提醒注入事件化：每次注入经 shadow-protocol 单源发
  `TodoReminderInjected { content }` 事件（content 携带被推送的完整包裹
  体），resume 侧 reconstruct_messages 回放该事件使已发送前缀字节逐字保留
  （172 通道 LazyInstructionInjected 的同构三面：注入事件 + 回放 + 审计投影
  is_audit_event 纳入）；rollout 导出 redaction 臂与 TUI 收敛臂同步接线
- 常量单源：TODO_REMINDER_AFTER_TURNS 命名常量（shadow-core 常量家族），禁
  生产字面量；提醒渲染复用 list 的行格式单源函数；[2026-09-25 清理批修订]
  间隔下限由同一触达窗口在等值常数下蕴含——提醒触发即复位窗口，两次提醒间隔
  ≥阈值自然成立，第二计数器（turns_since_task_reminder 与
  TODO_REMINDER_INTERVAL_TURNS 常量）退役；未来若需不等值间隔，恢复双窗口
  再立项
- 会话作用域：触达计数与提醒状态为会话内存态（不入任务库文件）；resume
  会话计数从零起（不持久化计数）
- **[2026-09-24 质询修订]** 提示纪律：baseline 工具清单与多步任务句改任务
  工具族措辞；四工具描述内嵌 when-to-use/when-NOT 手册（CC TaskCreate
  描述同型，decoded/3516）

## 边界

### 允许修改
- crates/shadow-core/src/tooling/**
- crates/shadow-core/src/tools/mod.rs
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/prompt/**
- crates/shadow-core/src/context/**
- crates/shadow-protocol/src/event.rs（TodoUpdated wire v25 additive）
- [2026-09-24 评审修订] crates/shadow-protocol/src/lib.rs（v25 版本常量推进）
- [2026-09-24 评审修订] crates/shadow-contract/src/**（v25 注册表/迁移链/
  changelog 三件套）
- crates/shadow-config/src/lib.rs（`todo.reminder_enabled` 访问器+默认层）
- [174 评审修订] crates/shadow-cli/src/run.rs（resume 回放臂+会话身份接线+
  清扫接线）、crates/shadow-cli/src/interactive.rs（会话身份接线）、
- [2026-09-24 评审修订] crates/shadow-cli/src/serve.rs、
  crates/shadow-cli/src/rpc.rs（支柱身份/开关/清扫接线）
- crates/shadow-rollout/src/store.rs（导出 redaction 臂）、
  crates/shadow-audit/src/lib.rs（审计投影臂）、
  crates/shadow-tui/src/**（事件折算+面板+活动行+Ctrl+T）、
  crates/shadow-server/src/**、crates/shadow-sdk/src/**（additive 事件臂）

### 禁止做
- 不引入 SQLite/嵌入式数据库/向量检索（红线）
- 不把任务列表或提醒写进 system 前缀（提醒是尾部通道，前缀恒定）
- 不持久化提醒触达计数（会话内存态）
- 不做面板导航态（无 j/k 选择，StatusPanel 先例）
- 不触 130 键盘增强协议协商面（Ctrl+T 走标准键事件）
- [2026-09-24 质询修订] 提醒边界（未过权限门的 harness 侧）不得写会话任务
  库：边界读一律纯读路径
- [2026-09-24 质询修订] 项目级旧 `.shadow/todo.json` 不得存在任何运行时
  读取路径（归档退役，零迁移）
- [原「不拆分三工具/不做提醒开关」条款随本轮用户定夺退役]

## 排除范围

- 依赖语义 blocks/blockedBy 与 claim/owner（agent team 面，schema 不预留
  字段，后续 additive 零破坏）
- 底栏 tasks x/y 计数段（用户定夺不做）
- todo 跨会话共享与团队协作面
- 任务目录文件系统监听刷新（CC fs.watch 面——shadow 单写者事件驱动，无需）
- 会话正文的保留清扫（只扫 todo 伴生文件）
- 提醒触达计数的持久化

## 完成条件

### Rule: store — 会话任务库

场景: 会话伴生文件落盘形状（critical）
  标签: critical
  测试:
    过滤: test_task_store_session_file_shape
    层级: 单元
  假设 ToolContext 携带 session_id="s1" 且以临时目录为 cwd
  当 TaskCreate 提交 subject="ship it"
  那么 `.shadow/sessions/s1.todo.json` 落盘 `{"next_id":2,"tasks":[{"id":"1","subject":"ship it","status":"pending"}]}` 且无 .tmp 残留

场景: 未接线会话身份分类错误零写盘
  测试:
    过滤: test_task_tools_require_session_identity
    层级: 单元
  假设 ToolContext 无 session_id
  当 TaskCreate 执行
  那么 返回分类错误且 `.shadow/sessions/` 零新增文件

场景: resume 同会话恢复清单（critical）
  标签: critical
  测试:
    过滤: test_task_store_resume_restores
    层级: 单元
  假设 s1 的库文件含三态任务各一
  当 以同 session_id 新建 TaskStore 读取
  那么 清单逐字段恢复（id/subject/status/active_form）

场景: 延续型 fork 迁移任务库
  测试:
    过滤: test_task_store_carries_over_continuation_forks
    层级: 单元
  假设 旧会话库含未完成任务且发生延续型换代（/compact、pivot、/rewind、
  /resume 四点共用 carry_over 单源）
  当 换代完成
  那么 新会话 id 下清单逐字段在场、旧 id 文件按清扫纪律处置

场景: /clear 换代不迁移清单
  测试:
    过滤: test_task_store_not_carried_over_clear
    层级: 单元
  假设 旧会话库含未完成任务且用户执行 /clear（fork 换代）
  当 换代完成
  那么 新会话任务库为空（清屏语义，旧文件由 30 天清扫回收）

场景: [2026-09-25 评审修订] 延续型 fork 后显示折算在搬库之后
  测试:
    过滤: test_fork_arms_reconcile_after_carry_structural
    层级: 守卫
  假设 interactive 生产段源码
  当 枚举延续型 fork 臂与 resume 面的显示折算调用
  那么 rewind/picker 两臂在 carry_over_and_repoint 之后各补一次
    reconcile_task_display（&child），resume_into_session 与启动 resume
    面各一次——显示与库同步离开换代臂，无清屏脱钩

场景: [2026-09-25 评审修订] 启动 resume 以盘上真态对齐显示
  测试:
    过滤: test_startup_resume_reconciles_task_display_structural
    层级: 守卫
  假设 启动 --resume 路径重放 restored 事件后
  当 会话 id 在场
  那么 显示折算读盘上库（干净退出的关停清库不复活幽灵行；腐损库保留
    回放行不清屏）

场景: fork 换代点全分类结构守卫
  测试:
    过滤: test_fork_sites_classified_for_task_store
    层级: 守卫
  假设 interactive 非测试段源码
  当 枚举全部 `store.fork(` 生产调用位
  那么 每一位都落入延续迁移或 /clear 不迁移的分类处置（新增位点漏分类即红）

### Rule: tools — 四工具语义

场景: TaskCreate 恒 pending 并返回 id（critical）
  标签: critical
  测试:
    过滤: test_task_create_pending_with_id
    层级: 单元
  当 TaskCreate 提交 subject 与 description
  那么 返回分配 id、库内条目 status=pending、active_form 缺省不落字段

场景: TaskUpdate 局部改字段与状态
  测试:
    过滤: test_task_update_fields_and_status
    层级: 单元
  假设 库含任务 #1（pending）
  当 TaskUpdate 提交 task_id=1、active_form 与 status=in_progress
  那么 仅 active_form 与 status 变化，subject/description 保持

场景: TaskUpdate deleted 移除条目且 id 不复用
  测试:
    过滤: test_task_update_deleted_removes
    层级: 单元
  假设 库含任务 #1 与 #2
  当 TaskUpdate 提交 task_id=1、status=deleted 后再 TaskCreate
  那么 库内为 #2 与新任务、新任务 id 为 "3"（next_id 水位不回退）

场景: TaskUpdate 未知 id 分类错误
  测试:
    过滤: test_task_update_unknown_id_error
    层级: 单元
  当 TaskUpdate 提交不存在的 task_id
  那么 返回分类错误点名该 id 且盘上零写入

场景: TaskList 汇总行渲染
  测试:
    过滤: test_task_list_renders_id_status_subject
    层级: 单元
  假设 库含三态任务各一
  当 TaskList 执行
  那么 输出三行 `#<id> [<status>] <subject>` 按 id 升序（completed 也在列）

场景: TaskGet 返回含 description 全量
  测试:
    过滤: test_task_get_full_details
    层级: 单元
  假设 库含任务 #1 带 description
  当 TaskGet 提交 task_id=1
  那么 输出含 subject/description/status/active_form 全字段

场景: 不强制单进行中互斥
  测试:
    过滤: test_task_update_allows_parallel_in_progress
    层级: 单元
  假设 库含 #1、#2 均 pending
  当 先后置 #1、#2 为 in_progress
  那么 两条均保持 in_progress（无自动降级，软纪律）

场景: 子代理工具面不见任务工具
  测试:
    过滤: test_task_tools_main_agent_only
    层级: 单元
  假设 子代理按 allowed/disallowed 规则自父注册表派生工具面
  当 枚举子代理可见工具与父会话可见工具
  那么 四任务工具在子代理面全部缺席、在父会话面照常在场（main_agent_only=true）

场景: [2026-09-25 评审修订] 身份 id 字符集校验零写盘
  测试:
    过滤: test_task_store_rejects_invalid_session_identity
    层级: 单元
  假设 ToolContext 携带含路径穿越字符的 session id
  当 TaskCreate 执行
  那么 返回分类错误且 sessions 根内外零新增文件

场景: [2026-09-25 评审修订] 默认构造从 1 起步
  测试:
    过滤: test_task_store_default_starts_at_one
    层级: 单元
  当 TaskStoreFile::default() 构造
  那么 next_id 为 1（手写 Default，禁派生零值起步）

场景: [2026-09-25 评审修订] deleted 臂点名被忽略字段
  测试:
    过滤: test_task_update_deleted_reports_ignored_fields
    层级: 单元
  假设 库含任务 #1
  当 TaskUpdate 同发 status=deleted 与 subject
  那么 条目删除且回包含「ignored fields: subject」

场景: [2026-09-25 评审修订] active_form 显式 null 清除
  测试:
    过滤: test_task_update_active_form_clears_on_null
    层级: 单元
  假设 库含任务 #1 带 active_form
  当 TaskUpdate 提交 active_form=null（缺省不触）
  那么 active_form 清空

场景: [2026-09-25 评审修订] 零字段更新不重写库
  测试:
    过滤: test_task_update_noop_skips_write
    层级: 单元
  假设 库含任务 #1
  当 TaskUpdate 仅提交 task_id
  那么 回包 unchanged 且库文件字节不变（mtime 判据不被动）

场景: [2026-09-25 第三战役清偿] 同值更新与清除已空值均为 no-op
  测试:
    过滤: test_task_update_same_values_is_noop
    层级: 单元
  假设 库含任务 #1（subject/description/status 为既有值、无 active_form）
  当 TaskUpdate 重提交同值字段，再对无 active_form 的任务提交 null 清除
  那么 两次均回包 unchanged、库文件字节与 mtime 不变（同值重提交不刷新保留清扫判据）

场景: [2026-09-25 评审修订] 任务工具过审批编排不问路径门
  测试:
    过滤: test_task_create_rides_approval_orchestration
    层级: 单元
  假设 ApprovalPolicy=Ask 且规则文件为空、身份已接线
  当 TaskCreate 执行
  那么 照常创建零审批滞留（走 006 管道、不经路径字符串门）

### Rule: autoclear — 自动清库

场景: 全完成驻留满 5 秒清库、未满保留（critical）
  标签: critical
  测试:
    过滤: test_all_completed_sweep_after_dwell
    层级: 单元
  假设 库内全部任务 completed
  当 驻留不足 5 秒时执行回合末 sweep，随后驻留满 5 秒再执行
  那么 第一次文件保持原内容、第二次清空为空库（tasks=[] 且 next_id 保持水位）

场景: 未完成任务会话关闭保留
  测试:
    过滤: test_open_tasks_survive_session_close
    层级: 单元
  假设 库含 pending 任务
  当 会话关闭臂执行
  那么 文件保留（resume 可恢复）

场景: 全完成会话关闭清库
  测试:
    过滤: test_completed_tasks_cleared_on_session_close
    层级: 单元
  假设 库内全部 completed 且驻留已满
  当 会话关闭臂执行
  那么 文件清空

### Rule: events — TodoUpdated 事件

场景: 成功任务调用发全量快照事件（critical）
  标签: critical
  测试:
    过滤: test_task_call_emits_todo_updated
    层级: 集成
  当 TaskCreate 或 TaskUpdate 成功
  那么 回合流含恰一条 TodoUpdated、tasks 为全量快照、turn_id 为当前回合、
  仅含 id/subject/status/active_form 字段，且事件不入审计投影（is_audit_event
  为假）

场景: 失败任务调用零事件
  测试:
    过滤: test_failed_task_call_emits_nothing
    层级: 集成
  当 TaskUpdate 因未知 id 失败
  那么 回合流不含 TodoUpdated

场景: resume 事件流回放重建面板快照
  测试:
    过滤: test_todo_updated_replayed_on_resume_stream
    层级: 单元
  假设 会话 JSONL 含 TodoUpdated
  当 resume 重放事件流
  那么 该事件原样重现供 TUI 面板重建，且 reconstruct_messages 产生的模型
  上下文中不存在任何由它派生的消息

场景: wire v25 additive 往返
  测试:
    过滤: test_wire_v25_todo_updated_roundtrip
    层级: 单元
  当 含 TodoUpdated 的事件行序列化后反序列化
  那么 字段逐字往返；v24 时代旧行（无该变体）反序列化不受影响

### Rule: tui — 面板与活动行

场景: Ctrl+T 开合面板与空快照自动收起
  测试:
    过滤: test_ctrl_t_toggles_task_panel
    层级: 单元
  假设 TUI 持有非空任务快照
  当 按 Ctrl+T 展开、再按收起、随后重展开并收到空任务快照
  那么 面板先展开后收起，空快照到达时自动收起（展开态位复位；Esc 亦可收起）

场景: 面板行三态样式
  测试:
    过滤: test_task_panel_row_styles
    层级: 单元
  假设 快照含三态任务
  当 渲染面板行
  那么 completed 删除线+暗、in_progress 加粗、pending 常规，均无 emoji

场景: 行预算与超预算折叠
  测试:
    过滤: test_task_panel_budget_and_overflow
    层级: 单元
  假设 六条任务、面板预算 3 行
  当 渲染
  那么 仅 3 行可见并以 `… +N pending, N in progress` 尾注折叠溢出计数

场景: [2026-09-29 修订] 面板闭合盒锚定运行状态行上方
  测试:
    过滤: test_tasks_panel_closed_box_above_activity_row
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 任务面板打开（非空快照）
  当 TestBackend 渲染
  那么 面板为四边闭合圆角盒、底边框行恰为运行状态行的上一行，
    输入栏（面板不挂起编辑器）与 footer 状态栏完整可见；
    行预算公式不变（2026-09-29b 评审修订：另向卡片内高让位，见下场景）

场景: [2026-09-29b 评审修订] 预算向卡片内高让位
  测试:
    过滤: test_tasks_panel_budget_yields_to_card_capacity
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 12 行终端、四个 pending 任务、任务面板打开
  当 TestBackend 渲染
  那么 可见任务行数不超过卡片内高（尾注保一行）、
    `… +N pending` 尾注完整可见、
    标题计数与可见行+尾注恒一致（行不再被静默裁剪）

场景: [2026-09-25 第三战役清偿] 可见集全逐出自动收起且标题计数一致
  测试:
    过滤: test_task_panel_closes_when_visible_set_drains
    层级: 单元
  假设 面板展开、库内全部任务 completed 且驻留锚已过 30 秒窗
  当 渲染面板
  那么 可见集为空、面板随最后一行收起（开启位复位，Esc/Ctrl+C 回归既有语义）
  并且 标题计数=未逐出任务数（与行区一致，不含已逐出的完成行）

场景: [2026-09-25 第三战役清偿] 会话切换折算清锚且不自动展开
  测试:
    过滤: test_resume_reconcile_resets_anchors_and_stays_closed
    层级: 单元
  假设 上一会话留下同号任务 id 的陈旧完成锚且面板展开
  当 会话切换折算读入新会话盘上库（resume/启动/fork refold 单源）
  那么 锚清空重锚定（新列表的逐出/排序以本会话时钟裁定）、面板保持收起
  （自动展开仅 mutation 折算面，resume 族为 passive fold）

场景: 活动行显示进行中任务
  测试:
    过滤: test_activity_row_shows_in_progress_task
    层级: 单元
  假设 快照含 in_progress 任务带 active_form
  当 渲染活动行
  那么 显示该 active_form（无 in_progress 时回落 subject，无任务时回落默认词）

### Rule: retention — 归档与清扫

场景: 项目级旧文件归档退役零迁移读
  测试:
    过滤: test_legacy_todo_json_archived_no_migration
    层级: 单元
  假设 cwd 存在旧 `.shadow/todo.json`（任意内容）
  当 四工具任一执行
  那么 旧文件不被读取不迁移（归档属部署步骤非运行时路径），任务库从会话文件独立起步

场景: 30 天清扫只删过期伴生文件
  测试:
    过滤: test_retention_sweep_scopes_todo_files
    层级: 单元
  假设 `.shadow/sessions/` 含 31 天前的 `<id>.todo.json`、31 天前的 `<id>.jsonl`、1 天前的 `<id2>.todo.json`
  当 清扫执行
  那么 仅过期的 todo 伴生文件被删除，会话正文与新伴生文件零触碰

场景: [2026-09-25 第三战役清偿] 清扫跳过指定会话自身伴生文件
  测试:
    过滤: test_retention_sweep_skips_session
    层级: 单元
  假设 `.shadow/sessions/` 含 31 天前的 `<live>.todo.json` 与 31 天前的 `<old>.todo.json`
  当 清扫执行并携带 skip=<live>
  那么 `<old>.todo.json` 被删除、`<live>.todo.json` 保留（常驻 serve 的每时 janitor 不删自身活库）

### Rule: reminder — 尾部提醒

场景: 十回合未触达触发提醒（critical）
  标签: critical
  测试:
    过滤: test_reminder_after_ten_idle_turns
    层级: 集成
  假设 会话任务库非空且最后触达后已过 10 个无任务工具动作的回合
  当 驱动下一回合
  那么 该回合消息尾部含 system-reminder 包裹的提醒消息且含当前列表渲染
  （每条 `#<id> [<status>] <subject>`，与 TaskList 行同源）

场景: 间隔下限抑制重复提醒
  测试:
    过滤: test_reminder_interval_floor_suppresses
    层级: 集成
  假设 提醒刚在 5 个回合前发生过
  当 触达窗口再次越过阈值
  那么 距上次提醒不足 10 回合内无新提醒（间隔下限独立生效）

场景: 触达后计数归零抑制提醒
  测试:
    过滤: test_todo_touch_resets_counter
    层级: 集成
  假设 提醒已临近触发
  当 模型执行成功的 TaskCreate/TaskUpdate 后驱动后续回合
  那么 后续 10 回合内无提醒消息（触达归零）

场景: 配置开关关闭零提醒
  测试:
    过滤: test_reminder_disabled_by_config
    层级: 集成
  假设 `todo.reminder_enabled=false` 且库非空多回合未触达
  当 驱动多回合
  那么 无任何提醒消息（其余工具面不受影响）

场景: 全完成或空库零提醒
  测试:
    过滤: test_all_completed_no_reminder
    层级: 集成
  假设 库为空或全部 completed 且多回合未触达
  当 驱动多回合
  那么 无任何提醒消息（提醒只服务未完任务）

场景: 提醒前缀零破坏
  测试:
    过滤: test_reminder_prefix_unchanged_and_single_per_turn
    层级: 集成
  当 提醒发生与未发生的相邻回合对比 wire_prefix
  那么 system 指纹与既有对话前缀字节一致（仅尾部追加）

场景: 每回合至多一条提醒
  测试:
    过滤: test_at_most_one_reminder_per_turn
    层级: 单元
  当 单回合内提醒条件多次满足
  那么 恰追加一条提醒消息（不重复堆叠）

场景: [174 评审修订] 失败的任务调用不重置触达窗口
  测试:
    过滤: test_failed_task_call_does_not_touch_counter
    层级: 集成
  假设 同一工具回合内任务调用失败而其他工具成功
  当 驱动后续回合越过阈值
  那么 提醒照常触发（逐对判定，任何他工具的成功不洗白失败的任务调用）

场景: [174 评审修订] 提醒注入发出事件供 resume 回放
  测试:
    过滤: test_reminder_emits_event_for_resume_replay
    层级: 集成
  当 提醒触发
  那么 回合流含恰一条 TodoReminderInjected 事件、携带被推送消息的逐字
  字节、turn_id 为当前回合

场景: [174 评审修订] resume 重建回放提醒事件
  测试:
    过滤: test_reconstruct_replays_todo_reminder_event
    层级: 单元
  假设 会话事件流含 TodoReminderInjected
  当 reconstruct_messages 重建消息序列
  那么 提醒以 user 角色逐字节回放（resume 前缀零分叉）

场景: [2026-09-24 质询修订] 提醒边界纯读不写库
  测试:
    过滤: test_reminder_boundary_read_never_writes
    层级: 单元
  假设 会话伴生库文件为腐损 JSON
  当 提醒边界读取
  那么 库按空处理且文件字节零改动（未过权限门不落盘；驻留清改由
  回合末与任务操作后驱动）

场景: [2026-09-24 评审修订] 提醒边界纯读结构守卫
  测试:
    过滤: test_reminder_boundary_is_pure_read_structural
    层级: 守卫
  假设 turn 源码中提醒边界函数体
  当 扫描其存储访问
  那么 无 sweep 调用、仅纯读 load（驻留满亦不写，写臂全部位于
  任务操作后/回合末/关停臂三位点）

场景: [2026-09-24 评审修订] 驻留清库发空快照事件
  测试:
    过滤: test_dwell_clear_emits_empty_snapshot
    层级: 集成
  假设 库内全部任务 completed 且驻留已满 5 秒
  当 回合末驱动执行清库
  那么 回合流含恰一条空 tasks 的 TodoUpdated、文件清空（显示面随空快照收起）

场景: [2026-09-24 评审修订] 压缩失败身份不切换
  测试:
    过滤: test_compact_failure_keeps_parent_identity
    层级: 单元
  假设 会话 P 的任务库非空且压缩回合的摘要请求失败
  当 /compact 返回错误
  那么 身份单元仍指 P、任务库仍归 P（无半切换态，任务写入不滞留被弃 child）

场景: [2026-09-24 评审修订] 任务工具不经执行策略字符串门
  测试:
    过滤: test_task_create_subject_not_policy_gated
    层级: 单元
  假设 执行策略配置 deny 前缀 "rm" 且会话身份已接线
  当 TaskCreate 提交 subject 含 "; rm" 切段敏感词
  那么 任务照常创建（subject 是自由文本非命令面，不触发 PermissionRequired）

场景: [2026-09-24 评审修订] 全部退出路径过关闭臂清库
  测试:
    过滤: test_exit_funnel_sweeps_task_store
    层级: 单元
  假设 库内全部 completed 且驻留已满，退出不经 /quit 斜杠臂（键盘 Ctrl+C 等）
  当 统一收尾漏斗执行
  那么 任务库清空（与斜杠退出同终态，不留滞留清单）

场景: [2026-09-24 评审修订] /clear 清空任务显示态
  测试:
    过滤: test_clear_resets_task_display_state
    层级: 单元
  假设 面板持有上一会话任务快照且处于展开态
  当 /clear 成功
  那么 任务行/活动行/已见完成集全部复位、面板收起（新会话空起步）

场景: [2026-09-24 评审修订] resume 后显示对齐盘上真态
  测试:
    过滤: test_resume_reconciles_task_display_with_store
    层级: 单元
  假设 目标会话的伴生库已被关闭臂清空（事件流尾仍是清库前快照）
  当 resume 回放完成
  那么 面板快照与盘上库一致为空（不重建幽灵清单）

场景: [2026-09-24 评审修订] serve 装配接线任务身份
  测试:
    过滤: test_serve_wires_task_identity
    层级: 单元
  当 serve 装配完成
  那么 ToolContext 身份单元为实建会话 id 且任务工具可建单落盘（提醒开关与
  清扫在同一装配点接线）

场景: [2026-09-24 评审修订] rpc 合成身份接线任务库
  测试:
    过滤: test_rpc_wires_task_identity
    层级: 单元
  当 rpc 装配完成
  那么 身份单元为合成会话 id 且 TaskCreate 落盘伴生库文件（无会话 JSONL）

场景: [2026-09-24 评审修订] 面板段内 id 数值升序
  测试:
    过滤: test_task_panel_orders_ids_numerically
    层级: 单元
  假设 快照含 id 1..12 且 #2 与 #10 均 in_progress
  当 渲染面板与活动行
  那么 段内序为数值升序（2 在 10 前）、活动行取 id 数值最小的进行中任务

场景: [2026-09-24 评审修订] 运行态 Esc 关面板不中断回合
  测试:
    过滤: test_busy_esc_closes_panel_without_interrupt
    层级: 单元
  假设 回合进行中且任务面板展开
  当 按 Esc
  那么 面板收起且取消旗不动（运行态与空闲态同键同义）

场景: [2026-09-25 评审修订] 非空快照自动展开面板
  测试:
    过滤: test_task_panel_auto_opens_on_nonempty_snapshot
    层级: 单元
  假设 面板收起
  当 折入非空任务快照、随后折入空快照
  那么 先自动展开后自动收起（下次折算重判，操作者关闭存活到下一 mutation）

场景: [2026-09-25 评审修订] completed 行驻留 30 秒后离开面板
  测试:
    过滤: test_task_panel_completed_rows_leave_after_linger
    层级: 单元
  假设 completed 行的首次所见锚已过 30 秒
  当 渲染面板
  那么 该行不在可见集（库仍持有，纯显示逐出）；窗口内新近完成行在场

场景: [2026-09-25 评审修订] 空闲态 Ctrl+C 关面板、busy 态不吞
  测试:
    过滤: test_idle_ctrl_c_closes_task_panel
    层级: 单元
  假设 面板展开
  当 空闲面按 Ctrl+C（close_on_ctrl_c=true）与 busy 面按 Ctrl+C（false）
  那么 空闲面收起面板；busy 面键穿透保持中断语义

场景: [2026-09-25 评审修订] busy 循环 Ctrl+T 开面板结构守卫
  测试:
    过滤: test_busy_ctrl_t_toggles_panel_structural
    层级: 守卫
  假设 interactive 生产段源码
  当 枚举 `UiAction::ToggleTaskPanel => model.toggle_tasks_panel()` 臂
  那么 idle 与 busy 两 match 均在场（≥2，bang 走块形臂）——缺臂即键被吞

场景: 提醒阈值命名常量结构守卫
  测试:
    过滤: test_reminder_threshold_named_constant_structural
    层级: 守卫
  假设 shadow-core 生产段源码
  当 扫描提醒回合阈值数值来源
  那么 TODO_REMINDER_AFTER_TURNS 经命名常量单点定义、无生产字面量（间隔
  下限由同窗口蕴含，第二计数器已退役——见常量单源决策行修订）
