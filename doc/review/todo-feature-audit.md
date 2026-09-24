# todo 功能对照审计：shadow vs Claude Code vs codex

日期：2026-09-24。性质：对照审计报告（只报告不改码；修复须先定夺再立项）。
取证源：shadow 工作树（HEAD 5eabc83）；Claude Code v2.1.212 decoded 源码
（`~/project/reference/claude-code/bun-demincer/work/claude-code-2.1.212/decoded`，下称
`decoded/`）；codex 仓 HEAD 902bd9e0（`~/project/reference/codex/codex-rs`）。

## 0. 结论速览

用户三点质询全部属实，且根因同源：**shadow 把 todo 做成了「项目级共享持久文件 +
增量拼凑 API」，而两家参考实现都是「会话级状态 + 用完即清」——CC 为 id 寻址增量工具族（codex 才是全量替换），但两家列表都不会跨会话累积**。
不是单点 bug，是存储作用域选错导致的三面连锁缺陷。

| # | 质询 | 裁定 | 根因 |
| --- | --- | --- | --- |
| 1 | todo.json 无限膨胀，CC 也这样吗 | **CC 不这样；三家只有 shadow 这样** | 存储作用域=项目级单文件 + 零清理路径 |
| 2 | TUI 零显示 | 属实 | 提醒事件显式不渲染；工具卡片 summary 是死分支 |
| 3 | 跨阶段写入次序混乱 | 属实，且会反噬模型 | 共享文件累积 + 提醒把陈旧列表注回每个新会话 |

实测现状：`.shadow/todo.json` 361 行 / 9.6KB / **90 条**（completed 51 + pending 39），
内容混杂 165 评审修复、审核报告、缓存审计、planning 模板移植等至少五个不同时期会话的任务。
按现实现，任何新会话只要 3 回合没用 todo 工具，提醒臂就会把这 90 条（含陈旧 pending）
整包注入对话（`has_open_work` 恒真）——污染不是停留在磁盘，是主动进入模型上下文。

## 1. 三方机制对照

