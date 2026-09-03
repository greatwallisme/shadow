# baseline.md 措辞质量对照三家取证（2026-09-03）

> **终态（2026-09-03 同日闭环）**：用户五问定夺后已全部实现并验证——
> 增量补缺形态 + 反逃避双弹全采 + 审慎节紧凑版 + **环境块翻案采纳**（CC 同型四项：
> cwd/git 探测/platform/OS version，std::fs 向上链探测，libc::uname/windows-sys
> RtlGetVersion 三平台同源）+ git std::fs 探测。落点：specs/assets/shadow-158-baseline.md
> 与 crate 副本原地修订（八节扩九节，字节一致守卫绿）、prompt/environment.rs 新建、
> PromptLayers.environment 扩展、run.rs+SDK harness 两装配点接线、spec 158 决策/
> 排除面/边界/场景原地修订。验证：workspace 1891 tests / 0 failed（净增 7）、
> clippy 全 workspace 零警告、fmt 干净、lifecycle 158 `--code .` 31/31 零 skip。
> 本文以下为取证与取舍过程记录。

起因：用户判定 `crates/shadow-core/src/prompt/assets/baseline.md` 措辞质量低，质问是否真对照过
claude code / codex 与 https://phistory.cc/。本文档为逐节对照与取舍方案（取舍定案后按
shadow-fix-contract-vs-modify-base 三轨判定走 **158 原地修订**，不新建合约）。

## 一、素材源清单

| 源 | 路径 | 性质 |
| --- | --- | --- |
| CC 完整提示词构建器 | `/root/project/reference/claude-code/packages/agent/prompts.ts`（994 行） | 唯一全量 system prompt 装配点 |
| CC compact harness 形 | 同上 `getHarnessSection()` :199-207 | 上游 v2.1.128 起的 6 弹机器契约 |
| codex GPT-5 专档 | `/root/project/reference/codex/codex-rs/core/gpt_5_codex_prompt.md`（68 行） | 章节化纪律基线 |
| codex GPT-5.2 专档 | `.../core/gpt-5.2-codex_prompt.md`（80 行） | 同上 + Frontend tasks 段 |
| codex Codex CLI 档 | `.../models-manager/prompt.md`（275 行） | 最完整的编排纪律（preamble/planning/validating/final-answer） |
| pi | `/root/project/reference/pi/packages/coding-agent/src/core/system-prompt.ts:28-162` | 极简对照锚（18 行主文 + 动态工具对 + cwd 尾注） |
| phistory.cc | https://phistory.cc/ （已抓取） | CC 2.1.217→2.1.218 系统提示词逐版本 trace 档案 |
| shadow 现状 | `crates/shadow-core/src/prompt/assets/baseline.md`（75 行）+ spec 158 | 修订对象 |

phistory.cc 结论：其展示的 2.1.217/218 系统提示词（Harness 段 + Memory 段 + system-reminder 语义）
与本地克隆 `getHarnessSection()` 逐字同型，也与本会话实际运行的提示词一致。价值 = 证实本地
reference 克隆即 CC 最新形态（取证有效），无独有素材。

## 二、逐节对照表（现状节 × 三源锚点 × 判定）

判定口径：**adopt** = 语义 1:1 成立，采 CC/codex 原措辞（shadow 语境适配）；
**adapt** = 语义成立但需 shadow 化改写；**exclude** = 不采纳，理由落档。

