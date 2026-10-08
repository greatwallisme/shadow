spec: task
name: "shadow-158-m4-default-system-prompt-baseline"
inherits: project
tags: [m4, feature, core, prompt, cli, done]
depends:
  - shadow-005-m1-context-and-cache
estimate: 1.5d
---

## 意图

处置用户 finding（findings.md「记忆和system_prompt」节）：shadow 没有内置默认
prompt，agent 无法可靠工作。源码实证（2026-08-24）：全仓库生产代码不存在一条
内置系统提示词——未配置 `[project] instructions` 时 system prompt 为空，模型
拿不到身份、工具纪律与验证纪律。参考项目已补课实证：codex 以编译期静态 md 承载
章节化基线（identity/personality/AGENTS.md spec/task execution/validating），
pi 以动态组装器注入实时工具表与 cwd 尾注并按 `<project_instructions>` 分段包
裹项目文件，claude-code 按 CLI/SDK 形态切换提示词前缀。本合约建立 shadow 的
基线提示词（综合三家、适配自身工具集）并把系统提示词装配收敛为单源组合函数，
为 AGENTS.md 层（159）与记忆层（160）预留参数位。

## 已定决策

- 单源组合函数：shadow-core 新增 prompt 模块
  `compose_system_prompt(layers) -> String`，层序固定且逐字节稳定——基线 ⊕
  全局/配置指令（既有 apply_project_instructions 内容并入此层）⊕ AGENTS.md 集
  （159 接入的预留参数，发现范围=git root→cwd 链三层）⊕ 记忆索引（160 接入的
  预留参数）⊕ skills 清单（171 接入的预留参数）⊕ 环境尾注（工作目录+日期）；
  同输入重复组合输出完全相等（缓存前缀第一法则 §7.1）。整体构成三层上下文
  结构的第一层「稳定前缀」——第二层对话流天然追加、第三层尾部追加通道（lazy
  指令注入/压缩 verbatim/todo 提醒）由 172/173/174 承载，不在本合约组合器内
<!-- lint-ack: observable-decision-coverage — 由层序与字节稳定两场景覆盖 -->
- 基线承载形态：markdown 文件经 include_str! 随二进制编译（codex default.md
  形态），内容五段——身份与能力 / 语气与简洁纪律 / 工具使用纪律（先读后改、
  并行只读写串行、路径清晰显示）/ 验证纪律（改动后构建测试验证再报完成）/
  答复结构（结论先行、变更清单），另含指令优先级声明（系统 > 用户 > 项目指令
  文件 > 记忆，codex AGENTS.md spec 移植）
<!-- lint-ack: decision-coverage — 由基线静态编译守卫与优先级声明两场景覆盖 -->
- 搜索纪律条目（2026-09-21 修订，bug.md BUG-1 用户定夺）：基线工具纪律段追加
  搜索纪律句——搜索限于 workspace 内、可能耗时的命令显式传 timeout 不许无界
  运行；仅全量基线承载（baseline-minimal 为刻意精简面不追加），静态前缀字节
  稳定不变
<!-- lint-ack: decision-coverage — 由 基线搜索纪律条目（2026-09-21 修订） 场景承载 -->
- 动态工具表：注册表渲染进基线的 {{TOOLS}} 占位段，形态为 pi 形
  `- {name}: {一行用法}` 对（/root/project/reference/pi/packages/coding-agent/
  src/core/system-prompt.ts:83 实证形状——名字+一行用法成对，不是裸名逗号
  清单；裸名单只回答「有什么」不回答「怎么用」）；清单随会话实际注册结果
  生成、会话内固定；与 156 门控联动——web 密钥未配置时清单不含 web_search
  （工具表与提示词清单同源零漂移）。用法一行取自 ToolDefinition.description
  的首句（首句超 120 字符截断加省略号），渲染单一来源；(name, description)
  对的收集单源 registry_tool_pairs——CLI 三入口与 SDK harness 共用，清单与
  wire 工具表同序同源。首句边界：句点仅在其为末字符或后随空白+大写次词时
  终结句子——缩写（e.g./vs.）、小数（1.5）、前导点名（.NET）不切断（朴素
  首 `.` 切会把「Run e.」或孤「.」渲染成用法行）；usage 行内裸 \r 清洗
  （CRLF 描述不把裸回车带进清单）；空注册表=组合错误（tools 段坍缩成空行
  不是退化态是错装配）。基线散文与 156 门控事实一致：web_fetch 恒注册
  credential-free、web_search 仅配置时在场——散文按此表述，不出现
  「web_search/web_fetch 仅配置时」的合并错误措辞。
  2026-09-26 评审修订（PR-2/D2+D8、PR-13.4）：清单行单行化——name/description
  在渲染面过与内容层同款卫生（尖括号中和、换行与连续空白压成单空格），清单行
  恒单行且无 ASCII 尖括号（wire 的 tools[].description 不动，变换只在提示词
  清单渲染面）；清单行数帽 `MAX_TOOL_LISTING_LINES = 50`（skills/agents 帽
  同族），超帽截断并出截断提示行
  （[158 修订 2026-10-06 批4b NF-7] 帽常量已统一改名 `MAX_LISTING_LINES`
  ——三清单面共用一个帽族，值仍 50；语义不变）；渲染器签名收敛为单切片 pairs（名字与描述
  成对不可错位）并收私有（唯一消费者 compose_system_prompt，zip 长度不齐
  静默截断形态禁绝）；首句边界补序号形态——2026-09-26 复审收敛为**列表模式**：
  描述以「N.」开头才进入列表模式，模式内 token 首数字句点不作句尾判定
  （`1. Fetch the URL. 2. Parse it.` 不切成 `1.`）；非列表模式的数字句点
  照常终结（`Scales to 10.` 照常截断、`step 3.` 照常截断）——无差别豁免
  曾吞掉句尾数字类，局部 lookahead 无法区分 `step 3. Finish` 与
  `See chapter 3. It covers`，串首形态是唯一无歧义序号
