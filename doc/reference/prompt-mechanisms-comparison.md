# Shadow Prompt 系统设计方案（图示版，含三家对照证据）

日期 2026-08-26。本方案回答：shadow 的 prompt/上下文体系怎么建——在三目标（agent 感知
完备 / KV-cache 命中 / 可维护性）约束下的定案布局。三家参考机制（claude-code / codex / pi，
全部本地源码 file:line 亲读）作为证据随图标注。定夺点 D1-D11 见第 8 节，**全部待用户确认
后才落入合约**（158/159/160 原地修订 + 161/压缩族新起草），当前未动任何合约与代码。

图例：`▼ │ ├ └` 内容层级与位置序；`═══` 稳定边界；`★` 与现状的变更点。

---

## 0. 三目标与牵制三角

```
            目标1 感知完备（越多越实时越好）
              ╱                    ╲
             ╱                      ╲
   目标2 KV-cache                目标3 可维护性
   （前缀字节要冻结，           （通道越少越好，
    变化越少越晚越好）            单源可审计）
```

会变的内容（记忆自动写入、AGENTS.md 被编辑、skills 增删、read 触发新文档）怎么进上下文，
是核心矛盾。解法总纲：**按「变化时机」分流到三层通道**（第 1 节），而不是把所有内容塞进
同一个位置。

---

## 1. 定案总览：一次请求的三层结构

```
┌─ 第一层 · 稳定前缀（system，会话装配一次，字节冻结）─────────────────
│
│ system:
│  ① 基线 md（身份/纪律/工具指导）
│  ② 工具清单（- name: 一行用法）
│  ③ <user-instructions> 配置指令
│  ④ <project-context> root→cwd 链 AGENTS.md
│  ⑤ <memory> 索引（首行目录绝对路径）
│  ⑥ <available_skills> 清单
│  ⑦ 尾注：cwd + 日期（YYYY-MM-DD 粒度）
│
═════════════ 稳定前缀边界（fingerprint 覆盖 ①-⑦）═════════════
│
├─ 第二层 · 对话流（追加式，天然缓存友好）
│
│  user → assistant → tool result → … 逐回合追加
│
├─ 第三层 · 尾部追加通道（追加在对话流尾部，永不破前缀）
│
│  · lazy 模块级 AGENTS.md（read 触发，去重后注入）★D10
│  · 压缩 verbatim 近期消息保留 ★D8
│  · （未来扩展位：todo 提醒 / 日期变更提醒，v1 不做）
│
└──────────────────────────────────────────────────────────────────
```

三层各自职责一句话：第一层放**会话内不变**的内容；第二层是天然追加的对话；第三层放
**会话中途才知道要注入**的内容——尾部追加语义让它对前缀零破坏。

---

## 2. system 前缀七层明细

| # | 层 | 内容 | 变化源 | 会话内频率 | 变了之后 | 承载 |
| --- | --- | --- | --- | --- | --- | --- |
| ① | 基线 | 身份/语气/工具纪律/验证纪律/优先级声明 | 版本升级 | 0 | 跨版本冷启动，无所谓 | 158 |
| ② | 工具清单 | 注册表渲染 `- name: 一行用法` | 工具集 latch（如 web 密钥） | 0 | 039 既有 rebuild 语义 | 158 |
| ③ | 配置指令 | `[project] instructions` | 启动时定 | 0 | — | 158 |
| ④ | 链上 AGENTS.md | Global/Project/Workspace 三层（root→cwd 链） | 人编辑文件 | ~0 | **全破一次**，fingerprint 归因可见（唯一活豁免） | 159 |
| ⑤ | 记忆索引 | MEMORY.md 原文 + 首行目录路径 | 自动抽取每 N 回合**落盘** | 盘上每 N 回合 | **快照纪律：盘上变不回灌，前缀零感** | 160 |
| ⑥ | skills 清单 | `<available_skills>` + read 消费指引 | 人增删技能 | ~0 | 同快照纪律 | 161（新） |
| ⑦ | 尾注 | `Current working directory: …` + 日期 | cwd/日期 | 0（日期冻结） | — | 158 |

