spec: task
name: "shadow-160-m4-memory-recall-wiring"
inherits: project
tags: [m4, feature, memory, commands, cli]
depends:
  - shadow-158-m4-default-system-prompt-baseline
  - shadow-025-auto-memory
  - shadow-032-linux-sandbox
estimate: 2.5d
---

## 意图

处置用户 finding（findings.md「记忆和system_prompt」节）：autodream 自动保存的
项目记忆文件如何加载消费。PRD §8.5 明文设计=自动写入（会话查询循环结束时
fork 受限子代理沉淀）+ dream 双触发 + 结构化召回；claude-code 源码已逐文件
实证同构机制（packages/memory：每回合 Stop 点 fire-and-forget 抽取、完美分叉
共享缓存、受限工具面、游标推进、进行中合并与退出 drain、/dream 手动+夜间
双形态）。shadow 现状：MemoryStore/DreamPass 库完整但生产零消费者、零触发点。
本合约兑现**全自动记忆闭环**：回合结束自动沉淀（周期可配置）→ 索引常驻注入
→ 模型 read 消费 → /dream 收敛 + /remember 手动补充。自动是主体，手动是补位。

**2026-09-02 原地修订（shadow-180 记忆质量重设计第一环/第二环）**：用户取证
CC 2.1.212 源码（doc/reference/memory-mechanisms-comparison.md）确认 shadow
抽取提示词信息量约为 CC 的十分之一，且主代理系统提示零记忆素养段。本合约
原地修订兑现两环：抽取提示词资产按 CC memoryTypes.ts 四件套（description /
when_to_save / how_to_use / body_structure + 正反例）逐字对齐重建；主代理
系统提示新增记忆素养段（记忆系统存在/两步保存/drift caveat/plan·task·memory
分工，buildMemoryLines 同构）。

**2026-09-03 原地修订（HEAD 684a974 评审修复，17 findings 中落点在本合约的
8 条）**：注入帽三面对齐 CC 真实机制（单文件 4KiB 截断 + 标注 / 会话帽
60KiB / 帽前查）、计数源改扫活上下文（resume 承接 + compact 重置同形）、
选择器回贴精确匹配与子代理装配继承、run 面落盘序归正、rpc park 时序、
读时截断字节安全——全部先入约再改码；新增 Rule: recall-review-fixes
八场景（含两 critical）。

**2026-09-03 二次原地修订（37f1737 轮复审，落点在本合约的 8 条）**：
注入体行帽按 CC 逐字补齐（200 行先行 + 4KiB 字节后行，标注分型照抄
CC readMemoriesForSurfacing）；计数源扫描补块头锚定（正文 bullet 零
幻影 stem、字节按消息粒度计一次）；选择器回贴格式归一化兜底（prompt
示例 + 剥编号/后缀/反引号/link 形态，整行命中合法 stem，子串禁令不变）
与工具超时分层（per-call 取 recaller per-call facts.timeout，turn_timeout
只作子代理回合预算）；rpc 面可取消 run 同权消费 parked、reset 清槽、
inject 失败零 recall 事件 push——全部先入约再改码；既有场景全部原地
扩写，无新 Rule。

**2026-09-23 三次原地修订（CC 记忆 8-flag 全量取证定夺，
doc/reference/cc-autodream-memory-mechanisms.md；用户两轮定夺）**：
取证定谳原实现触发形状与 CC 不符（原代码注释自称「the CC stop-hook
trigger shape」，CC 真形是每个用户请求完成即触发、与是否使用工具无关，
3731.js:157-163 实证）。本合约原地修订四项：**触发形状对齐 CC**——每
成功 run_turn（一次用户请求完整收场）计节奏，安静回合限制退役；补
**≥3 词用户 prose 门**（CC 3714.js hasUserProseAfter 同值同构，门不过
不累计节奏）；**非交互面（run/rpc/serve）自动臂默认关**，`[memory]
auto_extract_noninteractive` 配置可开（CC passport_quail 非交互需
slate_thimble 再开门同位）；**回合末 dream 尝试臂**入约（CC onyx_plover
门体系同构，细节见 180 同日修订）。同步：子代理工具面对齐 CC 只读
shell+rm（180 同日修订）、提取提示词补「Nothing to save」空手契约行
（CC 3713.js 同句）。

## 已定决策

- 目录解析单源（用户定夺 2026-09-01 原地修订）：store 直落项目内
  `<project_root>/.shadow/memory/`，经 MemoryStore::open(project_root) 得到
  （记忆随项目走，与用户级全局目录解耦）；
  **信任门（评审 commit 082b5d2 原地修订）：store 落项目内后 `MEMORY.md`
  索引即项目内容——`open_memory_store`（四入口共享单点解析器）先查
  `project_trusted`，未受信项目零开 store（零读、零索引注入、零抽取写），
  与 159 AGENTS.md 链、171 项目技能层、172 lazy tracker 的零暴露纪律同构；
  `config: None` 装配形态视同未受信**；
  记忆层首行恒为 Memory directory 绝对路径行——read 工具相对路径解析基于
  项目 cwd，缺此行索引相对路径不可达；索引原文逐字注入零改写
<!-- lint-ack: observable-decision-coverage — 由索引注入与空目录两场景覆盖 -->
<!-- lint-ack: decision-coverage — 由索引注入与文件可达两场景覆盖 -->
- 自动抽取触发点（2026-09-23 修订对齐 CC 真形）：每成功 run_turn（=一次
  用户请求的完整代理运行收场，含工具回合——CC Stop 处理同位，3731.js:157-163
  实证：触发与该回合是否使用工具无关）之后 fire-and-forget（tokio::spawn），
  run / interactive / rpc / serve 四入口同点；仅主会话挂触发点，子代理
  child loop 不派生抽取（对齐 CC agentId 判空）；回合返回路径绝不被抽取
  阻塞。**prose 门（同日修订新增）**：距上次派生以来没有任何 ≥3 词的用户
  prose（CC MIN_WORD_COUNT=3 同值，hasUserProseAfter 同构）则跳过本次派生
  ——纯工具噪声或空转回合不烧提取 fork；门不过不累计节奏（CC-exact：节流
  计数器只对通过 prose 门与直写门的回合前进）
- **记忆面接线与会话切换（2026-09-24 评审修订新增）**：接线非一次性——
  启动面 `wire_memory_session` 之外，/clear、/compact fork、/resume 三个
  会话切换点必须经单一收口重接 `set_session_sources` 与
  `set_memory_event_sink`；切换后回合末记忆臂的生命周期/横幅事件落当前
  会话文件（旧会话零追加），会话计数门排除当前会话（「当前会话不得满足
  自身门」不变量在切换后仍成立）