- 环境尾注双行：`Current working directory: {cwd}` 与 `Today's date:
  {YYYY-MM-DD}`——日期粒度必须为日期级（不得带时分秒），值在会话装配时冻结；
  日期行同时修复现状缺陷：current_date 目前只进指纹不进请求体（批4b CTX-10 退休后指纹亦不含——历史注按立约时口径保留），
  模型实际不知道当天日期。git branch 等会话内高频变化信息不进 system 尾注
  （checkout 即全破前缀）。
  2026-09-26 评审修订（PR-3/D3）：日期值=装配时的**本地日历日**（原 UTC 日历日
  现状翻案——UTC+8 时区每天 0-8 点组合出的提示词告知的是昨天）；日期进
  `SessionPromptContext` 快照（与 cwd/环境块同快照纪律），组合器只读快照、
  fingerprint 重建复用同快照，日期不再从活着的 `ContextManager` 重取；
  `ContextManager::current_date` 保持 UTC 语义不动（会话冻结日期访问器，不进指纹/请求），
  提示词尾行与 wire 前缀两日期源分离定案
- 环境块（2026-09-03 措辞质量对照翻案新增）：系统提示词在内容层与尾注之间携带
  `# Environment` 段，四项会话内稳定事实——Primary working directory（cwd 的
  lossy UTF-8 渲染，与尾注同策略）/ Is a git repository（git root 向上链探测
  **单源=shadow-protocol 新导出 `git_repository_root`**，与 shadow-skills（017）、
  shadow-instructions（023）既有私有 walk-up 副本收敛为一份（2026-09-03 评审
  定夺全量单源）；目录与 worktree 指针文件同识别，零子进程；相对路径 cwd 先
  归一为绝对路径再探测——空路径段按进程 cwd 解析的错位禁绝）/ Platform
  （`std::env::consts::OS` 编译期常量）/ OS Version（unix=`libc::uname` 的
  sysname+release 对齐 `uname -sr`，字段提取与 working_directory 同 lossy
  语义——c_char 负字节按 lossy 替换不静默丢弃；windows=`RtlGetVersion` 的
  major.minor.build，windows-sys 类型经 use 导入非裸名——裸名在本 Linux 机
  cfg 剪枝下不可见但目标平台必炸；探针失败则整行缺席，不造假值）。
  收集与装配下沉单源：shadow-core::prompt 暴露装配 helper（cwd lossy 渲染 +
  EnvironmentInfo::collect 一次完成），run.rs compose_session_prompt 与 SDK
  harness 两装配点改调同一 helper（评审定夺：装配复制粘贴下沉，后续字段/策略
  变更单点生效）；helper 产物经 `PromptLayers.environment` 以
  `Option<&EnvironmentInfo>` 传入（None=整块缺席，既有测试零扰动）；compose
  保持纯拼接（同 date 既有模式，纯度禁令不破）。**会话内冻结纪律**：helper
  产物在会话装配时冻结一次，AGENTS.md fingerprint 重建（062/159 路径）复用
  同一快照、禁止重收集——重建时重收集会让 `.git` 移除等盘上变化中途翻转块内
  字段，破坏冻结前缀（2026-09-03 评审 finding 根治）。
  字段排除面：git branch（checkout 高频变化，理由仍成立）、model/knowledge
  cutoff（模型名硬编码被 feedback-no-hardcoded-provider-model 禁绝）、shell 名
  （shadow bash 工具经 tokio 直 spawn 不经用户登录 shell，参考价值低）
- 快照纪律（通用不变量，171/160 的层同受约束）：前缀各内容层（AGENTS.md/
  记忆索引/skills 清单）在会话装配时读盘一次，会话中途盘上变化不回灌当前
  会话、下会话生效；唯一豁免是 159 的 AGENTS.md fingerprint→rebuild（人编辑
  指令文件后须即时生效，一次可归因的全破换实时性）
- 子代理独立性：task 子代理系统提示词由其 agent spec 承载，不经主会话基线
  组合叠加（避免双身份冲突；148 边界装配面不动）
  [2026-09-27 评审修订 Obs4] 措辞归真（187 为权威）：子前缀并非「不经基线」
  ——实现经同一 `compose_system_prompt` 组合（Bundled baseline + spec 定义
  正文 + 工具表），原句「不经主会话基线组合叠加」与实现字面冲突；定义正文
  走 trusted-instructions 内容层（边界包裹同任意注入文本），非主会话
  user_instructions 叠加，双身份冲突防在意图层面成立。同日再扩充组合公式：
  + 可派发代理清单段（仅当该子可再 spawn，026 S-9 修订）与 + 项目指令
  （023/159 链继承，026 同日用户定夺），其余层保持空（memory/skills 不进
  子代理前缀）
- 三入口接线：apply_project_instructions 升级为经 compose_system_prompt 装配，
  run / interactive / rpc 同点生效；无任何配置时也携带基线——空系统提示词
  启动形态被结构守卫禁绝；装配时序维持 143/147 既有约束——组合发生在
  with_context_window/with_max_output_tokens 重建之后、prompt 播种之前，
  升级不得移动该时序；interactive/rpc 两入口文件的生产段调用顺序
  （apply_session_limits 先于 apply_project_instructions）由结构守卫扫描钉死
  （对调即红——窗口重建丢弃早播 prompt 的回归不可静默通过）。cwd 非法 UTF-8
  时尾注以 to_string_lossy 降级渲染（与 grep 工具路径处理同源），绝不输出
  空目录行