快照纪律（D7）写成**一条通用不变量**，管 ⑤⑥ 两层（未来含日期）：
「装配时读盘一次，会话中盘上变化不回灌，下会话生效；④ AGENTS.md 的
fingerprint→rebuild 是唯一豁免。」

---

## 3. 模块级 AGENTS.md —— eager 链 + lazy 尾部（回应问题 1）

### 3.1 问题：shadow 仓库自身就是反例

```
会话在 repo root 启动，eager 发现范围 = root → cwd 链（loader.rs:1-8）:

/root/project/shadow          ← git root
  AGENTS.md                   ┐
  crates/                      │ 链上文件 → eager 注入 ④ 层
    shadow-tui/                │
      CLAUDE.md      ★不在链上——eager 不可见
      src/render.rs
```

26 个 crate 各带 CLAUDE.md；agent read `crates/shadow-tui/src/render.rs` 时，
该 crate 的渲染纪律（「TUI 只渲染不决策」）模型看不见——除非有一条 lazy 通道。

### 3.2 CC 实证机制（完整的 lazy 时序）

```
turn N    model 调 read(crates/shadow-tui/src/render.rs)
            │ read 工具执行成功
            └ triggers.add(绝对路径)          FileReadTool.ts:833/855/1028

turn N+1  回合收集（attachments.ts:2268-2292）
            │ 对每个 trigger 路径:
            │   getDirectoriesToProcess —— 走 cwd→文件所在目录 每一级（:1758-1776）
            │   每级找 CLAUDE.md / .claude/CLAUDE.md / 条件规则
            └ 命中且不在去重集 → 对话尾部追加一条 user 元消息:

               <system-reminder>
               Contents of /root/project/shadow/crates/shadow-tui/CLAUDE.md:
               …全文…
               </system-reminder>             messages.ts:3782-3788

            去重集.add（非逐出 Set，:1821-1834 —— 源码注释亲证曾因
                       LRU 逐出导致重复注入的回归）
            triggers.clear()（消费即清，:2292）

turn N+9   再 read 同 crate 另一文件 → 目录链上 CLAUDE.md 已在去重集 → 零注入

压缩时     去重集.clear()（compact.ts:526）→ 压缩后 re-read 重新注入一次（CC 接受此代价）
```

codex 对照：只有 root→cwd 链 eager（agents_md.rs 模块头注释），**无**嵌套 lazy 通道。

### 3.3 shadow 方案 B（D10，采纳 CC 形）

```
           eager（④ 层）                      lazy（第三层尾部）
范围       git root → cwd 链                  cwd → 被读文件目录 链
触发       会话装配一次                        read 工具命中子目录文件
通道       compose_system_prompt              尾部追加 <system-reminder> 元消息
缓存       前缀内（变化=全破一次，可归因）       尾部追加，前缀零破坏
去重       链结构天然无重复                    非逐出去重集（CC 回归教训钉测试）
压缩       前缀自然存活                        去重集清空，re-read 重注入一次
安全       信任门控拦截 untrusted              同一信任门控复用于 lazy 发现
```

三条实现不变量（合约承载）：去重集非逐出；注入字节幂等；压缩清空去重集。

---

## 4. KV-cache 完整账本（回应问题 2）

### 4.1 概念澄清：注入位置 ≠ 注入时机

```
注入位置（放在哪个槽位）             注入时机（什么时候放进去）
┌────────────────────────┐        ┌────────────────────────┐
│ system 层   ┐                    │ eager 启动注入 ┐
│ user[0]     │ 三选一——            │ lazy 尾部追加 │ 二选一——
│ user 片段   ┘ 都在稳定前缀内，     │               │ 这才决定
│               位置不影响缓存       │               │ 是否破前缀
│               （只影响维护面）     │               │
└────────────────────────┘        └────────────────────────┘

CC 的 nested_memory / skill_listing / 日期提醒全走 lazy 尾部——目的是时机，
不是位置。（前期评估曾把两者混谈、错杀尾部通道，本节为修正。）
```