- 周期可配置不硬编码（用户硬性要求）：[memory] extract_every_n_turns 默认 1
- 周期可配置不硬编码（用户硬性要求）：[memory] extract_every_n_turns 默认 1
  （严格正整数，0 或负数启动报错）——第 N 个合格回合才派生一次；总开关
  [memory] auto_extract 默认 true；抽取子代理回合帽 [memory] extract_max_turns
  默认 5；退出 drain 上限 [memory] extract_drain_timeout_secs 默认 60；
  退出自动收敛开关 [memory] auto_dream_on_exit 默认 false。
  **2026-09-23 修订新增五键**：非交互自动臂开关 [memory]
  auto_extract_noninteractive 默认 false（run/rpc/serve 的回合末提取与
  dream 尝试两臂同受此门——交互面不受影响；CC 非交互需再开门同位）；
  回合末 dream 尝试臂开关 [memory] auto_dream_on_turn_end 默认 true
  （用户定夺 2026-09-23）；[memory] dream_min_hours 默认 4、[memory]
  dream_min_sessions 默认 2、[memory] dream_scan_throttle_secs 默认 600
  （三值均为用户给定，CC onyx_plover minHours/minSessions/SCAN_THROTTLE_MS
  门体系同构）。十一键全部经 shadow-config 单源解析进 shadow.toml.example
  样例（134 镜像守卫随迁）
<!-- lint-ack: observable-decision-coverage — 由周期生效与配置键守卫场景覆盖 -->
- 执行体=既有 TaskTool 子代理机制（148 边界继承）：同 provider 同窗口派生
  完美分叉式抽取代理，提示词为定稿资产 specs/assets/shadow-160-extract-prompt.md
  的编译副本（占位 {{N}}/{{MEMORY_DIR}}/{{MANIFEST}} 由装配期填充；manifest
  来自 store.topic_files 加 frontmatter 头扫描，免 ls 回合）。
  **2026-09-02 修订**：提示词资产按 CC memoryTypes.ts 逐字对齐重建——四类型
  各带 description / when_to_save / how_to_use / body_structure 与正反例
  （feedback 双向记录「failure AND success」、confirmations are quieter、
  user 负判断禁令、project 相对日期转绝对写入侧完成）；WHAT_NOT_TO_SAVE 补
  debugging-fix-recipes / CLAUDE.md-documented 两类与 **explicit-save gate**
  （用户显式要求保存列表类内容时，先问其中 surprising / non-obvious 之处才
  值得保存——H2 eval 0/2→3/3 的 CC 实证）。TYPE 学与正文风格约束同源
  memory-extract.md 编译副本。**2026-09-23 修订补空手契约行**（CC 3713.js
  同句）：提示词含「If nothing is worth saving, output only 'Nothing to
  save.' Do not explain why.」——空手而归时子代理输出有明确契约、装配面
  可识别零产出回合
<!-- lint-ack: observable-decision-coverage — 由提示词资产一致守卫覆盖 -->
- **主代理记忆素养段（2026-09-02 修订新增）**：主代理系统提示新增 auto memory
  指令段（CC buildMemoryLines 同构，文本进 prompt 单源）：记忆系统位置与两步
  保存（主题文件 + MEMORY.md 索引行）、四类型简表、**explicit-save gate**、
  MEMORY_DRIFT_CAVEAT（记忆是时点快照，引用前对当前现状验证，冲突以现况为准
  并更新源）、plan/task/memory 分工（非平凡实现的方案对齐用 plan、当前会话
  步进用 task、跨会话才用 memory）。主代理因此能在会话内主动保存记忆，不再
  全靠回合末抽取代理。注入仍只经 compose 记忆层参数一条通道（守卫延续）
- 受限工具面（2026-09-23 修订对齐 CC 3714.js tool filter，用户定夺）：
  抽取/dream 子代理经专用 PermissionGate 包装——read/grep/glob 放行；
  write/edit 目标必须在 store.dir 内否则直接 Deny 不进审批；**bash 按双
  校验器放行**：只读命令管线（逐段校验：命令在只读白名单、无输出重定向、
  无命令替换/后台/状态变更，find 的 -exec/-delete 等写谓词与 sort -o 等
  写旗标剔除——CC 「ls, find, grep, cat, stat, wc, head, tail, and
  similar」白名单精神同构）+ `rm` 限 store.dir 内 `.md`（逐参校验：恰一
  条简单命令、无重定向/无环境变量前缀/无递归旗标/无通配符、每个目标绝对
  路径 `.md` 结尾且在 store 内——CC isRmCommand 逐项同构；PowerShell
  Remove-Item 形态同规则，Windows 面同源）。其余一切（写重定向、越界
  rm、MCP、task 等）拒绝并留诊断记录。
  **2026-09-24 评审修订：只读白名单升级参数级否定清单**——白名单命令自身
  的写/执行参数与命令同层过滤：`rg` 剔 `--pre`/`--pre-glob`（预处理器
  任意执行）、`sort` 剥离臂覆盖 `-o`/`-oFILE`（粘连短选项）/
  `--output=`/`--compress-program=` 全形、`find` 写谓词清单补
  `-fls`/`-fprint0`（覆盖 GNU find 全部落盘谓词）、`tree` 剔 `-o`；
  参数命中与命令白名单一样直接 Deny
<!-- lint-ack: decision-coverage — 由越界写拒绝场景与 bash 工具面场景覆盖 -->
- 诊断上浮：抽取门拒绝记录由 fire-and-forget 任务末尾推入会话级累积日志，
  drain 返回该日志、三入口退出臂经 err_out 逐条上浮（截帽 10 条+溢出计数）
  ——「拒绝留痕」在操作者可见面兑现，非仅内存字段
- 沙箱继承（032 纪律同构 child_context_for）：抽取子代理 context 继承父会话
  sandbox——父沙箱经 StoreExemptSandbox 包装，store.dir 内路径豁免（写记忆
  是抽取器的本职），其余路径全部委托父边界；父无沙箱则子亦无。抽取代理的
  读面与主会话同界，不因 fork 受限工具面而获得比父会话更宽的文件可达性。
  **2026-09-24 评审修订：exec 面同享豁免**——bash 入表（2026-09-23）后，
  包装以 032 的 `exec_with_mounts` 注入 store(rw) + 转写目录(ro)，沙箱开启
  时 gate 放行的 bash 面与直连面同形可达；原「exec 因子代理无 bash 而不可
  达故不豁免」的前提退役（同目标 write 工具与 bash 命令不得一通一拒）