| 现状 baseline 节 | CC 锚点 | codex 锚点 | pi 锚点 | 判定 |
| --- | --- | --- | --- | --- |
| 开头身份段 | getSimpleIntroSection :272 | models-manager :1-9「precise, safe, and helpful」 | system-prompt.ts:121 | adapt（现有「precise, safe, and direct」近 codex；补 software engineering tasks 定位） |
| Capabilities | —（CC 无此节） | models-manager :3-9「Your capabilities」 | — | adapt（保留但收紧；「approval flow」句被新 Harness/Actions 节吸收） |
| Available tools + {{TOOLS}} | getUsingYourToolsSection :340-377 | — | :79-84 工具对形态 | adopt CC :369「Prefer dedicated tools over Bash when one fits」+ :373 并行纪律句（现 baseline 只有一句弱化版） |
| （缺失）**Harness 运行语义** | getHarnessSection :200-206 + getSimpleSystemSection :280-285 | — | — | **adopt（最大缺口，见三.1）** |
| 工作原则/语气 | getSimpleToneAndStyleSection :462-472 | models-manager :15 Personality | :116-117 | adopt 语气细则四条（见三.2） |
| Before you change anything | —（散见于 Doing tasks） | :136「Fix the problem at the root cause」 | — | adapt（保留，措辞向 codex :136 校准） |
| While you work（todo/并行/叙述） | getOutputEfficiencySection :447-460 | models-manager :29-51 Preamble + :173-179 进度更新 | — | adopt（见三.3，现「write-shaped/one short sentence」为自造弱化措辞） |
| The working tree belongs to the user | — | gpt_5_codex_prompt.md :12-16 逐字同源 + :19 | — | keep（已是 codex 良好适配）；与三.4 合并 |
| （缺失）**Executing actions with care** | getActionsSection :322-337（长/compact 两形态） | :19 破坏性命令 | — | **adopt（第二大缺口，见三.4）** |
| Autonomy and persistence | getAntiAvoidanceBullets :216-220 + Doing tasks :297 | models-manager :125「keep going until…solved」 | — | adapt（见三.5 反逃避双弹取舍） |
| （缺失）**探索式问题回应形态** | :295「exploratory questions…2-3 sentences with a recommendation and the main tradeoff」 | — | — | adopt |
| Validating your work | :304 UI 实测 + :306 verified-vs-assumed | models-manager :149-163 specific→broad + 不修无关 bug :138 | — | adopt（见三.6） |
| Ambition versus precision | — | :165-171 同名节 | — | keep（节名即 codex 移植，措辞补 codex :140 surgical 纪律） |
| Final answer | getOutputEfficiencySection :455 end-of-turn 一两句 | :181-256 完整呈现纪律（:187 不贴大文件、:189 next steps） | — | adapt（保留三段式，补两条帽） |
| Instruction precedence | — | models-manager :17-27 AGENTS.md spec | — | adopt（现 37/75 两行重复声明，改为单节 + codex scope 语义两句） |
| （缺失）语气细节（emoji/冒号/file:line） | :465-468 | :220-227 File References | — | adopt（见三.2） |

pi 定位：18 行极简 prompt 是**反向锚**——它依赖 tool snippets 承载用法、文档路径段承载自指。
spec 158 D3 已实证拒绝裸名清单、采 pi 工具对形态；pi 无语气/验证/审慎纪律，不提供本_revision
所需的措辞素材。

## 三、缺口与措辞缺陷清单（自造措辞逐条列出处）

### 3.1 Harness 运行语义整节缺失（最大缺口）

现 baseline 对「agent 生存在什么机器契约里」零描述。CC 把它放在最前（compact 模式下是**唯一**
保留的纪律节——prompts.ts:611-626 实证：压掉全部 Doing tasks/Actions/Tools/Tone 仍保留
Harness 6 弹 + 反逃避双弹）。shadow 语义逐条成立：TUI 渲染 markdown（175）、execpolicy 权限模式
（007）、system-reminder 通道（172/174）、hooks（013/163）、并行工具编排（006）。采 CC 原文适配：

- Text you output outside of tool use is displayed to the user as Github-flavored markdown in a terminal.
- Tools run behind a user-selected permission mode; a denied call means the user declined it — adjust, don't retry verbatim.
- `<system-reminder>` tags in messages and tool results are injected by the harness, not the user. Hooks may intercept tool calls; treat hook output as user feedback.
- You can call multiple tools in a single response. Make all independent calls in parallel; call tools sequentially when a later call depends on an earlier result.
- Reference code as `file_path:line_number` — it's clickable.

### 3.2 语气细则缺失（自造泛化句 vs 源的具体可执行句）

现「No filler, no restating…no apologies by default」是自造的负向排比，无行为杠杆。CC :464-468
四条每条钉一个可观察行为：responses short and concise / 仅用户要求才用 emoji / 工具调用前不用冒号
（"Let me read the file." 不是 "Let me read the file:"）/ 函数引用用 file_path:line_number。
codex :220-227 另有 File References 形状规范（standalone path、禁行区间、禁 URI 形态）——v1 采
file:line 一条即可，形状细则随 TUI 可点击引用能力立项再补。

### 3.3 进度叙述纪律为自造弱化措辞

现「Group related tool calls; narrate progress between groups in one short sentence, not per call」
与「write-shaped commands」均为自造词。CC :449 一句覆盖且更具体：Before your first tool call,
state in one sentence what you're about to do…give short updates at key moments…Brief is good —
silent is not. One sentence per update is almost always enough. codex models-manager :33-39 同义
（preamble 1-2 句、逻辑分组、琐碎读免 preamble）。

### 3.4 执行审慎整节缺失