### 4.2 突变半径总表（修正版）

| 内容 | 通道 | 变化源 | 会话内频率 | 前缀影响 |
| --- | --- | --- | --- | --- |
| 基线 ① | 前缀 | 版本升级 | 0 | 跨版本冷，无所谓 |
| 工具清单 ② | 前缀 | latch | 0 | 039 rebuild |
| 链上 AGENTS.md ④ | 前缀 | 人编辑 | ~0 | **全破一次**（唯一豁免，fingerprint 归因） |
| 记忆索引 ⑤ | 前缀 | 落盘 | 每 N 回合盘上变 | **快照 → 零感**（若无快照=每 N 回合全破，不可接受） |
| skills ⑥ | 前缀 | 人增删 | ~0 | 快照 → 零感 |
| 日期 ⑦ | 前缀 | 跨午夜 | ≤1 | YYYY-MM-DD 粒度+冻结 → 同日跨会话前缀稳定 |
| 模块级 AGENTS.md | **尾部** | read 触发 | 按需 | **零**（尾部追加） |
| 压缩 verbatim | **尾部** | 压缩事件 | 罕见 | 零（尾部追加） |

### 4.3 与 Anthropic 显式断点的交互（现状核实）

```
wire 上的请求（shadow-provider anthropic/mod.rs:372-422、:908-915 亲读）:

  system[0] 首行（identity header）     ← 不缓存（split_identity 按首行切）
  system[1] ①-⑦ 组合的其余全部          ← 断点① TTL 1h
  tools 数组                            ← 断点②
  messages 倒数第二条消息尾块             ← 断点③

交互结论:
  · ①-⑦ 首行=基线标题行（稳定）→ split 无冲突 ✓
  · 快照纪律下 ①-⑦ 会话内字节不变 → 断点①会话内稳定 ✓
  · 跨会话: ④⑤⑥ 任一变 → 断点①内容变 → 1h 缓存跨会话失效
    （可接受——跨会话命中本就是锦上添花；记录在案不装作无条件成立）

DeepSeek/OpenAI 兼容侧: automatic 缓存（无显式断点），前缀字节稳定即命中，
上述三层结构同样适用且无需断点管理。
```

### 4.4 两个已钉死的缓存细节

- 日期粒度必须 YYYY-MM-DD（不能 RFC3339 带时分秒）：否则同日重开会话前缀必异，
  白白放弃 provider 缓存 TTL（5m~1h）内的同日快速重开命中。
- 跨午夜不破前缀：CC 先例——前缀保旧日期、尾部追加日期变更提醒（attachments.ts:1486
  注释亲证：清缓存重建要烧 ~920K token/次）。**尾部日期提醒 v1 不做**，入排除面。

---

## 5. 压缩重组目标形态（D8）

```
压缩前请求:                        压缩后请求:
system ①-⑦（冻结）                 system ①-⑦（原样存活）★钉不变量场景
[u1][a1][u2][a2]…[uN live]         [u] 摘要（user 角色，引导语+内容）★改：system→user
                                   [u] verbatim 近期消息（预算内从新往旧装）★新增
                                   [system] [file state]（既有）
                                   [uN live prompt]（104 既有恢复）
```

- 摘要改 user 角色：两家参考同型（CC createUserMessage / codex user message），且 codex
  源码注释明说「模型被训练为把压缩摘要视为历史最后一项」（compact.rs:65-67）。
- verbatim 保留：CC messagesToKeep / codex 20K 预算（COMPACT_USER_MESSAGE_MAX_TOKENS=20_000）
  都保，shadow 现状全丢——保真度实差。建议保留帽 20K。