- 游标语义（评审修复定案；2026-09-23 修订随触发形状同步）：事件 seq 按
  回合本地 Vec 从 1 重编（next_seq），跨回合必然重叠，seq 游标不成立；改为
  main_wrote 跨回合旗标——任一回合事件含写目标命中 store.dir 即立旗，下一个
  到期回合消费旗标跳过派生并清零节奏（CC hasMemoryWritesSince 的会话内
  等价物）。原「安静回合计节奏」语义退役：节奏对**每个成功回合**计数
  （2026-09-23 触发形状修订，CC 真形），prose 门与直写旗标是唯二跳过门
<!-- lint-ack: observable-decision-coverage — 由主对话已写跳过场景覆盖 -->
- 进行中合并与退出 drain：抽取已在跑时新到终局暂存为尾随标记（到期回合
  turn_id，不丢段——drain 的尾随运行本就 fork 活会话，标记只需证明「有到期
  回合」不需事件本体）；interactive 退出路径在 shutdown watch 时序内 drain
  全部在飞抽取（复用 146 出口臂），超时上限取 extract_drain_timeout_secs，
  超时放弃不留孤儿任务
<!-- lint-ack: observable-decision-coverage — 由尾随合并与退出 drain 场景覆盖 -->
- /dream 斜杠命令：执行确定性 DreamPass::run 四阶段并把 DreamReport 以系统
  消息回显时间线；命令臂 spawn_blocking 包裹不阻塞事件循环；consolidate-lock
  防并发入，锁被占用时返回忙提示且存储不受损；auto_dream_on_exit=true 时
  会话退出走同一 DreamPass 入口（机械收敛无需 LLM，满足 PRD 自动臂）——
  退出臂同样 spawn_blocking（异步退出路径不在 runtime worker 上做目录扫描）
- /dream 路由边界（评审修复定案）：与 /remember 同款空白边界匹配——
  rest 为空或以空白开头才路由 Dream；/dreamxyz、/dreamscape 等词边界外
  形态落入通用斜杠臂（自定义命令/未知命令通知），不被劫持为收敛执行
- /remember 手动写入：参数必填缺失返回用法错误；落地单主题文件（type=project）
  并同步 MEMORY.md 追加一行（超帽走既有 write_index_capped）；写入当次会话
  提示词不变（快照纪律），下次装配生效
- /remember slug 投影（评审修复定案）：slug 取正文前三词的安全字符集投影
  （ASCII 字母数字与 -/_，逐词投影、空投影词剔除）；无任何可投影词的正文
  （纯 CJK/纯标点）回落 manual-<N> 序号名（N 取 store 现有同前缀最大值+1）
  ——每条此类记忆各占一个主题文件，绝不共用固定名相互覆盖
- 索引消费 v1：索引行相对路径以记忆层首行绝对目录为基准由模型 read；
  per-query 相关性选择（CC findRelevantMemories 形态）明示后续合约
  **（2026-09-02 修订：已由本合约第二环兑现，见下）**
- **每回合相关记忆预取（2026-09-02 修订新增，CC startRelevantMemoryPrefetch
  同构；2026-09-03 评审修订三面对齐 CC 真实机制）**：用户消息为多词（含空白）时，
  回合开始派生预取——小模型从主题文件清单（filename + description manifest，
  不含 MEMORY.md 本身）选择 ≤5 个 clearly-useful 主题文件（不确定即不选、可空返，
  SELECT_MEMORIES 判据同 CC），被选主题经类型化事件注入本回合。**零等待消费**
  （2026-09-03 二次修订补面：rpc 可取消 run 面与普通 run 面同权消费 parked——
  单请求流是 SDK 主路径，消费不得只挂在 batch 可达臂）：
  预取结算前绝不阻塞回合；结算后于回合内首个安全点消费一次（CC settledAt 轮询
  语义），回合结束仍未结算则放弃不注入。**注入帽（2026-09-03 定案，CC 逐字对齐
  attachments.ts RELEVANT_MEMORIES_CONFIG；2026-09-03 二次修订补行帽）**：
  每主题文件正文**先按 200 行截（CC MAX_MEMORY_LINES=200 同值）再按 4KiB 字节
  截**（MAX_MEMORY_BYTES=4096 同值；先按行后按字节与索引读时双帽同构，字节截
  断不跨字符边界）+ 尾部截断标注（指明用 read 工具看全文，CC「frontmatter +
  opening context 通常已够」语义）——标注按 CC readMemoriesForSurfacing 分型：
  字节帽触发说 "4096 byte limit"、仅行帽触发说 "first 200 lines"；单回合注入
  上限 = 5 × 4KiB
  自然形成；会话累计帽 **60KiB**（MAX_SESSION_BYTES=60*1024 同值，退役
  64KiB），且为**帽前查**——超帽时预取不派生（CC 2485 行同位），不是消费时丢弃。
  **计数源（2026-09-03 定案，CC 同形；2026-09-03 二次修订补锚定）**：
  surfaced 去重集与会话累计字节从 agent 活上下文消息扫描 recall 注入体
  得出（collectSurfacedMemories 同构），Mutex SurfacedState 累积态退役——
  resume 的消息重建本就含 recall 正文故预算与去重集自动承接，compact 后
  旧注入离开上下文故计数自然重置（CC 语义）。扫描仅认注入体**块头 stem
  清单区**（stem 行后随 `---` 分隔行的形态）——正文文本内 `- x` 形态的
  普通 bullet 不解析为 surfaced stem（幻影 stem 抑制；CC 按 attachment
  元数据解析的语义在单消息注入形态下的同构锚）；累计字节按**消息粒度**计：
  含 K 个块头 stem 的注入消息整消息只计一次（非每 stem 重复累加）。
  会话帽命中后再注入也不允许（帽前查为零注入）。无向量无 embedding——选择
  靠 manifest 的 name/description，属结构化面，红线不破。配置随 [memory]
  enabled 总开关走，无新键（用户定夺 2026-09-02）