- 层间分隔标记（字节稳定的唯一来源）：配置指令层包裹
  `<user-instructions>\n…\n</user-instructions>`；AGENTS.md 层以
  `<project-context>\n…\n</project-context>` 包裹库 prefix_inject 原始字节
  （159 接入）；记忆层以 `<memory>\n…\n</memory>` 包裹（160 接入）；尾注恒为
  单行 `Current working directory: {cwd}`；任一层为空则连标记一起整体缺席；
  层间以单个空行分隔，除此之外组合器零添零改。
  [2026-09-26 修订] 「零添零改」收窄为**标记与组合结构字节零添零改**：层内容
  经咽喉点卫生变换（见下条），producer 尾随换行在包裹前归一（闭合标记前不再
  恒有残留空行）
- 组合器咽喉点卫生变换（2026-09-26 评审修订，PR-1/D1）：compose 对每个非空
  内容层（user-instructions/project-context/memory/skills/agents）在包裹标记
  前过受信内容清洗单源 `sanitize_trusted_content`（`strip_invisible` +
  `neutralize_angle_brackets`，033 纪律）——层内容可经卫生变换，层标记与组合
  结构字节精确；producer 侧既有中和（memory/skills/agents）保留为防御纵深
  （幂等不冲突）。伪造面禁绝：层内容中的 `</project-context>`、`<memory>`、
  `<system-reminder>`、`# Environment` 形文本不再能提前闭合层标记或仿冒
  harness 权威（基线明言 `<system-reminder>` 为 harness 注入，权威不可被
  可信项目的一份 AGENTS.md 拿走）；组合器标记对唯一性守卫钉死。三面分工
  归真：023 `prefix_inject` 逃逸 tier 标签族（呈现面）、组合器中和全部尖括号
  （咽喉面）、memory/lazy/hook 通道各自过同一清洗单源（033 通道清单）。
  [2026-09-26 复审修订] 空缺判定改读**卫生变换后**文本：纯空白 producer 层
  （如仅含空白字符的 AGENTS.md）清洗后为空，连同标记整体缺席——先包裹后
  trim 会产出「标记包裹的空段」，正是空层规则禁绝的形态。
  同批卫生：`PromptLayers` 的 `Default` 派生退役（epoch 日期/空 cwd 的静默
  默认形态禁绝，构造须全字段显式）
- 工具占位符：基线 md 内tools 段使用独占一行的 `{{TOOLS}}` 标记，组合器以
  注册表工具名的逗号清单原位替换（pi 动态形态）；标记未被替换即组合错误
- SDK 面：SDK AgentHarness 装配同源走 compose——new 与 new_with_limits 构造
  尾部经 compose_system_prompt 组合基线（limits 构造中组合时序同 CLI 143/147：
  在 with_context_window 重建之后）；embedder 以显式系统提示词整体覆盖时
  覆盖优先于基线，唯一覆盖路径 override_system_prompt 经
  toolset_changed_rebuild（前缀指纹正确归因变更；128 先例：CLI 是首个嵌入者，
  SDK 不私接第二套）；空串覆盖=操作错误（空系统提示词正是 158 禁绝的形态）；
  harness 暴露 system_prompt() 只读访问器供 embedder 与测试观察装配结果。
  2026-09-26 评审修订（PR-6/D5a）：空注册表=嵌入方错装配，构造期 panic 保留
  （`new` 签名不动、034 冻结面不涉），但错因文案必须指对真实失败面——「空工具
  清单不可组合」，非 marker 断言文案；方法 doc 标注 Panics 段
- 基线全文（include_str 编译资产定稿内容，英文承载、三家结构综合适配
  shadow 工具集）：

- 基线全文定稿资产：specs/assets/shadow-158-baseline.md（与本合约同评审、
  同变更提交；实现经 include_str! 引入 crate 内副本，两处内容逐字节一致，
  守卫场景钉一致性）。**[2026-09-24 质询修订]** 工具清单行与多步任务句随
  174 任务工具族修订同步改写（todo 单工具 → TaskCreate/TaskUpdate/TaskGet/
  TaskList），双资产同提交改写，174 场景承载行为断言。
  **[2026-09-26 评审修订 PR-8/D6]** Capabilities 能力句去工具名手写枚举——
  枚举与 {{TOOLS}} 双源漂移实证（漏 189 的 AskUserQuestion 与 lsp，golden
  fixture 同脱节，零守卫可证「没漏」）：改指下方 Available tools 清单
  （Tools are listed under Available tools below），web_fetch 恒可用
  与 web_search 条件在场的元信息句保留；minimal 资产同句式对照检查。
  **[2026-09-26 复审修订]** 指引句去「exact」——同批新增的 50 行帽下
  「exact/完整清单」承诺为假话（超帽工具 wire 可调用但清单不载），句式
  真值化后与帽族共存：溢出由截断提示行宣布。
  密度对标 codex default.md 的章节化纪律体系，适配
  shadow 工具集展开为九节——身份与能力 / Harness 运行语义（CC getHarnessSection
  同型：markdown 终端渲染、denied-call 语义、system-reminder 与 hooks 归属、
  file:line 引用）/ 动态工具占位（含 CC 并行工具纪律句）/ 工作原则六小节
  （语气·改前先读·进行中规划·worktree 归属·执行审慎（CC Executing actions
  with care 紧凑版）·反逃避双弹（CC anti-avoidance bullets：禁人时框架+
  逃避形态枚举）+验证纪律含零警告标准）/ 抱负与克制 / 最终答复三段式 /
  指令优先级声明（含 codex AGENTS.md scope 语义）；2026-09-03 措辞质量
  对照修订（doc/reference/baseline-prompt-quality-comparison.md）按用户定夺
  增量补缺：自造弱化措辞逐条换三家源原文适配，八节扩九节；2026-09-03 评审
  复核再收敛三处（CC 单源哲学——权限语义只在 Harness 节、可逆性只在
  审慎节、优先级只在文末节，从不双写）：While-you-work 的 write-shaped 句
  整句删（权限语义已被 Harness denied-call 句承载、read-only 自由已被审慎节
  CC :324「looking is not acting」承载）、autonomy 节句尾「a truthful account
  of the outcome」短语删（L75「Report outcomes faithfully」CC 原文同语义单源
  承载，句身保留）、While-you-work 的项目指令文件尊重句整句删（Instruction
  precedence 长版严格包含其语义且多出 scope 树语义）；静态守卫场景的
  五段标题清单同步为九节标题清单（含 Harness 与 Executing actions with care，
  新增两节纳入回归保护）