- **预算账**：摘要帽 20K（既有）+ 保留帽 20K（新）+ file state ≈ 压缩后基座 ≤45K token，
  对阈值（窗口−guard）余量充足；须钉测试防两头帽叠加逼近阈值（逼近=失去压缩意义）。
- system 前缀自然存活是 shadow 结构优点（CC 要清缓存重建、codex 要显式重注），
  **但现状无场景钉死**——实现者若把层内容渲染进 messages 即静默丢失，必须入合约。
- 压缩与 lazy 通道交互：去重集清空；verbatim 保留区不含 lazy 注入消息（重复一次可接受）。

---

## 6. 感知面补全

### 6.1 工具清单（D3）

```
现状 158 合约: {{TOOLS}} → "read, ls, grep, …"        ← 裸名，只回答「有什么」
定案:         {{TOOLS}} → "- read: 一行用法
                         - bash: 一行用法
                         - edit: 一行用法 …"           ← pi 形（system-prompt.ts:83）
```

用法信息现状只在 tools 数组 description 里；pi 形把「有什么+怎么用」合成一处可读清单。
CC 的按启用工具条件化指导段（getUsingYourToolsSection）是更重形态，v1 不跟。

### 6.2 skills 通道（D6，新合约 161）

```
模型可见面（第六层，快照）:
  <available_skills>
  - rust-concurrency: 生产级 Rust 并发指导（threads/atomics/锁自由）
  - commit: 创建 git 提交
  …
  </available_skills>
  指引: 「任务匹配 description 时用 read 工具读该 SKILL.md；
         相对路径以技能目录为基准解析」（pi skills.ts:343-348 原文移植）

过滤: disable_model_invocation=true 不入清单（skill.rs:27-43 字段已有）
清单帽: 命名常量（行数帽；对齐 CC 1% 上下文预算思想，v1 取固定帽）
源: shadow-skills SkillLoader 既有 discovery（interactive.rs:1636 已有同型调用）
现状差距: 模型完全看不见 skills（只进 TUI 斜杠菜单）——三合约零覆盖的最大感知空洞
```

### 6.3 记忆（160 现案维持，偏差最小）

```
⑤ 层 = MEMORY.md 索引原文逐字注入 + 首行目录绝对路径（read 按相对路径消费）
CC 对照: system 动态段 memory 同形（memdir.ts:188-235 索引+两步写入指导，
         MAX_ENTRYPOINT_LINES=200 截断）
快照纪律: 会话中 /remember 写入 → 下会话生效（已定）
```

### 6.4 环境尾注（⑦ 层，v1 从简）

```
定案: Current working directory: /abs/path
      Today's date: 2026-08-26          ← 顺手修掉现状缺陷：
                                          current_date 只进 fingerprint 不进请求，
                                          模型实际不知道今天几号
不进 system 的: git branch（会话内 checkout 常见=高频全破，D5）
显式差距（入排除面）: codex 形 <filesystem> 权限 XML + <network> 黑白名单
  ——shadow 的 sandbox/execpolicy 信息模型侧不可见，是已知感知缺口，另立项
```

---

## 7. 三家机制速览（证据图）

### 7.1 claude-code

```
system:
 │ [静态 8 节] 身份→…→using-your-tools（按启用工具条件化）→tone→efficiency
 │ ═══ SYSTEM_PROMPT_DYNAMIC_BOUNDARY ═══（边界前放条件变量=前缀变体 2^N，
 │                                        prompts.ts:410-414 注释）
 │ [动态注册段] memory（:525）/ env_info（:529）/ gitStatus 键值行
 ▼
user[0] <system-reminder> claudeMd + currentDate + 免责句（api.ts:590-596）
 ▼
对话流
 ▼
尾部 lazy 通道（每回合 attachment）:
  · nested_memory（模块级 CLAUDE.md，read 触发，见 3.2）
  · skill_listing（:943；Skill 工具描述拼清单，预算=窗口 1%、单条≤250 字符）
  · todo / 日期变更提醒 / plan_mode …
压缩: 清动态段缓存重建 system；摘要是 user 消息
      "This session is being continued…"（prompt.ts:345）+ transcript 回读指针
      + messagesToKeep verbatim 保留（compact.ts:331-339）
```