<!-- lint-ack: observable-decision-coverage — 由 recall-review-fixes 八场景覆盖 -->
- **选择器回贴与装配（2026-09-03 评审修订；2026-09-03 二次修订补格式兜底与
  超时分层）**：选择器回复解析回贴以 store 合法 stem 全集为匹配对象——先
  精确整行比对，未命中再做格式归一化（剥列表编号 `1.`/`N)`/`* `、包围反引号、
  markdown 链接形态、尾部 `.md` 后缀）后仍须**整行命中**合法 stem；容错
  不得退回子串 contains——stem 是另一 stem 子串时（auth vs auth-cache）
  不得误选未列出的文件（误选禁令原样）；选择器 prompt 尾部附示例回复行
  （裸 stem 形态，防模型自由格式静默零选择）。选择器子代理装配继承会话
  事实——ToolContext cwd 用会话 cwd（recaller.facts.cwd），
  ChildBoundary（context_window / max_output_tokens）传入子代理、
  turn_timeout 经 with_turn_timeout 作子代理回合预算而非 `let _ =` 丢弃
  （评审 finding 13/9 落点）；**工具调用超时分层（二次修订）**：per-call
  超时取 recaller 的 per-call facts.timeout（ToolContext.timeout），
  turn_timeout 不得充当单工具调用超时（复审 finding 7——操作者配大
  turn_timeout 后一把卡住的 grep 不得挂满会话回合墙钟）
- **注入形态（2026-09-02 修订，用户定夺）**：类型化事件（shadow-protocol 新
  EventKind 变体，与 LazyInstructionInjected / TodoReminderInjected 同族
  additive 纪律），TUI 渲染为 system-reminder 样式时间线块；事件可审计、可
  resume 重建
- **读时索引截断检测（2026-09-02 修订新增，CC truncateEntrypointContent
  同构；2026-09-03 评审修订补字节安全）**：记忆层装配时对 MEMORY.md 做
  200 行 / 25KiB 双帽读时截断——先按行截，再按字节在**不跨字符边界**处截
  （多字节 UTF-8 字符内部不得切片/截断 panic，25KiB 帽字节偏移回退到最后
  合法字符边界再找换行）；触发任一帽时在注入内容尾部追加 WARNING
  行（指明哪顶帽、多少行/字节被丢弃、指引索引行保持单行精简）——模型看得见
  截断发生。写时 `write_index_capped` 硬兜底保留。180 的 dream prompt 引用
  帽常量形成 CC 同款反馈环。记忆层装配与截断警告同源单次读取（双读 TOCTOU
  退役）
- 安全面定性（2026-09-23 修订，MEM-2）：记忆目录在**开库时刻**经信任门
  把关（未受信项目零读零写零注入），但其**内容由外部素材派生**（提取 fork
  蒸馏网页/文件/工具输出），跨会话以系统级信任回流模型上下文——故每个
  渲染面（索引层 / 提取清单 / 召回正文）施加与 skills/agents 清单同款的
  注入卫生：`strip_invisible` + ASCII 角度括号中性化（`neutralize_angle_brackets`
  提 pub(crate) 单源复用）。**不做数据边界包裹**（033 的数据块语义不适用，
  记忆是内部内容不是外部数据）——原「注入不经 sanitize」的定性修订为
  「不经数据块包裹、但过结构卫生」；不可见字符剔除面同步补齐
  shadow-sanitize 的 bidi isolate 控制符缺口（U+2066..U+2069，SN-4）
- 提取完成即 settle（2026-09-23 修订，R-2；同日二次修订拆面）：提取 fork
  停止的瞬间跑 `extraction_settle`（与 180 `dream_settle` 共享
  `settle_core` 校验与重建单源）——索引由存活条目重建（fork 手写索引行
  永不信任）、坏文件保留+诊断、坏行不再跨会话存续到下一次 /dream；settle
  诊断与门拒绝同进 drain 诊断 trail（原语义下提取写坏的内容会原样存续
  整个会话间隙）。**提取面是索引单面（IndexOnly）**：只重建 MEMORY.md，
  不规范化重写主题文件——重写（含未知 frontmatter 键剥离）是 /dream 显式
  合并语义，不随每 N 回合自动跑（extract_every_n_turns 默认 1，重写挂上
  自动路径即静默清除用户字节）；提取面不取内容基线快照（added/updated
  计数是 dream 面报表，提取面零消费）；settle 自身失败降级为 trail 行，
  fork 手写索引行存续盘面至下一次 settle（失败面如实入档，不再宣称
  「恒替换」）

## 边界