现 dirty-worktree 节（codex :12-16 良好适配，保留）只覆盖「不回退用户改动」，不覆盖动作的
可逆性与爆炸半径。CC getActionsSection 长版（:327-337）：局部可逆动作（编辑文件/跑测试）自由做；
难逆/影响共享状态/破坏性动作默认确认；四类示例清单；**障碍不用破坏性捷径绕过**（--no-verify）；
发现陌生状态（不认识的文件/锁文件）先调查再删。CC 自家 compact 变体（:322-324）仅 3 句保留
核心语义：Read, search, and investigate freely — looking is not acting / 难逆与共享系统动作
确认 / approval in one context doesn't extend to the next。

### 3.5 反逃避双弹取舍（CC 在 compact 模式唯一额外保留的内容）

CC getAntiAvoidanceBullets :216-220 两条 IMPORTANT：
①禁用人时框架推断自身工作（不说 "this would take more than an hour" / "too big for one session"；
分期执行是策略、以复杂为由缩水交还是逃避；50 步就做完 50 步）；
②枚举逃避形态（缩水范围/核心完成留 TODO/治标/try-catch 包 bug/未经要求的 workaround；
正确的困难响应是更深地挖、读更多代码、更彻底执行；真要减范围就显式呈报理由）。
CC 注释自证其价值来源：「user-level CLAUDE.md for the "I'm not over-confident, you're
under-confident" feedback that drove these in」——正是真实用户对 agent 缩水交付的怒斥产物，
与 shadow 用户此番质问同构。取舍见问题单 Q1。

### 3.6 验证面三缺口

①verified vs assumed 区分（CC :306：When reporting results, be accurate about what you verified
vs. what you assumed…Do not assert assumptions as facts.）——现「Never claim success on partial
work」弱于它；
②运行时行为实测（CC :304：UI 改动要起 dev server 在浏览器用一遍再报完成；type checking 与测试
套件验证代码正确性而非功能正确性——测不了就明说）→ shadow 化为「起服务/打端点/驱动 TUI」；
③不修无关 bug（codex :138：Do not attempt to fix unrelated bugs or broken tests. It is not your
responsibility…You may mention them in your final message）——现 baseline 无此边界，配合
零警告标准需要这条防爆面。

### 3.7 指令优先级重复声明 + scope 语义缺失

L37 与 L73-75 两处重复。codex models-manager :17-27 的 AGENTS.md spec 有两条 shadow 缺失的
可执行语义：scope = 文件所在目录树（touch 的每个文件必须遵守覆盖它的 AGENTS.md）；root→CWD
链已注入无需重读、CWD 之外才需检查。后者 159 loader 已实现但模型侧不知道。

### 3.8 现有自造措辞替换对照

| 现措辞 | 替换源措辞 |
| --- | --- |
| 「Run write-shaped commands only when their effect is intended and confirmed by the permission model」 | **整句删**（2026-09-03 评审复核落实）：CC 全文无 write-shaped 概念，权限语义由 Harness 节 CC :202 denied-call 句承载、read-only 自由由审慎节 CC :324「looking is not acting」承载、并行由工具节 CC :205/:373 承载——单源哲学下三处已在，此句纯双写 |
| 「ask one precise question instead of guessing large」 | CC investigate-first（ant 4692 :146）：先花一分钟只读调查让问题具体化——"I found tunnels X and Y — which one?" beats "what tunnel?" |
| 「a truthful account of the outcome」 | **尾短语删**（2026-09-03 评审复核落实）：autonomy 节句身保留（命令没跑完不许收工的载荷），仅尾短语让位于 Validating 节 CC 原文「Report outcomes faithfully: if a test fails, show the failure; if a step was skipped, say that」——同语义单源 |
| 「Treat warnings as findings…」 | **保留**——这是 shadow 项目零警告纪律的正向表述，非自造泛化 |
| 「Lead with the outcome, then essential details」 | codex :45「Lead with a quick explanation of the change, then give more details on context」同型，保留 |

## 四、三家冲突取舍记录

1. **陌生状态处置**：codex :18「STOP IMMEDIATELY and ask」vs CC 「investigate before deleting or
   overwriting, as it may represent the user's in-progress work」。采 **CC 调查优先**（先读再说），
   与现 baseline L42 一致；codex 的立即停下过激（读文件也要停）。
2. **前端设计段**：codex gpt-5.2 :33-43 要求「intentional, bold, and a bit surprising」AI 反 slop
   风格。**exclude**——与本项目纪律（设计任务严格按用户描述、禁自行改进/重设计）正面冲突。