### 7.2 codex

```
instructions: 编译期 default.md（静态基线）
 ▼
developer 消息（guardian 场景单列）
 ▼
user[0] contextual 消息（并列段）:
  # AGENTS.md instructions … <INSTRUCTIONS> root→cwd 拼接 </INSTRUCTIONS>
  <environment_context> cwd/date/tz + <filesystem>权限XML + <network>域名 </environment_context>
  <skills_instructions> ## Skills …（ext/skills/fragments.rs:47-53）
 ▼
对话流
 ▼
尾部增量: AGENTS.md 变化 → REPLACEMENT_NOTICE 新 fragment（前缀不破，
          world_state/agents_md.rs:60-77）
压缩: 摘要 user 消息压末尾（"Another language model started…"）+
      20K 预算 verbatim user 消息保留 + initial context 重注
      （mid-turn 插最后真实 user 消息之前，compact.rs:60-67/366）
```

### 7.3 pi

```
system 单串: identity → Available tools（- name: 用法 对）→ Guidelines（条件化）
           → <project_context> 项目指令 → <available_skills> → cwd 尾注
（全 system、无尾部通道、无压缩对照取证）
```

---

## 8. 定夺点总表（D1-D12；已全部落入合约，2026-08-26）

| # | 决策 | 落点 | 一句话理由 |
| --- | --- | --- | --- |
| D1 | 三层结构：稳定前缀 / 对话流 / 尾部追加 | 158 修订✓ | 按变化时机分流，缓存与感知兼得 |
| D2 | 启动主体走 system 层（pi 形）；理由=**可维护性**（位置不影响缓存）；不否决尾部通道 | 159 修订✓ | 单源组合+fingerprint；前期「缓存理由」是概念混淆，已修正 |
| D3 | {{TOOLS}} = `- name: 一行用法` 对 | 158 修订✓ | 裸名单不承载用法 |
| D4 | 日期入尾注，YYYY-MM-DD 粒度冻结；跨午夜提醒不做 | 158 修订✓ | 保同日跨会话前缀稳定；CC 920K 教训 |
| D5 | git branch 不进 system | 158 排除面✓ | checkout 常见=高频全破 |
| D6 | skills 清单=第六层快照，pi 形渲染+read 指引 | 171 起草✓ | 最大感知空洞；字段齐备零 schema 改动（编号 161-170 已被 mcp/serve/hooks/lua/audit/orphan/TUI 族占用） |
| D7 | 快照纪律=一条通用不变量+守卫（管 ⑤⑥⑦） | 158 修订✓ | 一条规则不是三处特判 |
| D8 | 压缩：摘要 user 角色+verbatim 保留（20K 帽）+前缀存活钉不变量+预算叠加测试 | 173 起草✓ | 两家同型；shadow 优点无场景钉死=随时静默丢失 |
| D9 | codex 权限 XML / 跨午夜提醒 / CC 动态 skill 发现与重挂 → 显式排除面 | 158/171 排除面✓ | 记录差距不装作覆盖 |
| D10 | 模块级指令文件=方案 B：read 触发+目录链收集+尾部注入+非逐出去重+压缩清空 | 172 起草✓ | CC 实证形态；尾部零破坏；与 skills 是两个机制 |
| D11 | ④ 层表述修正为「root→cwd 链三层」 | 159 修订✓ | 前期「三层 AGENTS.md」易误读为全仓库 |
| D12 | todo 状态机（pending/in_progress/completed+旧格式平滑迁移）+尾部提醒（3 回合未触达+非空列表+前缀零破坏） | 174 起草✓ | 用户质询升格；CC 双差距实证（状态机+reminder 拉回注意力） |