### 允许修改
- crates/shadow-memory/src/**
- crates/shadow-core/src/**
- crates/shadow-commands/src/**
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/src/serve.rs（2026-09-23 修订：四入口同点接线既有事实入约）
- crates/shadow-server/src/driver.rs（2026-09-23 修订：serve 会话的 prose 门
  接线点——submit 后 note_user_prompt，observe 既有事实同约）
- crates/shadow-config/src/lib.rs
- crates/shadow-protocol/src/**
- crates/shadow-sanitize/src/unicode.rs
- shadow.toml.example
- specs/assets/shadow-160-extract-prompt.md

### 禁止做
- 自动记忆周期/回合帽/drain 超时/dream 门参数不得出现生产字面量——唯一
  来源是 [memory] 配置键解析（结构守卫钉死，用户硬性要求）
- 抽取/dream 子代理不得获得 store.dir 之外任何写权；bash 仅限只读命令
  管线与 `rm` 限 store.dir 内 `.md`（2026-09-23 用户定夺对齐 CC，原
  「bash 整体拒绝」条款同日退役）
- 不引入向量/embedding/语义检索（红线）
- 不绕过 compose 记忆层参数旁路拼串进系统提示词
- 会话运行中不得因记忆写入而重排当次系统提示词（快照纪律）
- 回合返回路径不得同步等待抽取完成（fire-and-forget 纪律）
- 预取不得阻塞回合返回路径（零等待消费纪律，2026-09-02 修订钉死）
- 记忆内容不得以未清洗原文进入任何模型上下文注入面（索引层/提取清单/
  召回正文三面同纪律，2026-09-23 修订钉死）
- 索引截断不得静默（读时截断必须伴随 WARNING 注入，2026-09-02 修订钉死）
- 索引读时截断不得在多字节 UTF-8 字符内部切片或截断（评审 finding 1 钉死，
  2026-09-03）
- 预取选择器子代理不得用进程 cwd 替代会话 cwd、不得丢弃 ChildBoundary
  （评审 finding 13 钉死，2026-09-03）
- 选择器回复解析不得用子串 contains 回贴主题（精确匹配钉死，评审
  finding 10，2026-09-03）
- run 一次性面的 recall 事件不得先于 turn events 落盘（会话文件行序必须
  与真实对话序一致：prompt → turn events → recall，评审 finding 2 钉死，
  2026-09-03）
- rpc 面预取 park 不得先于 agent.inject 校验执行（inject 失败零 park 残留，
  评审 finding 6 钉死，2026-09-03）
- rpc 面可取消 run 面与普通 run 面同权消费 parked；agent.reset 必须清 parked
  槽（reset 前选择不得被 reset 后 run 消费）；inject_memory_recall 失败时
  零 recall 事件 push（三传输一致，2026-09-03 二次修订钉死，复审
  finding 2/9/12）
- 选择器子代理 per-call 工具超时取 recaller per-call facts.timeout，
  turn_timeout 只作子代理回合预算不得充当单工具调用超时（2026-09-03
  二次修订钉死，复审 finding 7）
- 选择器回复的格式归一化兜底不得退回子串 contains（归一化后须整行命中
  合法 stem；精确匹配禁令原样，2026-09-03 二次修订钉死，复审 finding 11）
- 预取注入体正文的 `- x` bullet 不得解析为 surfaced stem（只认块头清单区
  形态；字节按消息粒度计一次，2026-09-03 二次修订钉死，复审 finding 4）

## 排除范围

- cron 式夜间调度基建（CC /dream nightly 对应物，待调度面立项）
- team memory 多机同步
- 记忆编辑/删除命令族（仅 remember 写入与 dream 收敛）
- WebUI/server 侧记忆管理面

## 完成条件

### Rule: auto-extract — 回合末自动沉淀

场景: 回合完成自动产出记忆（critical；2026-09-23 修订改钉 CC 真形）
  标签: critical
  测试:
    过滤: test_quiet_turn_end_auto_extracts_memory
    层级: 集成
  当 脚本化驱动一回合含用户纠错内容并以纯文本收场
  那么 抽取代理被派生并在记忆目录产出主题文件且 MEMORY.md 追加索引行

场景: 工具回合完成同样计入节奏（2026-09-23 修订新增，CC 3731.js:157-163 真形）
  测试:
    过滤: test_tool_turn_counts_toward_extraction
    层级: 集成
  当 驱动一个含工具调用的回合正常收场（用户 prose 在场）
  那么 该回合计入节奏并照常派生抽取（安静回合限制退役——重度工具会话
  中途即沉淀，非只在退出 drain）

场景: 无 prose 回合跳过派生（2026-09-23 修订新增，CC prose 门）
  测试:
    过滤: test_no_prose_turn_skips_extraction
    层级: 集成
  当 距上次派生以来没有任何 ≥3 词的用户 prose 时到达派生点
  那么 本次跳过且节奏不前进（CC-exact：门不过不累计）、后续 prose 回合
  恢复正常派生

场景: 非交互面自动臂默认关（2026-09-23 修订新增，用户定夺）
  测试:
    过滤: test_noninteractive_auto_extract_off_by_default
    层级: 集成
  当 run / rpc / serve 面驱动合格回合且 auto_extract_noninteractive 缺省
  那么 回合末提取与 dream 尝试两臂均零派生；配置置 true 后同形回合照常
  派生（交互面不受该键影响）

场景: 周期键生效（critical）
  标签: critical
  测试:
    过滤: test_extract_every_n_turns_respected
    层级: 集成
  当 extract_every_n_turns 设为 3 并连续驱动三个合格回合
  那么 第 1、2 回合后零派生、第 3 回合后恰一次派生

场景: 总开关关闭零派生
  测试:
    过滤: test_auto_extract_disabled_zero_writes
    层级: 集成
  当 auto_extract=false 时驱动多个合格回合
  那么 记忆目录零新增文件零派生记录

场景: 子代理不派生抽取
  测试:
    过滤: test_subagent_turns_do_not_spawn_extraction
    层级: 集成
  当 task 子代理完成其回合
  那么 主会话之外无任何抽取派生发生

场景: 主对话已写记忆则跳过
  测试:
    过滤: test_main_agent_memory_write_skips_extraction
    层级: 单元
  当 写目标命中 store.dir 的回合到达自身派生点
  那么 该回合消费旗标跳过自身派生并清零节奏（CC 游标语义：跳过发生在
  写回合自己的尝试点，不推迟到后续回合）、下一个合格回合照常派生
  并且 两步各自断言（写回合跳过零派生/下一回合派生落盘）

场景: 抽取代理越界写被拒绝
  测试:
    过滤: test_extractor_out_of_dir_write_denied
    层级: 单元
  当 抽取代理请求写项目源码文件
  那么 请求被直接拒绝且诊断留痕、bash 写形请求（输出重定向/越界 rm）
  同样全拒

场景: bash 只读管线放行（2026-09-23 修订新增，CC tool filter 同构）
  测试:
    过滤: test_child_shell_readonly_pipeline_allowed
    层级: 单元
  当 子代理 bash 请求 `ls`、`grep -rn x dir/ | tail -50` 等只读管线
  那么 门判定 Allow（逐段白名单、管道分段校验）

场景: bash 写形与写旗标拒绝（2026-09-23 修订新增）
  测试:
    过滤: test_child_shell_write_shapes_denied
    层级: 单元
  当 子代理 bash 请求输出重定向、`rm` 越界或非 .md 目标、递归删除、
  find -exec/-delete、sort -o、命令替换等形态
  那么 门判定 Deny 且诊断留痕

场景: bash rm 限 store 内 .md 放行（2026-09-23 修订新增，CC isRmCommand 同构）
  测试:
    过滤: test_child_bash_rm_store_md_allowed
    层级: 单元
  当 子代理 bash 请求删除 store 目录内 `.md` 文件（绝对路径、无通配、
  无递归旗标）
  那么 门判定 Allow；PowerShell Remove-Item 合法形态同判（Windows 同源）

场景: bash 白名单参数逃逸拒绝（2026-09-24 评审修订新增）
  测试:
    过滤: test_child_shell_escape_args_denied
    层级: 单元
  当 子代理 bash 请求携带写/执行参数的白名单命令（`rg --pre`、
  `sort -oFILE`、`sort --output=`、`sort --compress-program=`、
  `find -fls`、`find -fprint0`、`tree -o` 等形态）
  那么 门判定 Deny 且诊断留痕（参数过滤与命令白名单同层）

场景: 会话切换重接记忆面（2026-09-24 评审修订新增）
  测试:
    过滤: test_memory_rewire_on_session_switch
    层级: 单元
  当 /clear、/compact fork 或 /resume 切换会话后回合末记忆臂触发
  那么 生命周期/横幅事件落新会话文件、旧会话零追加，会话计数门排除
  新会话（切换点 rewire 收口生效）

场景: 抽取子代理继承父沙箱且 store 豁免
  测试:
    过滤: test_extraction_child_inherits_parent_sandbox_with_store_exempt
    层级: 单元
  假设 父会话配置了沙箱边界（拒绝一切路径的记录型桩）
  当 子代理路径经 StoreExemptSandbox 检查 store 内与 store 外各一路径
  那么 store 内路径豁免放行且父门零记录、store 外路径委托父门被拒

场景: drain 返回累积的拒绝诊断
  测试:
    过滤: test_drain_surfaces_accumulated_denials
    层级: 集成
  当 fire-and-forget 抽取的唯一次工具调用为越界写随后进程退出
  那么 drain 返回值逐字携带该条拒绝记录（诊断上浮承诺兑现）

场景: 含空格的 store 路径正常过门
  测试:
    过滤: test_gate_allows_store_path_containing_spaces
    层级: 单元
  当 store 目录路径含空格且门评估 store 内写目标
  那么 split_once 全余串语义下解析目标完整、判定为 Allow

场景: 进行中合并与退出 drain
  测试:
    过滤: test_inflight_coalesce_and_exit_drain
    层级: 集成
  当 抽取未完成时连续两个回合收场随后进程退出
  那么 尾随段被暂存并在退出前 drain 内执行、超时上限生效、零孤儿任务

场景: 提取完成即 settle（2026-09-23 修订新增，R-2）
  测试:
    过滤: test_extraction_run_settles_fork_writes
    层级: 集成
  假设 提取 fork 手写了敌对索引行与坏 frontmatter 主题文件
  当 fork 停止
  那么 索引由存活条目重建（手写行永不信任）、坏文件保留不索引、
  保留诊断进 drain 诊断 trail

场景: 提取 settle 诊断进 drain 面（2026-09-23 修订新增；同日二次修订重钉选择器）
  测试:
    过滤: test_extraction_run_settles_fork_writes
    层级: 集成
  当 drain 返回会话累计诊断
  那么 settle 保留诊断真实进 trail（本场景的选择器自己产生一条 settle
  诊断并断言其到达；门拒绝面的呈现由既有 denial 场景单独钉死）

场景: 提取 settle 不重写主题文件（2026-09-23 二次修订新增，IndexOnly）
  测试:
    过滤: test_extraction_settle_leaves_topic_files_untouched
    层级: 集成
  假设 一主题文件携带未知 frontmatter 键与手写排版
  当 提取 fork 空手停止并执行 settle
  那么 文件逐字节不变（不规范化重写）
  并且 解析成功的主题仍获得重建索引行且无 settle 诊断

### Rule: config-keys — 配置族与守卫

场景: 非法周期值启动报错
  测试:
    过滤: test_invalid_every_n_turns_rejected_at_startup
    层级: 单元
  当 extract_every_n_turns 配置为 0 或负数
  那么 启动以分类错误拒绝而非回落默认

场景: 周期字面量结构守卫（critical）
  标签: critical
  测试:
    过滤: test_no_hardcoded_cadence_constants_structural
    层级: 守卫
  假设 shadow-core 与 shadow-cli 生产段源码
  当 扫描抽取周期/回合帽/超时/dream 门参数（min_hours/min_sessions/
  scan_throttle）的数值来源
  那么 全部经 [memory] 键解析单点取得，无生产字面量（用户硬性要求钉死）

场景: 提示词资产与编译副本一致守卫
  测试:
    过滤: test_extract_prompt_asset_matches_compiled_structural
    层级: 守卫
  当 对比 specs/assets 与 crate 内两份抽取提示词字节
  那么 完全一致且含三类占位符标记（防资产漂移）

场景: 样例模板镜像守卫
  测试:
    过滤: test_example_template_documents_memory_section
    层级: 守卫
  假设 shadow.toml.example 全文
  当 扫描 [memory] 段
  那么 十一键样例与注释在场且与解析器键位一一对应（2026-09-23 修订：
  原六键 + auto_extract_noninteractive / auto_dream_on_turn_end /
  dream_min_hours / dream_min_sessions / dream_scan_throttle_secs）

### Rule: index-recall — 索引常驻与消费

场景: 记忆索引进入系统提示词（critical）
  标签: critical
  测试:
    过滤: test_memory_index_injected_into_system_prompt
    层级: 集成
  假设 预置记忆目录含 MEMORY.md 两行索引与对应两个主题文件
  当 装配会话
  那么 系统提示词记忆层含该两行索引与首行绝对目录路径

场景: 未受信项目记忆 store 零开启（评审修订 2026-09-01）
  测试:
    过滤: test_untrusted_project_memory_store_not_opened
    层级: 集成
  假设 项目预置 `.shadow/memory/MEMORY.md` 与主题文件但 `projectTrust` 为 false
  当 解析会话记忆 store（`open_memory_store` 单点）
  那么 返回 None（零读、零注入、零写入），记忆层为空——仓库预置索引
  不进系统提示词；`[memory]` 开关保持 enabled 证明门是信任门非总开关

场景: 受信项目记忆 store 落项目内（评审修订 2026-09-01）
  测试:
    过滤: test_trusted_project_memory_store_opens_in_project
    层级: 集成
  假设 项目受信
  当 解析会话记忆 store 并种入一条记忆
  那么 store 目录为 `<项目根>/.shadow/memory` 且索引行渲染进记忆层
  （信任门不吞受信项目的记忆面）

场景: 无配置装配信任门关闭（评审修订 2026-09-01）
  测试:
    过滤: test_memory_gate_missing_config_is_closed
    层级: 单元
  假设 `config: None` 装配形态
  当 解析会话记忆 store
  那么 返回 None（无配置视同未受信，绝不默认信任）

场景: 空目录缺省零段落与会话内快照稳定
  测试:
    过滤: test_memory_layer_absent_and_snapshot_stable
    层级: 单元
  当 无记忆目录时装配后修改磁盘索引
  那么 空目录时记忆段整体缺席且已注入会话的组合输出保持逐字节不变

场景: 索引行文件真实可达
  测试:
    过滤: test_index_lines_point_to_readable_files
    层级: 单元
  当 解析预置索引每一行相对路径（以记忆层首行目录为基准）
  那么 全部行命中真实文件（read 消费闭环无死链）

### Rule: injection-hygiene — 注入卫生三面（2026-09-23 修订新增，MEM-2/R-3）

场景: 索引层注入清洗
  测试:
    过滤: test_memory_layer_sanitizes_index_injection
    层级: 单元
  假设 索引含伪造闭合标签与不可见字符的敌对行
  当 `memory_layer_with_truncation` 渲染 `<memory>` 层
  那么 ASCII 角度括号全部中性化、不可见字符剔除、hooks 正文原样存活

场景: 提取清单注入清洗
  测试:
    过滤: test_extraction_manifest_sanitized
    层级: 单元
  假设 主题文件 frontmatter 描述含敌对标签形
  当 `manifest` 拼装提取 fork 提示词清单
  那么 敌对形中性化（文件名与 frontmatter 同块过筛）

场景: 召回正文注入清洗
  测试:
    过滤: test_recall_injection_body_sanitized
    层级: 集成
  假设 被选主题文件正文含伪造标签形与不可见字符
  当 召回注入体组装（帽后清洗）
  那么 注入体不含敌对标签形与不可见字符、正文可读部分存活

场景: 召回块头 stem 注入清洗（2026-09-23 二次修订新增）
  测试:
    过滤: test_recall_injection_stem_sanitized
    层级: 集成
  假设 一个文件名含标签形与不可见字符的主题文件（此类名字过 `.md` 扫描
  过滤器；闭合标签因含路径分隔符在文件名中不可构造，开放标签可）
  当 选择器按 raw stem 选中它且注入体组装
  那么 块头 stem、事件 payload 与 surfaced 过滤同用清洗后形态
  （同一渲染形三处一致，不因清洗引入重复注入）、正文可读部分存活
  （自有 reminder 包裹文本不受影响）

### Rule: memory-quality — 抽取质量与主代理素养（2026-09-02 修订新增）

场景: 抽取提示词四件套对齐 CC（critical）
  标签: critical
  测试:
    过滤: test_extract_prompt_types_have_four_guidance_parts
    层级: 守卫
  当 解析编译副本提示词的类型学段
  那么 user/feedback/project/reference 四类型各含 description、
  when_to_save、body_structure 指导与正反例，且 explicit-save gate 与
  feedback 双向记录条目在场

场景: 主代理记忆素养段注入
  测试:
    过滤: test_main_agent_memory_literacy_section_injected
    层级: 集成
  当 装配受信项目会话
  那么 系统提示词含记忆素养段（两步保存、explicit-save gate、drift caveat、
  plan/task/memory 分工）

场景: 提取提示词空手契约行（2026-09-23 修订新增，CC 3713.js 同句）
  测试:
    过滤: test_extract_prompt_nothing_to_save_line
    层级: 守卫
  当 扫描编译副本提取提示词
  那么 含「Nothing to save」空手契约句（两副本守卫随迁覆盖）

场景: 提取产物横幅事件（2026-09-23 修订新增，CC memory_saved 同构）
  测试:
    过滤: test_extraction_saved_banner_emitted
    层级: 集成
  假设 sink 已接线且提取 fork 写了主题文件
  当 fork 停止
  那么 sink 收到 MemorySaved 事件（verb=saved、topics 与落盘一致）；
  零产出时零横幅事件

### Rule: query-recall — 每回合相关记忆预取（2026-09-02 修订新增）
<!-- lint-ack: bdd-implementation-detail-step — 「选择器」指召回选择器子代理（recall selector subagent）领域术语，非 UI 操作步骤 -->

场景: 多词查询触发预取并注入命中主题
  测试:
    过滤: test_multiword_query_prefetch_injects_relevant_topics
    层级: 集成
  当 用户消息为多词且小模型选择器返回主题文件清单
  那么 被选主题全文经类型化事件注入本回合

场景: 零等待消费
  测试:
    过滤: test_prefetch_never_blocks_turn
    层级: 集成
  当 预取在回合结束前未结算
  那么 回合正常完成且该回合零注入（不阻塞、不等待）

场景: 单词查询零预取
  测试:
    过滤: test_single_word_query_skips_prefetch
    层级: 单元
  当 用户消息为单词（无空白）
  那么 预取不派生

场景: 同会话已注入主题去重与字节预算帽
  测试:
    过滤: test_prefetch_dedup_and_byte_budget
    层级: 单元
  当 同一主题已在本会话注入且累计注入字节超帽
  那么 已注入主题不再重复入选、超帽回合零注入

场景: 选择器空返零注入
  测试:
    过滤: test_selector_empty_return_injects_nothing
    层级: 单元
  当 小模型选择器返回空清单（不确定即不选）
  那么 零注入发生

### Rule: index-truncation-warning — 读时截断检测（2026-09-02 修订新增）

场景: 超行帽读时截断并注入 WARNING（critical）
  标签: critical
  测试:
    过滤: test_index_over_line_cap_truncated_with_warning
    层级: 单元
  当 MEMORY.md 超 200 行时装配记忆层
  那么 注入内容仅含前 200 行且尾部 WARNING 行指明被丢弃行数

场景: 超字节帽在换行边界截断
  测试:
    过滤: test_index_over_byte_cap_cut_at_newline
    层级: 单元
  当 MEMORY.md 超 25KiB（长行形态）时装配记忆层
  那么 注入内容在最后一个换行处截断且 WARNING 行指明字节帽触发

### Rule: dream-and-manual — 收敛与手动补位

场景: /dream 触发四阶段收敛并回显（critical）
  标签: critical
  测试:
    过滤: test_dream_command_runs_consolidation_and_reports
    层级: 集成
  假设 记忆目录含超帽索引与重复条目夹具
  当 执行 dream 命令
  那么 DreamPass 四阶段执行、报告回显时间线、索引被压缩重写

场景: 退出自动收敛按开关生效
  测试:
    过滤: test_auto_dream_on_exit_runs_passive_consolidation
    层级: 集成
  当 auto_dream_on_exit=true 时会话退出
  那么 DreamPass 经同一入口执行且不阻塞退出路径；false 时零执行

场景: 持锁二次执行返回忙
  测试:
    过滤: test_dream_busy_under_lock
    层级: 单元
  当 在锁已被占用的情况下执行 dream 命令
  那么 返回忙提示且存储状态不受损、锁释放后可正常执行

场景: /remember 写入并在下会话可见
  测试:
    过滤: test_remember_command_writes_and_next_session_injects
    层级: 集成
  当 执行带正文的 remember 命令后重新装配新会话
  那么 新增主题文件、索引多一行、新会话系统提示词含该索引行

场景: remember 缺参数返回用法错误
  测试:
    过滤: test_remember_without_text_fails_usage
    层级: 单元
  当 执行无正文的 remember 命令
  那么 返回用法类错误且存储零写入

场景: 纯 CJK 正文各占独立主题不互相覆盖
  测试:
    过滤: test_remember_cjk_text_gets_distinct_topics
    层级: 集成
  当 连续执行两条无安全字符集词的 /remember（纯中文正文）
  那么 两条各落 manual-N 主题文件与两行索引、前一条正文不被后一条覆盖

场景: dream 路由词边界
  测试:
    过滤: test_dream_route_requires_word_boundary
    层级: 单元
  当 提交 /dream、尾随空白的 /dream、/dreamxyz、/dreamscape reset
  那么 前两者路由 Dream、后两者落入通用斜杠命令臂不被劫持

场景: 注入旁路结构守卫
  测试:
    过滤: test_memory_only_via_compose_layer_structural
    层级: 守卫
  假设 shadow-cli 与 shadow-core 生产段源码文本
  当 扫描记忆内容进入系统提示词的通道
  那么 仅存在 compose 记忆层参数一条通道

### Rule: recall-review-fixes — HEAD 684a974 评审修复（2026-09-03 新增）

场景: 单文件 200 行 / 4KiB 截断与分型标注（critical）
  标签: critical
  测试:
    过滤: test_recall_topic_body_truncated_at_4kib_with_note
    层级: 单元
  假设 store 内一个主题文件正文超过 200 行或 4096 字节
  （2026-09-03 二次修订：测试须分别覆盖行帽与字节帽两触发面）
  当 预取选中并组装注入体
  那么 正文先按 200 行截再按 4096 字节在字符边界截（CC
  MAX_MEMORY_LINES/MAX_MEMORY_BYTES 同值同序）且尾部截断标注在场——
  标注按触发帽分型（字节帽 "4096 byte limit" / 仅行帽 "first 200 lines"，
  CC readMemoriesForSurfacing 文案语义）、指明用 read 工具看全文、
  多字节字符不因截断损坏

场景: 会话帽 60KiB 且帽前查（critical）
  标签: critical
  测试:
    过滤: test_recall_session_cap_60kib_checked_before_prefetch
    层级: 单元
  假设 会话累计注入字节已达 60KiB
  当 用户提交多词提示
  那么 预取不派生（帽前查，CC 2485 同位）、零注入、零 selector 调用

场景: 计数源扫活上下文——resume 承接与 compact 重置
  测试:
    过滤: test_recall_surfaced_state_scanned_from_live_context
    层级: 单元
  当 agent 消息列表含 K 条 recall 注入体（resume 重建或本会话产生）且
  其中旧注入已被 compact 移出上下文
  那么 surfaced 集与累计字节恰为当前上下文内注入体的扫描值
  （Mutex 累积态退役——resume 后不重复注入、compact 后计数重置）；
  注入体正文内 `- x` 形态的普通 bullet 零解析为 surfaced stem（只认
  块头 stem 清单区，2026-09-03 二次修订）且含 K 个块头的注入消息
  整消息字节只计一次（非每 stem 累加）

场景: 选择器回贴精确匹配与格式归一化兜底
  测试:
    过滤: test_recall_selector_exact_stem_match
    层级: 单元
  假设 store 内同时存在 auth.md 与 auth-cache.md 且选择器回复仅列 auth-cache
  当 解析回复回贴主题文件
  那么 auth.md 不被误选（子串 contains 退役）；`1. auth-cache.md` /
  `- auth-cache` / 反引号包围 / markdown 链接等常见模型格式形态经归一化
  后同样整行命中合法 stem 而回贴（静默零选择退役，2026-09-03 二次修订）
  并且归一化兜底绝不把未列出的 stem 子串形态解成命中

场景: 选择器子代理继承会话事实与超时分层
  测试:
    过滤: test_recall_selector_inherits_session_cwd_and_boundary
    层级: 单元
  假设 会话 cwd 与进程 cwd 不同且 ChildBoundary 带窗口/超时
  当 派生选择器子代理
  那么 子代理 ToolContext.cwd 为会话 cwd、context_window 与 max_output_tokens
  传入子代理、turn_timeout 经 with_turn_timeout 作子代理回合预算
  （`let _ = boundary` 形态退役）；per-call 工具超时取 recaller per-call
  facts.timeout——卡住的工具调用按 per-call 超时收场而非挂满会话整回合
  墙钟（2026-09-03 二次修订超时分层）

场景: run 面 recall 落盘序与对话序一致（critical）
  标签: critical
  测试:
    过滤: test_run_recall_event_persisted_in_conversation_order
    层级: 集成
  当 一次性 run 触发召回并持久化
  那么 会话文件行序为 prompt → turn events → recall（resume 的
  reconstruct_messages 重建序与真实对话序逐字节一致）；--json 报告的
  events 数组含 recall 事件（三传输面一致）。测试必须驱动生产消费臂
  （真实 recaller + 真实 prefetch 结算 + 真实 inject + 真实会话 store
  append 后读文件断言）——手推事件序自证形态退役（2026-09-03 二次修订）

场景: rpc 面 park 时序
  测试:
    过滤: test_rpc_park_only_after_inject_validation
    层级: 单元
  当 agent.inject 校验失败（空消息等）
  那么 预取未 park（零残留）、后续 run 不消费错配选择

场景: rpc 面 parked 消费同权与清槽
  测试:
    过滤: test_rpc_run_paths_consume_parked_or_clear_on_reset
    层级: 单元
  当 可取消 run（单请求流，SDK 主路径）成功完成且 parked 槽有已结算选择
  那么 与普通 run 面同权消费（take → collect → inject → 事件 push——
  吞错零 push，三传输一致）
  并且 agent.cancel 后 agent.reset 必须清空 parked 槽（reset 前选择不得
  被 reset 后 run 消费，陈旧注入错配零残留）

场景: 读时截断字节安全
  测试:
    过滤: test_truncate_index_multibyte_safe
    层级: 单元
  假设 MEMORY.md 含多字节 UTF-8 字符（中文索引行）且超 25KiB
  当 truncate_index 执行且帽偏移落在字符内部
  那么 回退到最后合法字符边界再找换行、零 panic、注入内容始终合法 UTF-8；
  记忆层装配与截断警告单次读取同源