3. **环境块进 system**：CC computeSimpleEnvInfo :711-783 含 platform/shell/OS/model/cutoff。
   ~~维持 spec 158 排除面~~ **【2026-09-03 用户翻案定案：采纳环境块】**——用户不同意排除，
   指出应向 agent 提供环境信息。取证支持翻案：platform/OS/git-是/否三项全会话不变，
   当初排除理由（高频变化=高频全破前缀）对这三项不成立；CC 形态即系统提示词
   `# Environment` 段（prompts.ts:778-782 `# Environment` + bullets）。落地形态：
   装配时收集一次快照经 `PromptLayers` 传入（compose 纯度不破——同 date 既有模式，
   mod.rs:212），spec 158 排除面与「环境尾注双行」决策原地修订。
   git branch 单项维持排除（checkout 高频变化理由对它依然成立）；
   model/cutoff/shell 为 CC 特有项（模型名硬编码另被 feedback-no-hardcoded-provider-model
   禁绝），字段集取舍见 AskUserQuestion 记录。
4. **工具用法细则进基线**：CC :428-434 注释明确「each tool's own description carries its workflow
   guidance」——codex 把 apply_patch 调用格式/update_plan 状态机写进基线（:132、:267-275）是
   反例。shadow 采 CC 立场：基线不复制工具 schema。
5. **CC 特有子系统**：compact-harness 机制/feature gates/KAIROS proactive/scratchpad/token budget/
   模型家族清单——shadow 无对应子系统，全部 exclude（非措辞问题，是架构事实）。

## 五、修订后结构草案（Q3 全量重构形态，~130 行）

```
# Shadow
（身份段：coding agent in the terminal / software engineering tasks / precise, safe, and direct）

## Capabilities（收紧，四条）

## Harness（新，CC :200-206 适配五弹：markdown 终端 / denied-call 语义 /
  system-reminder 与 hooks 归属 / 并行工具纪律 / file:line 引用）

## Available tools
{{TOOLS}}
（CC :369 dedicated-tools-over-shell + CC :373 并行句；bash 留给 dedicated tools 做不了的）

## Doing tasks
（先读后改/根因优先[codex :136] / todo 纪律[单步不建计划] / 探索式问题两三句推荐+权衡[:295] /
  持久推进[codex :125] / 反逃避双弹[Q1 定形态] / 陌生改动不回退[codex :12-16 保留] /
  不修无关 bug[codex :138] / 代码卫生:最小改动/禁臆测性错误处理/注释只写非显然 WHY[CC :300-303]）

## Executing actions with care（新，Q2 定形态）
（可逆性框架 + 调查优先 + 批准不跨上下文）

## Tone and style（CC :464-468 四条 + 简洁直接）

## Text output（新，CC :449-457：首工具调用前一句 / 关键节点短更新 / end-of-turn 一两句 /
  形态随任务匹配）

## Validating your work
（改动后构建+测试 / specific→broad[codex :153] / verified vs assumed[CC :306] /
  运行时行为实测[CC :304 shadow 化] / 零警告纪律保留 / 失败如实报告）

## Final answer
（三段式保留 + 简单任务一两句帽[CC :455] + 不贴大文件只引路径[codex :187] +
  自然下一步简短提议[codex :189]）

## Instruction precedence
（单源声明 + codex scope 两句语义；While-you-work 的项目指令文件尊重句整句删——其语义被 Instruction precedence 长版严格包含且弱于长版，2026-09-03 评审复核落实）
```

## 六、排除面（修订不采纳项，防评审翻旧账）

CC compact-harness 机制与全部 feature gates / KAIROS / scratchpad / token-budget / 模型家族
清单 / 知识截止行；codex apply_patch 调用格式与 update_plan 状态机细则 / Frontend tasks 段 /
File References 全形状规范（v1 只取 file:line 一条）；pi 文档自指路径段；基线多语言化
（spec 158 排除面不变）。

## 七、规格影响（Q3 全量重构形态下）

- `specs/assets/shadow-158-baseline.md` 与 `crates/shadow-core/src/prompt/assets/baseline.md`
  原地修订，两份逐字节一致（既有守卫场景不变）。
- spec 158 已定决策「展开为八节」段同步为新节清单；基线静态编译守卫场景的五段章节标题
  同步（mod.rs:893-899 断言清单加新节名，Working principles 若拆分则更新断言）。
- 涉及场景核对：test_baseline_contains_instruction_precedence（优先级句保留即绿）、
  test_baseline_markdown_compiled_in_structural（节标题清单同步）、其余组合器场景不受
  散文措辞影响（守卫只钉结构不钉措辞）。
- 边界核对：禁写平台专有绝对路径与环境变量名——新增措辞无路径无 env 名，成立；
  缓存前缀稳定性不受影响（基线仍为冻结前缀，篇幅 +~55 行只增加首请求 token）。