---

## 9. 排除面清单（显式不做 + 理由）

| 不做的事 | 理由 |
| --- | --- |
| codex 形 `<filesystem>` 权限 XML + `<network>` 黑白名单 | 独立工作量（权限树渲染+沙箱联动），另立项；感知缺口诚实记录 |
| 跨午夜尾部日期提醒 | 频率极低；v1 日期冻结在装配时刻 |
| CC 形按需 skill_discovery / Skill 工具动态描述重挂 | v1 静态清单已覆盖主感知；动态通道属增强 |
| codex 形 AGENTS.md REPLACEMENT_NOTICE 增量通道 | 为 ~0 频率事件多一条前缀位通道不值；快照+下会话生效可接受 |
| git branch / 环境块进 system | 高频变化=高频全破 |
| user[0] 注入通道（CC 形启动主体） | 位置不影响缓存，只添维护面；pi 形单源更可维护 |

---

## 附：证据文件清单（全部亲读）

- claude-code：`packages/agent/prompts.ts`（:410-414,474,525,529,628-645,778-782）、
  `attachments.ts`（:943,1486-1496,1758-1776,1821-1834,1894-1956,2268-2292,2648,2762-2792）、
  `messages.ts`（:3782-3788 及附件渲染臂）、`compaction/compact.ts`
  （:331-339,526,618-624,796,927,1038-1040）、`compaction/prompt.ts`（:336-355）、
  `queryContext.ts`、`query.ts`（:413,637）、`provider/src/context.ts`
  （:117-148,156,175,185-191）、`provider/src/systemPromptSections.ts`（:69）、
  `provider/src/legacy/api.ts`（:564-599）、`memory/src/memdir.ts`
  （:188-235,261,349-352）、`memory/src/memoryEntrypoint.ts`（:11）、
  `tool-registry/src/tools/SkillTool/prompt.ts`（:20-29）、
  `tool-registry/src/tools/FileReadTool/FileReadTool.ts`（:833,855,1028）、
  `tool-registry/src/Tool.ts`（:221）、`storage/src/claudemd.ts`（:799-951,1282-1312）、
  `QueryEngine.ts`（:135-136,250,426-427,577-578）、`forkedAgent.ts`（:314,382-383）
- codex：`codex-rs/core/src/agents_md.rs`（:1-17,43,340,398）、`session/mod.rs`
  （build_initial_context_with_world_state 全体）、`compact.rs`
  （:57,60-67,318-391,347-367,581,639-707）、`context/user_instructions.rs`、
  `context/environment_context.rs`（:63-75,230-246）、`context/world_state/agents_md.rs`
  （:60-77）、`context/world_state/environment.rs`（:378-383）、`ext/skills/src/fragments.rs`
  （:47-53）、`ext/skills/src/catalog_prompt.rs`（:81-101）、`protocol/src/protocol.rs`
  （:109-118）、`prompts/templates/compact/prompt.md`、`summary_prefix.md`
- pi：`packages/coding-agent/src/core/system-prompt.ts`（:60-130）、`core/skills.ts`
  （:335-348）
- shadow：`crates/shadow-core/src/context/mod.rs`（:273-396,45）、
  `crates/shadow-core/src/compaction/mod.rs`（:27,330-352,360-465,516-533）、
  `crates/shadow-core/src/agent/mod.rs`（:400-546,1455-1518,1523-1560）、
  `crates/shadow-provider/src/anthropic/mod.rs`（:372-422,908-915）、
  `crates/shadow-cli/src/interactive.rs`（:1633-1649）、
  `crates/shadow-instructions/src/loader.rs`（:1-8,42-56）、
  `crates/shadow-skills/src/skill.rs`（:27-67,105,138,192）、
  specs 158/159/160 三合约、`specs/assets/shadow-158-baseline.md`、`findings.md`