| 维度 | shadow（现实现） | Claude Code 2.1.212 | codex |
| --- | --- | --- | --- |
| 存储 | `<cwd>/.shadow/todo.json` 项目级单文件，跨会话共享 | **文件持久化**：`~/.claude/tasks/<listId>/<n>.json`，listId 默认=当前会话 id（env 覆盖→teamName→会话 id），**每任务一个 JSON 文件**全量覆写（pretty），`.lock` 互斥（30 次重试）+ `.highwatermark` 防删后 id 复用，读时逐文件 schema 校验、按数字 id 排序（decoded/3231.js:80-94,121-133,213-220；3232.js:17-29）；另 `~/.claude/todos/` 仅存留为 30 天保留清扫对象（decoded/5336.js:698-723）；legacy TodoWrite 本体是内存态 `state.todos[agentId]` 且默认停用（decoded/3497.js:40-54） | **零持久化**：计划只存在于模型自己的 function call 转写里；`PlanUpdate` 事件标记为瞬态不入 rollout（rollout/src/policy.rs:167），对话对（call+output）随转写自然持久 |
| API 形状 | 单工具增量动作 `add/remove/list/start/complete`，条目按 content 精确串寻址（tooling/mod.rs:2737、2794） | **ID 寻址四工具增量操作**（非全量替换）：TaskCreate 一调用一任务 `{subject, description, activeForm?, metadata?}` 恒 pending（decoded/3518.js:13-21,62-77）；TaskUpdate 按 taskId 改 `{subject?, description?, activeForm?, status?(含 deleted), addBlocks?, addBlockedBy?, owner?, metadata?}`（decoded/3520.js:10-31）；TaskList 零参汇总 `#id [status] subject (owner) [blocked by #N]`（decoded/3522.js:63-95）；TaskGet 按 id 取全量（decoded/3519.js）。legacy `TodoWrite`（默认停用）才是全量替换 `{todos:[{content,status,activeForm}]}`（decoded/3495.js:10、3172.js:4-12） | `update_plan` **全量替换**：`{explanation?, plan:[{step,status}]}`，handler 不做任何合并，解析后原样发事件（core/src/tools/handlers/plan.rs:90-95） |
| 完成后清理 | 无。completed 永久保留，唯一删除通道 `remove` 模型从不调 | 每条都 completed 时内存态直接置空（decoded/3497.js:56）；后继库另有全完成 5 秒自动删库（decoded/4822.js:53-77）+ 30 天清扫 | 无需清理（本就无状态） |
| 子代理 | 共写同一项目文件（`main_agent_only:false` 默认未覆写，tooling/mod.rs:121-140），父子 read-modify-write 无锁、整文件 last-writer-wins | 每个代理**自己的列表**（按 agentId 分键），代理收尾时清理自己的键（decoded/3294.js:823、3855.js:70-77） | 无隔离问题（无状态可抢） |
| TUI 呈现 | **零呈现**：提醒事件显式不渲染（shadow-tui render/mod.rs:2847 no render-side fold）；工具卡片 arg summary 取 `description` 键——todo 参数只有 `action/item`，恒 miss 回退原始 JSON ≤80 字符（render/mod.rs:2087） | **输入框上方内嵌任务面板**（decoded/6097.js:4662 挂载于 prompt 输入列）+ 手柄键开合（useShortcuts→toggleExpandedView，遥测 todo_toggle_panel，decoded/5815.js:13-65）+ **TaskCreate/TaskUpdate 调用即自动展开**（call 内 `set_expanded_view:"tasks"`，decoded/3518.js:102、3520.js:100）+ **空列表自动收起**（getFilter，decoded/4822.js:128-135）。行预算=`终端高≤10 ? 0 行 : min(5, max(3, rows-14))`，超预算折叠为 `… +N in progress, N pending, N completed`；可见集排序=最近完成→in_progress→pending(无阻塞在先)→其余，段内 id 升序（decoded/4823.js:60-88）。行渲染（RVd）：completed=✔ success+删除线+暗、in_progress=▮ claude 色+加粗、pending=▢ 无色；subject 截断 `max(15, cols-15)`；`blockedBy` 未解=整行暗+`▸ blocked by #N` 后缀；owner 列宽≥60 才显示 `(@owner)`；**最近完成 30 秒滞留**（RECENTLY_COMPLETED_TIMEOUT=30000，decoded/4823.js:110,337）。头部 `N tasks (Y done, V in progress, Z open)`。spinner 文本=in_progress 任务的 `activeForm ?? subject`（decoded/4832.js:159-162）。四个任务工具的 renderToolUseMessage 全为 null——**转写里不渲染工具卡**，工具结果文本=「Updated task #N subject, status」，completed 时附加「Task completed. Call TaskList now…」（decoded/3520.js:205-215） | 每次 update_plan 在转写滚动区**追加一张「Updated Plan」卡片**：✔删除线/□青色加粗/□暗淡（tui/src/history_cell/plans.rs:186-204）+ 底栏状态行 Tasks x/y（bottom_pane/status_line_setup.rs:149）+ 终端标题 Tasks x/y（chatwidget/status_surfaces.rs:1010-1017）；exec 人类输出另有 ✓/→/• 三态（exec/src/event_processor_with_human_output.rs:340-360） |
| 刷新机制 | 无（无呈现即无刷新面） | **三层**：写侧 triggerChange() 即时 emit（createTask/updateTask/deleteTask/clearTasks 全调，decoded/3231.js）+ TaskWatcher 挂**任务目录文件监听**（fs.watch，50ms 防抖 DEBOUNCE_DELAY，跨进程写也刷）+ 兜底轮询（RETRY_TIMEOUT=5000，仅当有未完成任务）；渲染侧 useSyncExternalStore + tasksEqual 逐字段深比较，无变化不重渲（decoded/4822.js:16-120,155-157） | 事件驱动：update_plan → PlanUpdate → TUI on_plan_update → 新历史卡+refresh_status_surfaces（tui/src/chatwidget/turn_runtime.rs:500-514） |
| 提醒机制 | 3 回合无触达即注入全列表，恒开（TODO_REMINDER_AFTER_TURNS=3，tooling/mod.rs:2518；turn.rs:1925-1947） | **10 回合**且两次提醒间隔 ≥10 回合（decoded/4487.js:104、4486.js:1425），且默认 off（statsig 门控+env 覆盖，decoded/4486.js:59-63）；默认路径 task_reminder 数据源=**当前会话任务库**（getTasks(t5())，decoded/4486.js:1455-1469）；TaskUpdate 完成时工具结果附「Call TaskList now」导向（decoded/3520.js:208-212） | 无任何提醒/复活机制 |
| 提醒读的是谁的数据 | **全项目共享文件整包渲染**（render_list 无过滤，含 completed，tooling/mod.rs:2620-2626） | 本会话任务库——列表天然小（全完成 5 秒自动清库，decoded/4822.js:77-95，COMPLETION_TIMEOUT=5000 二次确认后才清），**不过滤 completed 也不需要过滤** | 不适用 |
| resume | todo.json 磁盘内容原样继承（实为跨会话污染通道）；触达计数从零 | 从转写回放最后一条 TodoWrite（仅遗留模式，decoded/5832.js:28-43） | 转写里 function call 自然在上下文 |
| /clear | 不触文件，残留继承 | 会话 id 重生成→旧键孤儿化（不合并不共享，decoded/3860.js:134、0128.js:588-602） | 无状态 |
| 提示纪律 | baseline.md 一句（:44） | 系统提示点名工具+「plan and track work」 | 专节纪律：1 句 5-7 词步骤、恒一条 in_progress、完成即标记再前进、改计划须带 explanation、最简单 25% 任务跳过、禁单步计划（gpt_5_2_prompt.md:290-298、gpt_5_codex_prompt.md:23-26） |
| 用户查看入口 | 无斜杠命令（shadow-commands 零命中） | 任务面板展开视图 | 转写卡片+状态行 |