- 搜索工具检测（2026-09-21 用户定夺新增，同日两轮复审改判归属与形态）：会话
  装配时对两族高效搜索二进制做外部探测——目录表单行一族：fd 族候选有序
  fd → fdfind、rg 族候选有序 rg → ripgrep，探测经子进程 unix `which` /
  windows `where` 逐候选发起，每族取首个命中名（canonical 短名优先：fd 与
  fdfind 同在场取 fd；提示词只出现实际命中的那个名字，落选别名不得进文本
  ——检测到 fd 就只提 fd，防模型按全名跑命令失败后回退 find）；探测命令
  缺席或非零退出按该族未检测到处理，不造假值不回退伪造清单（与环境块探针
  失败缺席语义同源）；结果以 `ToolHint` 行并入 `EnvironmentInfo` 的
  `tool_hints` 字段（探测随 `EnvironmentInfo::collect` 一次完成）；目录表
  是唯一扩展点——后续加族（编辑工具等）= 表加一行，零新类型零新提示词层
  零新门控；随环境层一道会话冻结（`SessionPromptContext` 快照携带），会话
  内不重检测、盘上后续安装不回灌（快照纪律同源）；探测函数经可注入 probe
  承载，检测逻辑测试不触碰进程环境变量
- 工具提示条目（2026-09-21 用户定夺：形态二块内条目，无独立小节）：环境块
  在 OS Version 行后追加单行环境条目「 - Search tools: use `fd` instead of
  `find`, use `rg` instead of `grep`」，仅列检测到的族、逗号并列、只出现
  命中名；零检测整行缺席（块保持既有形态，无空行残留）；`PromptLayers`
  零新增——条目随 environment 层门控，环境层 None（legacy 测试、Minimal
  档、子代理身份组合）块与条目同缺席；渲染单通道（`EnvironmentInfo` 的
  render 一个块到底，无第二标题无第二渲染面）；基线散文反向指引同步修订
  ——Full 基线 Available tools 节「grep instead of rg/find invocations」
  改为内置工具优先与 shell 搜索用环境块条目所列二进制双原则并存（specs/
  assets 双副本字节一致守卫覆盖）；Minimal 基线同款矛盾句仅去反指
  （grep instead of shell search invocations）不加条目指引——该档不携带
  环境块，指向缺席条目即是撒谎
- 排除面：分模型提示词变体（codex gpt-5 专档形态）、压缩/评审等子任务提示词、
  提示词多语言化、git branch 进 system（checkout 高频变化=高频全破前缀）；
  平台环境块已翻案入决策（见环境块条）——但环境块字段仅限四项会话稳定事实，
  shell/model/cutoff 三字段仍排除（理由见环境块条）；codex 形 filesystem
  权限 XML 与 network 域名清单进尾注（感知缺口诚实记录，待权限上下文渲染
  另行立项）、跨午夜尾部日期提醒（CC attachments :1486 注释实证清缓存重建
  烧 ~920K token/次的教训已知，v1 日期冻结在装配时刻，接受跨午夜会话日期
  陈旧）；CC 特有子系统全部措辞排除（compact-harness 机制/feature gates/
  KAIROS/scratchpad/token budget/模型家族清单——shadow 无对应子系统）
<!-- lint-ack: decision-coverage — 排除性声明，行为面由排除范围节承载 -->

- [158 修订 2026-10-05 批3b]（第三方复审 core-prompt NF-2，用户定夺=收窄
  逃逸面）：组合器咽喉点从「中和全部 ASCII 尖括号」收窄为「权威标签族
  逃逸」——对组合结构标记（各层开/闭标签）与 harness 权威标签
  （`<system-reminder>` 等）做 delimiter 逃逸（023 prefix_inject 同机制），
  其余 `<`/`>` 原样透传。伪造面禁绝承诺不变：层标记不可被内容提前闭合、
  harness 权威不可被可信项目文本仿冒；可信指令中的代码片段（`Vec<String>`、
  `<div>`、`a < b`）不再被全角化改写（高保真通道保真恢复）。033 受信清洗
  单源同步（033 同日批3b修订）；配保真与逃逸双向判别测试。

## 边界