## 2. 三点质询逐条对质

### 质询 1：todo.json 无限膨胀——「cc 的也是这样吗？」

**CC 不是这样，codex 更不是，这是 shadow 独有缺陷。**

- CC 2.1.212：**默认任务体系是文件持久化**（`~/.claude/tasks/<会话id>/`，每任务一文件、全完成 5 秒自动清、30 天清扫），不会跨会话累积；legacy TodoWrite 本体纯内存（默认停用）、按会话/代理分键、全量替换、全完成即清空；
  磁盘 `~/.claude/todos/` 是历史遗留目录，只在 30 天保留清扫里当删除目标出现
  （decoded/5336.js:698-723），2.1.212 里**没有任何代码写它**。默认启用的后继任务库
  按会话分目录、每任务一文件、全完成 5 秒自动删、30 天清扫兜底（decoded/4822.js:53-77）。
- codex：计划零持久化，根本没有文件可膨胀。
- shadow：唯一持久面是项目级单文件，写入者=所有会话+所有子代理，清理通道=没有。
  `complete` 只改 status（tooling/mod.rs:2811-2822），90 条里 51 条 completed 就这么
  沉淀下来了。文件只增不减是结构必然而非使用偶然。

### 质询 2：TUI 零显示

属实。用户唯一能感知 todo 存在的渠道是「Todo」工具卡片，而卡片摘要取的是
`description` 键（shadow-tui render/mod.rs:2087 `"task" | "todo" => pick("description")`），
todo 工具的参数只有 `action/item` 两个键——这是从 task 工具复制行时留下的死分支，
实际每张 todo 卡片都走回退：原始 JSON 截 80 字符。回合末提醒注入
（`TodoReminderInjected`）又被显式列入不渲染白名单（render/mod.rs:2847-2855）。
对照：CC 有专任务面板+spinner+计数头；codex 每次更新追加「Updated Plan」卡片+
底栏 Tasks x/y+终端标题。shadow 三样皆无，用户「无法得知完成情况」的观察准确。

### 质询 3：跨阶段写入次序混乱

属实，且有两层：

1. **写面混乱（用户看到的）**：项目级单文件使不同时期、不同任务的列表按 add 时序
   追加混排；条目按 content 串寻址，无会话归属、无顺序号、无分组。
2. **读面反噬（用户还没看到的，更严重）**：提醒臂读的就是这份污染文件
   （turn.rs:1941 `read_todos_pure(todo_path)`），`has_open_work` 只要有
   一条非 completed 就真——39 条陈旧 pending 使**每个新会话**在 3 回合静默后
   都会被注入 90 条完整列表（render_list 连 completed 一起渲染，mod.rs:2620-2626）。
   模型随后可能去「完成」上上个会话的任务，或被 add 重名拒绝卡住
   （add 拒绝与残留同名条目，mod.rs:2769-2776）。混乱不止可见，还会主动误导模型。

## 3. 完整差距清单（超出三点的部分）

| # | 差距 | 证据 | 参考实现做法 |
| --- | --- | --- | --- |
| G-1 | content 串寻址导致「地址=内容」：改名即失联、无稳定 id、意图表达零散 | tooling/mod.rs:2737、2794 | CC id 寻址（TaskUpdate 按 taskId）；codex 全量替换每次表达完整意图 |
| G-2 | content 串寻址脆弱：重名拒绝+残留同名=add 永久失败；改文案=换地址 | mod.rs:2769-2776（spec 174「name IS the address」钉死） | CC 用数组序+可选校验；codex 用数组序 |
| G-3 | 无 activeForm 等价物：进行中任务无法以「正在做什么」的动名词呈现在 spinner/状态行 | schema 仅 content/status | CC `activeForm` 驱动 spinner 文本（decoded/4832.js:162） |
| G-4 | 提醒节拍过密且恒开：3 回合 vs CC 10 回合+默认 off；每 3 回合整包注入 90 条=token 燃烧+上下文噪声 | mod.rs:2518；CC decoded/4487.js:104、4486.js:59-63 | CC 10/10+门控；codex 无 |
| G-5 | 提醒列表渲染无界：90 条陪绑的根因是**库本身无界**，非渲染缺过滤 | mod.rs:2620-2626 | CC 同样不过滤 completed（decoded/4486.js:1461 直接 getTasks 全量），但会话级库+全完成 5 秒自动清保证列表天然小——修复方向是库的生命周期，不是渲染过滤（2026-09-24 修正归因） |
| G-6 | 子代理同文件写入：并发丢失+列表混淆 | tooling/mod.rs:121-140（main_agent_only 默认 false 未覆写）；subagent/mod.rs:554-570 只按 allowed 过滤 | CC 每代理独立列表+收尾清理（decoded/3294.js:823） |
| G-7 | 无并发防护：父子/双会话 read-modify-write last-writer-wins | write_todos_atomic 只保证单次写不撕裂（mod.rs:2700-2728） | CC 后继库有 .lock 文件+highwatermark（decoded/3231.js:213-220、30-46） |
| G-8 | 全完成不自动清空 | mod.rs:2811-2822 | CC 内存即清+文件库 5 秒删（decoded/3497.js:56、4822.js:53-77） |
| G-9 | 会话结束//clear/resume 无任何作用域动作 | 全仓无调用点 | CC /clear 孤儿化键、resume 转写回放 |
| G-10 | 用户零管理入口：无 /todo 或等价命令查看/清理 | shadow-commands 零命中 | CC 面板展开；codex 卡片即所见 |
| G-11 | 工具描述与行为不符：自称「session todo list」实为项目级全局 | mod.rs:2737 vs mod.rs:2605 | — |
| G-12 | 提示纪律一句带过，无步骤形态/推进节奏/跳过条件 | baseline.md:44 | codex 专节 8 条纪律（gpt_5_2_prompt.md:290-298） |
| G-13 | 既有缺陷：todo 卡片 arg summary 死分支 | shadow-tui render/mod.rs:2087 | — |

## 4. 优化方案（全部需先定夺再立项）

### 4.1 设计总纲：对齐 CC 当前默认形态（会话级文件库 + ID 寻址 + 三层刷新呈现）