### 允许修改
- crates/shadow-core/src/**
- crates/shadow-core/src/prompt/assets/baseline.md 与 specs/assets/shadow-158-baseline.md
  （两份须字节一致，守卫场景钉死；crate 副本集中置于 prompt/assets/，
  与 160 抽取提示词副本同目录——prompt 资产集中管理）
- crates/shadow-core/Cargo.toml 与根 Cargo.toml（环境块依赖：libc 既有直依赖复用；
  windows-sys 仅 target'windows' 依赖，特性 Wdk_System_SystemServices +
  Win32_System_SystemInformation + Win32_Foundation，RtlGetVersion/OSVERSIONINFOW
  本地 windows-sys-0.59.0 源码实证）
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/src/interactive.rs（仅装配时序相关行；时序守卫扫描对象）
- crates/shadow-protocol/src/**（git root 向上链探测单源导出
  `git_repository_root`；shadow-skills/shadow-instructions 的既有私有副本
  收敛引用，跨 crate 单源 2026-09-03 评审定夺）
- crates/shadow-cli/tests/invariant_guards.rs（072 allowlist 计数与理由条目）
- crates/shadow-sdk/src/harness.rs（SDK 组合装配+覆盖 API+只读访问器）

### 禁止做
- 不改变缓存前缀稳定性语义（组合函数必须纯且确定性，禁时钟/随机/env 读取）
- 不在基线内写入任何平台专有绝对路径或环境变量名
- 三入口中任何一处不得绕过 compose 直接以裸字符串 set_system_prompt 启动装配
- 不动 effort/reasoning 等请求参数面（134~139 面）
- 搜索工具提示面（2026-09-21 新增）：不提示未检测到的族——条目清单只含探测
  命中名，族候选落选别名（fd 在场时的 fdfind、rg 在场时的 ripgrep）不得进
  提示词文本；不会话内重检测——检测结果随环境层（`SessionPromptContext`
  快照）冻结一次定格，禁止每回合或每次组合重探测；探测失败不造假值——
  `which`/`where` 缺席或非零退出按未检测到处理，禁止回退伪造清单或硬编码
  环境假设；不为任何工具族新设类型/层/渲染通道——扩展只走目录表加行

## 排除范围

- 分模型/分版本提示词变体选择器
- 压缩摘要与评审子任务的专用提示词
- 基线多语言化与用户自定义基线模板

## 完成条件

场景: 基线搜索纪律条目（2026-09-21 修订）
  测试:
    过滤: test_baseline_contains_search_discipline
    层级: 单元
  当 组装默认系统提示词基线
  那么 基线含 workspace 内搜索与显式超时的纪律句且组合字节稳定

### Rule: baseline-composition — 组合单源与层序

场景: 无任何配置时基线在场（critical）
  标签: critical
  测试:
    过滤: test_compose_baseline_present_without_config
    层级: 单元
  当 以空配置层调用 compose_system_prompt
  那么 输出含身份段与工具纪律段且非空（agent 不再以空系统提示词运行）

场景: 组合层序钉死（critical）
  标签: critical
  测试:
    过滤: test_compose_layer_order_fixed
    层级: 单元
  当 四层样料齐备时组合
  那么 输出顺序为 基线 → 配置指令 → AGENTS.md 层 → 记忆层 → 工作目录尾注

场景: 字节稳定
  测试:
    过滤: test_compose_deterministic_bytes
    层级: 单元
  当 以同批次样料重复组合两次
  那么 两次输出逐字节相等

场景: 动态工具表注入
  测试:
    过滤: test_compose_embeds_registry_tool_names
    层级: 单元
  当 以内建注册表构建 layers 组合
  那么 全部内建工具名出现在 tools 段

场景: 工具清单为名字加一行用法对
  测试:
    过滤: test_compose_tools_listing_paired_with_usage
    层级: 单元
  当 以内建注册表组合并检查 tools 段行形状
  那么 每个工具呈现为 `- {name}: {用法首句}` 行且不存在裸名逗号清单形态
  （用法行来源 ToolDefinition.description 首句、超 120 字符截断加省略号）

场景: 环境尾注双行含冻结日期
  测试:
    过滤: test_compose_env_tail_cwd_and_date_lines
    层级: 单元
  当 组合系统提示词并检查尾注
  那么 尾注含 Current working directory 与 Today's date 两行、日期为
  YYYY-MM-DD 粒度（无时分秒）、同会话重复组合日期行逐字节不变

场景: 尾注日期随会话快照为本地日历日（2026-09-26 新增）
  测试:
    过滤: test_prompt_date_rides_session_snapshot
    层级: 单元
  当 以携带已知日期的 `SessionPromptContext` 快照组合、再以另一日期的快照
  重建组合
  那么 尾注日期行逐字节等于快照携带值（组合器只读快照不重取；快照日期=
  装配时本地日历日，`ContextManager` 的 UTC 时间戳面不动——两日期源分离）

场景: 环境块渲染于内容层与尾注之间
  测试:
    过滤: test_compose_environment_block_between_layers_and_tail
    层级: 单元
  当 以 Some(EnvironmentInfo) 层组合并检查输出结构
  那么 输出含 # Environment 段（cwd/git/platform/OS Version 四行）、
  段位于内容层之后尾注之前、None 时整块缺席、同事实重复组合逐字节相等

场景: 环境收集器事实正确
  测试:
    过滤: test_collect_reports_platform_and_git
    层级: 单元
  当 在 git 工作区内以仓库深层路径收集环境事实
  那么 platform 等于编译期 OS 常量、is_git_repository 为真（向上链找到
  .git）、os_version 有值（测试平台可探测）；worktree 指针文件形态
  同识别（test_worktree_pointer_file_counts_as_repo）；相对路径 cwd
  归一为绝对路径后探测（test_collect_relative_cwd_normalized，空路径段
  按进程 cwd 解析的错位禁绝）

场景: 会话内冻结重建复用快照
  测试:
    过滤: test_environment_frozen_across_prompt_rebuild
    层级: 集成
  当 会话装配完成后 AGENTS.md fingerprint 重建触发重组合
  那么 环境块字节与首装配逐字节相同（重建复用快照不重收集——盘上
  .git 变化不中途翻转块内字段）

场景: git root 探测单源
  测试:
    过滤: test_git_root_probe_single_source_structural
    层级: 守卫
  假设 shadow-skills 与 shadow-instructions 生产段源码
  当 扫描 .git 向上链探测形态
  那么 两 crate 无私有 walk-up 副本（探测统一经 shadow-protocol
  git_repository_root 引用，三副本收敛为一份）

场景: 快照纪律不变量
  测试:
    过滤: test_prefix_layers_snapshot_no_mid_session_reload
    层级: 集成
  假设 会话装配完成后磁盘上的 AGENTS.md/记忆索引/skills 清单被修改
  当 不重建前缀继续驱动后续回合
  那么 已装配会话的组合输出逐字节不变（盘上变化不回灌，下会话生效）

场景: 基线静态编译守卫
  测试:
    过滤: test_baseline_markdown_compiled_in_structural
    层级: 守卫
  假设 shadow-core 生产段源码与其 markdown 资产
  当 扫描基线加载方式
  那么 存在 include_str 形式的 markdown 引用且该文件含九节章节标题——
  顶层六节（# Shadow / ## Harness / ## Available tools / ## Working
  principles / ## Final answer / ## Instruction precedence）与工作原则
  下执行审慎小节（### Executing actions with care），静态断言清单同步
  （新增两节纳入回归保护，运行时拼串形态不存在）

场景: 基线能力句不枚举工具名（2026-09-26 新增）
  测试:
    过滤: test_baseline_capabilities_no_tool_enumeration
    层级: 单元
  当 解析基线 markdown 资产的 Capabilities 节
  那么 不含工具名手写枚举（read, ls, grep 形态清单不存在）、含指下方
  Available tools 清单的指引句、保留 web_fetch 恒可用与 web_search 条件
  在场句（与 {{TOOLS}} 单源零漂移）

场景: 全部提示资产卫生守卫（2026-09-26 新增）
  测试:
    过滤: test_assets_cjk_emoji_free_structural
    层级: 守卫
  假设 prompt/assets/ 下全部 markdown 资产（七份）
  当 逐份扫描 CJK 字符与 emoji 码点
  那么 全部为零（卫生守卫从 minimal 单份扩到全量，人眼面收编为常驻守卫）

场景: CJK 守卫对多行字面量有牙（2026-09-26 新增）
  测试:
    过滤: test_cjk_guard_detects_multiline_literal_violations
    层级: 守卫
  当 合成 `\` 续行多行字符串字面量、CJK 位于第 2 行起的样料过提取器
  那么 该 CJK 被标红（in_string 状态跨行延续，不逐行重置——续行逃逸形态禁绝）

场景: CJK 守卫扫 raw string 体且前缀限于标识符边界（2026-09-26 复审新增）
  测试:
    过滤: test_cjk_guard_scans_raw_string_bodies_and_prefix_boundary
    层级: 守卫
  当 合成 `r#"中文"#` 形态常量与标识符尾字符 `r` 紧邻普通字面量的样料过提取器
  那么 raw string 体内的 CJK 被标红（体即字面量文本，丢弃即盲区），
  `xor"…"` 形态不作 raw 前缀处理、其后普通字面量照常扫描

场景: PromptLayers 无 Default 派生（2026-09-26 新增）
  测试:
    过滤: test_prompt_layers_no_default_derive_structural
    层级: 守卫
  当 扫描 PromptLayers 定义形态
  那么 无 Default 派生（epoch 日期/空 cwd 的静默默认形态禁绝，构造全字段
  显式）

场景: 空层缺省不产生空段
  测试:
    过滤: test_compose_empty_layers_omit_sections
    层级: 单元
  当 任一层样料为空字符串时组合
  那么 对应段落整体缺席且无空标题空行残留

场景: 纯空白层连同标记缺席（2026-09-26 复审新增）
  测试:
    过滤: test_compose_whitespace_only_layer_omitted
    层级: 单元
  当 层样料仅含空白字符（空格/换行/制表）时组合
  那么 该层连同其标记对整体缺席（空缺判定读卫生变换后文本——
  标记包裹的空段形态禁绝）

场景: 层内容卫生变换保真（2026-09-26 修订）
  测试:
    过滤: test_compose_layer_text_hygiene_fidelity
    层级: 单元
  当 层样料含 CRLF 换行、超长行、ASCII 尖括号与不可见字符时组合
  那么 CRLF 与超长行逐字节保真、尖括号中和为全角、不可见字符剥离、
  组合层序不受影响（保真语义=结构保真+变换幂等，非逐字节透传）

场景: 层标记不可伪造与层尾归一（2026-09-26 新增）
  测试:
    过滤: test_compose_layer_markers_cannot_be_forged
    层级: 单元
  当 层样料携带伪造文本 `</project-context>`、`<system-reminder>` 与
  `# Environment` 段形态内容时组合
  那么 各层标记对恰出现一对（内容中的仿冒标记被中和为全角）、harness
  环境段结构不被伪造、闭合标记前无 producer 尾随换行残留空行

场景: 优先级声明在基线内
  测试:
    过滤: test_baseline_contains_instruction_precedence
    层级: 单元
  当 解析基线 markdown 内容
  那么 含 系统 > 用户 > 项目指令文件 > 记忆 的优先级声明句

### Rule: search-tools-hints — 检测工具环境条目

场景: 检测命中按实际程序名提示（critical）
  标签: critical
  测试:
    过滤: test_compose_search_tools_lists_detected_names
    层级: 单元
  当 环境层 `EnvironmentInfo` 携带探测命中 fd 与 rg 的 `tool_hints` 组合系统提示词
  那么 环境块含 Search tools 条目行、含 fd 替代 find 与 rg 替代 grep（`ToolHint` 行）

场景: 族内别名 canonical 优先
  测试:
    过滤: test_search_tools_alias_canonical_first
    层级: 单元
  当 `detect_tool_hints` 探测 fd 与 fdfind 同在场
  那么 条目只出现 fd 且 fdfind 不进提示词文本

场景: 仅别名命中按别名提示
  测试:
    过滤: test_search_tools_alias_only_detected_name
    层级: 单元
  当 fd 缺席而 fdfind 命中、rg 缺席而 ripgrep 命中
  那么 条目提示 fdfind 替代 find 与 ripgrep 替代 grep

场景: 未检测族不提示
  测试:
    过滤: test_search_tools_undetected_family_omitted
    层级: 单元
  当 仅 fd 命中而 rg 族全缺席
  那么 条目只含 fd 替代 find 且全文无 rg 与 ripgrep 字样

场景: 零检测整行缺席
  测试:
    过滤: test_search_tools_entry_absent_when_none_detected
    层级: 单元
  当 两族全部未命中且环境层 `tool_hints` 为空时组合
  那么 环境块不含 Search tools 条目行且无空行残留

场景: 条目在环境块内
  测试:
    过滤: test_compose_search_tools_entry_inside_environment_block
    层级: 单元
  当 环境层携带检测命中时组合
  那么 Search tools 条目行位于 # Environment 块内 Current working directory
  尾注之前（无第二标题）

场景: 探测子进程平台单源与缺席语义
  测试:
    过滤: test_search_tools_system_probe_platform_binary
    层级: 单元
  假设 测试平台存在系统自带探测命令
  当 生产 `detect_tool_hints` 对平台必然存在的命令与确定不存在的命令名逐一探测
  那么 unix 以 which windows 以 where 承载、存在命令命中且不存在命令按未
  检测到处理（不造假值）

场景: 会话内冻结不重检测
  测试:
    过滤: test_search_tools_frozen_across_prompt_rebuild
    层级: 集成
  当 会话装配完成后 AGENTS.md fingerprint 重建触发重组合
  那么 Search tools 条目行字节与首装配逐字节相同（随环境层冻结快照不重探测）

场景: 基线反向指引修订双原则并存
  测试:
    过滤: test_baseline_shell_search_guidance_reconciled
    层级: 单元
  当 解析基线 markdown 资产
  那么 Available tools 节保留内置工具优先原则且含 shell 搜索遵循环境块
  Search tools 条目的指引、不再含「以 grep 工具替代 rg/find」的单向矛盾句

### Rule: entry-wiring — 三入口同点装配

场景: run 入口携带基线（critical）
  标签: critical
  测试:
    过滤: test_run_entry_seeds_default_prompt
    层级: 集成
  当 以空配置驱动一次 run 会话装配
  那么 agent 系统提示词含基线身份段

场景: interactive 入口携带基线
  测试:
    过滤: test_interactive_entry_seeds_default_prompt
    层级: 集成
  当 interactive 装配路径以空配置建 loop
  那么 agent 系统提示词含基线身份段

场景: rpc 入口携带基线
  测试:
    过滤: test_rpc_entry_seeds_default_prompt
    层级: 集成
  当 rpc 装配路径以空配置建 loop
  那么 agent 系统提示词含基线身份段

场景: 配置指令叠加于基线之后
  测试:
    过滤: test_config_instructions_appended_after_baseline
    层级: 集成
  当 配置含 project instructions 时装配
  那么 该指令文本出现在基线之后而非替换基线

场景: 不可信项目的配置指令被剥离
  测试:
    过滤: test_untrusted_config_instructions_stripped_in_compose
    层级: 集成
  假设 项目不受信且其层携带指令文本
  当 走装配路径组合系统提示词
  那么 该文本被拒绝进入输出且基线仍在（既有信任门控在新装配路径保持，
  组合结果与不可信层缺席时逐字节相等）

场景: 分隔标记与占位符形状
  测试:
    过滤: test_compose_markers_and_tools_placeholder_shape
    层级: 单元
  当 四层齐备时组合并检查输出结构
  那么  各层标记对成对出现且空层整体缺席、tools 段占位符已被
  工具清单替换、尾注恰为一行工作目录

场景: 首个请求 wire 内基线在场（critical）
  标签: critical
  测试:
    过滤: test_first_request_system_field_starts_with_baseline
    层级: 集成
  当 ScriptedProvider 捕获空配置会话的首个请求体
  那么 system 字段以基线资产全文开头且含替换后的工具清单（端到端证据，
  不止内存断言）

场景: 基线资产与编译副本一致守卫
  测试:
    过滤: test_baseline_asset_matches_compiled_copy_structural
    层级: 守卫
  当 对比 specs/assets 与 crate 内两份基线文件字节
  那么 完全一致（防资产漂移）

场景: 装配时序在播种之前
  测试:
    过滤: test_compose_assembly_before_prompt_seeding
    层级: 集成
  当 三入口装配完成后驱动首个回合
  那么 首个请求的系统提示词即含基线（组合先于播种，143/147 时序不变）

场景: 绕过组合的结构守卫
  测试:
    过滤: test_no_bare_set_system_prompt_assembly_structural
    层级: 守卫
  假设 shadow-cli 与 shadow-core 生产段源码
  当 扫描系统提示词启动装配形态
  那么 set_system_prompt 的生产调用仅来自组合装配路径（裸字符串直设的启动
  形态不存在）

场景: interactive/rpc 入口文件装配时序结构守卫
  测试:
    过滤: test_interactive_entry_seeds_default_prompt
    层级: 守卫
  假设 interactive.rs 与 rpc.rs 生产段源码
  当 扫描 apply_session_limits 与 apply_project_instructions 两调用的字节位置
  那么 limits 先于 prompt 装配（对调即红——窗口重建会丢弃早播的 prompt，
  时序回归不可静默通过）

场景: 首句边界不切缩写与小数与前导点
  测试:
    过滤: test_first_sentence_abbreviation_boundary
    层级: 单元
  当 描述含 e.g./vs./1.5/.NET 与真终结点（末位或空白+大写次词）多形态样料
  那么 缩写/小数/前导点保持完整、真终结点处截断（朴素首 `.` 切被禁绝）
    （2026-10-05 批2修订：首句扫描复杂度 O(n) 约束入约（第三方复审 prompt NF-1）
    ——边界判定在一次 `char_indices()` 遍历内增量维护字节偏移，
    逐终结符 `chars().take(idx)` 前缀求和的 O(n²) 形状退役；
    外部 MCP 超长描述（16MiB 上限）不得拖停装配；正常长度描述输出字节不变）

场景: 首句边界不切序号列表（2026-09-26 新增，同日复审收敛列表模式）
  测试:
    过滤: test_first_sentence_numbered_list_boundary
    层级: 单元
  当 描述为 `1. Fetch the URL. 2. Parse it.` 形态的序号列表样料
  那么 首句不切成 `1.`（描述以「N.」开头进入列表模式，模式内序号句点不作
  句尾判定），非列表模式的数字句点照常终结（`Scales to 10.`、`step 3.`
  照常截断），真终结点照常截断

场景: 空工具清单拒绝组合
  测试:
    过滤: test_compose_rejects_empty_tool_listing
    层级: 单元
  当 以空 names/descriptions 调用 compose_system_prompt
  那么 返回错误点名空清单（tools 段坍缩成空行是错装配非退化态）

场景: 清单剥离裸回车
  测试:
    过滤: test_listing_strips_bare_cr_from_usage
    层级: 单元
  当 描述含 CRLF 行尾
  那么 清单行内不出现裸 \r 且首句形态保持（外部 CRLF 描述不污染提示词）

场景: 外部工具描述单行化与中和（2026-09-26 新增）
  测试:
    过滤: test_listing_external_description_single_line_neutralized
    层级: 单元
  当 描述含换行、伪 `## Instruction precedence` 标题与 `<system-reminder>`
  标签形态文本（MCP server payload 常见注入形态）时渲染清单
  那么 每工具恰一行（换行压成空格）、清单全文无 ASCII 尖括号、伪标题不成活
  （`<`/`>` 已中和为全角）

场景: 空白折叠单源（2026-09-26 复审新增）
  测试:
    过滤: test_collapse_whitespace_single_line
    层级: 单元
  当 清单渲染面折叠外部描述中的换行/回车/制表与连续空白
  那么 每个空白游程压成单空格（单源 `shadow_sanitize::collapse_whitespace`，
  工作区不再新增第五份手写折叠副本）

场景: 工具清单 50 行帽（2026-09-26 新增）
  测试:
    过滤: test_compose_tool_listing_cap_at_fifty_lines
    层级: 单元
  当 注册 51 件工具并组合
  那么 清单恰 50 行并出截断提示行（与 skills/agents 帽同族，前缀不无界膨胀）

场景: 注册表对收集器同序单源
  测试:
    过滤: test_registry_tool_pairs_matches_registry_order
    层级: 单元
  当 经 registry_tool_pairs 收集内建注册表（含 156 追加的 web 表）
  那么 (name, description) 对与注册表插入序逐项一致且描述非空

场景: SDK harness 携带基线
  测试:
    过滤: test_sdk_harness_seeds_default_prompt
    层级: 单元
  当 以 AgentHarness::new 构造会话
  那么 系统提示词含基线身份段与展开的工具清单（SDK 面不再以空系统提示词运行）

场景: SDK harness 基线过窗口重建存活
  测试:
    过滤: test_sdk_harness_prompt_survives_window_rebuild
    层级: 单元
  当 以 AgentHarness::new_with_limits 构造会话
  那么 组合时序在 with_context_window 重建之后（limits 构造同样携带基线，
  143/147 时序在 SDK 面同构）

场景: SDK 覆盖优先与空覆盖拒绝
  测试:
    过滤: test_sdk_harness_override_wins_and_empty_rejected
    层级: 单元
  当 embedder 以非空提示词调用 override_system_prompt 后再以空串调用
  那么 非空覆盖替换基线（唯一覆盖路径经 toolset_changed_rebuild）、
  空串返回操作错误（空系统提示词是 158 禁绝的形态）

场景: SDK 空注册表 panic 错因指对失败面（2026-09-26 新增）
  测试:
    过滤: test_sdk_harness_empty_registry_panic_names_empty_listing
    层级: 单元
  当 以空工具注册表构造 AgentHarness
  那么 构造期 panic 且消息点名空工具清单不可组合（错因文案不再是 marker
  断言文案——指错失败面的 expect 禁绝；签名不动，doc 标注 Panics）

场景: 可信指令代码片段不被全角化（2026-10-05 批3b修订新增）
  测试:
    过滤: test_trusted_sanitize_preserves_code_angle_brackets
    层级: 单元
  当 含 `Vec<String>`、`<div>`、`a < b` 的层文本过组合器咽喉点
  那么 ASCII 尖括号原样保留（仅权威标签族被逃逸）

场景: 权威标签仍被逃逸（2026-10-05 批3b修订新增）
  测试:
    过滤: test_trusted_sanitize_escapes_authoritative_tags
    层级: 单元
  当 层文本含 `<system-reminder>`、`</project-context>` 仿冒形
  那么 权威标签族被 delimiter 逃逸（伪造面禁绝承诺在收窄后保持）