**S1 存储（根治质询 1/3）**：todo 状态收归会话——`.shadow/sessions/<session-id>.todo.json`
（shadow 会话文件本就平铺在 `.shadow/sessions/`，同布局新伴生文件；禁 SQLite 红线不触）。
文件内容=完整任务数组（含单调自增 id、subject/content、description、activeForm?、
status、blocks/blockedBy?、created_ts），整文件原子写（沿 043 temp+fsync+rename）。
单会话单写者（工具 concurrency_safe=false 既有 + v1 限主代理），无需 CC 的跨进程
`.lock`；id 防复用沿 CC highwatermark 思路在文件内记 `next_id`。
生命周期：**全完成（或列表空）即清**——in-session 定时器 5 秒二次确认后清空文件
（CC COMPLETION_TIMEOUT 同型，decoded/4822.js:77-95）；会话关停臂清残留；
**保留清扫**：>N 天（默认 30，CC cleanupPeriodDays 同值）的 `<id>.todo.json`
随会话启动清扫删除（shadow 现状无任何会话 GC，本项自带，只扫 todo 伴生文件不动会话正文）。
现存 `.shadow/todo.json` 一次性归档退役（rename 加 `.retired-日期` 后缀），不再有迁移读路径。
resume：同会话 id → 同文件 → **清单完整恢复**；/clear = 新会话 = 新空清单。

**S2 API（根治次序混乱的反噬面）**：废弃 content 串寻址，改 **id 寻址**。两个候选：
- a. CC 同型四工具 TaskCreate/TaskUpdate/TaskGet/TaskList（CC 2.1.212 默认形状；
  Tool 描述内嵌使用纪律——TaskCreate 描述即一整篇 when-to-use 手册，decoded/3516.js:22-69）；
- b. 保留单工具 `todo`，动作改 `create/update/get/list`（update 按 id，status 支持
  pending/in_progress/completed/deleted），旧 `add/remove/start/complete` 保留一版兼容期。
blockedBy 依赖语义 v1 是否纳入=定夺点（CC 有完整 blocks/blockedBy+claim 面板语义，
shadow 无 agent team，v1 可先不做依赖，字段留空位）。

**S3 事件与呈现（根治质询 2）**：新增 `EventKind::TodoUpdated { tasks }`（wire 版本
bump，全域扫；TodoReminderInjected 同构三面：事件+resume 回放+审计投影）。
TUI 三件套，全部落在既有基建：
- **footer 任务段**：`tasks x/y`（完成/总数）进 UiStats 通道（212 窄屏自适应既有预算内）；
- **任务面板**：仿 StatusPanel（render/mod.rs:1307，Esc 可关、无导航态先例）做展开视图——
  行预算 `min(5, max(3, rows-14))`、超预算折叠 `… +N pending, N in progress`、
  排序=最近完成(30s 滞留)→in_progress→pending、行=✔删除线/▮加粗/▢+暗（131 视觉体系取色，
  不用 emoji，glyph 沿 TUI 既有符号表）；开合=手柄键（130 键位冻结需定夺新增键）+
  **首次 create/update 自动展开**（CC set_expanded_view 同型）；空列表自动收起；
- **活动行**：in_progress 任务的 activeForm（缺省 subject）进 spinner/活动行文本
  （活动行基建既有）。工具卡片 arg summary 死分支修正（G-13）随之自然消解。

**S4 提醒重整**：节拍 3→10 回合 + 两次提醒间隔下限 10（CC 10/10 同型，decoded/4487.js:104）；
数据源改会话文件（污染通道关闭；completed 不过滤——库自动清后列表天然小）；
用户开关配置（174 排除条款随之修订）。是否加 codex 式「完成一步即标记」的
工具结果导向句（CC TaskUpdate completed 结果附加 Call TaskList now）=定夺点。

**S5 子代理**：v1 todo 置 `main_agent_only=true`（tooling/mod.rs:121-140 def() 默认值
覆写一行）；per-agent 列表/owner 语义（CC team 面）明确不做，等 026 子代理体系有
team 需求再立项。

**S6 提示纪律**：任务工具描述内嵌完整 when-to-use/when-NOT 手册（CC TaskCreate
prompt 同型，decoded/3516.js:22-69）；baseline.md:44 一句改指向新工具族。
工具集变更=前缀面变更：新工具族在**会话启动时锁存**（context latch 既有纪律），
存量会话不中途换表，缓存前缀零破坏。

### 4.2 定夺点（全部需用户裁定后入约动工）

| # | 决策 | 选项 |
| --- | --- | --- |
| D-1 | API 形状 | a=CC 同型四工具；b=单工具改 id 寻址动作集+一版兼容 |
| D-2 | 依赖语义（blocks/blockedBy）v1 | a=不做（字段留空位）；b=做只读展示；c=全做 |
| D-3 | 呈现范围 | a=面板+footer+活动行三件套全做；b=先 footer+活动行，面板二期 |
| D-4 | 面板开合键 | 新增手柄键需动 130 键位冻结，给键位方案 |
| D-5 | 提醒节拍与开关 | a=10/10+配置开关；b=维持 3 回合但只读会话库 |
| D-6 | 清扫期 | 30 天（CC 同值）/ 14 天 / 跟随未来会话 GC 立项 |
| D-7 | 现存 todo.json 处置 | 归档退役 / 直接删除 |

### 4.3 实施分期（定夺后按序立项，每期独立门禁）

| 期 | 内容 | 验收 |
| --- | --- | --- |
| A | 合约先行：新 spec（todo：S1-S6 六决策+BDD 场景）；174 边界修订（旧 action 面/排除范围条款收口） | lint ≥0.7 零新增 WARN |
| B | S1 存储库 + S2 API + S5 隔离：shadow-core TodoStore（会话文件/id 单调/原子写/全完成 5s 清/会话关清）+ 工具改造 | crate 测试全绿；并发/恢复/清库场景覆盖 |
| C | S3 事件+呈现：TodoUpdated wire bump + footer 段 + 面板 + 活动行 + 死分支修正 | tmux 实机：创建/推进/全完成清库三态可见；空列表自动收起 |
| D | S4 提醒重整 + S6 提示纪律 | 会话库提醒单源；节拍场景测试 |
| E | 清淤+清扫：现存文件归档；retention sweep | sweep 场景测试；`doc/review` 台账登记 |
| F | 全量门禁：cargo test/clippy/fmt + lifecycle `--code .` 零 skip + tmux 冒烟 | 零警告零错误 |

## 5. 取证锚点附录

shadow：`crates/shadow-core/src/tooling/mod.rs:2515-2833`（TodoTool 全体）、
`crates/shadow-core/src/agent/turn.rs:368-381,1577-1585,1911-1975`（提醒臂）、
`crates/shadow-core/src/prompt/texts.rs:28,34`（提醒文案单源）、
`crates/shadow-protocol/src/event.rs:479`（TodoReminderInjected）、
`crates/shadow-tui/src/render/mod.rs:2087,2113,2847`（呈现面）、
`crates/shadow-core/src/prompt/assets/baseline.md:9,44`（提示纪律）、
`specs/shadow-174-m4-todo-status-and-reminder.spec.md`（合约边界）、
`.shadow/todo.json`（90 条实测）。

CC decoded（`~/project/reference/claude-code/bun-demincer/work/claude-code-2.1.212/decoded/`）：
6382.js:2325（todos 初始态）、3497.js:40-60（isEnabled/写入/全完成清空）、
3172.js:4-12（schema）、3495.js:10（全量替换措辞）、5336.js:698-723（todos 目录保留清扫）、
3231.js:89-94,121-133,213-220（tasks 文件库+锁）、4822.js:53-77（5 秒自动清）、
4823.js:184-259（glyph/行渲染）、4832.js:107-162（spinner activeForm）、
4486.js:59-63,1396-1435 + 4487.js:104（提醒触发 10/10+门控）、4524.js:2363-2374（提醒文本）、
5832.js:9-43（resume 转写回放）、3860.js:134 + 0128.js:588-602（/clear 键孤儿化）、
3294.js:823 + 3855.js:70-77（子代理收尾清理）。

codex（`~/project/reference/codex/codex-rs/`）：
core/src/tools/handlers/plan.rs:22-105（handler+响应）、tools/handlers/plan_spec.rs:7-58（schema）、
protocol/src/plan_tool.rs:7-29（参数类型）、rollout/src/policy.rs:167（瞬态事件）、
tui/src/history_cell/plans.rs:169-246（Updated Plan 卡片）、
tui/src/bottom_pane/status_line_setup.rs:149 + chatwidget/status_surfaces.rs:1010-1017（Tasks x/y）、
exec/src/event_processor_with_human_output.rs:340-360（exec 三态）、
core/gpt_5_2_prompt.md:290-298 + gpt_5_codex_prompt.md:23-26（提示纪律）。
